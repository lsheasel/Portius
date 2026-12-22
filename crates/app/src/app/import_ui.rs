//! Import from `~/.ssh/config` and `~/.ssh/known_hosts`, with a preview.
//!
//! Only what the user picks is read. Keys from `IdentityFile` are only
//! taken over if they live in `~/.ssh`. Nothing is executed.

use super::keychain::read_key_file;
use super::*;
use portius_core::import::{
    ConfigImport, HostsImport, KnownHostsImport, apply_hosts, apply_known_hosts, apply_ssh_config,
    parse_csv, parse_known_hosts, parse_mobaxterm, parse_putty_reg, parse_securecrt,
    parse_ssh_config,
};
use portius_core::model::SshKey;
use portius_ssh::keys;
use std::path::{Path, PathBuf};

/// Largest file that is read (same as in the parser).
const MAX_FILE: u64 = 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub(super) enum ImportKind {
    SshConfig,
    KnownHosts,
    Csv,
    Putty,
    MobaXterm,
    SecureCrt,
}

impl ImportKind {
    const ALL: [(ImportKind, &'static str); 6] = [
        (ImportKind::SshConfig, "SSH config"),
        (ImportKind::KnownHosts, "Known hosts"),
        (ImportKind::Csv, "CSV"),
        (ImportKind::Putty, "PuTTY"),
        (ImportKind::MobaXterm, "MobaXterm"),
        (ImportKind::SecureCrt, "SecureCRT"),
    ];

    /// Explains where the file comes from.
    fn hint(self) -> &'static str {
        match self {
            ImportKind::SshConfig => "Hosts from the OpenSSH configuration.",
            ImportKind::KnownHosts => "Known server keys from OpenSSH.",
            ImportKind::Csv => {
                "Columns Groups, Label, Tags, Hostname/IP, Protocol, Port, Username, Password (like Termius)."
            }
            ImportKind::Putty => {
                if cfg!(windows) {
                    "Saved PuTTY sessions: straight from the registry or from a .reg file."
                } else {
                    "Saved PuTTY sessions from a .reg file (exported on Windows)."
                }
            }
            ImportKind::MobaXterm => "MobaXterm.ini or an exported .mobaconf file.",
            ImportKind::SecureCrt => "Sessions exported as XML (File › Export Settings).",
        }
    }

    fn max_bytes(self) -> u64 {
        match self {
            ImportKind::SecureCrt => 32 * 1024 * 1024,
            ImportKind::Putty => 16 * 1024 * 1024,
            ImportKind::MobaXterm => 8 * 1024 * 1024,
            _ => MAX_FILE,
        }
    }
}

pub(super) enum Preview {
    Config(ConfigImport),
    Known(KnownHostsImport),
    Hosts(HostsImport),
}

/// In a draft only the kind, the path and the options: the preview is read again.
#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct ImportDialog {
    pub kind: ImportKind,
    pub path: String,
    #[serde(skip)]
    pub preview: Option<Preview>,
    pub with_keys: bool,
    #[serde(skip)]
    pub error: Option<String>,
    /// After the import: summary, warnings, whether it is saved
    #[serde(skip)]
    pub done: Option<(String, Vec<String>, bool)>,
    /// The path as it was opened (to see whether something was typed)
    pub start: String,
}

fn ssh_dir() -> Option<PathBuf> {
    super::user_home().map(|h| h.join(".ssh"))
}

impl Default for ImportDialog {
    fn default() -> Self {
        Self::new(ImportKind::SshConfig)
    }
}

impl ImportDialog {
    fn new(kind: ImportKind) -> Self {
        let path = match kind {
            ImportKind::SshConfig => ssh_dir().map(|d| d.join("config")),
            ImportKind::KnownHosts => ssh_dir().map(|d| d.join("known_hosts")),
            _ => None,
        };
        let path = path.map(|p| p.display().to_string()).unwrap_or_default();
        Self {
            kind,
            start: path.clone(),
            path,
            preview: None,
            with_keys: true,
            error: None,
            done: None,
        }
    }

