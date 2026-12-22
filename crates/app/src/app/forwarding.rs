//! Port forwarding: create, start and stop rules, show their status.

use super::drafts::Side;
use super::editor::{panel_body, panel_footer, panel_head, pick};
use super::hostkeys::PromptSource;
use super::route::{self, RouteError};
use super::*;
use portius_core::model::{ForwardKind, PortForward};
use portius_ssh::forward::{
    ForwardEvent, ForwardHandle, ForwardParams, ForwardSpec, spawn_forward,
};
use std::net::IpAddr;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum FwdState {
    Starting,
    Active,
    Failed,
}

pub(super) struct RunningForward {
    handle: ForwardHandle,
    pub state: FwdState,
    pub port: Option<u16>,
    pub connections: usize,
    pub error: Option<String>,
    /// It ran once, so a drop starts it again by itself
    pub was_active: bool,
    /// Automatic restarts in a row so far
    pub retries: u32,
    /// Next automatic restart (UI time)
    pub retry_at: Option<f64>,
}

impl RunningForward {
    /// Listening, starting or about to start again.
    pub(super) fn is_on(&self) -> bool {
        self.state != FwdState::Failed || self.retry_at.is_some()
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub(super) struct ForwardPanel {
    pub id: Option<Id>,
    /// Id of a new forward, fixed once, so saving twice never makes two
    pub new_id: Id,
    pub label: String,
    pub host: Option<Id>,
    pub kind: ForwardKind,
    pub bind_address: String,
    pub bind_port: String,
    pub destination_host: String,
    pub destination_port: String,
    #[serde(skip)]
    pub error: Option<String>,
}

impl Default for ForwardPanel {
    fn default() -> Self {
        Self {
            id: None,
            new_id: Id::new(),
            label: String::new(),
            host: None,
            kind: ForwardKind::Local,
            bind_address: "127.0.0.1".into(),
            bind_port: String::new(),
            destination_host: String::new(),
            destination_port: String::new(),
            error: None,
        }
    }
}

pub(super) fn kind_name(k: ForwardKind) -> &'static str {
    match k {
        ForwardKind::Local => "Local",
        ForwardKind::Remote => "Remote",
        ForwardKind::Dynamic => "Dynamic (SOCKS5)",
    }
}

/// Does the address bind to this computer only (for remote: to the server only)?
pub(super) fn is_loopback(addr: &str) -> bool {
    addr.eq_ignore_ascii_case("localhost") || addr.parse::<IpAddr>().is_ok_and(|a| a.is_loopback())
}

fn parse_port(s: &str, what: &str) -> Result<u16, String> {
    let n: u32 = s
        .trim()
        .parse()
        .map_err(|_| format!("{what}: please enter a number."))?;
    validate::port(n).map_err(|e| format!("{what}: {e}"))
}

pub(super) fn build_forward(fp: &ForwardPanel, data: &VaultData) -> Result<PortForward, String> {
    let host = fp
        .host
        .clone()
        .filter(|h| data.host(h).is_some())
        .ok_or_else(|| "Please choose the host to forward through.".to_string())?;
    let bind_address = match fp.bind_address.trim() {
        "" => "127.0.0.1".to_string(),
        a if fp.kind != ForwardKind::Remote
            && a.parse::<IpAddr>().is_err()
            && !a.eq_ignore_ascii_case("localhost") =>
        {
            return Err("Bind address: please enter an IP address like 127.0.0.1.".into());
        }
        a => validate::hostname(a).map_err(|e| format!("Bind address: {e}"))?,
    };
    let bind_port = parse_port(&fp.bind_port, "Port")?;
    let (destination_host, destination_port) = match fp.kind {
        ForwardKind::Dynamic => (String::new(), 0),
        _ => (
            validate::hostname(&fp.destination_host).map_err(|e| format!("Destination: {e}"))?,
            parse_port(&fp.destination_port, "Destination port")?,
        ),
    };
    let label = if fp.label.trim().is_empty() {
        match fp.kind {
            ForwardKind::Dynamic => format!("SOCKS {bind_port}"),
            _ => format!("{bind_port} to {destination_host}:{destination_port}"),
        }
    } else {
        fp.label.clone()
    };
    let rule = PortForward {
        id: fp.id.clone().unwrap_or_else(|| fp.new_id.clone()),
        label: validate::label(&label).map_err(|e| e.to_string())?,
        host,
        kind: fp.kind,
        bind_address,
        bind_port,
        destination_host,
        destination_port,
    };
    if let Some(other) = clashing_rule(&rule, data) {
        return Err(format!(
            "Port {bind_port} is already used by the forward \"{}\" ({}). Choose another port.",
            other.label,
            describe(other)
        ));
    }
    Ok(rule)
}

/// Binds `a` and `b` can clash: the same address, or one of them listens
/// everywhere. "localhost", 127.0.0.1 and ::1 count as the same.
fn same_bind(a: &str, b: &str) -> bool {
    let norm = |s: &str| {
        let s = s.trim().to_lowercase();
        match s.parse::<IpAddr>() {
            Ok(ip) if ip.is_unspecified() => "*".to_string(),
            Ok(ip) if ip.is_loopback() => "localhost".to_string(),
            Ok(ip) => ip.to_string(),
            Err(_) if s.is_empty() => "*".to_string(),
            Err(_) => s,
        }
    };
    let (a, b) = (norm(a), norm(b));
    a == "*" || b == "*" || a == b
}

/// Another rule that already listens where `rule` would.
fn clashing_rule<'a>(rule: &PortForward, data: &'a VaultData) -> Option<&'a PortForward> {
    let remote = rule.kind == ForwardKind::Remote;
    data.port_forwards.iter().find(|f| {
        f.id != rule.id
            && f.bind_port == rule.bind_port
            && (f.kind == ForwardKind::Remote) == remote
            // Ports on a server only clash on that same server
            && (!remote || f.host == rule.host)
            && same_bind(&f.bind_address, &rule.bind_address)
    })
}

