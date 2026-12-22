//! Small dialogs: rename tab, confirm quit or lock, fill in snippet
//! placeholders, create and restore a backup.

use eframe::egui::{self, Key, RichText};
use portius_core::store::VaultStore;

use super::Workspace;
use crate::icons::Icon;
use crate::widgets::{self, Kind};
use crate::{anim, theme};

/// A snippet with placeholders waits for values.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct SnippetFill {
    /// After a crash or lock this tab is gone: it then goes to the current one
    pub tab: u64,
    pub script: String,
    pub run: bool,
    /// Name and entered value, in script order
    pub values: Vec<(String, String)>,
    /// In all open tabs instead of only in `tab`
    pub all_tabs: bool,
}

/// Backup: target to create, or file and password to restore.
#[derive(Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct BackupDialog {
    pub restore: bool,
    pub path: String,
    /// Never in a draft: it is the master password the backup was made
    /// with, and a master password must never touch the disk.
    #[serde(skip)]
    pub password: String,
    #[serde(skip)]
    pub confirm: String,
    #[serde(skip)]
    pub error: Option<String>,
    /// The path as it was opened (to see whether something was typed)
    pub start: Option<String>,
}

impl SnippetFill {
    pub fn typed(&self) -> bool {
        self.values.iter().any(|(_, v)| !v.is_empty())
    }
}

impl BackupDialog {
    /// The path was changed (the password does not count: it is never kept).
    pub fn typed(&self) -> bool {
        self.start.as_ref().is_some_and(|s| *s != self.path)
    }
}

pub(super) const BACKUP_HINT: &str = if cfg!(windows) {
    "e.g. ~\\Documents\\backup.stv"
} else {
    "e.g. ~/Documents/backup.stv"
};

/// Suggested file name: Documents\Portius Backup YYYY-MM-DD.stv
pub(super) fn default_backup_path(home: &std::path::Path, unix: u64) -> std::path::PathBuf {
    let days = (unix / 86_400) as i64;
    let (y, m, d) = civil_from_days(days);
    home.join("Documents")
        .join(format!("Portius Backup {y:04}-{m:02}-{d:02}.stv"))
}

/// Days since 1970 to a date (Howard Hinnant's algorithm).
pub(super) fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Takes "~\..." as the home folder and strips quotes (copied from Explorer).
pub(super) fn expand_path(input: &str, home: &std::path::Path) -> std::path::PathBuf {
    let t = input.trim().trim_matches('"');
    match t.strip_prefix("~\\").or_else(|| t.strip_prefix("~/")) {
        Some(rest) => home.join(rest),
        None if t == "~" => home.to_path_buf(),
        None => std::path::PathBuf::from(t),
    }
}

/// Export hosts: format, target, whether passwords go in too.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ExportDialog {
    pub csv: bool,
    pub with_passwords: bool,
    pub path: String,
    #[serde(skip)]
    pub error: Option<String>,
}

impl ExportDialog {
    pub fn new() -> Self {
        let mut d = Self {
            csv: false,
            with_passwords: false,
            path: String::new(),
            error: None,
        };
        d.path = d.default_path();
        d
    }

    pub fn typed(&self) -> bool {
        self.csv || self.with_passwords || self.path != self.default_path()
    }

    pub(super) fn default_path(&self) -> String {
        let name = if self.csv {
            "Portius Hosts.csv"
        } else {
            "Portius ssh_config"
        };
        let sep = std::path::MAIN_SEPARATOR;
        format!("{}Documents{sep}{name}", crate::platform::TILDE)
    }
}

/// What would disconnect open connections.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum QuitKind {
    Quit,
    Lock,
}

/// Modal dialog in the style of the other dialogs. Returns whether it
/// should close (Esc or a click outside; with `changed` input only after
/// asking).
pub(super) fn modal(
    ws: &mut Workspace,
    ctx: &egui::Context,
    key: &'static str,
    width: f32,
    changed: bool,
    add: impl FnOnce(&mut egui::Ui),
) -> bool {
    let motion = ws.dialog_t(ctx, key);
    let restored = ws.restored_dialogs.contains(&key);
    let m = egui::Modal::new(egui::Id::unique(key))
        .frame(widgets::dialog_frame())
        .show(ctx, |ui| {
            ui.multiply_opacity(motion);
            widgets::dialog_body(ui, width, |ui| {
                if restored {
                    super::drafts::restored_note(ui);
                }
                add(ui);
            })
        });
    anim::move_layer(
        ctx,
        m.response.layer_id,
        m.response.rect.center(),
        motion,
        anim::rise::SETTLE,
        0.98,
    );
    ws.dialog_closes(key, m.should_close(), changed)
}

