//! Session logs. A running session's output is stored encrypted next to the
//! vault (see `portius_core::logs`) right after it starts and then every
//! half minute, so a crash keeps it. The newest log per host is kept;
//! bookmarked ones stay until you delete them. A replaced file only goes once
//! the vault without its entry is on disk.

use super::*;
use crate::terminal::TermSettings;
use portius_core::logs::{LogStore, MAX_LOG_BYTES};
use portius_core::model::LogEntry;

/// Unwritten output of a running session goes to disk after this long.
pub(super) const LOG_WRITE_SECS: f64 = 30.0;

pub(super) struct LogViewer {
    pub id: Id,
    pub label: String,
    pub view: TerminalView,
}

/// Appends output to a log; the end is kept when it grows too big.
pub(super) fn record(buf: &mut Vec<u8>, bytes: &[u8]) {
    buf.extend_from_slice(bytes);
    if buf.len() > MAX_LOG_BYTES + MAX_LOG_BYTES / 4 {
        let cut = buf.len() - MAX_LOG_BYTES;
        buf.drain(..cut);
    }
}

/// File name for the text export: "web01 2026-12-21 14-05.txt", without forbidden characters.
pub(super) fn text_file_name(label: &str, unix: u64) -> String {
    let (y, m, d) = super::dialogs::civil_from_days((unix / 86_400) as i64);
    let secs = unix % 86_400;
    let clean: String = label
        .chars()
        .map(|c| {
            if "<>:\"/\\|?*".contains(c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let clean = clean.trim().trim_end_matches('.');
    let name = if clean.is_empty() { "Log" } else { clean };
    format!(
        "{name} {y:04}-{m:02}-{d:02} {:02}-{:02}.txt",
        secs / 3600,
        secs % 3600 / 60
    )
}

/// A terminal with the whole log in it. Its scrollback is as long as the
/// log can get on `cols` columns, not more.
/// "2 h ago, 2 h 0 min long, 98 B". A log without an end is still recording:
/// the ones a crash left open get their end back at startup.
fn summary(e: &LogEntry, now: u64) -> String {
    let length = match e.ended_unix {
        Some(end) => format!(
            "{} long",
            history::duration(end.saturating_sub(e.started_unix))
        ),
        None => "recording".into(),
    };
    format!(
        "{}, {length}, {}",
        history::when(e.started_unix, now),
        sftp::human_size(e.bytes)
    )
}

fn log_view(bytes: &[u8], cols: usize, rows: usize, mut s: TermSettings) -> TerminalView {
    let lines: usize = bytes
        .split(|b| *b == b'\n')
        .map(|line| line.len() / cols + 1)
        .sum();
    s.scrollback = lines.min(100_000);
    let mut view = TerminalView::new(cols, rows);
    view.apply_settings(&s);
    view.feed(bytes);
    view
}

impl Workspace {
    pub(super) fn log_store(&self) -> Option<LogStore> {
        self.log_dir.as_deref().map(LogStore::in_dir)
    }

    /// New entry for a running session (no end yet). Replaced entries are
    /// listed for deletion after the next save.
    fn register_log(&mut self, host: Option<Id>, label: &str, started: u64) -> Id {
        let entry = LogEntry {
            id: Id::new(),
            host,
            label: label.to_string(),
            started_unix: started,
            ended_unix: None,
            bytes: 0,
            bookmarked: false,
            comment: String::new(),
        };
        let id = entry.id.clone();
        let gone = self.data.add_log(entry);
        self.saving.doomed_logs.extend(gone);
        self.needs_save = true;
        id
    }

    /// Writes the output of running sessions that is due (`all`: everything
    /// not on disk yet).
    pub(super) fn flush_logs(&mut self, all: bool) {
        if !self.data.settings.session_logs {
            return;
        }
        let Some(store) = self.log_store() else {
            return;
        };
        let now = self.now;
        let due: Vec<(usize, usize)> = self
            .tabs
            .iter()
            .enumerate()
            .flat_map(|(t, tab)| {
                tab.panes
                    .iter()
                    .enumerate()
                    .map(move |(p, pane)| (t, p, pane))
            })
            .filter(|(_, _, p)| p.log.is_some() && p.log_due.is_some_and(|at| all || at <= now))
            .map(|(t, p, _)| (t, p))
            .collect();
        for (t, p) in due {
            let pane = &self.tabs[t].panes[p];
            let id = match pane.log_id.clone() {
                Some(id) if self.data.logs.iter().any(|e| e.id == id) => id,
                // Deleted while running: stop recording
                Some(_) => {
                    let pane = &mut self.tabs[t].panes[p];
                    pane.log = None;
                    pane.log_due = None;
                    continue;
                }
                None => {
                    let (host, label) = (sessions::pane_host(pane), pane.label.clone());
                    let started = pane.log_started;
                    self.register_log(host, &label, started)
                }
            };
            let pane = &mut self.tabs[t].panes[p];
            pane.log_id = Some(id.clone());
            let buf = pane.log.as_deref().unwrap_or_default();
            if store.save(&self.key, &id, buf).is_ok() {
                pane.log_due = None;
                if let Some(e) = self.data.logs.iter_mut().find(|e| e.id == id) {
                    e.bytes = buf.len().min(MAX_LOG_BYTES) as u64;
                }
            } else {
                pane.log_due = Some(now + LOG_WRITE_SECS);
            }
        }
    }

    /// Stores the log of an ended session (empty ones are dropped).
    pub(super) fn finish_log(
        &mut self,
        host: Option<Id>,
        label: &str,
        started: u64,
        id: Option<Id>,
        bytes: Vec<u8>,
    ) {
        let keep = !bytes.is_empty() && self.data.settings.session_logs;
        let Some(store) = self.log_store() else {
            return;
        };
        let id = match id {
            Some(id) if self.data.logs.iter().any(|e| e.id == id) => id,
            // Deleted while it ran
            Some(_) => return,
            None if keep => self.register_log(host, label, started),
            None => return,
        };
        let saved = keep && store.save(&self.key, &id, &bytes).is_ok();
        // A failed last write still leaves what was written before
        if !saved && (!keep || store.written_unix(&id).is_none()) {
            self.data.remove_log(&id);
            self.saving.doomed_logs.push(id);
            self.needs_save = true;
            return;
        }
        if let Some(e) = self.data.logs.iter_mut().find(|e| e.id == id) {
            e.ended_unix = Some(now_unix());
            e.bytes = bytes.len().min(MAX_LOG_BYTES) as u64;
        }
        self.needs_save = true;
    }

    /// After a crash: a log that was still running ends where its file ends;
    /// one that never got a file goes.
    pub(super) fn recover_logs(&mut self) {
        let Some(store) = self.log_store() else {
            return;
        };
        let before = self.data.logs.clone();
        self.data.logs.retain_mut(|e| {
            if e.ended_unix.is_some() {
                return true;
            }
            e.ended_unix = store.written_unix(&e.id).map(|t| t.max(e.started_unix));
            e.ended_unix.is_some()
        });
        if self.data.logs != before {
            self.needs_save = true;
        }
    }

    /// Deletes all logs. The files go once the vault without them is saved.
    pub(super) fn clear_logs(&mut self) {
        let ids = self.data.logs.iter().map(|e| e.id.clone());
        self.saving.doomed_logs.extend(ids);
        self.data.logs.clear();
        self.needs_save = true;
    }

    fn open_log(&mut self, ctx: &egui::Context, id: &Id) {
        let Some(entry) = self.data.logs.iter().find(|e| &e.id == id).cloned() else {
            return;
        };
        let Some(store) = self.log_store() else {
            return;
        };
        match store.load(&self.key, id) {
            Ok(bytes) => {
                let view = log_view(&bytes, 110, 32, self.term_settings(None, None));
                self.log_viewer = Some(LogViewer {
                    id: entry.id,
                    label: entry.label,
                    view,
                });
            }
            Err(_) => self.toast(ctx, "Could not read the log.", false),
        }
    }

    /// Saves the log as a text file under Documents\Portius Logs.
    fn export_log_text(&mut self, ctx: &egui::Context, id: &Id) {
        let Some(entry) = self.data.logs.iter().find(|e| &e.id == id).cloned() else {
            return;
        };
        let Some(store) = self.log_store() else {
            return;
        };
        let text = match store.load(&self.key, id) {
            Ok(bytes) => log_view(&bytes, 160, 40, self.term_settings(None, None)).all_text(),
            Err(_) => {
                self.toast(ctx, "Could not read the log.", false);
                return;
            }
        };
        let home = super::user_home().unwrap_or_default();
        let dir = home.join("Documents").join("Portius Logs");
        let mut path = dir.join(text_file_name(&entry.label, entry.started_unix));
        let mut n = 2;
        while path.exists() {
            let stem = text_file_name(&entry.label, entry.started_unix);
            path = dir.join(stem.replace(".txt", &format!(" ({n}).txt")));
            n += 1;
        }
        let result = std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(&path, text));
        match result {
            Ok(()) => {
                let shown = match path.strip_prefix(&home) {
                    Ok(rest) => format!("{}{}", crate::platform::TILDE, rest.display()),
                    Err(_) => path.display().to_string(),
                };
                self.toast(ctx, format!("Saved: {shown}"), true);
            }
            Err(e) => self.toast(
                ctx,
                format!("Saving failed: {}", portius_ssh::io_text(&e)),
                false,
            ),
        }
    }

    fn delete_log(&mut self, ctx: &egui::Context, id: &Id) {
        self.saving.doomed_logs.push(id.clone());
        self.data.remove_log(id);
        self.needs_save = true;
        self.toast(ctx, "Log deleted.", true);
    }

    pub(super) fn logs_view(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if self.data.logs.is_empty() {
            let text = if self.data.settings.session_logs {
                "Every session is recorded and encrypted. The newest log per host is kept; star one to keep it for good."
            } else {
                "Session logs are turned off. Turn them on under Settings › History."
            };
            widgets::Empty {
                ghost: Some("Logs"),
                icon: Icon::Log,
                title: "No logs yet",
                title_soft: None,
                text,
                actions: &[],
            }
            .show(ui);
            return;
        }
        let now = now_unix();
        let logs = self.data.logs.clone();
        let mut open = None;
        let mut export = None;
        let mut delete = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for e in &logs {
                    egui::Frame::new()
                        .fill(theme::card())
                        .corner_radius(theme::CARD_RADIUS)
                        .inner_margin(egui::Margin::symmetric(14, 10))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let star = widgets::icon_toggle(
                                    ui,
                                    Icon::Star,
                                    15.0,
                                    if e.bookmarked {
                                        "Remove bookmark"
                                    } else {
                                        "Bookmark"
                                    },
                                    e.bookmarked,
                                );
                                if star.clicked()
                                    && let Some(x) =
                                        self.data.logs.iter_mut().find(|x| x.id == e.id)
                                {
                                    x.bookmarked = !x.bookmarked;
                                    self.needs_save = true;
                                }
                                let text = |ui: &mut egui::Ui| {
                                    widgets::line(
                                        ui,
                                        RichText::new(&e.label).font(bold_font(14.0)),
                                    );
                                    widgets::line(
                                        ui,
                                        RichText::new(summary(e, now))
                                            .size(12.5)
                                            .color(theme::muted()),
                                    );
                                };
                                widgets::row_end(ui, text, |ui| {
                                    if widgets::icon_button(
                                        ui,
                                        Icon::Trash,
                                        15.0,
                                        &format!("Delete: {}", e.label),
                                    )
                                    .clicked()
                                    {
                                        delete = Some(e.id.clone());
                                    }
                                    if widgets::secondary_button(ui, "As text").clicked() {
                                        export = Some(e.id.clone());
                                    }
                                    if widgets::primary_button(ui, "View").clicked() {
                                        open = Some(e.id.clone());
                                    }
                                });
                            });
                            if let Some(x) = self.data.logs.iter_mut().find(|x| x.id == e.id) {
                                let r = ui.add(
                                    egui::TextEdit::singleline(&mut x.comment)
                                        .hint_text("Comment")
                                        .desired_width(f32::INFINITY)
                                        .margin(vec2(10.0, 6.0)),
                                );
                                if r.lost_focus() {
                                    self.needs_save = true;
                                }
                            }
                        });
                    ui.add_space(8.0);
                }
            });
        if let Some(id) = open {
            self.open_log(ctx, &id);
        }
        if let Some(id) = export {
            self.export_log_text(ctx, &id);
        }
        if let Some(id) = delete {
            self.delete_log(ctx, &id);
        }
    }

    pub(super) fn log_viewer_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut v) = self.log_viewer.take() else {
            return;
        };
        let mut close = false;
        let mut export = false;
        let mut copy = false;
        let shut = super::dialogs::modal(self, ctx, "log-viewer", 900.0, false, |ui| {
            ui.horizontal(|ui| {
                let title = |ui: &mut egui::Ui| {
                    widgets::line(ui, RichText::new(&v.label).font(bold_font(16.0)));
                };
                widgets::row_end(ui, title, |ui| {
                    close = widgets::secondary_button(ui, "Close").clicked();
                    export = widgets::secondary_button(ui, "Save as text").clicked();
                    copy = widgets::secondary_button(ui, "Copy all").clicked();
                });
            });
            ui.add_space(8.0);
            let size = vec2(
                ui.available_width(),
                (ctx.content_rect().height() - 220.0).clamp(240.0, 560.0),
            );
            let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
            ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
                ui.set_clip_rect(rect);
                // View only: input goes nowhere
                let out = v.view.show(ui, false);
                if let Some(text) = out.copied {
                    ui.ctx().copy_text(text);
                }
            });
        });
        if copy {
            ctx.copy_text(v.view.all_text());
            self.toast(ctx, "Log copied.", true);
        }
        let id = v.id.clone();
        if !(close || shut) {
            self.log_viewer = Some(v);
        }
        if export {
            self.export_log_text(ctx, &id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_keeps_the_end() {
        let mut buf = Vec::new();
        record(&mut buf, b"start");
        assert_eq!(buf, b"start");
        let big = vec![b'x'; MAX_LOG_BYTES + MAX_LOG_BYTES / 2];
        record(&mut buf, &big);
        record(&mut buf, b"end");
        assert!(buf.len() <= MAX_LOG_BYTES + MAX_LOG_BYTES / 4);
        assert!(buf.ends_with(b"end"));
    }

    #[test]
    fn the_log_view_holds_the_whole_log_and_no_more() {
        let log: String = (0..3000).map(|i| format!("line {i}\r\n")).collect();
        let view = log_view(log.as_bytes(), 160, 40, TermSettings::default());
        assert!(view.settings().scrollback < 3100, "sized from the log");
        let text = view.all_text();
        assert!(text.starts_with("line 0\n") && text.contains("line 2999"));

        let wide = "x".repeat(1000);
        let view = log_view(wide.as_bytes(), 160, 40, TermSettings::default());
        assert!(
            view.all_text().starts_with(&"x".repeat(160)),
            "wrapped lines fit too"
        );
    }

    #[test]
    fn text_file_names_are_safe() {
        // 2026-12-21 14:05 UTC
        let t = 1_797_854_400 + 2 * 3600 + 5 * 60;
        assert_eq!(text_file_name("web01", t), "web01 2026-12-21 14-05.txt");
        assert_eq!(text_file_name("a/b:c?", t), "a_b_c_ 2026-12-21 14-05.txt");
        assert_eq!(text_file_name("  ", t), "Log 2026-12-21 14-05.txt");
    }

    #[test]
    fn a_running_log_says_it_is_recording() {
        let mut e = LogEntry {
            id: Id::new(),
            host: None,
            label: "web01".into(),
            started_unix: 1_000,
            ended_unix: None,
            bytes: 318,
            bookmarked: false,
            comment: String::new(),
        };
        let running = super::summary(&e, 1_010);
        assert!(running.contains(", recording, "), "{running}");
        e.ended_unix = Some(1_000 + 600);
        let done = super::summary(&e, 2_000);
        assert!(done.contains("10 min long"), "{done}");
        assert!(!done.contains(", ,"), "{done}");
    }
}
