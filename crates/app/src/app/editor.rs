//! Editors in the right sidebar: host, group and the shared frame for all
//! other editors (key, identity, snippet, forward).

use super::drafts::Side;
use super::*;
use crate::themes;
use portius_core::model::{
    ConnectionSettings, EnvVar, FlowControl, Parity, Protocol, Proxy, ProxyKind, SerialSettings,
};
use serde::{Deserialize, Serialize};

/// Connection settings that hosts and groups share.
/// Empty always means: inherit from the group above.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct ConnInputs {
    pub port: String,
    pub username: String,
    pub password: SecretInput,
    #[serde(skip)]
    pub show_password: bool,
    pub key: Option<Id>,
    pub identity: Option<Id>,
    pub jump_host: Option<Id>,
    pub agent_forwarding: bool,
    pub startup_snippet: Option<Id>,
    pub theme: Option<String>,
    /// Proxy: None = none (or from the group)
    pub proxy_kind: Option<ProxyKind>,
    pub proxy_host: String,
    pub proxy_port: String,
    pub proxy_user: String,
    pub proxy_password: SecretInput,
    /// Environment variables, one per line: NAME=value
    pub env: String,
}

/// Reads "NAME=value" per line. Empty lines and comments (#) do not count.
pub(super) fn parse_env(text: &str) -> Result<Vec<EnvVar>, String> {
    let mut out: Vec<EnvVar> = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((name, value)) = line.split_once('=') else {
            return Err(format!("Line {}: expected NAME=value.", n + 1));
        };
        let name = name.trim();
        let ok = !name.is_empty()
            && name.len() <= 64
            && !name.starts_with(|c: char| c.is_ascii_digit())
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return Err(format!(
                "Line {}: \"{name}\" is not a valid name (letters, digits, _).",
                n + 1
            ));
        }
        if value.contains('\0') || value.len() > 4096 {
            return Err(format!("Line {}: value is too long or invalid.", n + 1));
        }
        out.retain(|e| e.name != name);
        out.push(EnvVar {
            name: name.to_string(),
            value: value.to_string(),
        });
    }
    Ok(out)
}

impl ConnInputs {
    fn from_settings(s: &ConnectionSettings) -> Self {
        Self {
            port: s.port.map(|p| p.to_string()).unwrap_or_default(),
            username: s.username.clone().unwrap_or_default(),
            password: SecretInput(
                s.password
                    .as_ref()
                    .map(|p| p.expose().to_string())
                    .unwrap_or_default(),
            ),
            show_password: false,
            key: s.key.clone(),
            identity: s.identity.clone(),
            jump_host: s.jump_host.clone(),
            agent_forwarding: s.agent_forwarding.unwrap_or(false),
            startup_snippet: s.startup_snippet.clone(),
            theme: s.theme.clone(),
            proxy_kind: s.proxy.as_ref().map(|p| p.kind),
            proxy_host: s.proxy.as_ref().map(|p| p.host.clone()).unwrap_or_default(),
            proxy_port: s
                .proxy
                .as_ref()
                .map(|p| p.port.to_string())
                .unwrap_or_default(),
            proxy_user: s
                .proxy
                .as_ref()
                .and_then(|p| p.username.clone())
                .unwrap_or_default(),
            proxy_password: SecretInput(
                s.proxy
                    .as_ref()
                    .and_then(|p| p.password.as_ref())
                    .map(|p| p.expose().to_string())
                    .unwrap_or_default(),
            ),
            env: s
                .env
                .iter()
                .map(|e| format!("{}={}", e.name, e.value))
                .collect::<Vec<_>>()
                .join("\n"),
        }
    }

