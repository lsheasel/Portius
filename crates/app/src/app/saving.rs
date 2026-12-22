//! Saving the vault. A failed save stays visible and is tried again, a file
//! changed by another program waits for the user, and log files only go once
//! the vault without them is on disk. Undo brings back only what a change
//! removed.

use super::*;
use portius_core::store::StoreError;

/// Waits before the next attempt after a failed save, by attempt.
const RETRY_SECS: [f64; 4] = [2.0, 5.0, 15.0, 30.0];
/// Drafts are written this long after the last change.
pub(super) const DRAFT_DELAY: f64 = 1.5;
/// See `save_soon`.
const SOON: f64 = 5.0;

pub(super) fn retry_delay(attempt: u32) -> f64 {
    RETRY_SECS[(attempt as usize).min(RETRY_SECS.len() - 1)]
}

#[derive(Default)]
pub(super) struct SaveState {
    /// The last save failed with this message
    pub failed: Option<String>,
    attempts: u32,
    retry_at: f64,
    /// Small changes wait until then
    soon: Option<f64>,
    /// The vault file was changed by another program since it was read
    pub conflict: bool,
    /// Drafts as last seen, and since when they look like that
    seen: Secret,
    seen_since: f64,
    /// Log files that go once the vault without them is on disk
    pub doomed_logs: Vec<Id>,
}

/// "2 sessions, 1 transfer and 1 port forward", or None if all are zero.
pub(super) fn open_things(sessions: usize, transfers: usize, forwards: usize) -> Option<String> {
    let parts: Vec<String> = [
        (sessions, "session"),
        (transfers, "transfer"),
        (forwards, "port forward"),
    ]
    .iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, what)| match n {
        1 => format!("1 {what}"),
        n => format!("{n} {what}s"),
    })
    .collect();
    match parts.as_slice() {
        [] => None,
        [one] => Some(one.clone()),
        [rest @ .., last] => Some(format!("{} and {last}", rest.join(", "))),
    }
}

/// Undoes the change from `before` to `after` in `now`: what it removed
/// comes back, what it changed goes back unless it was edited since, what
/// it added goes again. Everything else since (history, host keys) stays.
pub(super) fn undo(now: &mut VaultData, before: &VaultData, after: &VaultData) {
    merge(&mut now.groups, &before.groups, &after.groups, |x| &x.id);
    merge(&mut now.hosts, &before.hosts, &after.hosts, |x| &x.id);
    merge(
        &mut now.identities,
        &before.identities,
        &after.identities,
        |x| &x.id,
    );
    merge(&mut now.keys, &before.keys, &after.keys, |x| &x.id);
    merge(&mut now.snippets, &before.snippets, &after.snippets, |x| {
        &x.id
    });
    merge(
        &mut now.port_forwards,
        &before.port_forwards,
        &after.port_forwards,
        |x| &x.id,
    );
    merge(
        &mut now.workspaces,
        &before.workspaces,
        &after.workspaces,
        |x| &x.id,
    );
    merge(&mut now.history, &before.history, &after.history, |x| &x.id);
    // Without an id: the command itself is the key
    merge(&mut now.commands, &before.commands, &after.commands, |x| x);
    merge(&mut now.logs, &before.logs, &after.logs, |x| &x.id);
    merge(
        &mut now.favorites,
        &before.favorites,
        &after.favorites,
        |x| x,
    );
    if now.known_hosts == after.known_hosts {
        now.known_hosts = before.known_hosts.clone();
    }
    if now.settings == after.settings {
        now.settings = before.settings.clone();
    }
}

fn merge<T: Clone + PartialEq, K: PartialEq>(
    now: &mut Vec<T>,
    before: &[T],
    after: &[T],
    id: impl Fn(&T) -> &K,
) {
    let find = |list: &[T], key: &K| list.iter().position(|x| id(x) == key);
    now.retain(|x| {
        let k = id(x);
        find(before, k).is_some() || find(after, k).is_none_or(|i| after[i] != *x)
    });
    for (i, b) in before.iter().enumerate() {
        let k = id(b);
        match (find(after, k), find(now, k)) {
            (None, None) => now.insert(i.min(now.len()), b.clone()),
            (Some(a), Some(n)) if after[a] != *b && now[n] == after[a] => now[n] = b.clone(),
            _ => {}
        }
    }
}

