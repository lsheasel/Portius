//! Keychain: SSH keys and identities.

use super::drafts::Side;
use super::editor::{panel_body, panel_footer, panel_head, pick};
use super::*;
use portius_core::model::{Identity, SshKey};
use portius_ssh::keys::{self, KeyError, KeyKind, NewKey};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub(super) enum KeyMode {
    Generate,
    Import,
    Edit,
}

/// Key types in drafts, by position in [`KeyKind::ALL`].
mod key_kind {
    use super::KeyKind;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(k: &KeyKind, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_u8(KeyKind::ALL.iter().position(|x| x == k).unwrap_or(0) as u8)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<KeyKind, D::Error> {
        let i = u8::deserialize(d)? as usize;
        Ok(KeyKind::ALL.get(i).copied().unwrap_or(KeyKind::Ed25519))
    }
}

#[derive(Serialize, Deserialize)]
pub(super) struct KeyPanel {
    pub id: Option<Id>,
    /// Id of a new key, fixed once, so saving twice never makes two
    pub new_id: Id,
    pub mode: KeyMode,
    pub label: String,
    #[serde(with = "key_kind")]
    pub kind: KeyKind,
    pub passphrase: SecretInput,
    #[serde(skip)]
    pub show_passphrase: bool,
    /// Import: text of the private key
    pub private_text: SecretInput,
    #[serde(skip)]
    pub show_private: bool,
    /// Import: path of a key file
    pub path: String,
    /// Edit: public key and fingerprint
    pub public: String,
    pub fingerprint: String,
    /// Edit: host the key should be copied to
    pub export_host: Option<Id>,
    /// OpenSSH certificate (empty = none)
    pub certificate: String,
    #[serde(skip)]
    pub error: Option<String>,
    /// Generation is running (RSA takes a while)
    #[serde(skip)]
    pub busy: Option<mpsc::Receiver<Result<NewKey, KeyError>>>,
}

impl KeyPanel {
    fn new(mode: KeyMode) -> Self {
        Self {
            id: None,
            new_id: Id::new(),
            mode,
            label: String::new(),
            kind: KeyKind::Ed25519,
            passphrase: SecretInput::default(),
            show_passphrase: false,
            private_text: SecretInput::default(),
            show_private: false,
            path: String::new(),
            public: String::new(),
            fingerprint: String::new(),
            export_host: None,
            certificate: String::new(),
            error: None,
            busy: None,
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct IdentityPanel {
    pub id: Option<Id>,
    /// Id of a new identity, fixed once, so saving twice never makes two
    pub new_id: Id,
    pub label: String,
    pub username: String,
    pub password: SecretInput,
    #[serde(skip)]
    pub show_password: bool,
    pub key: Option<Id>,
    #[serde(skip)]
    pub error: Option<String>,
}

const MAX_KEY_FILE: u64 = keys::MAX_KEY_TEXT as u64;

/// Private keys in `~/.ssh` (files with a matching prefix, without `.pub`).
pub(super) fn ssh_dir_keys() -> Vec<std::path::PathBuf> {
    let Some(home) = super::user_home() else {
        return Vec::new();
    };
    let Ok(rd) = std::fs::read_dir(home.join(".ssh")) else {
        return Vec::new();
    };
    let mut out: Vec<_> = rd
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
        .map(|e| e.path())
        .filter(|p| {
            let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            name.starts_with("id_") && !name.ends_with(".pub")
        })
        .take(50)
        .collect();
    out.sort();
    out
}

/// Reads a key file (at most 64 KiB, text only).
pub(super) fn read_key_file(path: &str) -> Result<String, String> {
    let path = std::path::Path::new(path.trim().trim_matches('"'));
    let meta = std::fs::metadata(path)
        .map_err(|e| format!("Could not read the file: {}", portius_ssh::io_text(&e)))?;
    if !meta.is_file() {
        return Err("That is not a file.".into());
    }
    if meta.len() > MAX_KEY_FILE {
        return Err("The file is too large for a key.".into());
    }
    std::fs::read_to_string(path).map_err(|_| "The file does not contain text.".to_string())
}

/// Command that adds a public key to `~/.ssh/authorized_keys` (like
/// `ssh-copy-id`). Only checked characters go in, so nothing can run as a
/// shell command.
pub(super) fn authorized_keys_command(public_openssh: &str) -> Option<String> {
    let mut parts = public_openssh.split_whitespace();
    let alg = parts.next()?;
    let b64 = parts.next()?;
    let alg_ok = alg
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '@' | '.'));
    let b64_ok = b64
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='));
    if !alg_ok || !b64_ok || alg.is_empty() || b64.len() < 16 {
        return None;
    }
    let comment: String = parts
        .collect::<Vec<_>>()
        .join("-")
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-'))
        .take(64)
        .collect();
    let line = if comment.is_empty() {
        format!("{alg} {b64}")
    } else {
        format!("{alg} {b64} {comment}")
    };
    Some(format!(
        "mkdir -p ~/.ssh && chmod 700 ~/.ssh && grep -qxF '{line}' ~/.ssh/authorized_keys 2>/dev/null || echo '{line}' >> ~/.ssh/authorized_keys && chmod 600 ~/.ssh/authorized_keys && echo 'Key added.'"
    ))
}

/// Fingerprints of keys, worked out once: hashing every key in every frame
/// is slow with many of them.
#[derive(Default)]
pub(super) struct Fingerprints(HashMap<String, Option<String>>);

#[cfg(test)]
thread_local! {
    /// How many fingerprints were worked out (tests)
    pub(super) static FINGERPRINTS_MADE: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

impl Fingerprints {
    /// The fingerprint of `key`; `make` works it out the first time.
    pub fn get(&mut self, key: &str, make: impl FnOnce() -> Option<String>) -> Option<String> {
        if self.0.len() > 4096 {
            self.0.clear();
        }
        self.0
            .entry(key.to_owned())
            .or_insert_with(|| {
                #[cfg(test)]
                FINGERPRINTS_MADE.with(|n| n.set(n.get() + 1));
                make()
            })
            .clone()
    }
}

impl Workspace {
    pub(super) fn keychain_toolbar(&mut self, ui: &mut egui::Ui) {
        let (main, arrow) = widgets::toolbar_button(ui, Icon::Key, "Key", true);
        if main.clicked() {
            self.open_key_panel(KeyMode::Generate, None);
        }
        if let Some(arrow) = arrow {
            egui::Popup::menu(&arrow).show(|ui| {
                if widgets::menu_item(ui, Some(Icon::Key), "Generate key", false).clicked() {
                    self.open_key_panel(KeyMode::Generate, None);
                }
                if widgets::menu_item(ui, Some(Icon::Import), "Import key", false).clicked() {
                    self.open_key_panel(KeyMode::Import, None);
                }
                if widgets::menu_item(ui, Some(Icon::Identity), "New identity", false).clicked() {
                    self.open_identity_panel(None);
                }
            });
        }
    }

    fn key_panel(&self, mode: KeyMode, id: Option<&Id>) -> Side {
        let mut kp = KeyPanel::new(mode);
        if let Some(k) = id.and_then(|i| self.data.key(i)) {
            kp.id = Some(k.id.clone());
            kp.label = k.label.clone();
            kp.public = k.public_openssh.clone();
            kp.certificate = k.certificate.clone().unwrap_or_default();
            kp.fingerprint = keys::public_fingerprint(&k.public_openssh).unwrap_or_default();
            kp.mode = KeyMode::Edit;
        }
        Side::Panel(Panel::Key(kp))
    }

    pub(super) fn open_key_panel(&mut self, mode: KeyMode, id: Option<&Id>) {
        let side = self.key_panel(mode, id);
        self.switch_side(Some(side), None);
    }

    pub(super) fn open_identity_panel(&mut self, id: Option<&Id>) {
        let ip = match id.and_then(|i| self.data.identity(i)) {
            Some(i) => IdentityPanel {
                id: Some(i.id.clone()),
                label: i.label.clone(),
                username: i.username.clone(),
                password: SecretInput(
                    i.password
                        .as_ref()
                        .map(|p| p.expose().to_string())
                        .unwrap_or_default(),
                ),
                key: i.key.clone(),
                ..Default::default()
            },
            None => IdentityPanel::default(),
        };
        self.switch_side(Some(Side::Panel(Panel::Identity(ip))), None);
    }

    pub(super) fn keychain_view(&mut self, ctx: &egui::Context, ui: &mut egui::Ui) {
        if self.data.keys.is_empty() && self.data.identities.is_empty() {
            match (widgets::Empty {
                ghost: Some("Keychain"),
                icon: Icon::Key,
                title: "No keys yet",
                title_soft: None,
                text: "Generate an SSH key or import an existing one. It is stored encrypted in the vault.",
                actions: &["Generate key", "Import key"],
            })
            .show(ui)
            {
                Some(0) => self.open_key_panel(KeyMode::Generate, None),
                Some(1) => self.open_key_panel(KeyMode::Import, None),
                _ => {}
            }
            return;
        }
        let keys: Vec<SshKey> = self.data.keys.clone();
        let idents: Vec<Identity> = self.data.identities.clone();
        let selected_key = match &self.panel {
            Some(Panel::Key(k)) => k.id.clone(),
            Some(Panel::Identity(i)) => i.id.clone(),
            _ => None,
        };
        let mut copy: Option<String> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                let avail = (ui.available_width() - 1.0).floor();
                let card_w = widgets::grid_columns(avail, widgets::CARD_MIN_W, widgets::CARD_GAP)
                    .1
                    .floor();
                widgets::section_title(ui, "Keys", Some(keys.len()));
                if keys.is_empty() {
                    ui.label(RichText::new("No keys yet.").color(theme::muted()));
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(widgets::CARD_GAP, widgets::CARD_GAP);
                    for k in &keys {
                        let alg = k.public_openssh.split_whitespace().next().unwrap_or("Key");
                        let fp = self.fingerprints.get(&k.public_openssh, || {
                            keys::public_fingerprint(&k.public_openssh)
                        });
                        let sub = match fp {
                            Some(fp) => format!("{alg}, {}", &fp[..fp.len().min(22)]),
                            None => alg.to_string(),
                        };
                        let resp = Card {
                            icon: Icon::Key,
                            icon_bg: theme::icon_tile(),
                            title: &k.label,
                            subtitle: &sub,
                            selected: selected_key.as_ref() == Some(&k.id),
                            width: card_w,
                            appear: 1.0,
                            status: None,
                            action: None,
                        }
                        .show(ui);
                        if resp.clicked() {
                            self.open_key_panel(KeyMode::Edit, Some(&k.id));
                        }
                        resp.context_menu(|ui| {
                            if widgets::menu_item(ui, Some(Icon::Copy), "Copy public key", false)
                                .clicked()
                            {
                                copy = Some(k.public_openssh.clone());
                                ui.close();
                            }
                            if widgets::menu_item(ui, Some(Icon::Edit), "Edit", false).clicked() {
                                self.open_key_panel(KeyMode::Edit, Some(&k.id));
                                ui.close();
                            }
                            ui.separator();
                            if widgets::menu_item(ui, Some(Icon::Trash), "Delete", true).clicked() {
                                self.confirm_delete = Some(DeleteTarget::Key(k.id.clone()));
                                ui.close();
                            }
                        });
                    }
                });
                ui.add_space(18.0);
                widgets::section_title(ui, "Identities", Some(idents.len()));
                if idents.is_empty() {
                    ui.label(
                        RichText::new("An identity bundles user, password and key for many hosts.")
                            .color(theme::muted()),
                    );
                }
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = vec2(widgets::CARD_GAP, widgets::CARD_GAP);
                    for i in &idents {
                        let how = match (i.key.is_some(), i.password.is_some()) {
                            (true, true) => "key and password",
                            (true, false) => "key",
                            (false, true) => "password",
                            (false, false) => "user only",
                        };
                        let sub = format!("{}, {how}", i.username);
                        let resp = Card {
                            icon: Icon::Identity,
                            icon_bg: theme::icon_tile(),
                            title: &i.label,
                            subtitle: &sub,
                            selected: selected_key.as_ref() == Some(&i.id),
                            width: card_w,
                            appear: 1.0,
                            status: None,
                            action: None,
                        }
                        .show(ui);
                        if resp.clicked() {
                            self.open_identity_panel(Some(&i.id));
                        }
                        resp.context_menu(|ui| {
                            if widgets::menu_item(ui, Some(Icon::Edit), "Edit", false).clicked() {
                                self.open_identity_panel(Some(&i.id));
                                ui.close();
                            }
                            ui.separator();
                            if widgets::menu_item(ui, Some(Icon::Trash), "Delete", true).clicked() {
                                self.confirm_delete = Some(DeleteTarget::Identity(i.id.clone()));
                                ui.close();
                            }
                        });
                    }
                });
            });
        if let Some(text) = copy {
            ctx.copy_text(text);
            self.toast(ctx, "Public key copied.", true);
        }
    }

    pub(super) fn key_panel_ui(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        store: &VaultStore,
        esc: bool,
    ) {
        let host_choices: Vec<(Id, String)> = self
            .data
            .hosts
            .iter()
            .map(|h| (h.id.clone(), format!("{} ({})", h.label, h.address)))
            .collect();
        let Some(Panel::Key(kp)) = &mut self.panel else {
            return;
        };

        let mut generated: Option<Result<NewKey, KeyError>> = None;
        if let Some(rx) = &kp.busy {
            match rx.try_recv() {
                Ok(r) => generated = Some(r),
                Err(mpsc::TryRecvError::Empty) => {
                    ctx.request_repaint_after(std::time::Duration::from_millis(100))
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    generated = Some(Err(KeyError::Generate("cancelled".into())))
                }
            }
        }
        let title = match kp.mode {
            KeyMode::Generate => "Generate key",
            KeyMode::Import => "Import key",
            KeyMode::Edit => "Key",
        };
        let mut close = esc | panel_head(ui, title);
        let mut copy = false;
        let mut export = false;
        let mut load_file: Option<String> = None;
        let busy = kp.busy.is_some();
        panel_body(ui, |ui| {
            editor_heading(ui, "GENERAL");
            widgets::field(ui, "Name", &mut kp.label, "e.g. Laptop 2026");
            match kp.mode {
                KeyMode::Generate => {
                    widgets::field_label(ui, "Type");
                    let opts: Vec<(KeyKind, String)> = KeyKind::ALL
                        .iter()
                        .map(|k| (*k, k.label().to_string()))
                        .collect();
                    let mut kind = Some(kp.kind);
                    pick(ui, "key-kind", &mut kind, KeyKind::Ed25519.label(), &opts);
                    kp.kind = kind.unwrap_or(KeyKind::Ed25519);
                    widgets::password_field(
                        ui,
                        "Passphrase (optional)",
                        &mut kp.passphrase.0,
                        "adds extra protection to the key file",
                        &mut kp.show_passphrase,
                    );
                    if kp.kind == KeyKind::Rsa4096 {
                        ui.label(
                            RichText::new("RSA 4096 takes a few seconds.")
                                .size(12.5)
                                .color(theme::muted()),
                        );
                    }
                }
                KeyMode::Import => {
                    widgets::field_label(ui, "Private key");
                    let masked = !kp.show_private && !kp.private_text.0.is_empty();
                    ui.add(
                        egui::TextEdit::multiline(&mut kp.private_text.0)
                            .hint_text("-----BEGIN OPENSSH PRIVATE KEY----- ...")
                            .password(masked)
                            .font(egui::TextStyle::Monospace)
                            .desired_rows(6)
                            .desired_width(f32::INFINITY),
                    );
                    widgets::checkbox(ui, &mut kp.show_private, "Show key");
                    ui.add_space(6.0);
                    widgets::field(ui, "Or from a file", &mut kp.path, "Path to the key file");
                    ui.horizontal(|ui| {
                        if widgets::secondary_button(ui, "Load file").clicked() {
                            load_file = Some(kp.path.clone());
                        }
                    });
                    let found = ssh_dir_keys();
                    if !found.is_empty() {
                        widgets::field_label(ui, "Found in ~/.ssh");
                        for f in found {
                            let name = f
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or_default()
                                .to_string();
                            if widgets::menu_item(ui, Some(Icon::File), &name, false).clicked() {
                                load_file = Some(f.display().to_string());
                                if kp.label.is_empty() {
                                    kp.label = name;
                                }
                            }
                        }
                    }
                    widgets::password_field(
                        ui,
                        "Passphrase",
                        &mut kp.passphrase.0,
                        "if the key is protected",
                        &mut kp.show_passphrase,
                    );
                }
                KeyMode::Edit => {
                    widgets::field_label(ui, "Public key");
                    egui::Frame::new()
                        .fill(theme::field())
                        .stroke(egui::Stroke::new(1.0, theme::border()))
                        .corner_radius(theme::RADIUS)
                        .inner_margin(10)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.add(
                                egui::Label::new(RichText::new(&kp.public).monospace().size(12.0))
                                    .wrap(),
                            );
                        });
                    ui.label(
                        RichText::new(&kp.fingerprint)
                            .monospace()
                            .size(12.0)
                            .color(theme::muted()),
                    );
                    if widgets::secondary_button(ui, "Copy public key").clicked() {
                        copy = true;
                    }
                    ui.add_space(12.0);
                    widgets::field_label_help(
                        ui,
                        "Certificate",
                        "OpenSSH certificate for this key (contents of the *-cert.pub file), issued by your team's certificate authority. Portius then logs in with key and certificate.",
                    );
                    ui.add(
                        egui::TextEdit::multiline(&mut kp.certificate)
                            .hint_text("ssh-ed25519-cert-v01@openssh.com AAAA...")
                            .font(egui::TextStyle::Monospace)
                            .desired_rows(3)
                            .desired_width(f32::INFINITY),
                    );
                    ui.add_space(12.0);
                    editor_heading(ui, "COPY TO A HOST");
                    ui.label(
                        RichText::new("Opens a terminal to the host and adds the key to ~/.ssh/authorized_keys.")
                            .size(12.5)
                            .color(theme::muted()),
                    );
                    pick(
                        ui,
                        "key-export-host",
                        &mut kp.export_host,
                        "Choose host",
                        &host_choices,
                    );
                    if kp.export_host.is_some()
                        && widgets::secondary_button(ui, "Copy to host").clicked()
                    {
                        export = true;
                    }
                }
            }
            if let Some(e) = &kp.error {
                ui.add_space(8.0);
                widgets::banner(ui, e, theme::danger());
            }
        });
        let main = match (kp.mode, busy) {
            (_, true) => "Please wait",
            (KeyMode::Generate, false) => "Generate",
            (KeyMode::Import, false) => "Import",
            (KeyMode::Edit, false) => "Save",
        };
        let pressed = panel_footer(ui, None, main).is_some() && !busy;

        if let Some(path) = load_file {
            match read_key_file(&path) {
                Ok(text) => {
                    kp.private_text = SecretInput(text);
                    kp.error = None;
                }
                Err(e) => kp.error = Some(e),
            }
        }
        if copy {
            ctx.copy_text(kp.public.clone());
            self.toast(ctx, "Public key copied.", true);
            return;
        }
        if export {
            let public = kp.public.clone();
            let host = kp.export_host.clone();
            if let (Some(cmd), Some(host)) = (authorized_keys_command(&public), host) {
                self.export_key_to_host(ctx, &host, cmd);
            } else {
                self.toast(ctx, "The public key has an unexpected format.", false);
            }
            return;
        }

        let Some(Panel::Key(kp)) = &mut self.panel else {
            return;
        };
        if pressed {
            close = false;
            let label = if kp.label.trim().is_empty() {
                match kp.mode {
                    KeyMode::Generate => kp
                        .kind
                        .label()
                        .split(' ')
                        .next()
                        .unwrap_or("Key")
                        .to_string(),
                    _ => "Key".to_string(),
                }
            } else {
                kp.label.clone()
            };
            match validate::label(&label) {
                Err(e) => kp.error = Some(e.to_string()),
                Ok(label) => match kp.mode {
                    KeyMode::Generate => {
                        let (tx, rx) = mpsc::channel();
                        let kind = kp.kind;
                        let pass = kp.passphrase.0.clone();
                        let comment = label.clone();
                        let ctx2 = ctx.clone();
                        std::thread::spawn(move || {
                            let pass = Secret::new(pass);
                            let r = keys::generate(kind, &comment, Some(pass.expose()));
                            let _ = tx.send(r);
                            ctx2.request_repaint();
                        });
                        kp.label = label;
                        kp.busy = Some(rx);
                    }
                    KeyMode::Import => {
                        let pass = Some(kp.passphrase.0.as_str()).filter(|p| !p.is_empty());
                        match keys::inspect(&kp.private_text.0, pass) {
                            Ok(info) => {
                                let key = SshKey {
                                    id: kp.new_id.clone(),
                                    label,
                                    private_openssh: Secret::new(kp.private_text.0.clone()),
                                    public_openssh: info.public_openssh,
                                    passphrase: pass.map(Secret::new),
                                    certificate: None,
                                };
                                match self.data.keys.iter_mut().find(|k| k.id == key.id) {
                                    Some(k) => *k = key,
                                    None => self.data.keys.push(key),
                                }
                                if self.save(ctx, store) {
                                    self.panel = None;
                                    self.toast(ctx, "Key imported.", true);
                                }
                                return;
                            }
                            Err(e) => kp.error = Some(e.to_string()),
                        }
                    }
                    KeyMode::Edit => {
                        let id = kp.id.clone();
                        let cert = match check_certificate(&kp.certificate) {
                            Ok(c) => c,
                            Err(e) => {
                                kp.error = Some(e);
                                return;
                            }
                        };
                        let Some(k) =
                            id.and_then(|id| self.data.keys.iter_mut().find(|k| k.id == id))
                        else {
                            kp.error = Some("This key was deleted in the meantime.".into());
                            return;
                        };
                        k.label = label;
                        k.certificate = cert;
                        if self.save(ctx, store) {
                            self.panel = None;
                            self.toast(ctx, "Saved.", true);
                        }
                        return;
                    }
                },
            }
        }
        if let Some(result) = generated {
            let Some(Panel::Key(kp)) = &mut self.panel else {
                return;
            };
            kp.busy = None;
            match result {
                Ok(new) => {
                    let pass = Some(kp.passphrase.0.clone()).filter(|p| !p.is_empty());
                    let key = SshKey {
                        id: kp.new_id.clone(),
                        label: kp.label.clone(),
                        private_openssh: new.private_openssh,
                        public_openssh: new.public_openssh,
                        passphrase: pass.map(Secret::new),
                        certificate: None,
                    };
                    let id = key.id.clone();
                    self.data.keys.retain(|k| k.id != id);
                    self.data.keys.push(key);
                    // The key is in the vault now; a failed save is retried from the banner
                    if self.save(ctx, store) {
                        self.toast(ctx, "Key generated.", true);
                    }
                    let side = self.key_panel(KeyMode::Edit, Some(&id));
                    self.apply_side(Some(side), None);
                }
                Err(e) => kp.error = Some(e.to_string()),
            }
            return;
        }
        if close && !busy {
            self.switch_side(None, None);
        }
    }

    /// Opens a terminal to the host (in the next step of `show`) and adds
    /// the key there.
    fn export_key_to_host(&mut self, _ctx: &egui::Context, host: &Id, command: String) {
        self.pending.push(Pending::RunOnHost {
            host: host.clone(),
            command,
        });
    }

    pub(super) fn identity_panel_ui(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        store: &VaultStore,
        esc: bool,
    ) {
        let keys: Vec<(Id, String)> = self
            .data
            .keys
            .iter()
            .map(|k| (k.id.clone(), k.label.clone()))
            .collect();
        let Some(Panel::Identity(ip)) = &mut self.panel else {
            return;
        };
        let title = if ip.id.is_some() {
            "Edit identity"
        } else {
            "New identity"
        };
        let mut close = esc | panel_head(ui, title);
        panel_body(ui, |ui| {
            editor_heading(ui, "GENERAL");
            widgets::field(ui, "Name", &mut ip.label, "e.g. Deploy");
            widgets::field(ui, "Username", &mut ip.username, "e.g. deploy");
            widgets::password_field(
                ui,
                "Password",
                &mut ip.password.0,
                "stored encrypted",
                &mut ip.show_password,
            );
            widgets::field_label(ui, "Key");
            pick(ui, "identity-key", &mut ip.key, "No key", &keys);
            if let Some(e) = &ip.error {
                ui.add_space(8.0);
                widgets::banner(ui, e, theme::danger());
            }
        });
        if panel_footer(ui, None, "Save").is_some() {
            close = false;
            let gone = ip
                .id
                .as_ref()
                .is_some_and(|id| self.data.identity(id).is_none());
            match build_identity(ip, &self.data) {
                Ok(_) if gone => {
                    ip.error = Some("This identity was deleted in the meantime.".into())
                }
                Ok(ident) => {
                    match self.data.identities.iter_mut().find(|i| i.id == ident.id) {
                        Some(e) => *e = ident,
                        None => self.data.identities.push(ident),
                    }
                    if self.save(ctx, store) {
                        self.panel = None;
                        self.toast(ctx, "Identity saved.", true);
                    }
                }
                Err(e) => ip.error = Some(e),
            }
        }
        if close {
            self.switch_side(None, None);
        }
    }
}