    /// Checks the inputs and writes them to `s`. Other fields stay as they are.
    fn apply_to(&self, s: &mut ConnectionSettings, data: &VaultData) -> Result<(), String> {
        s.port = match self.port.trim() {
            "" => None,
            p => Some(
                validate::port(
                    p.parse::<u32>()
                        .map_err(|_| "The port must be a number.".to_string())?,
                )
                .map_err(|e| e.to_string())?,
            ),
        };
        s.username = match self.username.trim() {
            "" => None,
            u => Some(validate::username(u).map_err(|e| e.to_string())?),
        };
        s.password = if self.password.0.is_empty() {
            None
        } else {
            Some(Secret::new(self.password.0.clone()))
        };
        s.key = self.key.clone().filter(|k| data.key(k).is_some());
        s.identity = self.identity.clone().filter(|i| data.identity(i).is_some());
        s.jump_host = self.jump_host.clone().filter(|h| data.host(h).is_some());
        s.agent_forwarding = self.agent_forwarding.then_some(true);
        s.startup_snippet = self
            .startup_snippet
            .clone()
            .filter(|i| data.snippet(i).is_some());
        s.theme = self.theme.clone().filter(|t| !t.is_empty());
        s.proxy = match self.proxy_kind {
            None => None,
            Some(kind) => {
                let host =
                    validate::hostname(&self.proxy_host).map_err(|e| format!("Proxy: {e}"))?;
                let port = self
                    .proxy_port
                    .trim()
                    .parse::<u32>()
                    .map_err(|_| "Proxy: The port must be a number.".to_string())
                    .and_then(|p| validate::port(p).map_err(|e| format!("Proxy: {e}")))?;
                Some(Proxy {
                    kind,
                    host,
                    port,
                    username: Some(self.proxy_user.trim().to_string()).filter(|u| !u.is_empty()),
                    password: (!self.proxy_password.0.is_empty())
                        .then(|| Secret::new(self.proxy_password.0.clone())),
                })
            }
        };
        s.env = parse_env(&self.env)?;
        Ok(())
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(super) struct HostEditor {
    /// The host being edited (None: a new one)
    pub id: Option<Id>,
    /// Id of a new host, fixed once, so saving twice never makes two
    pub new_id: Id,
    pub label: String,
    pub address: String,
    pub group: Option<Id>,
    pub tags: String,
    pub os: OsHint,
    pub notes: String,
    pub protocol: Protocol,
    pub serial: SerialInputs,
    pub conn: ConnInputs,
    /// Neutral hint, e.g. after a quick connect
    #[serde(skip)]
    pub info: Option<String>,
    #[serde(skip)]
    pub error: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct GroupPanel {
    pub id: Id,
    pub name: String,
    pub parent: Option<Id>,
    pub conn: ConnInputs,
    #[serde(skip)]
    pub error: Option<String>,
}

const OS_CHOICES: [(OsHint, &str); 12] = [
    (OsHint::Unknown, "Unknown"),
    (OsHint::Linux, "Linux"),
    (OsHint::Ubuntu, "Ubuntu"),
    (OsHint::Debian, "Debian"),
    (OsHint::Centos, "CentOS"),
    (OsHint::Redhat, "Red Hat, Rocky, Alma"),
    (OsHint::Fedora, "Fedora"),
    (OsHint::Arch, "Arch"),
    (OsHint::Alpine, "Alpine"),
    (OsHint::Windows, "Windows"),
    (OsHint::Freebsd, "FreeBSD"),
    (OsHint::Macos, "macOS"),
];

/// Picker in the style of the editors. `None` stands for `none_text`.
pub(super) fn pick<T: Clone + PartialEq>(
    ui: &mut egui::Ui,
    salt: &str,
    current: &mut Option<T>,
    none_text: &str,
    options: &[(T, String)],
) {
    let shown = current
        .as_ref()
        .and_then(|c| options.iter().find(|(v, _)| v == c))
        .map(|(_, n)| n.clone())
        .unwrap_or_else(|| none_text.to_string());
    // Long names end in "…" instead of widening the picker
    ui.scope(|ui| {
        ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
        egui::ComboBox::from_id_salt(salt)
            .selected_text(shown)
            .width(ui.available_width())
            .height(260.0)
            .icon(|ui, rect, _visuals, open| {
                let color = if open { theme::text() } else { theme::muted() };
                icons::paint(
                    ui.painter(),
                    icons::square(rect.center(), 14.0),
                    Icon::ChevronDown,
                    color,
                    theme::field(),
                );
            })
            .show_ui(ui, |ui| {
                ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Truncate);
                ui.selectable_value(current, None, none_text);
                for (v, name) in options {
                    ui.selectable_value(current, Some(v.clone()), name)
                        .on_hover_text(name);
                }
            });
    });
}

/// Header of an editor with a title and a close button. `true` = close.
pub(super) fn panel_head(ui: &mut egui::Ui, title: &str) -> bool {
    let mut close = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(title).font(bold_font(18.0)));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if widgets::icon_button(ui, Icon::Close, 14.0, "Close (Esc)").clicked() {
                close = true;
            }
        });
    });
    ui.add_space(14.0);
    close
}

/// Body of an editor with a scroll bar, room for the buttons at the bottom.
pub(super) fn panel_body<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let footer_h = widgets::BUTTON_H + 24.0;
    egui::ScrollArea::vertical()
        .auto_shrink([false, true])
        .max_height(ui.available_height() - footer_h)
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 6.0;
            add(ui)
        })
        .inner
}

/// Button row at the bottom. Returns the clicked button (0 = left, 1 = right).
pub(super) fn panel_footer(ui: &mut egui::Ui, left: Option<&str>, main: &str) -> Option<usize> {
    let mut clicked = None;
    ui.with_layout(egui::Layout::bottom_up(egui::Align::Min), |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if let Some(l) = left
                && widgets::secondary_button(ui, l).clicked()
            {
                clicked = Some(0);
            }
            let rest = ui.available_width();
            if widgets::button(ui, Kind::Primary, main, Some(rest), true).clicked() {
                clicked = Some(1);
            }
        });
    });
    clicked
}

/// May Esc close the editor (no dialog on top, no text field active)?
fn esc_closes(ws: &Workspace, ctx: &egui::Context, ui: &egui::Ui) -> bool {
    let overlay_open = ws.palette.is_some()
        || ws.prompt.is_some()
        || ws.group_editor.is_some()
        || ws.confirm_delete.is_some()
        || ws.import.is_some()
        || ws.leave.is_some()
        || ws.confirm_quit.is_some();
    // An open menu or picker takes the Esc for itself
    !overlay_open
        && !egui::Popup::is_any_open(ctx)
        && !ctx.egui_wants_keyboard_input()
        && ui.input(|i| i.key_pressed(Key::Escape))
}