impl Workspace {
    /// Writes the vault with the drafts. Returns whether it is on disk.
    pub(super) fn write_vault(&mut self, store: &VaultStore) -> bool {
        self.data.drafts = self.drafts_now();
        match store.save(&self.key, &self.data) {
            Ok(()) => {
                let s = &mut self.saving;
                s.failed = None;
                s.attempts = 0;
                s.conflict = false;
                let doomed = std::mem::take(&mut s.doomed_logs);
                if let Some(logs) = self.log_store() {
                    for id in doomed {
                        if !self.data.logs.iter().any(|e| e.id == id) {
                            logs.remove(&id);
                        }
                    }
                }
                true
            }
            Err(StoreError::ChangedOnDisk) => {
                self.saving.conflict = true;
                false
            }
            Err(e) => {
                let s = &mut self.saving;
                s.retry_at = self.now + retry_delay(s.attempts);
                s.attempts += 1;
                s.failed = Some(e.to_string());
                false
            }
        }
    }

    pub(super) fn save(&mut self, ctx: &egui::Context, store: &VaultStore) -> bool {
        let ok = self.write_vault(store);
        if !ok && !self.saving.conflict {
            let wait = (self.saving.retry_at - self.now).max(0.1);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        }
        ok
    }

    /// Something is not on disk and the user should know.
    pub(super) fn unsaved(&self) -> bool {
        self.saving.failed.is_some() || self.saving.conflict
    }

    /// Saves now if anything is not on disk yet (before quitting or
    /// locking; a needless save would replace the `.bak` with the same).
    /// Returns whether everything is on disk.
    pub(super) fn save_if_behind(&mut self, store: &VaultStore) -> bool {
        self.needs_save |= self.saving.soon.take().is_some();
        if self.needs_save || self.saving.failed.is_some() || self.drafts_now() != self.data.drafts
        {
            self.needs_save = false;
            self.write_vault(store);
        }
        !self.unsaved()
    }

    /// For small things that come often: one save for all of a few seconds.
    pub(super) fn save_soon(&mut self) {
        self.saving.soon.get_or_insert(self.now + SOON);
    }

    /// End of the frame: drafts after a short pause, retries when due.
    pub(super) fn save_when_due(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let after = |wait: f64| std::time::Duration::from_secs_f64(wait.max(0.05));
        let drafts = self.drafts_now();
        if drafts != self.saving.seen {
            self.saving.seen = drafts.clone();
            self.saving.seen_since = self.now;
        }
        if drafts != self.data.drafts {
            let wait = self.saving.seen_since + DRAFT_DELAY - self.now;
            if drafts.is_empty() || wait <= 0.0 {
                self.needs_save = true;
            } else {
                ctx.request_repaint_after(after(wait));
            }
        }
        if self.saving.failed.is_some() && !self.saving.conflict {
            let wait = self.saving.retry_at - self.now;
            if wait <= 0.0 {
                self.needs_save = true;
            } else {
                ctx.request_repaint_after(after(wait));
            }
        }
        if let Some(at) = self.saving.soon {
            if at <= self.now {
                self.saving.soon = None;
                self.needs_save = true;
            } else {
                ctx.request_repaint_after(after(at - self.now));
            }
        }
        // Another program changed the file: only the user decides
        if std::mem::take(&mut self.needs_save) && !self.saving.conflict {
            self.save(ctx, store);
        }
    }