    /// Something was chosen or typed (until the import is done).
    pub fn typed(&self) -> bool {
        self.done.is_none() && (self.path != self.start || self.preview.is_some())
    }

    pub fn known_hosts() -> Self {
        Self::new(ImportKind::KnownHosts)
    }
}

/// Reads a file as bytes (for formats in UTF-16 or Windows-1252).
fn read_bytes(path: &str, max: u64) -> Result<Vec<u8>, String> {
    let p = Path::new(path.trim().trim_matches('"'));
    let meta = std::fs::metadata(p)
        .map_err(|e| format!("Could not read the file: {}", portius_ssh::io_text(&e)))?;
    if !meta.is_file() {
        return Err("That is not a file.".into());
    }
    if meta.len() > max {
        return Err(format!(
            "The file is larger than {} MiB.",
            max / 1024 / 1024
        ));
    }
    std::fs::read(p).map_err(|e| format!("Could not read the file: {}", portius_ssh::io_text(&e)))
}

/// Writes PuTTY sessions to a temp file with reg.exe and reads them.
/// Only the PuTTY branch is read; nothing is changed.
fn putty_from_registry() -> Result<Vec<u8>, String> {
    #[cfg(test)]
    {
        Err("The registry is not read in tests.".into())
    }
    #[cfg(not(test))]
    {
        let dir = std::env::temp_dir().join(format!("portius-putty-{}", Id::new().as_str()));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join("putty.reg");
        let out = std::process::Command::new("reg.exe")
            .args(["export", r"HKCU\Software\SimonTatham\PuTTY\Sessions"])
            .arg(&file)
            .arg("/y")
            .output()
            .map_err(|e| format!("Could not start reg.exe: {e}"))?;
        let result = if out.status.success() {
            std::fs::read(&file).map_err(|e| e.to_string())
        } else {
            Err("No saved PuTTY sessions found.".into())
        };
        let _ = std::fs::remove_dir_all(&dir);
        result
    }
}

fn read_text(path: &str) -> Result<String, String> {
    let p = Path::new(path.trim().trim_matches('"'));
    let meta = std::fs::metadata(p)
        .map_err(|e| format!("Could not read the file: {}", portius_ssh::io_text(&e)))?;
    if !meta.is_file() {
        return Err("That is not a file.".into());
    }
    if meta.len() > MAX_FILE {
        return Err("The file is larger than 1 MiB.".into());
    }
    std::fs::read_to_string(p).map_err(|_| "The file is not text (UTF-8).".to_string())
}

/// Resolves a path from `IdentityFile`. Only files in `ssh_dir` are allowed.
pub(super) fn resolve_identity_file(raw: &str, home: &Path, ssh_dir: &Path) -> Option<PathBuf> {
    let raw = raw.trim().trim_matches('"');
    let p = if let Some(rest) = raw.strip_prefix("~/").or_else(|| raw.strip_prefix("~\\")) {
        home.join(rest)
    } else {
        PathBuf::from(raw)
    };
    let canon = p.canonicalize().ok()?;
    let dir = ssh_dir.canonicalize().ok()?;
    canon.starts_with(&dir).then_some(canon)
}