pub(super) fn build_identity(ip: &IdentityPanel, data: &VaultData) -> Result<Identity, String> {
    let username = validate::username(&ip.username).map_err(|e| e.to_string())?;
    let label = if ip.label.trim().is_empty() {
        username.clone()
    } else {
        validate::label(&ip.label).map_err(|e| e.to_string())?
    };
    Ok(Identity {
        id: ip.id.clone().unwrap_or_else(|| ip.new_id.clone()),
        label,
        username,
        password: (!ip.password.0.is_empty()).then(|| Secret::new(ip.password.0.clone())),
        key: ip.key.clone().filter(|k| data.key(k).is_some()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authorized_keys_command_only_contains_safe_characters() {
        let k = keys::generate(KeyKind::Ed25519, "me@laptop", None).unwrap();
        let cmd = authorized_keys_command(&k.public_openssh).unwrap();
        assert!(cmd.contains(&k.public_openssh));
        assert!(cmd.contains("~/.ssh/authorized_keys"));
        // A comment with shell characters is defused, not executed
        let evil = format!(
            "{} '; rm -rf ~; echo '",
            k.public_openssh.rsplit_once(' ').unwrap().0
        );
        let cmd = authorized_keys_command(&evil).unwrap();
        assert!(!cmd.contains("rm -rf"));
        assert_eq!(cmd.matches('\'').count(), 6, "only our own quotes");
        assert_eq!(authorized_keys_command("ssh-ed25519 AAAA;id"), None);
        assert_eq!(authorized_keys_command("only-one-part"), None);
        assert_eq!(
            authorized_keys_command("ssh-ed25519 'AAAAAAAAAAAAAAAAAAA'"),
            None
        );
    }

    #[test]
    fn identity_needs_a_valid_user_and_drops_unknown_keys() {
        let d = VaultData::default();
        let mut ip = IdentityPanel {
            username: "a b".into(),
            ..Default::default()
        };
        assert!(build_identity(&ip, &d).is_err());
        ip.username = "deploy".into();
        ip.key = Some(Id::new());
        let i = build_identity(&ip, &d).unwrap();
        assert_eq!(i.label, "deploy");
        assert_eq!(i.key, None);
        assert_eq!(i.password, None);
    }

    #[test]
    fn key_files_are_limited_and_checked() {
        let dir = std::env::temp_dir().join(format!("portius-key-test-{}", Id::new().as_str()));
        std::fs::create_dir_all(&dir).unwrap();
        let big = dir.join("big");
        std::fs::write(&big, vec![b'A'; (MAX_KEY_FILE + 1) as usize]).unwrap();
        assert!(
            read_key_file(big.to_str().unwrap())
                .unwrap_err()
                .contains("too large")
        );
        let ok = dir.join("ok");
        std::fs::write(&ok, "text").unwrap();
        assert_eq!(
            read_key_file(&format!("\"{}\"", ok.display())).unwrap(),
            "text"
        );
        assert!(read_key_file(dir.to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Roughly checks a pasted OpenSSH certificate (type and Base64 part).
/// Empty means: no certificate.
pub(super) fn check_certificate(text: &str) -> Result<Option<String>, String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    let mut parts = t.split_whitespace();
    let kind = parts.next().unwrap_or("");
    let blob = parts.next().unwrap_or("");
    let ok_kind = kind.ends_with("-cert-v01@openssh.com");
    let ok_blob = blob.len() > 40
        && blob
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '='));
    if !ok_kind || !ok_blob {
        return Err("That is not an OpenSSH certificate (expected e.g. \"ssh-ed25519-cert-v01@openssh.com AAAA...\").".into());
    }
    if t.lines().count() > 1 {
        return Err("Please paste only one certificate (one line).".into());
    }
    Ok(Some(t.to_string()))
}

#[cfg(test)]
mod cert_tests {
    use super::check_certificate;

    #[test]
    fn certificates_are_checked_roughly() {
        assert_eq!(check_certificate("  ").unwrap(), None);
        let good = format!(
            "ssh-ed25519-cert-v01@openssh.com {} user@pc",
            "A".repeat(60)
        );
        assert_eq!(
            check_certificate(&good).unwrap().as_deref(),
            Some(good.as_str())
        );
        assert!(
            check_certificate("ssh-ed25519 AAAAC3Nz").is_err(),
            "plain key"
        );
        assert!(check_certificate(&format!("{good}\n{good}")).is_err());
        assert!(check_certificate("ssh-rsa-cert-v01@openssh.com !!!").is_err());
    }
}