impl Workspace {
    /// Lock on request: ask first if something is open, typed or not saved.
    pub(super) fn request_lock(&mut self) {
        if self.quit_needs_asking() {
            self.confirm_quit = Some(QuitKind::Lock);
        } else {
            self.lock_requested = true;
        }
    }

    pub(super) fn rename_dialog(&mut self, ctx: &egui::Context) {
        let Some((id, mut text)) = self.rename_tab.clone() else {
            return;
        };
        let was = self.tabs.iter().find(|t| t.id == id).map(|t| {
            t.custom_title
                .clone()
                .unwrap_or_else(|| t.label().to_string())
        });
        let changed = was.is_some_and(|w| w != text);
        let mut save = false;
        let mut cancel = false;
        let close = modal(self, ctx, "rename-tab", 380.0, changed, |ui| {
            widgets::dialog_header(ui, Icon::Edit, theme::icon_tile(), "Rename tab");
            let r = ui.add(
                egui::TextEdit::singleline(&mut text)
                    .hint_text("Tab name")
                    .char_limit(widgets::MAX_TITLE)
                    .desired_width(f32::INFINITY)
                    .margin(egui::vec2(12.0, 9.0)),
            );
            if !r.has_focus() && !r.lost_focus() {
                r.request_focus();
            }
            ui.label(
                RichText::new("Leave empty to use the host name.")
                    .size(12.0)
                    .color(theme::muted()),
            );
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                save = true;
            }
            widgets::dialog_buttons(ui, |ui| {
                save |= widgets::primary_button(ui, "Save").clicked();
                cancel = widgets::secondary_button(ui, "Cancel").clicked();
            });
        });
        if save {
            if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                let clean = portius_core::validate::sanitize_display(text.trim());
                let clean = widgets::cap(&clean, widgets::MAX_TITLE).to_owned();
                t.custom_title = (!clean.is_empty()).then_some(clean);
                t.focus_pane();
            }
            self.rename_tab = None;
        } else if cancel || close {
            self.rename_tab = None;
        } else {
            self.rename_tab = Some((id, text));
        }
    }

    pub(super) fn rename_tag_dialog(&mut self, ctx: &egui::Context) {
        let Some((old, mut text)) = self.rename_tag.clone() else {
            return;
        };
        let changed = text != old;
        let mut save = false;
        let mut cancel = false;
        let close = modal(self, ctx, "rename-tag", 360.0, changed, |ui| {
            widgets::dialog_header(ui, Icon::Edit, theme::icon_tile(), "Rename tag");
            let r = ui.add(
                egui::TextEdit::singleline(&mut text)
                    .hint_text("New name")
                    .desired_width(f32::INFINITY)
                    .margin(egui::vec2(12.0, 9.0)),
            );
            if !r.has_focus() && !r.lost_focus() {
                r.request_focus();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                save = true;
            }
            widgets::dialog_buttons(ui, |ui| {
                save |= widgets::primary_button(ui, "Rename").clicked();
                cancel = widgets::secondary_button(ui, "Cancel").clicked();
            });
        });
        if save {
            match portius_core::validate::tag(&text) {
                Ok(new) => {
                    let n = self.data.rename_tag(&old, &new);
                    self.tag_filters.retain(|t| !t.eq_ignore_ascii_case(&old));
                    self.needs_save = true;
                    self.toast(ctx, format!("Tag renamed on {n} hosts."), true);
                    self.rename_tag = None;
                }
                Err(e) => {
                    self.toast(ctx, e.to_string(), false);
                    self.rename_tag = Some((old, text));
                }
            }
        } else if cancel || close {
            self.rename_tag = None;
        } else {
            self.rename_tag = Some((old, text));
        }
    }

    /// Save or rename a workspace: one field for the name.
    pub(super) fn workspace_dialogs(&mut self, ctx: &egui::Context) {
        let (title, mut text, key, was) = if let Some((tab, t)) = &self.save_workspace {
            let was = self.tabs.iter().find(|x| x.id == *tab).map(|x| x.title());
            ("Save as workspace", t.clone(), "save-workspace", was)
        } else if let Some((id, t)) = &self.rename_workspace {
            let was = self
                .data
                .workspaces
                .iter()
                .find(|w| w.id == *id)
                .map(|w| w.label.clone());
            ("Rename workspace", t.clone(), "rename-workspace", was)
        } else {
            return;
        };
        let changed = was.is_some_and(|w| w != text);
        let mut save = false;
        let mut cancel = false;
        let close = modal(self, ctx, key, 400.0, changed, |ui| {
            widgets::dialog_header(ui, Icon::SplitH, theme::icon_tile(), title);
            if key == "save-workspace" {
                ui.label(
                    RichText::new("Remembers the hosts and the layout of this tab. Open it from the overview or the command palette.")
                        .color(theme::text()),
                );
            }
            let r = ui.add(
                egui::TextEdit::singleline(&mut text)
                    .hint_text("Workspace name")
                    .desired_width(f32::INFINITY)
                    .margin(egui::vec2(12.0, 9.0)),
            );
            if !r.has_focus() && !r.lost_focus() {
                r.request_focus();
            }
            if r.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter)) {
                save = true;
            }
            widgets::dialog_buttons(ui, |ui| {
                save |= widgets::primary_button(ui, "Save").clicked();
                cancel = widgets::secondary_button(ui, "Cancel").clicked();
            });
        });
        let label = portius_core::validate::label(&text);
        if save {
            let Ok(label) = label else {
                self.toast(ctx, "Please enter a name.", false);
                return;
            };
            if let Some((tab, _)) = self.save_workspace.take() {
                if let Some(w) = self.workspace_from_tab(tab, &label) {
                    self.data.workspaces.push(w);
                    self.needs_save = true;
                    self.toast(ctx, "Workspace saved.", true);
                }
            } else if let Some((id, _)) = self.rename_workspace.take()
                && let Some(w) = self.data.workspaces.iter_mut().find(|w| w.id == id)
            {
                w.label = label;
                self.needs_save = true;
            }
        } else if cancel || close {
            self.save_workspace = None;
            self.rename_workspace = None;
        } else if let Some((_, t)) = self.save_workspace.as_mut() {
            *t = text;
        } else if let Some((_, t)) = self.rename_workspace.as_mut() {
            *t = text;
        }
    }

    pub(super) fn export_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut d) = self.export.take() else {
            return;
        };
        let changed = d.typed();
        let mut go = false;
        let mut cancel = false;
        let close = modal(self, ctx, "export", 480.0, changed, |ui| {
            widgets::dialog_header(ui, Icon::Upload, theme::icon_tile(), "Export hosts");
            let before = d.csv;
            widgets::segmented(
                ui,
                "export-format",
                &mut d.csv,
                &[(false, "ssh_config"), (true, "CSV")],
            );
            if d.csv != before {
                d.path = d.default_path();
            }
            let text = if d.csv {
                "A table with group, name, tags, address, protocol, port and user. Can be imported again, also into Termius."
            } else {
                "Host entries for OpenSSH (ssh, scp, VS Code), with jump hosts and environment variables. Without passwords and keys."
            };
            ui.label(RichText::new(text).color(theme::text()));
            ui.add_space(6.0);
            widgets::field(ui, "File", &mut d.path, "Path");
            if d.csv {
                widgets::checkbox(
                    ui,
                    &mut d.with_passwords,
                    "Export passwords too (they will be readable in the file)",
                );
            }
            if let Some(e) = &d.error {
                widgets::banner(ui, e, theme::danger());
            }
            widgets::dialog_buttons(ui, |ui| {
                go = widgets::primary_button(ui, "Export").clicked();
                cancel = widgets::secondary_button(ui, "Cancel").clicked();
            });
        });
        if go {
            let home = super::user_home().unwrap_or_default();
            let path = expand_path(&d.path, &home);
            let text = if d.csv {
                portius_core::export::export_csv(&self.data, d.with_passwords)
            } else {
                portius_core::export::export_ssh_config(&self.data)
            };
            if path.exists() {
                d.error = Some("A file already exists there. Choose another name.".into());
            } else {
                let r = path
                    .parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::write(&path, text));
                match r {
                    Ok(()) => {
                        self.toast(ctx, format!("Exported: {}", short(&path, &home)), true);
                        return;
                    }
                    Err(e) => {
                        d.error = Some(format!("Writing failed: {}", portius_ssh::io_text(&e)))
                    }
                }
            }
        } else if cancel || close {
            return;
        }
        self.export = Some(d);
    }

    pub(super) fn quit_dialog(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let Some(kind) = self.confirm_quit else {
            return;
        };
        if !self.quit_needs_asking() {
            // Everything closed in the meantime: go on without asking
            self.confirm_quit = None;
            self.finish_quit(ctx, store, kind);
            return;
        }
        let unsaved = self.unsaved();
        let mut lines = Vec::new();
        if let Some(things) = self.open_things() {
            let one = things.starts_with("1 ") && !things.contains(" and ");
            let verb = if one { "is" } else { "are" };
            lines.push(format!("{things} {verb} still open and will be closed."));
        }
        if self.side_changed() {
            lines.push(
                "The open editor has changes. They are kept and come back after unlocking."
                    .to_string(),
            );
        }
        let unsent = self.unsent_edits();
        if unsent > 0 {
            let what = if unsent == 1 {
                "1 changed file is".to_string()
            } else {
                format!("{unsent} changed files are")
            };
            lines.push(format!(
                "{what} not uploaded yet. Portius offers them again the next time you open SFTP to that server."
            ));
        }
        if unsaved {
            let why = match &self.saving.failed {
                Some(e) => format!("Changes are not saved yet: {e}"),
                None => {
                    "The vault was changed outside Portius, your changes are not saved.".to_string()
                }
            };
            lines.push(format!("{why} They are lost if you go on."));
        }
        let (title, button) = match (kind, unsaved) {
            (QuitKind::Quit, false) => ("Quit Portius?", "Quit"),
            (QuitKind::Quit, true) => ("Quit without saving?", "Quit without saving"),
            (QuitKind::Lock, false) => ("Lock vault?", "Lock"),
            (QuitKind::Lock, true) => ("Lock without saving?", "Lock without saving"),
        };
        let mut go = false;
        let mut cancel = false;
        let mut upload = false;
        let close = modal(self, ctx, "confirm-quit", 420.0, false, |ui| {
            widgets::dialog_header(ui, Icon::Warning, theme::danger_bg(), title);
            for l in &lines {
                ui.label(RichText::new(l).color(theme::text()));
            }
            widgets::dialog_buttons(ui, |ui| {
                go = widgets::button(ui, Kind::Danger, button, None, true).clicked();
                if unsent > 0 {
                    upload = widgets::primary_button(ui, "Upload first").clicked();
                }
                cancel = widgets::secondary_button(ui, "Cancel").clicked();
            });
        });
        if upload {
            // Stays open: the uploads run, quitting asks again while they do
            self.confirm_quit = None;
            self.updates.on_exit = None;
            self.upload_all_edits(ctx);
            self.active = super::Active::Sftp;
        } else if go {
            self.confirm_quit = None;
            self.drop_unsaved = unsaved;
            self.finish_quit(ctx, store, kind);
        } else if cancel || close {
            self.confirm_quit = None;
            self.updates.on_exit = None;
        }
    }

    pub(super) fn snippet_fill_dialog(&mut self, ctx: &egui::Context) {
        let Some(mut fill) = self.snippet_fill.take() else {
            return;
        };
        let mut run = false;
        let mut cancel = false;
        let n = fill.values.len();
        let changed = fill.typed();
        let close = modal(self, ctx, "snippet-fill", 420.0, changed, |ui| {
            widgets::dialog_header(
                ui,
                Icon::Snippets,
                theme::icon_tile(),
                "Values for the snippet",
            );
            // Many values scroll, so the preview and the buttons stay in view
            let fields_h = (ctx.content_rect().height() - 360.0).max(96.0);
            egui::ScrollArea::vertical()
                .id_salt("snippet-values")
                .max_height(fields_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (i, (name, value)) in fill.values.iter_mut().enumerate() {
                        widgets::field_label(ui, name);
                        let r = ui.add(
                            egui::TextEdit::singleline(value)
                                .hint_text(name.as_str())
                                .desired_width(f32::INFINITY)
                                .margin(egui::vec2(12.0, 9.0)),
                        );
                        if i == 0 && ui.memory(|m| m.focused().is_none()) {
                            r.request_focus();
                        }
                        if r.gained_focus() {
                            r.scroll_to_me(None);
                        }
                        if r.lost_focus() && ui.input(|inp| inp.key_pressed(Key::Enter)) {
                            if i + 1 == n {
                                run = true;
                            } else {
                                ui.memory_mut(|m| m.move_focus(egui::FocusDirection::Next));
                            }
                        }
                    }
                });
            let preview = portius_core::model::fill_snippet(&fill.script, &fill.values);
            ui.add_space(6.0);
            egui::Frame::new()
                .fill(theme::field())
                .corner_radius(8)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    for l in preview.lines().take(5) {
                        ui.add(
                            egui::Label::new(RichText::new(l).monospace().size(12.0)).truncate(),
                        );
                    }
                });
            widgets::dialog_buttons(ui, |ui| {
                let label = if fill.run { "Run" } else { "Paste" };
                run |= widgets::primary_button(ui, label).clicked();
                cancel = widgets::secondary_button(ui, "Cancel").clicked();
            });
        });
        // Restored after a crash or lock: its tab is gone, the current one takes it
        if run && !self.tabs.iter().any(|t| t.id == fill.tab) {
            match self.active_or_last_tab() {
                Some(t) => fill.tab = t,
                None => {
                    self.toast(ctx, "Open a terminal first, then run the snippet.", false);
                    run = false;
                }
            }
        }
        if run {
            let script = portius_core::model::fill_snippet(&fill.script, &fill.values);
            if fill.all_tabs {
                let ids: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
                for id in ids {
                    self.send_snippet_now(id, &script, fill.run);
                }
            } else {
                self.active = super::Active::Tab(fill.tab);
                self.send_snippet_now(fill.tab, &script, fill.run);
            }
        } else if !(cancel || close) {
            self.snippet_fill = Some(fill);
        }
    }

    pub(super) fn backup_dialog(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let Some(mut b) = self.backup.take() else {
            return;
        };
        let home = super::user_home().unwrap_or_default();
        let mut go = false;
        let mut cancel = false;
        let title = if b.restore {
            "Restore from backup"
        } else {
            "Create backup"
        };
        b.start.get_or_insert_with(|| b.path.clone());
        let own_password = self.no_password;
        let changed = !b.password.is_empty() || !b.confirm.is_empty() || b.typed();
        let close = modal(self, ctx, "backup", 480.0, changed, |ui| {
            widgets::dialog_header(ui, Icon::Backup, theme::icon_tile(), title);
            let text = if !b.restore && own_password {
                "An encrypted copy of the vault with a password of its own, so it also \
                 opens on another PC. Keep it in a second place, for example on a USB stick."
            } else if b.restore {
                "Replaces hosts, keys, snippets and settings with the state of the backup. \
                 You can undo this right afterwards."
            } else {
                "A copy of the vault, encrypted with your master password. Keep it \
                 in a second place, for example on a USB stick."
            };
            ui.label(RichText::new(text).color(theme::text()));
            ui.add_space(6.0);
            widgets::field(ui, "File", &mut b.path, BACKUP_HINT);
            if b.restore {
                let mut show = false;
                widgets::password_field(
                    ui,
                    "Password of the backup",
                    &mut b.password,
                    "",
                    &mut show,
                );
            }
            if !b.restore && own_password {
                let mut show = false;
                let hint = "at least 10 characters";
                widgets::password_field(ui, "Password", &mut b.password, hint, &mut show);
                widgets::password_field(
                    ui,
                    "Repeat password",
                    &mut b.confirm,
                    "enter it again",
                    &mut show,
                );
            }
            if let Some(e) = &b.error {
                widgets::banner(ui, e, theme::danger());
            }
            widgets::dialog_buttons(ui, |ui| {
                let label = if b.restore {
                    "Restore now"
                } else {
                    "Back up now"
                };
                go = widgets::primary_button(ui, label).clicked();
                cancel = widgets::secondary_button(ui, "Cancel").clicked();
            });
        });
        if go {
            let path = expand_path(&b.path, &home);
            if b.restore {
                match VaultStore::read_backup(&path, b.password.as_bytes()) {
                    Ok(data) => match keep_before_restore(store) {
                        Ok(()) => {
                            self.restore_backup(ctx, data);
                            // A failed save stays in the banner; undo works either way
                            self.save(ctx, store);
                            return;
                        }
                        Err(e) => {
                            b.error = Some(format!(
                                "The current vault could not be copied aside first: {}",
                                portius_ssh::io_text(&e)
                            ))
                        }
                    },
                    Err(e) => b.error = Some(backup_error(&e)),
                }
            } else {
                b.error = own_password
                    .then(|| super::check_master_password(true, &b.password, &b.confirm))
                    .flatten();
                // Save first so the copy has the current state
                if b.error.is_none() && self.save(ctx, store) {
                    let done = if own_password {
                        store.export_backup_with(&path, &self.key, b.password.as_bytes())
                    } else {
                        store.export_backup(&path)
                    };
                    match done {
                        Ok(()) => {
                            self.toast(
                                ctx,
                                format!("Backup created: {}", short(&path, &home)),
                                true,
                            );
                            return;
                        }
                        Err(e) => b.error = Some(backup_error(&e)),
                    }
                }
            }
        } else if cancel || close {
            return;
        }
        self.backup = Some(b);
    }

    fn active_or_last_tab(&self) -> Option<u64> {
        match self.active {
            super::Active::Tab(t) => Some(t),
            _ => self.tabs.last().map(|t| t.id),
        }
    }

    fn finish_quit(&mut self, ctx: &egui::Context, store: &VaultStore, kind: QuitKind) {
        match kind {
            QuitKind::Quit => {
                // Close first and save what that wrote; if it fails, ask again
                self.close_all();
                if self.save_if_behind(store) || self.drop_unsaved {
                    self.quit_ok = true;
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                } else {
                    self.confirm_quit = Some(QuitKind::Quit);
                }
            }
            QuitKind::Lock => self.lock_requested = true,
        }
    }

    /// Takes over a backup. Session logs stay as they are here: their files
    /// live in this data folder only.
    fn restore_backup(&mut self, ctx: &egui::Context, mut data: portius_core::model::VaultData) {
        let before = self.data.clone();
        let here = self.data.logs.clone();
        let logs = self.log_store();
        // Entries of the backup only if their file is still here
        data.logs.retain(|e| {
            !here.iter().any(|h| h.id == e.id)
                && logs
                    .as_ref()
                    .is_some_and(|l| l.load(&self.key, &e.id).is_ok())
        });
        data.logs.splice(0..0, here);
        data.settings = data.settings.clone().clamped();
        self.data = data;
        self.toast_undo(ctx, "Backup restored.", before);
    }
}