    /// Banner under the tab bar while changes are not on disk.
    pub(super) fn save_banner(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        store: &VaultStore,
    ) {
        if !self.unsaved() {
            return;
        }
        let conflict = self.saving.conflict;
        let text = if conflict {
            "The vault was changed outside Portius. \"Reload\" opens that version and drops \
             what is not saved here; \"Keep mine\" writes your version over it."
                .to_string()
        } else {
            format!(
                "Changes not saved yet. Portius keeps trying. {}",
                self.saving.failed.as_deref().unwrap_or_default()
            )
        };
        let mut retry = false;
        let mut reload = false;
        let mut keep = false;
        egui::Panel::top("save-banner")
            .show_separator_line(false)
            .frame(egui::Frame::new().inner_margin(egui::Margin {
                left: theme::GAP,
                right: theme::GAP,
                top: 0,
                bottom: theme::GAP,
            }))
            .show(ui, |ui| {
                egui::Frame::new()
                    .fill(theme::danger().gamma_multiply(0.14))
                    .stroke(egui::Stroke::new(1.0, theme::danger().gamma_multiply(0.5)))
                    .corner_radius(theme::RADIUS)
                    .inner_margin(egui::Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            let buttons = if conflict { 230.0 } else { 120.0 };
                            ui.scope(|ui| {
                                ui.set_max_width((ui.available_width() - buttons).max(120.0));
                                ui.add(
                                    egui::Label::new(RichText::new(&text).color(theme::text()))
                                        .wrap(),
                                );
                            });
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if conflict {
                                        keep = widgets::secondary_button(ui, "Keep mine").clicked();
                                        reload = widgets::secondary_button(ui, "Reload").clicked();
                                    } else {
                                        retry =
                                            widgets::secondary_button(ui, "Try again").clicked();
                                    }
                                },
                            );
                        });
                    });
            });
        if retry {
            self.save(ctx, store);
        }
        if keep {
            store.allow_overwrite();
            self.save(ctx, store);
        }
        if reload {
            // Lock without saving, then unlock what is on disk
            self.reload = true;
            self.lock_requested = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use portius_core::model::{HistoryEntry, HistoryOutcome};

    fn host(label: &str) -> Host {
        Host {
            id: Id::new(),
            label: label.into(),
            address: format!("{label}.example"),
            group: None,
            tags: Vec::new(),
            os: OsHint::Unknown,
            settings: Default::default(),
            notes: String::new(),
            protocol: Default::default(),
            serial: None,
        }
    }

    #[test]
    fn retries_slow_down() {
        assert_eq!(
            (0..6).map(retry_delay).collect::<Vec<_>>(),
            [2.0, 5.0, 15.0, 30.0, 30.0, 30.0]
        );
    }

    #[test]
    fn open_things_read_well() {
        assert_eq!(open_things(0, 0, 0), None);
        assert_eq!(open_things(1, 0, 0).as_deref(), Some("1 session"));
        assert_eq!(
            open_things(3, 1, 0).as_deref(),
            Some("3 sessions and 1 transfer")
        );
        assert_eq!(
            open_things(2, 2, 1).as_deref(),
            Some("2 sessions, 2 transfers and 1 port forward")
        );
    }

    #[test]
    fn undo_brings_back_only_what_the_delete_took() {
        let mut data = VaultData::default();
        let jump = host("jump");
        let mut web = host("web");
        web.settings.jump_host = Some(jump.id.clone());
        let jump_id = jump.id.clone();
        data.hosts = vec![jump, web];
        data.favorites = vec![jump_id.clone()];
        let before = data.clone();
        data.remove_host(&jump_id);
        let after = data.clone();
        // Since then: a new history entry, a trusted host key, a new host
        let mut now = after.clone();
        now.history.push(HistoryEntry {
            id: Id::new(),
            host: None,
            label: "x".into(),
            address: "x".into(),
            port: 22,
            username: String::new(),
            kind: "ssh".into(),
            started_unix: 1,
            ended_unix: None,
            outcome: HistoryOutcome::Ok,
            error: None,
        });
        now.known_hosts
            .trust_new("new.example", 22, "ssh-ed25519", "AAAA", 1);
        now.hosts.push(host("later"));
        undo(&mut now, &before, &after);
        assert_eq!(now.hosts[0].id, jump_id, "back in its place");
        assert_eq!(now.hosts[1].settings.jump_host, Some(jump_id.clone()));
        assert_eq!(now.hosts.len(), 3, "the newer host stays");
        assert_eq!(now.favorites, vec![jump_id]);
        assert_eq!(now.history.len(), 1, "newer history stays");
        assert_eq!(now.known_hosts.entries().len(), 1, "trusted key stays");
    }

    #[test]
    fn undo_of_a_restore_drops_what_it_added() {
        let mut before = VaultData::default();
        before.hosts.push(host("mine"));
        let mut after = VaultData::default();
        after.hosts.push(host("from-backup"));
        let mut now = after.clone();
        undo(&mut now, &before, &after);
        assert_eq!(now.hosts, before.hosts);
    }
}