/// Picker options from the vault for the connection fields.
pub(super) struct Choices {
    groups: Vec<(Id, String)>,
    keys: Vec<(Id, String)>,
    identities: Vec<(Id, String)>,
    hosts: Vec<(Id, String)>,
    snippets: Vec<(Id, String)>,
    themes: Vec<(String, String)>,
}

impl Choices {
    pub fn from(data: &VaultData, except_host: Option<&Id>, except_group: Option<&Id>) -> Self {
        let named = |id: &Id, name: &str| (id.clone(), name.to_string());
        // The whole path, sorted: groups with the same name can be told apart
        let mut groups: Vec<(Id, String)> = data
            .groups
            .iter()
            .filter(|g| except_group.is_none_or(|e| !group_is_within(data, &g.id, e)))
            .map(|g| (g.id.clone(), data.group_path(&g.id)))
            .collect();
        groups.sort_by_cached_key(|(_, path)| path.to_lowercase());
        Self {
            groups,
            keys: data.keys.iter().map(|k| named(&k.id, &k.label)).collect(),
            identities: data
                .identities
                .iter()
                .map(|i| (i.id.clone(), format!("{} ({})", i.label, i.username)))
                .collect(),
            hosts: data
                .hosts
                .iter()
                .filter(|h| Some(&h.id) != except_host)
                .map(|h| (h.id.clone(), format!("{} ({})", h.label, h.address)))
                .collect(),
            snippets: data
                .snippets
                .iter()
                .map(|s| named(&s.id, &s.label))
                .collect(),
            themes: themes::THEMES
                .iter()
                .map(|(n, _)| (n.to_string(), n.to_string()))
                .collect(),
        }
    }
}

/// Is `group` inside `ancestor` (or is it the same)?
fn group_is_within(data: &VaultData, group: &Id, ancestor: &Id) -> bool {
    data.group_chain(Some(group))
        .iter()
        .any(|g| &g.id == ancestor)
}

/// Card around related fields, with a title.
fn section<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let inner = card_frame()
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(title).font(bold_font(14.0)));
            ui.add_space(2.0);
            add(ui)
        })
        .inner;
    ui.add_space(10.0);
    inner
}

/// Like [`section`], but folded until opened. Starts open when something in it is set.
fn fold(
    ui: &mut egui::Ui,
    title: &str,
    key: impl std::hash::Hash + std::fmt::Debug,
    has_values: bool,
    add: impl FnOnce(&mut egui::Ui),
) {
    let id = ui.scope_id().with(("fold", title, key));
    let mut open = ui.data(|d| d.get_temp::<bool>(id)).unwrap_or(has_values);
    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 22.0), Sense::click());
        let p = ui.painter();
        p.text(
            rect.left_center(),
            Align2::LEFT_CENTER,
            title,
            bold_font(14.0),
            theme::text(),
        );
        let chevron = if open {
            Icon::ChevronUp
        } else {
            Icon::ChevronDown
        };
        let at = icons::square(pos2(rect.max.x - 8.0, rect.center().y), 14.0);
        icons::paint(p, at, chevron, theme::muted(), theme::card());
        if ui.is_rect_visible(rect) {
            widgets::describe_toggle(&resp, title, open);
        }
        widgets::focus_ring(ui, &resp, 6);
        if resp
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
        {
            open = !open;
            ui.data_mut(|d| d.insert_temp(id, open));
        }
        if open {
            ui.add_space(6.0);
            add(ui);
        }
    });
    ui.add_space(10.0);
}

fn card_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(theme::card())
        .corner_radius(theme::CARD_RADIUS)
        .inner_margin(egui::Margin::same(14))
}

/// Address and port side by side.
fn address_row(ui: &mut egui::Ui, address: &mut String, port: &mut String, port_hint: &str) {
    ui.horizontal(|ui| {
        let w = ui.available_width();
        ui.vertical(|ui| {
            ui.set_width(w * 0.7);
            widgets::field(ui, "Address", address, "IP or hostname");
        });
        ui.vertical(|ui| {
            ui.set_width(ui.available_width());
            widgets::field(ui, "Port", port, port_hint);
        });
    });
}

impl ConnInputs {
    fn has_advanced(&self) -> bool {
        self.jump_host.is_some()
            || self.proxy_kind.is_some()
            || !self.env.trim().is_empty()
            || self.startup_snippet.is_some()
            || self.theme.is_some()
            || self.agent_forwarding
    }
}

/// Login of a host or group. Groups show the port here, hosts next to the address.
fn conn_login(
    ui: &mut egui::Ui,
    c: &mut ConnInputs,
    ch: &Choices,
    inherit_hint: &str,
    protocol: Protocol,
) {
    if protocol == Protocol::Telnet {
        widgets::banner(
            ui,
            "Telnet is not encrypted: passwords travel over the network in plain text. Only for old devices on your own network.",
            theme::warning(),
        );
        ui.add_space(10.0);
        return;
    }
    let with_port = inherit_hint == "from the parent group";
    section(ui, "Login", |ui| {
        if with_port {
            widgets::field(ui, "Port", &mut c.port, &format!("22, or {inherit_hint}"));
        }
        widgets::field(
            ui,
            "Username",
            &mut c.username,
            &format!("inherit {inherit_hint}"),
        );
        widgets::password_field(
            ui,
            "Password",
            &mut c.password.0,
            "stored encrypted",
            &mut c.show_password,
        );
        widgets::field_label_help(
            ui,
            "Key",
            "An SSH key from the Keychain. Safer than a password; the public part must be in ~/.ssh/authorized_keys on the server.",
        );
        pick(ui, "conn-key", &mut c.key, "No key", &ch.keys);
        widgets::field_label_help(
            ui,
            "Identity",
            "User, password and key as one package. If you change the identity, it applies to all hosts that use it.",
        );
        pick(
            ui,
            "conn-identity",
            &mut c.identity,
            "No identity",
            &ch.identities,
        );
    });
}