/// Before a restore, the current vault is copied to
/// `vault.stv.pre-restore-<unix time>` next to it.
fn keep_before_restore(store: &VaultStore) -> std::io::Result<()> {
    if !store.exists() {
        return Ok(());
    }
    let mut name = store.path().as_os_str().to_owned();
    name.push(format!(".pre-restore-{}", super::now_unix()));
    std::fs::copy(store.path(), std::path::PathBuf::from(name)).map(|_| ())
}

fn backup_error(e: &portius_core::store::StoreError) -> String {
    use portius_core::store::StoreError;
    match e {
        StoreError::AlreadyExists => "A file already exists there. Choose another name.".into(),
        StoreError::Io(err) if err.kind() == std::io::ErrorKind::NotFound => {
            "The file does not exist.".into()
        }
        StoreError::Crypto(_) => "Wrong password, or the file is not a Portius backup.".into(),
        other => format!("That did not work: {other}"),
    }
}

/// Path for display, as "~\..." under the home folder.
fn short(p: &std::path::Path, home: &std::path::Path) -> String {
    match p.strip_prefix(home) {
        Ok(rest) => format!("{}{}", crate::platform::TILDE, rest.display()),
        Err(_) => p.display().to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn backup_name_carries_the_date() {
        // 2026-12-21 12:00 UTC
        let home = Path::new("home");
        let p = default_backup_path(home, 1_797_854_400);
        let name = "Portius Backup 2026-12-21.stv";
        assert_eq!(p, home.join("Documents").join(name));
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(19_782), (2024, 2, 29));
    }

    #[test]
    fn paths_accept_home_and_quotes() {
        let home = Path::new("C:\\Home");
        assert_eq!(expand_path("~\\a\\b.stv", home), home.join("a\\b.stv"));
        assert_eq!(expand_path("\"D:\\x.stv\"", home), Path::new("D:\\x.stv"));
        assert_eq!(expand_path("  ~  ", home), home);
    }
}