/// A line like "Local 127.0.0.1:8080 to db:5432".
pub(super) fn describe(f: &PortForward) -> String {
    match f.kind {
        ForwardKind::Dynamic => format!("SOCKS5 on {}:{}", f.bind_address, f.bind_port),
        ForwardKind::Local => format!(
            "{}:{} to {}:{}",
            f.bind_address, f.bind_port, f.destination_host, f.destination_port
        ),
        ForwardKind::Remote => format!(
            "Server {}:{} to {}:{}",
            f.bind_address, f.bind_port, f.destination_host, f.destination_port
        ),
    }
}

impl Workspace {
    pub(super) fn open_forward_editor(&mut self, id: Option<&Id>) {
        let fp = match id.and_then(|i| self.data.port_forwards.iter().find(|f| &f.id == i)) {
            Some(f) => ForwardPanel {
                id: Some(f.id.clone()),
                label: f.label.clone(),
                host: Some(f.host.clone()),
                kind: f.kind,
                bind_address: f.bind_address.clone(),
                bind_port: f.bind_port.to_string(),
                destination_host: f.destination_host.clone(),
                destination_port: if f.destination_port == 0 {
                    String::new()
                } else {
                    f.destination_port.to_string()
                },
                ..Default::default()
            },
            None => ForwardPanel {
                host: self
                    .selected
                    .clone()
                    .filter(|h| self.data.host(h).is_some()),
                ..Default::default()
            },
        };
        self.switch_side(Some(Side::Panel(Panel::Forward(fp))), None);
    }

    pub(super) fn start_forward(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        id: &Id,
    ) {
        let Some(rule) = self
            .data
            .port_forwards
            .iter()
            .find(|f| &f.id == id)
            .cloned()
        else {
            return;
        };
        let (target, jumps) = match route::route(&self.data, &rule.host) {
            Ok(r) => r,
            Err(RouteError::Incomplete { message, .. } | RouteError::Other(message)) => {
                self.toast(ctx, message, false);
                return;
            }
        };
        let spec = ForwardSpec {
            kind: rule.kind,
            bind_address: rule.bind_address.clone(),
            bind_port: rule.bind_port,
            destination_host: rule.destination_host.clone(),
            destination_port: rule.destination_port,
        };
        let ctx2 = ctx.clone();
        let handle = spawn_forward(
            rt,
            ForwardParams {
                target,
                jumps,
                spec,
                options: route::options(&self.data, &rule.host),
            },
            Arc::new(move || ctx2.request_repaint()),
        );
        self.forwards.insert(
            id.clone(),
            RunningForward {
                handle,
                state: FwdState::Starting,
                port: None,
                connections: 0,
                error: None,
                was_active: false,
                retries: 0,
                retry_at: None,
            },
        );
    }