/// Jump host, proxy and everything else that most hosts do not need.
fn conn_advanced(
    ui: &mut egui::Ui,
    c: &mut ConnInputs,
    ch: &Choices,
    protocol: Protocol,
    key: impl std::hash::Hash + std::fmt::Debug,
) {
    if protocol == Protocol::Telnet {
        let has = c.proxy_kind.is_some();
        fold(ui, "Advanced", key, has, |ui| proxy_fields(ui, c));
        return;
    }
    let has = c.has_advanced();
    fold(ui, "Advanced", key, has, |ui| {
        widgets::field_label_help(
            ui,
            "Jump host",
            "A server the connection goes through (bastion, host chaining). Needed when this host can only be reached from an internal network.",
        );
        pick(
            ui,
            "conn-jump",
            &mut c.jump_host,
            "Connect directly",
            &ch.hosts,
        );
        proxy_fields(ui, c);
        widgets::field_label_help(
            ui,
            "Environment variables",
            "One per line as NAME=value, e.g. LANG=en_US.UTF-8. The server only accepts names listed under AcceptEnv in its sshd_config.",
        );
        ui.add(
            egui::TextEdit::multiline(&mut c.env)
                .hint_text("LANG=en_US.UTF-8")
                .font(egui::TextStyle::Monospace)
                .desired_rows(2)
                .desired_width(f32::INFINITY)
                .margin(vec2(12.0, 9.0)),
        );
        widgets::field_label_help(
            ui,
            "Startup snippet",
            "Commands that run automatically after connecting, for example cd /var/www.",
        );
        pick(
            ui,
            "conn-snippet",
            &mut c.startup_snippet,
            "None",
            &ch.snippets,
        );
        widgets::field_label(ui, "Terminal theme");
        pick(
            ui,
            "conn-theme",
            &mut c.theme,
            "Same as in Settings",
            &ch.themes,
        );
        ui.add_space(4.0);
        widgets::checkbox(
            ui,
            &mut c.agent_forwarding,
            "Agent forwarding (pass on the local SSH agent)",
        );
        ui.label(
            RichText::new("The server may use your local SSH agent, for example for git. Only turn this on for servers you trust.")
                .size(12.0)
                .color(theme::muted()),
        );
    });
}

/// Proxy for the first connection: type, address, port, login.
fn proxy_fields(ui: &mut egui::Ui, c: &mut ConnInputs) {
    widgets::field_label_help(
        ui,
        "Proxy",
        "The connection goes through this proxy (SOCKS5 or HTTP CONNECT), for example on company networks. With jump hosts it applies to the first one.",
    );
    let opts: Vec<(ProxyKind, String)> = vec![
        (ProxyKind::Socks5, "SOCKS5".into()),
        (ProxyKind::Http, "HTTP".into()),
    ];
    pick(ui, "conn-proxy", &mut c.proxy_kind, "No proxy", &opts);
    if c.proxy_kind.is_some() {
        ui.horizontal(|ui| {
            let w = ui.available_width();
            ui.add(
                egui::TextEdit::singleline(&mut c.proxy_host)
                    .hint_text("Proxy address")
                    .desired_width(w * 0.68)
                    .margin(vec2(12.0, 9.0)),
            );
            ui.add(
                egui::TextEdit::singleline(&mut c.proxy_port)
                    .hint_text("Port")
                    .desired_width(f32::INFINITY)
                    .margin(vec2(12.0, 9.0)),
            );
        });
        ui.horizontal(|ui| {
            let w = ui.available_width();
            ui.add(
                egui::TextEdit::singleline(&mut c.proxy_user)
                    .hint_text("User (optional)")
                    .desired_width(w * 0.5 - 4.0)
                    .margin(vec2(12.0, 9.0)),
            );
            ui.add(
                egui::TextEdit::singleline(&mut c.proxy_password.0)
                    .hint_text("Password (optional)")
                    .password(true)
                    .desired_width(f32::INFINITY)
                    .margin(vec2(12.0, 9.0)),
            );
        });
    }
}

/// Inputs of a serial connection (text, checked on save).
#[derive(Serialize, Deserialize)]
#[serde(default)]
pub(super) struct SerialInputs {
    pub port: String,
    pub baud: String,
    pub data_bits: u8,
    pub stop_bits: u8,
    pub parity: Parity,
    pub flow: FlowControl,
}

impl Default for SerialInputs {
    fn default() -> Self {
        Self::from(&SerialSettings::default())
    }
}

impl SerialInputs {
    fn from(s: &SerialSettings) -> Self {
        Self {
            port: s.port.clone(),
            baud: s.baud.to_string(),
            data_bits: s.data_bits,
            stop_bits: s.stop_bits,
            parity: s.parity,
            flow: s.flow,
        }
    }