impl Workspace {
    pub(super) fn import_dialog(&mut self, ctx: &egui::Context, store: &VaultStore) {
        let motion = if self.import.is_some() {
            self.dialog_t(ctx, "import-dialog")
        } else {
            1.0
        };
        let changed = self.import.as_ref().is_some_and(ImportDialog::typed);
        let restored = self.restored_dialogs.contains(&"import-dialog");
        let Some(d) = &mut self.import else { return };
        let mut read = false;
        let mut run = false;
        let mut close = false;
        let mut from_registry = false;
        let modal = egui::Modal::new(egui::Id::unique("import-dialog"))
            .frame(widgets::dialog_frame())
            .show(ctx, |ui| {
                ui.multiply_opacity(motion);
                widgets::dialog_body(ui, 560.0, |ui| {
                    widgets::dialog_header(ui, Icon::Import, theme::icon_tile(), "Import");
                    if restored {
                        super::drafts::restored_note(ui);
                    }
                    if let Some((summary, warnings, saved)) = &d.done {
                        let color = if *saved {
                            theme::success()
                        } else {
                            theme::warning()
                        };
                        widgets::banner(ui, summary, color);
                        warnings_list(ui, warnings);
                        widgets::dialog_buttons(ui, |ui| {
                            close = widgets::primary_button(ui, "Done").clicked();
                        });
                        return;
                    }
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = vec2(6.0, 6.0);
                        for (k, label) in ImportKind::ALL {
                            let on = d.kind == k;
                            if widgets::chip(ui, label, on).clicked() && !on {
                                *d = ImportDialog::new(k);
                            }
                        }
                    });
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(d.kind.hint())
                            .size(12.5)
                            .color(theme::muted()),
                    );
                    ui.add_space(6.0);
                    let r = widgets::field(ui, "File", &mut d.path, "Path to the file");
                    if r.changed() {
                        d.preview = None;
                    }
                    if cfg!(windows)
                        && d.kind == ImportKind::Putty
                        && widgets::secondary_button(ui, "Read from registry").clicked()
                    {
                        from_registry = true;
                    }
                    if d.kind == ImportKind::SshConfig {
                        widgets::checkbox(
                            ui,
                            &mut d.with_keys,
                            "Take over keys from IdentityFile (only from ~/.ssh)",
                        );
                    }
                    ui.label(
                        RichText::new(
                            "ProxyCommand and other commands are never taken over or run.",
                        )
                        .size(12.5)
                        .color(theme::muted()),
                    );
                    if let Some(e) = &d.error {
                        ui.add_space(6.0);
                        widgets::banner(ui, e, theme::danger());
                    }
                    match &d.preview {
                        Some(Preview::Config(c)) => {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!("{} hosts found", c.hosts.len()))
                                    .font(bold_font(14.0)),
                            );
                            let names: Vec<String> =
                                c.hosts.iter().take(12).map(|h| h.alias.clone()).collect();
                            let mut line = names.join(", ");
                            if c.hosts.len() > 12 {
                                line.push_str(&format!(" and {} more", c.hosts.len() - 12));
                            }
                            ui.label(RichText::new(line).color(theme::muted()));
                            warnings_list(ui, &c.warnings);
                        }
                        Some(Preview::Hosts(c)) => {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!("{} hosts found", c.hosts.len()))
                                    .font(bold_font(14.0)),
                            );
                            let names: Vec<String> = c
                                .hosts
                                .iter()
                                .take(12)
                                .map(|h| {
                                    if h.folder.is_empty() {
                                        h.label.clone()
                                    } else {
                                        format!("{} / {}", h.folder.join(" / "), h.label)
                                    }
                                })
                                .collect();
                            let mut line = names.join(", ");
                            if c.hosts.len() > 12 {
                                line.push_str(&format!(" and {} more", c.hosts.len() - 12));
                            }
                            ui.label(
                                RichText::new(validate::sanitize_display(&line))
                                    .color(theme::muted()),
                            );
                            warnings_list(ui, &c.warnings);
                        }
                        Some(Preview::Known(k)) => {
                            ui.add_space(8.0);
                            ui.label(
                                RichText::new(format!("{} entries found", k.entries.len()))
                                    .font(bold_font(14.0)),
                            );
                            if k.skipped_hashed > 0 {
                                ui.label(
                                    RichText::new(format!(
                                        "{} hashed entries cannot be taken over (name unknown).",
                                        k.skipped_hashed
                                    ))
                                    .color(theme::muted()),
                                );
                            }
                            warnings_list(ui, &k.warnings);
                        }
                        None => {}
                    }
                    widgets::dialog_buttons(ui, |ui| {
                        if d.preview.is_some() {
                            run = widgets::primary_button(ui, "Import").clicked();
                        } else {
                            read = widgets::primary_button(ui, "Read file").clicked();
                        }
                        close = widgets::secondary_button(ui, "Cancel").clicked();
                    });
                })
            });
        anim::move_layer(
            ctx,
            modal.response.layer_id,
            modal.response.rect.center(),
            motion,
            anim::rise::SETTLE,
            0.98,
        );
        if self.dialog_closes("import-dialog", modal.should_close(), changed) {
            close = true;
        }
        let Some(d) = &mut self.import else { return };
        if from_registry {
            match putty_from_registry() {
                Ok(bytes) => {
                    d.error = None;
                    d.preview = Some(Preview::Hosts(parse_putty_reg(&bytes)));
                }
                Err(e) => d.error = Some(e),
            }
        }
        if read {
            let parsed = match d.kind {
                ImportKind::SshConfig => {
                    read_text(&d.path).map(|t| Preview::Config(parse_ssh_config(&t)))
                }
                ImportKind::KnownHosts => {
                    read_text(&d.path).map(|t| Preview::Known(parse_known_hosts(&t)))
                }
                k => read_bytes(&d.path, k.max_bytes()).map(|b| {
                    Preview::Hosts(match k {
                        ImportKind::Csv => parse_csv(&b),
                        ImportKind::Putty => parse_putty_reg(&b),
                        ImportKind::MobaXterm => parse_mobaxterm(&b),
                        _ => parse_securecrt(&b),
                    })
                }),
            };
            match parsed {
                Ok(p) => {
                    d.error = None;
                    d.preview = Some(p);
                }
                Err(e) => d.error = Some(e),
            }
        }
        if run {
            let with_keys = d.with_keys;
            let preview = d.preview.take();
            let result = match preview {
                Some(Preview::Config(c)) => Some(self.apply_config_import(&c, with_keys)),
                Some(Preview::Hosts(c)) => {
                    let r = apply_hosts(&mut self.data, &c, self.current_group.as_ref());
                    let mut w = c.warnings.clone();
                    w.extend(r.warnings);
                    let mut summary = format!(
                        "{} hosts added, {} already there.",
                        r.added, r.skipped_existing
                    );
                    if r.groups_added > 0 {
                        summary.push_str(&format!(" {} groups added.", r.groups_added));
                    }
                    Some((summary, w))
                }
                Some(Preview::Known(k)) => {
                    let r = apply_known_hosts(&mut self.data, &k, now_unix());
                    let mut w = k.warnings.clone();
                    w.extend(r.warnings);
                    Some((
                        format!(
                            "{} known servers added, {} already there.",
                            r.added, r.skipped_existing
                        ),
                        w,
                    ))
                }
                None => None,
            };
            if let Some((mut summary, warnings)) = result {
                let saved = self.save(ctx, store);
                if saved {
                    self.toast(ctx, summary.clone(), true);
                } else {
                    summary = format!(
                        "Imported, but not saved yet: {summary} Portius keeps trying to save."
                    );
                }
                if let Some(d) = &mut self.import {
                    d.done = Some((summary, warnings, saved));
                }
            }
        }
        if close {
            self.import = None;
        }
    }

    fn apply_config_import(&mut self, c: &ConfigImport, with_keys: bool) -> (String, Vec<String>) {
        let before: Vec<Id> = self.data.hosts.iter().map(|h| h.id.clone()).collect();
        let report = apply_ssh_config(&mut self.data, c, self.current_group.as_ref());
        let mut warnings = c.warnings.clone();
        warnings.extend(report.warnings.clone());
        let mut keys_added = 0;
        if with_keys && let (Some(home), Some(dir)) = (super::user_home(), ssh_dir()) {
            let new_hosts: Vec<(Id, String)> = self
                .data
                .hosts
                .iter()
                .filter(|h| !before.contains(&h.id))
                .map(|h| (h.id.clone(), h.label.clone()))
                .collect();
            for ch in &c.hosts {
                let Some((hid, _)) = new_hosts.iter().find(|(_, l)| l == &ch.alias) else {
                    continue;
                };
                let Some(file) = ch.identity_files.first() else {
                    continue;
                };
                let Some(path) = resolve_identity_file(file, &home, &dir) else {
                    warnings.push(format!(
                        "{}: IdentityFile is not in ~/.ssh, not taken over.",
                        ch.alias
                    ));
                    continue;
                };
                let text = match read_key_file(&path.display().to_string()) {
                    Ok(t) => t,
                    Err(e) => {
                        warnings.push(format!("{}: {e}", ch.alias));
                        continue;
                    }
                };
                match keys::inspect(&text, None) {
                    Ok(info) => {
                        let kid = match self
                            .data
                            .keys
                            .iter()
                            .find(|k| k.public_openssh == info.public_openssh)
                        {
                            Some(k) => k.id.clone(),
                            None => {
                                let label = path
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .unwrap_or("Key")
                                    .to_string();
                                let key = SshKey {
                                    id: Id::new(),
                                    label,
                                    private_openssh: Secret::new(text),
                                    public_openssh: info.public_openssh,
                                    passphrase: None,
                                    certificate: None,
                                };
                                let id = key.id.clone();
                                self.data.keys.push(key);
                                keys_added += 1;
                                id
                            }
                        };
                        if let Some(h) = self.data.hosts.iter_mut().find(|h| &h.id == hid) {
                            h.settings.key = Some(kid);
                        }
                    }
                    Err(keys::KeyError::NeedsPassphrase) => warnings.push(format!(
                        "{}: The key has a passphrase. Please import it in the Keychain.",
                        ch.alias
                    )),
                    Err(e) => warnings.push(format!("{}: {e}", ch.alias)),
                }
            }
        }
        let mut summary = format!(
            "{} hosts added, {} already there.",
            report.added, report.skipped_existing
        );
        if keys_added > 0 {
            summary.push_str(&format!(" {keys_added} keys taken over."));
        }
        (summary, warnings)
    }
}