    /// Starts a dropped forward again, as the next automatic attempt.
    fn restart_forward(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle, id: &Id) {
        let Some(old) = self.forwards.remove(id) else {
            return;
        };
        self.start_forward(ctx, rt, id);
        if let Some(f) = self.forwards.get_mut(id) {
            f.was_active = true;
            f.retries = old.retries + 1;
        }
    }

    pub(super) fn stop_forward(&mut self, id: &Id) {
        if let Some(mut f) = self.forwards.remove(id) {
            f.handle.stop();
        }
        self.drop_prompts(|s| *s != PromptSource::Forward(id.clone()));
    }

    pub(super) fn stop_all_forwards(&mut self) {
        for (_, mut f) in self.forwards.drain() {
            f.handle.stop();
        }
    }

    pub(super) fn pump_forwards(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle) {
        let now = ctx.input(|i| i.time);
        let auto = self.data.settings.auto_reconnect;
        let mut asks = Vec::new();
        let mut dropped = Vec::new();
        for (id, f) in &mut self.forwards {
            while let Ok(ev) = f.handle.events.try_recv() {
                match ev {
                    ForwardEvent::HostKey {
                        host,
                        port,
                        info,
                        reply,
                    } => {
                        asks.push((id.clone(), host, port, info, reply));
                    }
                    ForwardEvent::Active { port } => {
                        f.state = FwdState::Active;
                        f.port = Some(port);
                        f.was_active = true;
                        f.retries = 0;
                    }
                    ForwardEvent::Connections(n) => f.connections = n,
                    ForwardEvent::Closed(err) => {
                        f.state = FwdState::Failed;
                        f.connections = 0;
                        let retry = err.is_some()
                            && auto
                            && f.was_active
                            && f.retries < sessions::MAX_RETRIES;
                        if retry {
                            f.retry_at = Some(now + sessions::retry_delay(f.retries));
                            if f.retries == 0 {
                                dropped.push(id.clone());
                            }
                        }
                        f.error = Some(err.unwrap_or_else(|| "Stopped.".into()));
                    }
                }
            }
        }
        for id in dropped {
            if let Some(rule) = self.data.port_forwards.iter().find(|f| f.id == id) {
                let label = rule.label.clone();
                self.toast_group(ctx, toasts::Group::ForwardRetrying, label, None);
            }
        }
        let due: Vec<Id> = self
            .forwards
            .iter()
            .filter(|(_, f)| f.retry_at.is_some_and(|at| at <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in due {
            self.restart_forward(ctx, rt, &id);
        }
        if let Some(next) = self
            .forwards
            .values()
            .filter_map(|f| f.retry_at)
            .reduce(f64::min)
        {
            let wait = (next - now).clamp(0.05, 5.0);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        }
        for (id, host, port, info, reply) in asks {
            if !self.handle_host_key(PromptSource::Forward(id.clone()), host, port, info, reply)
                && let Some(f) = self.forwards.get_mut(&id)
            {
                f.state = FwdState::Failed;
                f.error = Some("Host key changed, forward aborted.".into());
            }
        }
    }

    pub(super) fn forwarding_view(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
    ) {
        if self.data.port_forwards.is_empty() {
            if (widgets::Empty {
                ghost: Some("Tunnel"),
                icon: Icon::Forward,
                title: "No forwards yet",
                title_soft: None,
                text: "Forward ports locally, remotely or as a SOCKS proxy through an SSH tunnel.",
                actions: &["New forward"],
            })
            .show(ui)
            .is_some()
            {
                self.open_forward_editor(None);
            }
            return;
        }
        let rules = self.data.port_forwards.clone();
        let mut start: Option<Id> = None;
        let mut stop: Option<Id> = None;
        let mut edit: Option<Id> = None;
        let mut delete: Option<Id> = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                widgets::section_title(ui, "Rules", Some(rules.len()));
                for r in &rules {
                    let running = self.forwards.get(&r.id);
                    let (status, color) = match running.map(|f| f.state) {
                        Some(FwdState::Active) => {
                            let n = running.map(|f| f.connections).unwrap_or(0);
                            (
                                format!("Active, {n} connection{}", if n == 1 { "" } else { "s" }),
                                theme::success(),
                            )
                        }
                        Some(FwdState::Starting) => ("Starting".to_string(), theme::warning()),
                        Some(FwdState::Failed) if running.is_some_and(|f| f.retry_at.is_some()) => {
                            let secs = running
                                .and_then(|f| f.retry_at)
                                .map(|at| (at - self.now).ceil().max(0.0))
                                .unwrap_or(0.0);
                            ui.ctx()
                                .request_repaint_after(std::time::Duration::from_secs(1));
                            (format!("Stopped, retrying in {secs} s"), theme::warning())
                        }
                        Some(FwdState::Failed) => (
                            running
                                .and_then(|f| f.error.clone())
                                .unwrap_or_else(|| "Error".into()),
                            theme::danger(),
                        ),
                        None => ("Stopped".to_string(), theme::muted()),
                    };
                    let via = self
                        .data
                        .host(&r.host)
                        .map(|h| h.label.clone())
                        .unwrap_or_else(|| "?".into());
                    egui::Frame::new()
                        .fill(theme::card())
                        .corner_radius(theme::CARD_RADIUS)
                        .inner_margin(12)
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.horizontal(|ui| {
                                let (ir, _) =
                                    ui.allocate_exact_size(vec2(42.0, 42.0), Sense::hover());
                                let tile = if running.is_some_and(|f| f.state == FwdState::Active) {
                                    theme::success()
                                } else {
                                    theme::icon_tile()
                                };
                                ui.painter().rect_filled(ir, 10.0, tile);
                                icons::paint(
                                    ui.painter(),
                                    icons::square(ir.center(), 22.0),
                                    Icon::Forward,
                                    theme::ink_on(tile),
                                    tile,
                                );
                                let text = |ui: &mut egui::Ui| {
                                    widgets::line(
                                        ui,
                                        RichText::new(&r.label).font(bold_font(14.5)),
                                    );
                                    widgets::line(
                                        ui,
                                        RichText::new(match r.kind {
                                            ForwardKind::Dynamic => {
                                                format!("{} via {via}", describe(r))
                                            }
                                            k => format!(
                                                "{}: {} via {via}",
                                                kind_name(k),
                                                describe(r)
                                            ),
                                        })
                                        .size(12.5)
                                        .color(theme::muted()),
                                    );
                                    widgets::line(
                                        ui,
                                        RichText::new(&status).size(12.5).color(color),
                                    );
                                };
                                widgets::row_end(ui, text, |ui| {
                                    if widgets::icon_button(
                                        ui,
                                        Icon::Trash,
                                        15.0,
                                        &format!("Delete: {}", r.label),
                                    )
                                    .clicked()
                                    {
                                        delete = Some(r.id.clone());
                                    }
                                    if widgets::icon_button(
                                        ui,
                                        Icon::Edit,
                                        15.0,
                                        &format!("Edit: {}", r.label),
                                    )
                                    .clicked()
                                    {
                                        edit = Some(r.id.clone());
                                    }
                                    let is_on = running.is_some_and(RunningForward::is_on);
                                    if is_on {
                                        if widgets::button(ui, Kind::Secondary, "Stop", None, true)
                                            .on_hover_text(format!("Stop {}", r.label))
                                            .clicked()
                                        {
                                            stop = Some(r.id.clone());
                                        }
                                    } else if widgets::button(
                                        ui,
                                        Kind::Primary,
                                        "Start",
                                        None,
                                        true,
                                    )
                                    .on_hover_text(format!("Start {}", r.label))
                                    .clicked()
                                    {
                                        start = Some(r.id.clone());
                                    }
                                });
                            });
                        });
                    ui.add_space(6.0);
                }
            });
        if let Some(id) = stop {
            self.stop_forward(&id);
        }
        if let Some(id) = start {
            self.stop_forward(&id);
            self.start_forward(ctx, rt, &id);
        }
        if let Some(id) = edit {
            self.open_forward_editor(Some(&id));
        }
        if let Some(id) = delete {
            self.confirm_delete = Some(DeleteTarget::Forward(id));
        }
    }

    pub(super) fn forward_panel_ui(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
        store: &VaultStore,
        esc: bool,
    ) {
        let hosts: Vec<(Id, String)> = self
            .data
            .hosts
            .iter()
            .map(|h| (h.id.clone(), format!("{} ({})", h.label, h.address)))
            .collect();
        let Some(Panel::Forward(fp)) = &mut self.panel else {
            return;
        };
        let title = if fp.id.is_some() {
            "Edit forward"
        } else {
            "New forward"
        };
        let mut close = esc | panel_head(ui, title);
        panel_body(ui, |ui| {
            editor_heading(ui, "TYPE");
            let kinds: Vec<(ForwardKind, String)> = [
                ForwardKind::Local,
                ForwardKind::Remote,
                ForwardKind::Dynamic,
            ]
            .iter()
            .map(|k| (*k, kind_name(*k).to_string()))
            .collect();
            let mut kind = Some(fp.kind);
            pick(
                ui,
                "fwd-kind",
                &mut kind,
                kind_name(ForwardKind::Local),
                &kinds,
            );
            fp.kind = kind.unwrap_or(ForwardKind::Local);
            let explain = match fp.kind {
                ForwardKind::Local => {
                    "A port on this computer leads to a destination the server can reach."
                }
                ForwardKind::Remote => {
                    "A port on the server leads to a destination this computer can reach."
                }
                ForwardKind::Dynamic => {
                    "A SOCKS5 proxy on this computer, all connections go through the server."
                }
            };
            ui.label(RichText::new(explain).size(12.5).color(theme::muted()));
            ui.add_space(8.0);
            editor_heading(ui, "GENERAL");
            widgets::field(ui, "Name", &mut fp.label, "e.g. Database");
            widgets::field_label(ui, "Via host");
            pick(ui, "fwd-host", &mut fp.host, "Choose host", &hosts);
            ui.add_space(8.0);
            editor_heading(
                ui,
                if fp.kind == ForwardKind::Remote {
                    "ON THE SERVER"
                } else {
                    "ON THIS COMPUTER"
                },
            );
            widgets::field_label_help(
                ui,
                "Bind address",
                "Where the port listens. 127.0.0.1 means: this computer only. 0.0.0.0 opens it to the whole network.",
            );
            ui.add(
                egui::TextEdit::singleline(&mut fp.bind_address)
                    .hint_text("127.0.0.1")
                    .desired_width(f32::INFINITY)
                    .margin(vec2(12.0, 9.0)),
            );
            widgets::field(ui, "Port", &mut fp.bind_port, "e.g. 8080");
            if fp.kind != ForwardKind::Remote
                && !fp.bind_address.trim().is_empty()
                && !is_loopback(fp.bind_address.trim())
            {
                widgets::banner(
                    ui,
                    "Other computers on the network can reach this address. They can then use your tunnel.",
                    theme::warning(),
                );
            }
            if fp.kind != ForwardKind::Dynamic {
                ui.add_space(8.0);
                editor_heading(ui, "DESTINATION");
                widgets::field(
                    ui,
                    "Destination address",
                    &mut fp.destination_host,
                    "e.g. localhost or db.internal",
                );
                widgets::field(
                    ui,
                    "Destination port",
                    &mut fp.destination_port,
                    "e.g. 5432",
                );
            }
            if let Some(e) = &fp.error {
                ui.add_space(8.0);
                widgets::banner(ui, e, theme::danger());
            }
        });
        let pressed = panel_footer(ui, Some("Save"), "Save and start");
        if let Some(button) = pressed {
            close = false;
            let gone = fp
                .id
                .as_ref()
                .is_some_and(|id| !self.data.port_forwards.iter().any(|f| &f.id == id));
            match build_forward(fp, &self.data) {
                Ok(_) if gone => {
                    fp.error = Some("This forward was deleted in the meantime.".into())
                }
                Ok(rule) => {
                    let id = rule.id.clone();
                    match self.data.port_forwards.iter_mut().find(|f| f.id == id) {
                        Some(e) => *e = rule,
                        None => self.data.port_forwards.push(rule),
                    }
                    if self.save(ctx, store) {
                        self.panel = None;
                        // Restart the changed rule if it was running or should be started
                        let was_running = self.forwards.contains_key(&id);
                        self.stop_forward(&id);
                        if button == 1 || was_running {
                            self.start_forward(ctx, rt, &id);
                        }
                        self.toast(ctx, "Forward saved.", true);
                    }
                }
                Err(e) => fp.error = Some(e),
            }
        }
        if close {
            self.switch_side(None, None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data_with_host() -> (VaultData, Id) {
        let mut d = VaultData::default();
        let h = Host {
            id: Id::new(),
            label: "web".into(),
            address: "web.example".into(),
            group: None,
            tags: vec![],
            os: OsHint::Linux,
            settings: Default::default(),
            notes: String::new(),
            protocol: Default::default(),
            serial: None,
        };
        let id = h.id.clone();
        d.hosts.push(h);
        (d, id)
    }

    #[test]
    fn local_rule_is_validated() {
        let (d, host) = data_with_host();
        let mut fp = ForwardPanel::default();
        assert!(build_forward(&fp, &d).unwrap_err().contains("host"));
        fp.host = Some(host);
        fp.bind_port = "abc".into();
        assert!(build_forward(&fp, &d).is_err());
        fp.bind_port = "15432".into();
        fp.destination_host = "-oProxyCommand=x".into();
        fp.destination_port = "5432".into();
        assert!(build_forward(&fp, &d).is_err());
        fp.destination_host = "db".into();
        let r = build_forward(&fp, &d).unwrap();
        assert_eq!(r.label, "15432 to db:5432");
        assert_eq!(r.bind_address, "127.0.0.1");
        assert_eq!(describe(&r), "127.0.0.1:15432 to db:5432");
    }

    #[test]
    fn dynamic_rule_needs_no_destination() {
        let (d, host) = data_with_host();
        let fp = ForwardPanel {
            host: Some(host),
            kind: ForwardKind::Dynamic,
            bind_port: "1080".into(),
            ..Default::default()
        };
        let r = build_forward(&fp, &d).unwrap();
        assert_eq!((r.destination_host.as_str(), r.destination_port), ("", 0));
        assert_eq!(r.label, "SOCKS 1080");
    }

    #[test]
    fn local_bind_must_be_an_ip() {
        let (d, host) = data_with_host();
        let fp = ForwardPanel {
            host: Some(host),
            bind_address: "somewhere.example".into(),
            bind_port: "8080".into(),
            destination_host: "x".into(),
            destination_port: "80".into(),
            ..Default::default()
        };
        assert!(build_forward(&fp, &d).unwrap_err().contains("Bind address"));
    }

    #[test]
    fn a_port_that_another_rule_uses_is_refused() {
        let (mut d, host) = data_with_host();
        let fp = |addr: &str, port: &str, kind| ForwardPanel {
            host: Some(host.clone()),
            kind,
            bind_address: addr.into(),
            bind_port: port.into(),
            destination_host: "db".into(),
            destination_port: "5432".into(),
            ..Default::default()
        };
        let first = build_forward(&fp("127.0.0.1", "15432", ForwardKind::Local), &d).unwrap();
        d.port_forwards.push(first.clone());
        for addr in ["127.0.0.1", "localhost", "::1", "0.0.0.0", ""] {
            let e = build_forward(&fp(addr, "15432", ForwardKind::Local), &d).unwrap_err();
            assert!(e.contains("already used by the forward"), "{addr}: {e}");
        }
        // SOCKS listens on this computer too
        assert!(build_forward(&fp("localhost", "15432", ForwardKind::Dynamic), &d).is_err());
        assert!(build_forward(&fp("127.0.0.1", "15433", ForwardKind::Local), &d).is_ok());
        assert!(build_forward(&fp("192.168.1.5", "15432", ForwardKind::Local), &d).is_ok());
        // A port on the server is somewhere else
        assert!(build_forward(&fp("127.0.0.1", "15432", ForwardKind::Remote), &d).is_ok());
        // Saving the same rule again is fine
        let mut again = fp("localhost", "15432", ForwardKind::Local);
        again.id = Some(first.id.clone());
        assert!(build_forward(&again, &d).is_ok());
        // Listening everywhere clashes with a rule on one address
        d.port_forwards[0].bind_address = "0.0.0.0".into();
        assert!(build_forward(&fp("192.168.1.5", "15432", ForwardKind::Local), &d).is_err());
    }

    #[test]
    fn loopback_detection() {
        assert!(is_loopback("127.0.0.1"));
        assert!(is_loopback("::1"));
        assert!(is_loopback("localhost"));
        assert!(!is_loopback("0.0.0.0"));
        assert!(!is_loopback("192.168.1.5"));
    }
}