    pub(super) fn build(&self) -> Result<SerialSettings, String> {
        let port = crate::serial::normalize_port(&self.port)
            .map_err(|_| format!("The port is named like {}.", crate::serial::EXAMPLE))?;
        let baud: u32 = self
            .baud
            .trim()
            .parse()
            .map_err(|_| "The baud rate must be a number.".to_string())?;
        if !(50..=4_000_000).contains(&baud) {
            return Err("The baud rate must be between 50 and 4,000,000.".into());
        }
        Ok(SerialSettings {
            port,
            baud,
            data_bits: self.data_bits.clamp(5, 8),
            stop_bits: if self.stop_bits == 2 { 2 } else { 1 },
            parity: self.parity,
            flow: self.flow,
        })
    }
}

fn serial_fields(ui: &mut egui::Ui, s: &mut SerialInputs, ports: &[String]) {
    widgets::field_label(ui, "Port");
    ui.horizontal(|ui| {
        ui.add(
            egui::TextEdit::singleline(&mut s.port)
                .hint_text(crate::serial::EXAMPLE)
                .desired_width(140.0)
                .margin(vec2(12.0, 9.0)),
        );
        for p in ports.iter().take(6) {
            if widgets::chip(ui, p, s.port.eq_ignore_ascii_case(p)).clicked() {
                s.port = p.clone();
            }
        }
    });
    if ports.is_empty() {
        ui.label(
            RichText::new(crate::serial::NONE_FOUND)
                .size(12.0)
                .color(theme::muted()),
        );
    }
    widgets::field(ui, "Baud rate", &mut s.baud, "9600");
    widgets::field_label(ui, "Data bits");
    widgets::segmented(
        ui,
        "serial-data",
        &mut s.data_bits,
        &[(5u8, "5"), (6, "6"), (7, "7"), (8, "8")],
    );
    widgets::field_label(ui, "Stop bits");
    widgets::segmented(ui, "serial-stop", &mut s.stop_bits, &[(1u8, "1"), (2, "2")]);
    widgets::field_label(ui, "Parity");
    widgets::segmented(
        ui,
        "serial-parity",
        &mut s.parity,
        &[
            (Parity::None, "None"),
            (Parity::Odd, "Odd"),
            (Parity::Even, "Even"),
        ],
    );
    widgets::field_label(ui, "Flow control");
    widgets::segmented(
        ui,
        "serial-flow",
        &mut s.flow,
        &[
            (FlowControl::None, "None"),
            (FlowControl::Hardware, "RTS/CTS"),
            (FlowControl::Software, "XON/XOFF"),
        ],
    );
}

impl Workspace {
    pub(super) fn open_editor(&mut self, id: Option<Id>) {
        // Read the COM ports once on open (registry, fast)
        self.serial_ports = crate::serial::list_ports();
        let ed = match id.as_ref().and_then(|i| self.data.host(i)) {
            Some(h) => HostEditor {
                id: Some(h.id.clone()),
                label: h.label.clone(),
                address: h.address.clone(),
                group: h.group.clone(),
                tags: h.tags.join(", "),
                os: h.os,
                notes: h.notes.clone(),
                protocol: h.protocol,
                serial: h
                    .serial
                    .as_ref()
                    .map(SerialInputs::from)
                    .unwrap_or_default(),
                conn: ConnInputs::from_settings(&h.settings),
                ..Default::default()
            },
            None => HostEditor {
                group: self.current_group.clone(),
                ..Default::default()
            },
        };
        self.switch_side(Some(Side::Host(ed)), Some(Section::Hosts));
    }

    pub(super) fn open_group_panel(&mut self, id: &Id) {
        let Some(g) = self.data.group(id) else { return };
        let gp = GroupPanel {
            id: g.id.clone(),
            name: g.name.clone(),
            parent: g.parent.clone(),
            conn: ConnInputs::from_settings(&g.settings),
            error: None,
        };
        self.switch_side(Some(Side::Panel(Panel::Group(gp))), None);
    }