fn warnings_list(ui: &mut egui::Ui, warnings: &[String]) {
    if warnings.is_empty() {
        return;
    }
    ui.add_space(6.0);
    ui.label(RichText::new(format!("{} notes", warnings.len())).color(theme::warning()));
    egui::ScrollArea::vertical()
        .id_salt("import-warnings")
        .max_height(160.0)
        .show(ui, |ui| {
            for w in warnings {
                ui.label(
                    RichText::new(validate::sanitize_display(w))
                        .size(12.5)
                        .color(theme::muted()),
                );
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_files_outside_ssh_dir_are_refused() {
        let base = std::env::temp_dir().join(format!("portius-import-test-{}", Id::new().as_str()));
        let ssh = base.join(".ssh");
        std::fs::create_dir_all(&ssh).unwrap();
        std::fs::write(ssh.join("id_test"), "x").unwrap();
        std::fs::write(base.join("secret"), "x").unwrap();
        assert!(resolve_identity_file("~/.ssh/id_test", &base, &ssh).is_some());
        assert!(
            resolve_identity_file(&ssh.join("id_test").display().to_string(), &base, &ssh)
                .is_some()
        );
        assert!(
            resolve_identity_file("~/.ssh/../secret", &base, &ssh).is_none(),
            "path escape"
        );
        assert!(
            resolve_identity_file(&base.join("secret").display().to_string(), &base, &ssh)
                .is_none()
        );
        assert!(resolve_identity_file("~/.ssh/missing", &base, &ssh).is_none());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn big_files_are_not_read() {
        let base = std::env::temp_dir().join(format!("portius-import-big-{}", Id::new().as_str()));
        std::fs::create_dir_all(&base).unwrap();
        let f = base.join("config");
        std::fs::write(&f, vec![b'#'; (MAX_FILE + 1) as usize]).unwrap();
        assert!(
            read_text(&f.display().to_string())
                .unwrap_err()
                .contains("1 MiB")
        );
        let _ = std::fs::remove_dir_all(&base);
    }
}
