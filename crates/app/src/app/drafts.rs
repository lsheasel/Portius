//! Unsaved input: the open editor is kept as a draft in the vault, so a
//! crash, a power cut or an auto lock never loses it. A changed editor or
//! dialog is only dropped after asking.

use super::*;
use serde::{Deserialize, Serialize, Serializer};

/// What the right sidebar shows.
#[derive(Serialize, Deserialize)]
pub(super) enum Side {
    Host(HostEditor),
    Panel(Panel),
}

/// [`Side`] by reference, to write the current one without copying it.
#[derive(Serialize)]
enum SideRef<'a> {
    Host(&'a HostEditor),
    Panel(&'a Panel),
}

/// An SFTP dialog with the place it works in.
#[derive(Serialize, Deserialize)]
struct SftpDraft<D> {
    dialog: D,
    host: Option<Id>,
    remote_path: String,
    local_path: std::path::PathBuf,
}

/// What is typed and not saved. Master passwords are never part of it (see
/// the backup dialog); the password change dialog is left out for that
/// reason, it holds nothing else.
#[derive(Serialize)]
struct DraftsOut<'a> {
    side: Option<SideRef<'a>>,
    group: Option<&'a GroupEditor>,
    rename_tag: Option<&'a (String, String)>,
    rename_workspace: Option<&'a (Id, String)>,
    snippet_fill: Option<&'a dialogs::SnippetFill>,
    backup: Option<&'a dialogs::BackupDialog>,
    export: Option<&'a dialogs::ExportDialog>,
    import: Option<&'a import_ui::ImportDialog>,
    sftp: Option<SftpDraft<&'a sftp::SftpDialog>>,
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct DraftsIn {
    side: Option<Side>,
    group: Option<GroupEditor>,
    rename_tag: Option<(String, String)>,
    rename_workspace: Option<(Id, String)>,
    snippet_fill: Option<dialogs::SnippetFill>,
    backup: Option<dialogs::BackupDialog>,
    export: Option<dialogs::ExportDialog>,
    import: Option<import_ui::ImportDialog>,
    sftp: Option<SftpDraft<sftp::SftpDialog>>,
}

/// "Restored your unsaved changes" at the top of a dialog that came back.
pub(super) fn restored_note(ui: &mut egui::Ui) {
    widgets::banner(ui, "Restored your unsaved changes.", theme::accent());
    ui.add_space(8.0);
}

/// Waits for "Keep editing" or "Discard".
pub(super) enum Leave {
    /// Show `next` in the sidebar instead (None: close it), maybe in another section
    Side {
        next: Option<Box<Side>>,
        section: Option<Section>,
        asked: f64,
    },
    /// Close this dialog
    Dialog { key: &'static str, asked: f64 },
}

impl Serialize for SecretInput {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretInput {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        Secret::deserialize(d).map(|s| SecretInput(s.expose().to_string()))
    }
}

/// Kind and id of an item open in the sidebar (new items have no id yet).
fn panel_item(p: &Panel) -> Option<(&'static str, Id)> {
    match p {
        Panel::Group(g) => Some(("group", g.id.clone())),
        Panel::Key(k) => k.id.clone().map(|id| ("key", id)),
        Panel::Identity(i) => i.id.clone().map(|id| ("identity", id)),
        Panel::Snippet(s) => s.id.clone().map(|id| ("snippet", id)),
        Panel::Forward(f) => f.id.clone().map(|id| ("forward", id)),
    }
}

impl Side {
    fn item(&self) -> Option<(&'static str, Id)> {
        match self {
            Side::Host(e) => e.id.clone().map(|id| ("host", id)),
            Side::Panel(p) => panel_item(p),
        }
    }
}

impl Workspace {
    fn side_ref(&self) -> Option<SideRef<'_>> {
        match (&self.editor, &self.panel) {
            (Some(e), _) => Some(SideRef::Host(e)),
            (None, Some(p)) => Some(SideRef::Panel(p)),
            (None, None) => None,
        }
    }

    pub(super) fn side_item(&self) -> Option<(&'static str, Id)> {
        match (&self.editor, &self.panel) {
            (Some(e), _) => e.id.clone().map(|id| ("host", id)),
            (None, Some(p)) => panel_item(p),
            (None, None) => None,
        }
    }

    fn side_json(&self) -> Option<Secret> {
        self.side_ref()
            .and_then(|s| serde_json::to_string(&s).ok())
            .map(Secret::new)
    }

    /// The open editor differs from how it was opened.
    pub(super) fn side_changed(&self) -> bool {
        match (self.side_json(), &self.side_origin) {
            (None, _) => false,
            (Some(now), Some(was)) => now != *was,
            // Came back from a draft
            (Some(_), None) => true,
        }
    }

    /// Drafts of what is open and changed; empty when there is nothing.
    pub(super) fn drafts_now(&self) -> Secret {
        // Tab bound dialogs (rename tab, save as workspace) are left out: a
        // crash or lock closes the tab, so the name has nothing to go on.
        let st = &self.sftp;
        let d = DraftsOut {
            side: self.side_changed().then(|| self.side_ref()).flatten(),
            group: self
                .group_editor
                .as_ref()
                .filter(|g| !g.name.trim().is_empty()),
            rename_tag: self.rename_tag.as_ref().filter(|(old, t)| old != t),
            rename_workspace: self.rename_workspace.as_ref().filter(|(id, t)| {
                self.data
                    .workspaces
                    .iter()
                    .any(|w| &w.id == id && &w.label != t)
            }),
            snippet_fill: self.snippet_fill.as_ref().filter(|f| f.typed()),
            backup: self.backup.as_ref().filter(|b| b.typed()),
            export: self.export.as_ref().filter(|e| e.typed()),
            import: self.import.as_ref().filter(|i| i.typed()),
            sftp: st
                .dialog
                .as_ref()
                .filter(|d| d.typed())
                .map(|dialog| SftpDraft {
                    dialog,
                    host: st.host.clone(),
                    remote_path: st.remote_path.clone(),
                    local_path: st.local_path.clone(),
                }),
        };
        let empty = d.side.is_none()
            && d.group.is_none()
            && d.rename_tag.is_none()
            && d.rename_workspace.is_none()
            && d.snippet_fill.is_none()
            && d.backup.is_none()
            && d.export.is_none()
            && d.import.is_none()
            && d.sftp.is_none();
        if empty {
            return Secret::default();
        }
        serde_json::to_string(&d)
            .map(Secret::new)
            .unwrap_or_default()
    }

    /// Whether a restored dialog is still open (its note goes with it).
    fn dialog_open(&self, key: &str) -> bool {
        match key {
            "group-dialog" => self.group_editor.is_some(),
            "rename-tag" => self.rename_tag.is_some(),
            "rename-workspace" => self.rename_workspace.is_some(),
            "snippet-fill" => self.snippet_fill.is_some(),
            "backup" => self.backup.is_some(),
            "export" => self.export.is_some(),
            "import-dialog" => self.import.is_some(),
            "sftp-dialog" => self.sftp.dialog.is_some(),
            _ => false,
        }
    }

    /// End of the frame: closed dialogs lose their "restored" note.
    pub(super) fn forget_closed_dialogs(&mut self) {
        let open: Vec<&'static str> = self
            .restored_dialogs
            .iter()
            .copied()
            .filter(|k| self.dialog_open(k))
            .collect();
        self.restored_dialogs = open;
    }

    /// After unlocking: opens what the drafts in the vault hold.
    pub(super) fn restore_drafts(&mut self) {
        if self.data.drafts.is_empty() {
            return;
        }
        let Ok(d) = serde_json::from_str::<DraftsIn>(self.data.drafts.expose()) else {
            return;
        };
        self.group_editor = d.group;
        self.rename_tag = d.rename_tag;
        self.rename_workspace = d.rename_workspace;
        self.snippet_fill = d.snippet_fill;
        self.backup = d.backup;
        self.export = d.export;
        self.import = d.import;
        if let Some(s) = d.sftp {
            if s.local_path.is_dir() {
                self.sftp.local_path = s.local_path;
                self.refresh_local();
            }
            if s.dialog.remote()
                && let Some(host) = s.host.filter(|h| self.data.host(h).is_some())
            {
                // Connects again on the first frame, back into that folder
                self.sftp.remote_path = s.remote_path.clone();
                self.sftp.resume_host = Some(host);
                self.sftp.resume_path = Some(s.remote_path);
            }
            self.sftp.dialog = Some(s.dialog);
            self.active = Active::Sftp;
        }
        self.restored_dialogs = [
            "group-dialog",
            "rename-tag",
            "rename-workspace",
            "snippet-fill",
        ]
        .into_iter()
        .chain(["backup", "export", "import-dialog", "sftp-dialog"])
        .filter(|k| self.dialog_open(k))
        .collect();
        match d.side {
            Some(Side::Host(e)) => {
                self.serial_ports = crate::serial::list_ports();
                self.editor = Some(e);
            }
            Some(Side::Panel(p)) => {
                self.section = match &p {
                    Panel::Group(_) => Section::Hosts,
                    Panel::Key(_) | Panel::Identity(_) => Section::Keychain,
                    Panel::Snippet(_) => Section::Snippets,
                    Panel::Forward(_) => Section::PortForwarding,
                };
                self.panel = Some(p);
            }
            None => return,
        }
        self.side_origin = None;
        self.restored = true;
    }

    /// Opens `next` in the sidebar (None: closes it), maybe in another
    /// section. A changed editor is only dropped after asking.
    pub(super) fn switch_side(&mut self, next: Option<Side>, section: Option<Section>) {
        if let Some(item) = next.as_ref().and_then(Side::item)
            && self.side_item() == Some(item)
        {
            // Already open: keep what was typed
            if let Some(s) = section {
                self.section = s;
                self.active = Active::Vault;
            }
            return;
        }
        if self.side_changed() {
            self.leave = Some(Leave::Side {
                next: next.map(Box::new),
                section,
                asked: self.now,
            });
            return;
        }
        self.apply_side(next, section);
    }

    /// Like [`Self::switch_side`], without asking.
    pub(super) fn apply_side(&mut self, next: Option<Side>, section: Option<Section>) {
        if let Some(s) = section {
            self.section = s;
            self.active = Active::Vault;
        }
        self.editor = None;
        self.panel = None;
        self.restored = false;
        match next {
            Some(Side::Host(e)) => self.editor = Some(e),
            Some(Side::Panel(p)) => self.panel = Some(p),
            None => {}
        }
        self.side_origin = self.side_json();
    }

    /// A dialog wants to close (Esc, a click outside). Closes right away if
    /// nothing was typed, otherwise only after asking. Also `true` once the
    /// user chose "Discard".
    pub(super) fn dialog_closes(
        &mut self,
        key: &'static str,
        requested: bool,
        changed: bool,
    ) -> bool {
        if self.dropped_dialog == Some(key) {
            self.dropped_dialog = None;
            return true;
        }
        if !requested {
            return false;
        }
        if !changed {
            return true;
        }
        if self.leave.is_none() {
            self.leave = Some(Leave::Dialog {
                key,
                asked: self.now,
            });
        }
        false
    }

    /// "Restored your unsaved changes" above an editor that came back from
    /// a draft. `true` = the user wants to drop it.
    pub(super) fn restored_banner(&mut self, ui: &mut egui::Ui) -> bool {
        if !self.restored {
            return false;
        }
        let mut discard = false;
        egui::Frame::new()
            .fill(theme::accent().gamma_multiply(0.14))
            .stroke(egui::Stroke::new(1.0, theme::accent().gamma_multiply(0.5)))
            .corner_radius(theme::RADIUS)
            .inner_margin(egui::Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Restored your unsaved changes.").color(theme::text()));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        discard = widgets::secondary_button(ui, "Discard").clicked();
                    });
                });
            });
        ui.add_space(10.0);
        discard
    }

    pub(super) fn leave_dialog(&mut self, ctx: &egui::Context) {
        let asked = match &self.leave {
            Some(Leave::Side { asked, .. } | Leave::Dialog { asked, .. }) => *asked,
            None => return,
        };
        let mut keep = false;
        let mut discard = false;
        let close = dialogs::modal(self, ctx, "discard-changes", 400.0, false, |ui| {
            widgets::dialog_header(ui, Icon::Warning, theme::danger_bg(), "Discard changes?");
            ui.label(
                RichText::new("What you typed has not been saved. It is lost if you go on.")
                    .color(theme::text()),
            );
            widgets::dialog_buttons(ui, |ui| {
                discard = widgets::button(ui, Kind::Danger, "Discard", None, true).clicked();
                keep = widgets::secondary_button(ui, "Keep editing").clicked();
            });
        });
        // The Esc or click that asked must not answer right away
        let close = close && asked < self.now;
        if discard {
            match self.leave.take() {
                Some(Leave::Side { next, section, .. }) => {
                    self.apply_side(next.map(|b| *b), section)
                }
                Some(Leave::Dialog { key, .. }) => self.dropped_dialog = Some(key),
                None => {}
            }
        } else if keep || close {
            self.leave = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_inputs_go_through_json() {
        let s = SecretInput("p@ss \"x\"".into());
        let json = serde_json::to_string(&s).unwrap();
        let back: SecretInput = serde_json::from_str(&json).unwrap();
        assert_eq!(back.0, s.0);
    }

    #[test]
    fn broken_drafts_are_ignored() {
        let data = VaultData {
            drafts: Secret::new("{not json"),
            ..Default::default()
        };
        let key = VaultKey::create(b"pw", KdfParams::MINIMUM).unwrap();
        let ws = Workspace::new(key, data);
        assert!(ws.editor.is_none() && ws.panel.is_none());
    }
}