    pub(super) fn editor_panel(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        store: &VaultStore,
    ) {
        let mut close = esc_closes(self, ctx, ui);
        let editing = self.editor.as_ref().and_then(|e| e.id.clone());
        let ch = Choices::from(&self.data, editing.as_ref(), None);
        let Some(ed) = &mut self.editor else { return };

        let title = if ed.id.is_some() {
            "Edit host"
        } else {
            "New host"
        };
        close |= panel_head(ui, title);

        panel_body(ui, |ui| {
            if let Some(info) = &ed.info {
                widgets::banner(ui, info, theme::accent());
                ui.add_space(8.0);
            }
            section(ui, "Address", |ui| {
                widgets::segmented(
                    ui,
                    "host-protocol",
                    &mut ed.protocol,
                    &[
                        (Protocol::Ssh, "SSH"),
                        (Protocol::Telnet, "Telnet"),
                        (Protocol::Serial, "Serial"),
                    ],
                );
                ui.add_space(4.0);
                match ed.protocol {
                    Protocol::Serial => serial_fields(ui, &mut ed.serial, &self.serial_ports),
                    Protocol::Telnet => address_row(ui, &mut ed.address, &mut ed.conn.port, "23"),
                    Protocol::Ssh => address_row(ui, &mut ed.address, &mut ed.conn.port, "22"),
                }
                widgets::field(ui, "Name", &mut ed.label, "e.g. Production web server");
            });
            let key = ed.id.clone();
            if ed.protocol != Protocol::Serial {
                conn_login(ui, &mut ed.conn, &ch, "from the group", ed.protocol);
            }
            section(ui, "Organize", |ui| {
                widgets::field_label(ui, "Group");
                pick(ui, "group", &mut ed.group, "No group", &ch.groups);
                widgets::field(ui, "Tags", &mut ed.tags, "e.g. prod, web");
            });
            if ed.protocol != Protocol::Serial {
                conn_advanced(ui, &mut ed.conn, &ch, ed.protocol, key);
            }
            section(ui, "Appearance", |ui| {
                widgets::field_label_help(
                    ui,
                    "Icon",
                    "Portius sets it by itself on the first connection, as long as it is Unknown.",
                );
                let os_opts: Vec<(OsHint, String)> = OS_CHOICES
                    .iter()
                    .map(|(o, n)| (*o, n.to_string()))
                    .collect();
                let mut os = Some(ed.os);
                pick(ui, "host-os", &mut os, "Unknown", &os_opts);
                ed.os = os.unwrap_or_default();
                widgets::field_label(ui, "Notes");
                ui.add(
                    egui::TextEdit::multiline(&mut ed.notes)
                        .hint_text("e.g. maintenance on Sundays, contact person")
                        .desired_rows(3)
                        .desired_width(f32::INFINITY)
                        .margin(vec2(12.0, 9.0)),
                );
            });

            if let Some(e) = &ed.error {
                ui.add_space(8.0);
                widgets::banner(ui, e, theme::danger());
            }
        });

        let pressed = panel_footer(ui, Some("Save"), "Save and connect");
        if let Some(button) = pressed {
            let connect = button == 1;
            let gone = ed
                .id
                .as_ref()
                .is_some_and(|id| self.data.host(id).is_none());
            match build_host(ed, &self.data).and_then(|h| {
                if gone {
                    Err("This host was deleted in the meantime.".to_string())
                } else {
                    Ok(h)
                }
            }) {
                Ok(host) => {
                    let id = host.id.clone();
                    match self.data.hosts.iter_mut().find(|h| h.id == id) {
                        Some(existing) => *existing = host,
                        None => self.data.hosts.push(host),
                    }
                    if self.save(ctx, store) {
                        self.editor = None;
                        self.selected = Some(id.clone());
                        if connect {
                            self.open_session(ctx, rt, &id);
                        } else {
                            self.toast(ctx, "Saved.", true);
                        }
                    }
                }
                Err(e) => {
                    ed.info = None;
                    ed.error = Some(e);
                }
            }
        } else if close {
            self.switch_side(None, None);
        }
    }

    /// Right sidebar for all other editors.
    pub(super) fn side_panel(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        store: &VaultStore,
    ) {
        let close = esc_closes(self, ctx, ui);
        match &self.panel {
            Some(Panel::Group(_)) => self.group_panel_ui(ctx, ui, store, close),
            Some(Panel::Key(_)) => self.key_panel_ui(ctx, ui, store, close),
            Some(Panel::Identity(_)) => self.identity_panel_ui(ctx, ui, store, close),
            Some(Panel::Snippet(_)) => self.snippet_panel_ui(ctx, ui, store, close),
            Some(Panel::Forward(_)) => self.forward_panel_ui(ctx, ui, rt, store, close),
            None => {}
        }
    }

    fn group_panel_ui(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        store: &VaultStore,
        esc: bool,
    ) {
        let editing = match &self.panel {
            Some(Panel::Group(g)) => g.id.clone(),
            _ => return,
        };
        let ch = Choices::from(&self.data, None, Some(&editing));
        let Some(Panel::Group(gp)) = &mut self.panel else {
            return;
        };
        let mut close = esc | panel_head(ui, "Edit group");
        panel_body(ui, |ui| {
            section(ui, "General", |ui| {
                widgets::field(ui, "Name", &mut gp.name, "e.g. Production");
                widgets::field_label(ui, "Parent group");
                pick(
                    ui,
                    "group-parent",
                    &mut gp.parent,
                    "None (top level)",
                    &ch.groups,
                );
                ui.label(
                    RichText::new(
                        "Hosts in this group inherit everything set here that is empty on them.",
                    )
                    .size(12.5)
                    .color(theme::muted()),
                );
            });
            conn_login(
                ui,
                &mut gp.conn,
                &ch,
                "from the parent group",
                Protocol::Ssh,
            );
            conn_advanced(ui, &mut gp.conn, &ch, Protocol::Ssh, editing);
            if let Some(e) = &gp.error {
                ui.add_space(8.0);
                widgets::banner(ui, e, theme::danger());
            }
        });
        if panel_footer(ui, None, "Save").is_some() {
            match build_group(gp, &self.data) {
                Ok(group) => {
                    if let Some(g) = self.data.groups.iter_mut().find(|g| g.id == group.id) {
                        *g = group;
                        if self.save(ctx, store) {
                            self.panel = None;
                            self.toast(ctx, "Group saved.", true);
                        }
                    } else {
                        gp.error = Some("This group was deleted in the meantime.".into());
                    }
                }
                Err(e) => gp.error = Some(e),
            }
            close = false;
        }
        if close {
            self.switch_side(None, None);
        }
    }
}

pub(super) fn build_host(ed: &HostEditor, data: &VaultData) -> Result<Host, String> {
    let serial = match ed.protocol {
        Protocol::Serial => Some(ed.serial.build()?),
        _ => None,
    };
    let address = match &serial {
        Some(s) => s.port.clone(),
        None => validate::hostname(&ed.address).map_err(|e| e.to_string())?,
    };
    let label = if ed.label.trim().is_empty() {
        address.clone()
    } else {
        validate::label(&ed.label).map_err(|e| e.to_string())?
    };
    let mut tags = Vec::new();
    for t in ed.tags.split(',').filter(|t| !t.trim().is_empty()) {
        let t = validate::tag(t).map_err(|e| e.to_string())?;
        if !tags.contains(&t) {
            tags.push(t);
        }
    }
    let existing = ed.id.as_ref().and_then(|id| data.host(id));
    let mut settings = existing.map(|h| h.settings.clone()).unwrap_or_default();
    ed.conn.apply_to(&mut settings, data)?;
    let host = Host {
        id: ed.id.clone().unwrap_or_else(|| ed.new_id.clone()),
        label,
        address,
        group: ed.group.clone().filter(|g| data.group(g).is_some()),
        tags,
        os: ed.os,
        settings,
        notes: ed.notes.trim().to_string(),
        protocol: ed.protocol,
        serial,
    };
    // Jump hosts must not go in a loop (through groups too)
    if host.settings.jump_host.is_some()
        || data
            .group_chain(host.group.as_ref())
            .iter()
            .any(|g| g.settings.jump_host.is_some())
    {
        let mut probe = data.clone();
        match probe.hosts.iter_mut().find(|h| h.id == host.id) {
            Some(h) => *h = host.clone(),
            None => probe.hosts.push(host.clone()),
        }
        probe.jump_chain(&host.id).map_err(|e| e.to_string())?;
    }
    Ok(host)
}

pub(super) fn build_group(gp: &GroupPanel, data: &VaultData) -> Result<Group, String> {
    let name = validate::label(&gp.name).map_err(|e| e.to_string())?;
    let parent = gp.parent.clone().filter(|p| data.group(p).is_some());
    if let Some(p) = &parent
        && group_is_within(data, p, &gp.id)
    {
        return Err("A group cannot be inside itself.".into());
    }
    let mut settings = data
        .group(&gp.id)
        .map(|g| g.settings.clone())
        .unwrap_or_default();
    gp.conn.apply_to(&mut settings, data)?;
    Ok(Group {
        id: gp.id.clone(),
        name,
        parent,
        settings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn editor(addr: &str) -> HostEditor {
        HostEditor {
            address: addr.into(),
            conn: ConnInputs {
                username: "root".into(),
                ..Default::default()
            },
            ..Default::default()
        }
    }

    #[test]
    fn build_host_uses_address_as_label_when_empty() {
        let h = build_host(&editor("10.0.0.1"), &VaultData::default()).unwrap();
        assert_eq!(h.label, "10.0.0.1");
        assert_eq!(h.settings.username.as_deref(), Some("root"));
        assert_eq!(h.settings.port, None);
    }

    #[test]
    fn build_host_rejects_bad_input() {
        let d = VaultData::default();
        assert!(build_host(&editor("-oProxyCommand=x"), &d).is_err());
        let mut e = editor("srv");
        e.conn.port = "70000".into();
        assert!(build_host(&e, &d).is_err());
        e.conn.port = "abc".into();
        assert!(build_host(&e, &d).is_err());
        let mut e = editor("srv");
        e.conn.username = "a b".into();
        assert!(build_host(&e, &d).is_err());
    }

    #[test]
    fn build_host_dedups_tags_and_drops_unknown_references() {
        let mut e = editor("srv");
        e.tags = "Prod, web, prod,  ".into();
        e.group = Some(Id::new());
        e.conn.key = Some(Id::new());
        e.conn.identity = Some(Id::new());
        e.conn.jump_host = Some(Id::new());
        e.conn.startup_snippet = Some(Id::new());
        let h = build_host(&e, &VaultData::default()).unwrap();
        assert_eq!(h.tags, vec!["prod", "web"]);
        assert_eq!(h.group, None);
        assert_eq!(h.settings.key, None);
        assert_eq!(h.settings.identity, None);
        assert_eq!(h.settings.jump_host, None);
        assert_eq!(h.settings.startup_snippet, None);
    }

    #[test]
    fn empty_password_field_clears_password() {
        let mut d = VaultData::default();
        let mut e = editor("srv");
        e.conn.password = SecretInput("secret".into());
        let h = build_host(&e, &d).unwrap();
        assert_eq!(h.settings.password.as_ref().unwrap().expose(), "secret");
        d.hosts.push(h.clone());
        let mut e2 = editor("srv");
        e2.id = Some(h.id.clone());
        let h2 = build_host(&e2, &d).unwrap();
        assert_eq!(h2.settings.password, None);
    }

    #[test]
    fn jump_host_loops_are_rejected() {
        let mut d = VaultData::default();
        let a = build_host(&editor("a"), &d).unwrap();
        d.hosts.push(a.clone());
        let mut eb = editor("b");
        eb.conn.jump_host = Some(a.id.clone());
        let b = build_host(&eb, &d).unwrap();
        d.hosts.push(b.clone());
        // a via b, b via a: loop
        let mut ea = editor("a");
        ea.id = Some(a.id.clone());
        ea.conn.jump_host = Some(b.id.clone());
        assert!(build_host(&ea, &d).unwrap_err().contains("loop"));
    }

    #[test]
    fn agent_forwarding_theme_and_os_are_saved() {
        let mut e = editor("srv");
        e.conn.agent_forwarding = true;
        e.conn.theme = Some("Nord".into());
        e.os = OsHint::Debian;
        let h = build_host(&e, &VaultData::default()).unwrap();
        assert_eq!(h.settings.agent_forwarding, Some(true));
        assert_eq!(h.settings.theme.as_deref(), Some("Nord"));
        assert_eq!(h.os, OsHint::Debian);
        let mut e = editor("srv");
        e.conn.theme = Some(String::new());
        assert_eq!(
            build_host(&e, &VaultData::default())
                .unwrap()
                .settings
                .theme,
            None
        );
    }

    #[test]
    fn group_cannot_be_moved_into_itself_or_a_child() {
        let mut d = VaultData::default();
        let root = Group {
            id: Id::new(),
            name: "root".into(),
            parent: None,
            settings: Default::default(),
        };
        let child = Group {
            id: Id::new(),
            name: "child".into(),
            parent: Some(root.id.clone()),
            settings: Default::default(),
        };
        d.groups = vec![root.clone(), child.clone()];
        let mut gp = GroupPanel {
            id: root.id.clone(),
            name: "root".into(),
            parent: Some(child.id.clone()),
            conn: ConnInputs::default(),
            error: None,
        };
        assert!(build_group(&gp, &d).is_err());
        gp.parent = Some(root.id.clone());
        assert!(build_group(&gp, &d).is_err());
        gp.parent = None;
        gp.conn.username = "admin".into();
        let g = build_group(&gp, &d).unwrap();
        assert_eq!(g.settings.username.as_deref(), Some("admin"));
    }
}

#[cfg(test)]
mod more_tests {
    use super::*;

    #[test]
    fn env_lines_are_parsed_and_checked() {
        let v = parse_env("LANG=en_US.UTF-8\n\n# comment\nA_1=x=y\nLANG=C").unwrap();
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].name.as_str(), v[0].value.as_str()), ("A_1", "x=y"));
        assert_eq!(v[1].value, "C", "later line wins");
        assert!(parse_env("NO_EQUALS").is_err());
        assert!(parse_env("1A=x").is_err());
        assert!(parse_env("A-B=x").is_err());
        assert!(parse_env("A=x\0").is_err());
    }

    #[test]
    fn serial_inputs_are_validated() {
        let mut s = SerialInputs {
            port: "com7".into(),
            baud: "115200".into(),
            ..Default::default()
        };
        let b = s.build().unwrap();
        assert_eq!(
            (b.port.as_str(), b.baud, b.data_bits),
            (if cfg!(windows) { "COM7" } else { "/dev/com7" }, 115_200, 8)
        );
        s.port = "COM X".into();
        assert!(s.build().is_err());
        s.port = "COM1".into();
        s.baud = "10".into();
        assert!(s.build().is_err());
    }

    #[test]
    fn proxy_is_checked_when_chosen() {
        let data = VaultData::default();
        let mut c = ConnInputs {
            proxy_kind: Some(ProxyKind::Socks5),
            proxy_host: "proxy.company.example".into(),
            proxy_port: "1080".into(),
            ..Default::default()
        };
        let mut s = ConnectionSettings::default();
        c.apply_to(&mut s, &data).unwrap();
        let p = s.proxy.clone().unwrap();
        assert_eq!(
            (p.host.as_str(), p.port, p.username),
            ("proxy.company.example", 1080, None)
        );
        c.proxy_port = "abc".into();
        assert!(c.apply_to(&mut s, &data).is_err());
        c.proxy_kind = None;
        c.apply_to(&mut s, &data).unwrap();
        assert!(s.proxy.is_none());
        // Loading and saving again changes nothing
        s.env = parse_env("A=1").unwrap();
        let again = ConnInputs::from_settings(&s);
        assert_eq!(again.env, "A=1");
    }

    #[test]
    fn groups_with_the_same_name_are_picked_by_their_path() {
        let mut d = VaultData::default();
        let mut parents = Vec::new();
        for name in ["Zulu", "alpha"] {
            let top = Group {
                id: Id::new(),
                name: name.into(),
                parent: None,
                settings: Default::default(),
            };
            parents.push(top.id.clone());
            d.groups.push(top);
        }
        for p in &parents {
            d.groups.push(Group {
                id: Id::new(),
                name: "Web".into(),
                parent: Some(p.clone()),
                settings: Default::default(),
            });
        }
        let names: Vec<String> = Choices::from(&d, None, None)
            .groups
            .into_iter()
            .map(|(_, n)| n)
            .collect();
        assert_eq!(names, ["alpha", "alpha / Web", "Zulu", "Zulu / Web"]);
    }
}
