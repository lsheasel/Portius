//! Terminal tabs: SSH and local, split view, broadcast, search, snippet
//! bar, zoom, startup snippet and connection history.

use super::hostkeys::PromptSource;
use super::route::{self, RouteError};
use super::*;
use crate::local_pty;
use crate::terminal::{TermSettings, ZOOM_MAX, ZOOM_MIN};
use crate::themes;
use portius_core::model::{HistoryEntry, HistoryOutcome};
use portius_ssh::Stage;

pub(super) const MAX_PANES: usize = 16;
/// Output a pane takes in per frame; the rest waits for the next frame.
pub(super) const FEED_PER_FRAME: usize = 1024 * 1024;
/// Width of the toolbar on the right of the terminal.
pub(super) const TERM_STRIP_W: f32 = 58.0;
const PANE_HEADER_H: f32 = 26.0;
const SNIPPET_PANEL_W: f32 = 314.0;

pub(super) enum TabState {
    Connecting,
    Connected,
    Closed,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum PaneKind {
    /// SSH to this host in the vault
    Ssh(Id),
    /// Local terminal with this shell key
    Local(String),
}

/// A terminal in a tab. A tab has one or more panes.
pub(super) struct Pane {
    pub id: u64,
    pub kind: PaneKind,
    pub label: String,
    pub os: OsHint,
    pub host: String,
    pub port: u16,
    pub view: TerminalView,
    pub handle: SessionHandle,
    pub state: TabState,
    pub focus_next: bool,
    /// History entry that is closed at the end
    pub history: Option<Id>,
    /// Sent once after connecting
    pub startup: Option<String>,
    /// The host's own theme
    pub theme: Option<String>,
    /// User at the target (for "Logging in as ...")
    pub user: String,
    /// Number of jump hosts in front
    pub hops: usize,
    /// Current step while connecting
    pub stage: Option<Stage>,
    /// Why the connection ended (None = closed cleanly)
    pub error: Option<String>,
    /// May reconnect on its own after a drop (was connected before)
    pub may_retry: bool,
    /// Automatic attempts so far
    pub retries: u32,
    /// Next automatic attempt (UI time)
    pub retry_at: Option<f64>,
    /// Log of the output (None = off)
    pub log: Option<Vec<u8>>,
    pub log_started: u64,
    /// Entry in the vault once the first output is written
    pub log_id: Option<Id>,
    /// Output not on disk yet: when it is written
    pub log_due: Option<f64>,
    /// Telnet or serial: no SSH steps while connecting
    pub raw: bool,
    pub server: super::server::ServerState,
    /// Open list of suggested commands
    pub list: Option<super::suggestions::List>,
}

impl Pane {
    /// Only SSH can ask next to the shell.
    pub fn has_server_state(&self) -> bool {
        matches!(self.kind, PaneKind::Ssh(_)) && !self.raw
    }
}

/// Host of a pane (local: none).
pub(super) fn pane_host(p: &Pane) -> Option<Id> {
    match &p.kind {
        PaneKind::Ssh(id) => Some(id.clone()),
        PaneKind::Local(_) => None,
    }
}

/// At most this many automatic attempts after a drop. Together they wait
/// about ten minutes: long enough for a server reboot or a slow network.
pub(super) const MAX_RETRIES: u32 = 10;

/// How a connection in a tab that is not visible ended.
enum Ended {
    Lost,
    LostRetrying,
    CouldNotConnect,
}

/// Wait before attempt `n` (from 0): short at first, then up to two minutes.
pub(super) fn retry_delay(n: u32) -> f64 {
    const DELAYS: [f64; 7] = [2.0, 5.0, 10.0, 20.0, 30.0, 60.0, 120.0];
    DELAYS[(n as usize).min(DELAYS.len() - 1)]
}

/// A longer gap between two frames means the computer slept: waiting
/// attempts start right away.
pub(super) const RESUME_GAP: f64 = 20.0;

/// While attempts wait, a frame comes at least this often (so a long gap
/// really means sleep).
const RETRY_TICK: f64 = 5.0;

pub(super) struct SessionTab {
    pub id: u64,
    pub panes: Vec<Pane>,
    pub focused: usize,
    /// Panes stacked top to bottom instead of side by side
    pub vertical: bool,
    /// Input goes to all panes
    pub broadcast: bool,
    /// Time it was opened (tab grows in)
    pub opened_at: f64,
    /// Search bar open, with search text
    pub search: Option<String>,
    pub snippets_open: bool,
    /// Server overview instead of the snippets
    pub server_open: bool,
    /// Font size of this tab (zoom), otherwise from the settings
    pub zoom: Option<f32>,
    /// Custom name (rename)
    pub custom_title: Option<String>,
    /// Focus mode: only the focused pane is shown large
    pub focus_mode: bool,
    /// Theme for this tab only (ahead of the host's theme)
    pub theme: Option<String>,
}

impl SessionTab {
    /// Snippets and server overview share their place.
    fn toggle_snippets(&mut self) {
        self.snippets_open = !self.snippets_open;
        self.server_open = false;
    }

    fn toggle_server(&mut self) {
        self.server_open = !self.server_open;
        self.snippets_open = false;
    }

    /// Focus goes to the active pane on the next frame.
    pub fn focus_pane(&mut self) {
        self.focused_pane_mut().focus_next = true;
    }

    pub fn focused_pane(&self) -> &Pane {
        &self.panes[self.focused.min(self.panes.len() - 1)]
    }

    fn focused_pane_mut(&mut self) -> &mut Pane {
        let i = self.focused.min(self.panes.len() - 1);
        &mut self.panes[i]
    }

    /// Host of the focused pane.
    #[cfg(test)]
    pub fn host_id(&self) -> Option<&Id> {
        match &self.focused_pane().kind {
            PaneKind::Ssh(id) => Some(id),
            PaneKind::Local(_) => None,
        }
    }

    pub fn state(&self) -> &TabState {
        &self.focused_pane().state
    }

    pub fn label(&self) -> &str {
        &self.focused_pane().label
    }

    pub fn title(&self) -> String {
        let p = self.focused_pane();
        let base = self
            .custom_title
            .clone()
            .or_else(|| p.view.title.clone())
            .unwrap_or_else(|| p.label.clone());
        if self.panes.len() > 1 {
            format!("{base} +{}", self.panes.len() - 1)
        } else {
            base
        }
    }

    pub fn os(&self) -> OsHint {
        self.focused_pane().os
    }

    pub fn is_local(&self) -> bool {
        matches!(self.focused_pane().kind, PaneKind::Local(_))
    }

    pub fn view_bg(&self) -> Color32 {
        self.focused_pane().view.bg()
    }

    pub fn hover_text(&self) -> String {
        let p = self.focused_pane();
        match &p.kind {
            PaneKind::Ssh(_) => format!("{}:{}", p.host, p.port),
            PaneKind::Local(_) => "Local terminal".to_string(),
        }
    }
}

/// What was clicked in the terminal view, handled after drawing.
pub(super) enum TermAction {
    Reconnect,
    CloseTab,
    ClosePane(u64),
    Split {
        vertical: bool,
    },
    ToggleBroadcast,
    ToggleSearch,
    ToggleSnippets,
    ToggleServer,
    /// Typed on this host (`None`: local)
    RememberCommand(String, Option<Id>),
    ForgetCommand(String),
    Snippet {
        script: String,
        run: bool,
    },
    OpenSftp(Id),
    EditHost(Id),
    CopyDetails(String),
    /// Ctrl+mouse wheel in the terminal
    Zoom(i32),
    OpenUrl(String),
    Search,
    /// Cancel the automatic reconnect of this pane
    CancelRetry(u64),
    /// Paste the waiting text in this pane (true) or drop it
    Paste(u64, bool),
    /// Focus the pane with this index (focus mode)
    FocusPane(usize),
    /// Snippet in all open tabs
    SnippetAll {
        script: String,
        run: bool,
    },
}

/// Text of a snippet the way a terminal expects it as key presses.
pub(super) fn snippet_bytes(script: &str, run: bool) -> Vec<u8> {
    let mut s = script.replace("\r\n", "\n").replace('\n', "\r");
    if run && !s.ends_with('\r') {
        s.push('\r');
    }
    if !run {
        s = s.trim_end_matches('\r').to_string();
    }
    s.into_bytes()
}

impl Workspace {
    fn next_id(&mut self) -> u64 {
        let id = self.next_tab;
        self.next_tab += 1;
        id
    }

    /// Terminal settings from the vault, with theme and zoom.
    pub(super) fn term_settings(&self, theme: Option<&str>, zoom: Option<f32>) -> TermSettings {
        let s = &self.data.settings;
        let name = theme
            .filter(|t| !t.is_empty())
            .unwrap_or(s.terminal_theme.as_str());
        TermSettings {
            palette: themes::by_name(name).clone(),
            font_size: zoom.unwrap_or(s.font_size as f32),
            scrollback: s.scrollback as usize,
            cursor: s.cursor_style,
            cursor_blink: s.cursor_blink,
            copy_on_select: s.copy_on_select,
            right_click_paste: s.right_click_paste,
            paste_warning: s.paste_warning,
        }
    }

    /// New history entry (if history is on). Returns its id.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn history_start(
        &mut self,
        kind: &str,
        host: Option<&Id>,
        label: &str,
        address: &str,
        port: u16,
        username: &str,
    ) -> Option<Id> {
        if !self.data.settings.keep_history {
            return None;
        }
        let id = Id::new();
        self.data.push_history(HistoryEntry {
            id: id.clone(),
            host: host.cloned(),
            label: label.to_string(),
            address: address.to_string(),
            port,
            username: username.to_string(),
            kind: kind.to_string(),
            started_unix: now_unix(),
            ended_unix: None,
            outcome: HistoryOutcome::Ok,
            error: None,
        });
        self.needs_save = true;
        Some(id)
    }

    pub(super) fn history_end(&mut self, id: &Id, error: Option<String>) {
        if let Some(e) = self.data.history.iter_mut().find(|e| &e.id == id) {
            e.ended_unix = Some(now_unix());
            if let Some(err) = error {
                e.outcome = HistoryOutcome::Failed;
                e.error = Some(validate::sanitize_display(&err));
            }
            self.needs_save = true;
        }
    }

    /// Builds an SSH pane for a host. If something is missing, a message is
    /// shown (and the editor for missing credentials), and it returns `None`.
    pub(super) fn ssh_pane(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        host_id: &Id,
    ) -> Option<Pane> {
        let host = self.data.host(host_id)?.clone();
        if host.protocol != portius_core::model::Protocol::Ssh {
            return self.raw_pane(ctx, rt, host_id);
        }
        let (target, jumps) = match route::route(&self.data, host_id) {
            Ok(r) => r,
            Err(RouteError::Incomplete { host, message }) => {
                self.toast(ctx, message, false);
                self.open_editor(Some(host));
                return None;
            }
            Err(e) => {
                self.toast(ctx, e.message().to_string(), false);
                return None;
            }
        };
        let resolved = self.data.resolve(host_id)?;
        let startup = resolved
            .startup_snippet
            .as_ref()
            .and_then(|s| self.data.snippet(s))
            .map(|s| s.script.clone())
            .filter(|s| !s.trim().is_empty());
        let mut view = TerminalView::new(100, 30);
        view.apply_settings(&self.term_settings(resolved.theme.as_deref(), None));
        let (cols, rows) = view.size();
        let hops = jumps.len();
        let params = ConnectParams {
            target: target.clone(),
            jumps,
            cols,
            rows,
            agent_forwarding: resolved.agent_forwarding,
            options: portius_ssh::SessionOptions {
                detect_os: host.os == OsHint::Unknown,
                ..route::options(&self.data, host_id)
            },
        };
        let ctx2 = ctx.clone();
        let handle = spawn_session(rt, params, Arc::new(move || ctx2.request_repaint()));
        let via = match hops {
            0 => String::new(),
            1 => " via a jump host".to_string(),
            n => format!(" via {n} jump hosts"),
        };
        // The card above the terminal shows the steps; this is just one line for the record
        view.notice(&format!(
            "Connecting to {}:{}{via} …",
            target.host, target.port
        ));
        let history = self.history_start(
            "ssh",
            Some(host_id),
            &host.label,
            &target.host,
            target.port,
            &target.username,
        );
        Some(Pane {
            id: self.next_id(),
            kind: PaneKind::Ssh(host_id.clone()),
            label: host.label,
            os: host.os,
            host: target.host,
            port: target.port,
            view,
            handle,
            state: TabState::Connecting,
            focus_next: true,
            history,
            startup,
            theme: resolved.theme,
            user: target.username,
            hops,
            stage: None,
            error: None,
            may_retry: false,
            retries: 0,
            retry_at: None,
            log: self.data.settings.session_logs.then(Vec::new),
            log_started: now_unix(),
            log_id: None,
            log_due: None,
            raw: false,
            server: Default::default(),
            list: None,
        })
    }

    /// Telnet or serial connection: a stream without SSH (no host key, no login).
    fn raw_pane(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        host_id: &Id,
    ) -> Option<Pane> {
        use portius_core::model::Protocol;
        let host = self.data.host(host_id)?.clone();
        let resolved = self.data.resolve(host_id)?;
        let mut view = TerminalView::new(100, 30);
        view.apply_settings(&self.term_settings(resolved.theme.as_deref(), None));
        let (cols, rows) = view.size();
        let ctx2 = ctx.clone();
        let wake: Arc<dyn Fn() + Send + Sync> = Arc::new(move || ctx2.request_repaint());
        let (handle, addr, port, kind) = match host.protocol {
            Protocol::Serial => {
                let Some(settings) = resolved.serial.clone() else {
                    self.toast(ctx, "This host has no serial port set.", false);
                    self.open_editor(Some(host_id.clone()));
                    return None;
                };
                let label = format!("{} at {} baud", settings.port, settings.baud);
                view.notice(&format!("Opening {label} …"));
                (
                    crate::serial::spawn_serial(&settings, wake),
                    settings.port.clone(),
                    0,
                    "serial",
                )
            }
            _ => {
                view.notice(&format!(
                    "Connecting to {}:{} via Telnet …",
                    resolved.address, resolved.port
                ));
                let params = portius_ssh::TelnetParams {
                    host: resolved.address.clone(),
                    port: resolved.port,
                    cols,
                    rows,
                    proxy: resolved.proxy.clone(),
                };
                (
                    portius_ssh::spawn_telnet(rt, params, wake),
                    resolved.address.clone(),
                    resolved.port,
                    "telnet",
                )
            }
        };
        let history = self.history_start(kind, Some(host_id), &host.label, &addr, port, "");
        Some(Pane {
            id: self.next_id(),
            kind: PaneKind::Ssh(host_id.clone()),
            label: host.label,
            os: host.os,
            host: addr,
            port,
            view,
            handle,
            state: TabState::Connecting,
            focus_next: true,
            history,
            startup: None,
            theme: resolved.theme,
            user: String::new(),
            hops: 0,
            stage: None,
            error: None,
            may_retry: false,
            retries: 0,
            retry_at: None,
            log: self.data.settings.session_logs.then(Vec::new),
            log_started: now_unix(),
            log_id: None,
            log_due: None,
            raw: true,
            server: Default::default(),
            list: None,
        })
    }

    pub(super) fn local_pane(&mut self, ctx: &egui::Context, shell: Option<String>) -> Pane {
        let shell = shell.unwrap_or_else(|| self.data.settings.local_shell.clone());
        let mut view = TerminalView::new(100, 30);
        view.apply_settings(&self.term_settings(None, None));
        let (cols, rows) = view.size();
        let ctx2 = ctx.clone();
        let handle =
            local_pty::spawn_local(&shell, cols, rows, Arc::new(move || ctx2.request_repaint()));
        let label = local_pty::shell_label(&shell).to_string();
        let history = self.history_start("local", None, &label, "localhost", 0, "");
        Pane {
            id: self.next_id(),
            kind: PaneKind::Local(shell),
            label,
            os: OsHint::Windows,
            host: "localhost".into(),
            port: 0,
            view,
            handle,
            state: TabState::Connecting,
            focus_next: true,
            history,
            startup: None,
            theme: None,
            user: String::new(),
            hops: 0,
            stage: None,
            error: None,
            may_retry: false,
            retries: 0,
            retry_at: None,
            log: self.data.settings.session_logs.then(Vec::new),
            log_started: now_unix(),
            log_id: None,
            log_due: None,
            raw: false,
            server: Default::default(),
            list: None,
        }
    }

    /// Ctrl+1 to 8 jumps to the tab at that position, Ctrl+9 to the last one.
    pub(super) fn jump_to_tab(&mut self, n: usize) {
        let idx = if n >= 9 {
            self.tabs.len().checked_sub(1)
        } else {
            Some(n - 1)
        };
        if let Some(t) = idx.and_then(|i| self.tabs.get_mut(i)) {
            t.focused_pane_mut().focus_next = true;
            self.active = Active::Tab(t.id);
        }
    }

    /// Connections that are open right now (SSH and local).
    pub(super) fn open_connections(&self) -> usize {
        self.tabs
            .iter()
            .flat_map(|t| t.panes.iter())
            .filter(|p| matches!(p.state, TabState::Connected | TabState::Connecting))
            .count()
    }

    pub(super) fn push_tab(&mut self, ctx: &egui::Context, pane: Pane) {
        let id = self.next_id();
        self.tabs.push(SessionTab {
            id,
            panes: vec![pane],
            focused: 0,
            vertical: false,
            broadcast: false,
            opened_at: ctx.input(|i| i.time),
            search: None,
            snippets_open: false,
            server_open: false,
            zoom: None,
            custom_title: None,
            focus_mode: false,
            theme: None,
        });
        self.active = Active::Tab(id);
    }

    pub(super) fn open_session(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        host_id: &Id,
    ) {
        if let Some(p) = self.ssh_pane(ctx, rt, host_id) {
            self.push_tab(ctx, p);
        }
    }

    pub(super) fn open_local(&mut self, ctx: &egui::Context) {
        let p = self.local_pane(ctx, None);
        self.push_tab(ctx, p);
    }

    /// New pane in the tab: same target as the focused pane.
    pub(super) fn split_tab(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        tab_id: u64,
        vertical: bool,
    ) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == tab_id) else {
            return;
        };
        if tab.panes.len() >= MAX_PANES {
            self.toast(ctx, format!("At most {MAX_PANES} panes per tab."), false);
            return;
        }
        let kind = tab.focused_pane().kind.clone();
        let pane = match kind {
            PaneKind::Ssh(id) => self.ssh_pane(ctx, rt, &id),
            PaneKind::Local(shell) => Some(self.local_pane(ctx, Some(shell))),
        };
        if let Some(pane) = pane
            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
        {
            tab.panes.push(pane);
            tab.focused = tab.panes.len() - 1;
            tab.vertical = vertical;
            self.active = Active::Tab(tab_id);
        }
    }

    pub(super) fn duplicate_tab(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        tab_id: u64,
    ) {
        let Some(kind) = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .map(|t| t.focused_pane().kind.clone())
        else {
            return;
        };
        match kind {
            PaneKind::Ssh(id) => self.open_session(ctx, rt, &id),
            PaneKind::Local(shell) => {
                let p = self.local_pane(ctx, Some(shell));
                self.push_tab(ctx, p);
            }
        }
    }

    pub(super) fn cycle_tab(&mut self, back: bool) {
        let ids: Vec<Active> = std::iter::once(Active::Vault)
            .chain(self.tabs.iter().map(|t| Active::Tab(t.id)))
            .collect();
        let pos = ids.iter().position(|a| *a == self.active).unwrap_or(0);
        let n = ids.len();
        self.active = ids[if back {
            (pos + n - 1) % n
        } else {
            (pos + 1) % n
        }];
        if let Active::Tab(id) = self.active
            && let Some(t) = self.tabs.iter_mut().find(|t| t.id == id)
        {
            t.focused_pane_mut().focus_next = true;
        }
    }

    fn end_pane(&mut self, mut pane: Pane) {
        pane.handle.send(SessionCommand::Close);
        if let Some(buf) = pane.log.take() {
            let host = pane_host(&pane);
            self.finish_log(host, &pane.label, pane.log_started, pane.log_id.take(), buf);
        }
        if let Some(h) = &pane.history {
            self.history_end(h, None);
        }
    }

    pub(super) fn close_tab(&mut self, id: u64) {
        if let Some(pos) = self.tabs.iter().position(|t| t.id == id) {
            let tab = self.tabs.remove(pos);
            let ids: Vec<u64> = tab.panes.iter().map(|p| p.id).collect();
            for p in tab.panes {
                self.end_pane(p);
            }
            self.drop_prompts(|s| !matches!(s, PromptSource::Pane(p) if ids.contains(p)));
            if self.active == Active::Tab(id) {
                self.active = match self.tabs.get(pos.saturating_sub(1)).or(self.tabs.first()) {
                    Some(t) => Active::Tab(t.id),
                    None => Active::Vault,
                };
            }
        }
    }

    /// Closes a pane; the last pane closes the tab.
    pub(super) fn close_pane(&mut self, tab_id: u64, pane_id: u64) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        if tab.panes.len() <= 1 {
            self.close_tab(tab_id);
            return;
        }
        if let Some(i) = tab.panes.iter().position(|p| p.id == pane_id) {
            let pane = tab.panes.remove(i);
            tab.focused = tab.focused.min(tab.panes.len() - 1);
            tab.focused_pane_mut().focus_next = true;
            self.end_pane(pane);
            self.drop_prompts(|s| *s != PromptSource::Pane(pane_id));
        }
    }

    pub(super) fn close_all(&mut self) {
        let tabs = std::mem::take(&mut self.tabs);
        for t in tabs {
            for p in t.panes {
                self.end_pane(p);
            }
        }
        self.stop_all_forwards();
        self.sftp_disconnect();
    }

    /// Collects the events of all panes.
    pub(super) fn pump_sessions(&mut self, ctx: &egui::Context, rt: &tokio::runtime::Handle) {
        let mut asks = Vec::new();
        let mut ends = Vec::new();
        let mut logs = Vec::new();
        let now = ctx.input(|i| i.time);
        let auto = self.data.settings.auto_reconnect;
        let active = self.active;
        // Drops in tabs that are not visible right now
        let mut dropped: Vec<(u64, String, Ended)> = Vec::new();
        let mut detected: Vec<(Id, OsHint)> = Vec::new();
        for tab in &mut self.tabs {
            let focused = tab.focused;
            let visible = active == Active::Tab(tab.id);
            for (i, pane) in tab.panes.iter_mut().enumerate() {
                // A flood of output goes in over several frames, so the UI keeps drawing
                let mut fed = 0;
                while fed < FEED_PER_FRAME {
                    let Ok(ev) = pane.handle.events.try_recv() else {
                        break;
                    };
                    match ev {
                        SessionEvent::Data(bytes) => {
                            fed += bytes.len();
                            if let Some(buf) = pane.log.as_mut() {
                                super::logs_ui::record(buf, &bytes);
                                // The first output right away, then every half minute
                                let wait = if pane.log_id.is_none() {
                                    0.0
                                } else {
                                    super::logs_ui::LOG_WRITE_SECS
                                };
                                pane.log_due.get_or_insert(now + wait);
                            }
                            pane.view.feed(&bytes);
                        }
                        SessionEvent::Connected => {
                            pane.state = TabState::Connected;
                            pane.may_retry = true;
                            pane.retries = 0;
                            pane.focus_next = i == focused;
                            if let Some(s) = pane.startup.take() {
                                pane.handle
                                    .send(SessionCommand::Input(snippet_bytes(&s, true)));
                            }
                        }
                        SessionEvent::ExitStatus(code) if code != 0 => {
                            pane.view.notice(&format!("Exited with code {code}."));
                        }
                        SessionEvent::ExitStatus(_) => {}
                        SessionEvent::Stage(st) => pane.stage = Some(st),
                        SessionEvent::Closed(err) => {
                            let was_connected = matches!(pane.state, TabState::Connected);
                            pane.error = err.clone();
                            match &err {
                                Some(e) => pane.view.notice(&format!("Connection closed: {e}")),
                                None => pane.view.notice("Connection closed."),
                            }
                            pane.state = TabState::Closed;
                            let retry = err.is_some()
                                && auto
                                && pane.may_retry
                                && pane.retries < MAX_RETRIES
                                && matches!(pane.kind, PaneKind::Ssh(_));
                            if retry {
                                pane.retry_at = Some(now + retry_delay(pane.retries));
                            }
                            // A failed attempt in a row of attempts is not news, giving up is
                            let drop = if was_connected {
                                Some(if retry {
                                    Ended::LostRetrying
                                } else {
                                    Ended::Lost
                                })
                            } else if retry {
                                None
                            } else {
                                Some(Ended::CouldNotConnect)
                            };
                            if let (true, false, Some(kind)) = (err.is_some(), visible, drop) {
                                dropped.push((tab.id, pane.label.clone(), kind));
                            }
                            if let Some(h) = pane.history.take() {
                                ends.push((h, err));
                            }
                            if let Some(buf) = pane.log.take() {
                                logs.push((
                                    pane_host(pane),
                                    pane.label.clone(),
                                    pane.log_started,
                                    pane.log_id.take(),
                                    buf,
                                ));
                            }
                        }
                        SessionEvent::HostKey {
                            host,
                            port,
                            info,
                            reply,
                        } => asks.push((pane.id, host, port, info, reply)),
                        SessionEvent::Stats(answer) => pane.server.receive(answer, now),
                        SessionEvent::System(text) => {
                            let os = OsHint::detect(&text);
                            if os != OsHint::Unknown {
                                pane.os = os;
                                if let PaneKind::Ssh(id) = &pane.kind {
                                    detected.push((id.clone(), os));
                                }
                            }
                        }
                    }
                }
                if fed >= FEED_PER_FRAME {
                    ctx.request_repaint();
                }
                pane.view.bell = false;
            }
        }
        for (pid, host, port, info, reply) in asks {
            if !self.handle_host_key(PromptSource::Pane(pid), host, port, info, reply)
                && let Some(p) = self
                    .tabs
                    .iter_mut()
                    .flat_map(|t| t.panes.iter_mut())
                    .find(|p| p.id == pid)
            {
                p.view
                    .notice("WARNING: The host key has changed. Connection aborted.");
            }
        }
        for (h, err) in ends {
            self.history_end(&h, err);
        }
        // Only fills in an unknown system, a choice made in the editor stays
        for (id, os) in detected {
            if let Some(h) = self.data.hosts.iter_mut().find(|h| h.id == id)
                && h.os == OsHint::Unknown
            {
                h.os = os;
                self.needs_save = true;
            }
        }
        for (host, label, started, id, buf) in logs {
            self.finish_log(host, &label, started, id, buf);
        }
        for (tab, label, kind) in dropped {
            let group = match kind {
                Ended::LostRetrying => toasts::Group::LostRetrying,
                Ended::Lost => toasts::Group::Lost,
                Ended::CouldNotConnect => toasts::Group::CouldNotConnect,
            };
            self.toast_group(ctx, group, label, Some(tab));
        }
        // Automatic attempts that are due
        let due: Vec<(u64, u64)> = self
            .tabs
            .iter()
            .flat_map(|t| t.panes.iter().map(move |p| (t.id, p)))
            .filter(|(_, p)| p.retry_at.is_some_and(|at| at <= now))
            .map(|(t, p)| (t, p.id))
            .collect();
        for (tab, pane) in due {
            self.reconnect_pane(ctx, rt, tab, pane, true);
        }
        if let Some(next) = self
            .tabs
            .iter()
            .flat_map(|t| t.panes.iter())
            .filter_map(|p| p.retry_at)
            .reduce(f64::min)
        {
            let wait = (next - now).clamp(0.05, RETRY_TICK);
            ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        }
    }

    /// After sleep: attempts that wait start now, forwards too.
    pub(super) fn retry_now(&mut self, now: f64) {
        for p in self.tabs.iter_mut().flat_map(|t| t.panes.iter_mut()) {
            if let Some(at) = p.retry_at.as_mut() {
                *at = at.min(now);
            }
        }
        for f in self.forwards.values_mut() {
            if let Some(at) = f.retry_at.as_mut() {
                *at = at.min(now);
            }
        }
    }

    /// Reconnects a pane and replaces it in the same tab.
    /// `automatic`: counts as another automatic attempt.
    pub(super) fn reconnect_pane(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        tab_id: u64,
        pane_id: u64,
        automatic: bool,
    ) {
        let Some(old) = self
            .tabs
            .iter()
            .find(|t| t.id == tab_id)
            .and_then(|t| t.panes.iter().find(|p| p.id == pane_id))
        else {
            return;
        };
        let retries = old.retries;
        let new = match old.kind.clone() {
            PaneKind::Ssh(hid) if self.data.host(&hid).is_none() => {
                self.toast(ctx, "The host is no longer in the vault.", false);
                self.close_pane(tab_id, pane_id);
                return;
            }
            PaneKind::Ssh(hid) => self.ssh_pane(ctx, rt, &hid),
            PaneKind::Local(shell) => Some(self.local_pane(ctx, Some(shell))),
        };
        // Replace the old pane with the new one in the same tab
        if let Some(mut new) = new
            && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
            && let Some(i) = tab.panes.iter().position(|p| p.id == pane_id)
        {
            if automatic {
                new.may_retry = true;
                new.retries = retries + 1;
                new.focus_next = false;
            }
            let old = std::mem::replace(&mut tab.panes[i], new);
            if !automatic {
                tab.focused = i;
            }
            self.end_pane(old);
            self.drop_prompts(|s| *s != PromptSource::Pane(pane_id));
        }
    }

    /// Keyboard shortcuts in the terminal (with Shift, so Ctrl+letter belongs to the shell).
    pub(super) fn terminal_shortcuts(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        rt: &tokio::runtime::Handle,
    ) {
        let Active::Tab(id) = self.active else { return };
        let cs = Modifiers::CTRL | Modifiers::SHIFT;
        let ca = Modifiers::CTRL | Modifiers::ALT;
        let (
            search,
            snippets,
            split_h,
            split_v,
            broadcast,
            zin,
            zout,
            zreset,
            left,
            right,
            up,
            down,
        ) = ui.input_mut(|i| {
            (
                i.consume_key(cs, Key::F),
                i.consume_key(cs, Key::S),
                i.consume_key(cs, Key::D),
                i.consume_key(cs, Key::E),
                i.consume_key(cs, Key::B),
                i.consume_key(Modifiers::CTRL, Key::Plus)
                    || i.consume_key(Modifiers::CTRL, Key::Equals),
                i.consume_key(Modifiers::CTRL, Key::Minus),
                i.consume_key(Modifiers::CTRL, Key::Num0),
                i.consume_key(ca, Key::ArrowLeft),
                i.consume_key(ca, Key::ArrowRight),
                i.consume_key(ca, Key::ArrowUp),
                i.consume_key(ca, Key::ArrowDown),
            )
        });
        if split_h || split_v {
            self.split_tab(ctx, rt, id, split_v);
        }
        // Like Termius: Ctrl+Alt+B broadcast, Ctrl+Alt+M focus mode, Ctrl+Period snippets
        let (broadcast2, focus_toggle, snippets2) = ui.input_mut(|i| {
            (
                i.consume_key(ca, Key::B),
                i.consume_key(ca, Key::M),
                i.consume_key(Modifiers::CTRL, Key::Period),
            )
        });
        let (broadcast, snippets) = (broadcast || broadcast2, snippets || snippets2);
        let server = ui.input_mut(|i| i.consume_key(cs, Key::I));
        if focus_toggle && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
            tab.focus_mode = !tab.focus_mode;
        }
        let base = self.data.settings.font_size as f32;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if search {
            tab.search = if tab.search.is_some() {
                None
            } else {
                Some(String::new())
            };
        }
        if snippets {
            tab.toggle_snippets();
        }
        if server {
            tab.toggle_server();
        }
        if broadcast && tab.panes.len() > 1 {
            tab.broadcast = !tab.broadcast;
        }
        let z = tab.zoom.unwrap_or(base);
        if zin {
            tab.zoom = Some((z + 1.0).min(ZOOM_MAX));
        }
        if zout {
            tab.zoom = Some((z - 1.0).max(ZOOM_MIN));
        }
        if zreset {
            tab.zoom = None;
        }
        let n = tab.panes.len();
        if n > 1 && (left || right || up || down) {
            let forward = right || down;
            tab.focused = if forward {
                (tab.focused + 1) % n
            } else {
                (tab.focused + n - 1) % n
            };
            tab.focused_pane_mut().focus_next = true;
        }
    }

    pub(super) fn terminal_screen(
        &mut self,
        ctx: &egui::Context,
        ui: &mut egui::Ui,
        id: u64,
        rt: &tokio::runtime::Handle,
    ) {
        let modal_open = self.prompt.is_some() || self.palette.is_some();
        let now = ctx.input(|i| i.time);
        // Terminal text does not move, it only fades in briefly
        let fade = anim::ease_out(anim::progress(
            self.view_since,
            ctx.input(|i| i.time),
            anim::dur::D1,
        ));
        anim::keep_running(ctx, fade);
        let snippets: Vec<(String, String)> = self
            .data
            .snippets
            .iter()
            .map(|s| (s.label.clone(), s.script.clone()))
            .collect();
        // Settings per pane (host theme, tab zoom)
        let Some(tab_ref) = self.tabs.iter().find(|t| t.id == id) else {
            self.active = Active::Vault;
            return;
        };
        let settings: Vec<TermSettings> = tab_ref
            .panes
            .iter()
            .map(|p| {
                let theme = tab_ref.theme.as_deref().or(p.theme.as_deref());
                self.term_settings(theme, tab_ref.zoom)
            })
            .collect();
        let tab = self
            .tabs
            .iter_mut()
            .find(|t| t.id == id)
            .expect("just found");
        for (p, s) in tab.panes.iter_mut().zip(&settings) {
            if p.view.settings() != s {
                p.view.apply_settings(s);
            }
        }

        let mut actions: Vec<TermAction> = Vec::new();
        let waiting: Vec<u64> = self
            .prompt
            .iter()
            .chain(self.prompt_queue.iter())
            .filter_map(|p| match p.source {
                PromptSource::Pane(id) => Some(id),
                _ => None,
            })
            .collect();
        let bg = tab.view_bg();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().outer_margin(egui::Margin {
                left: theme::GAP,
                right: theme::GAP,
                top: 0,
                bottom: theme::GAP,
            }))
            .show(ui, |ui| {
                // Toolbar on the right, like the sidebar in the Termius terminal
                egui::Panel::right(egui::Id::unique(("term-strip", id)))
                    .exact_size(TERM_STRIP_W)
                    .resizable(false)
                    .show_separator_line(false)
                    .frame(
                        super::surface()
                            .inner_margin(egui::Margin::symmetric(6, 10))
                            .outer_margin(egui::Margin {
                                left: theme::GAP,
                                ..Default::default()
                            }),
                    )
                    .show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 6.0;
                        let multi = tab.panes.len() > 1;
                        if widgets::icon_toggle(
                            ui,
                            Icon::Snippets,
                            16.0,
                            "Snippets (Ctrl+Shift+S)",
                            tab.snippets_open,
                        )
                        .clicked()
                        {
                            actions.push(TermAction::ToggleSnippets);
                        }
                        if tab.focused_pane().has_server_state()
                            && widgets::icon_toggle(
                                ui,
                                Icon::Pulse,
                                16.0,
                                "Server overview (Ctrl+Shift+I)",
                                tab.server_open,
                            )
                            .clicked()
                        {
                            actions.push(TermAction::ToggleServer);
                        }
                        if widgets::icon_toggle(
                            ui,
                            Icon::Search,
                            16.0,
                            "Search (Ctrl+Shift+F)",
                            tab.search.is_some(),
                        )
                        .clicked()
                        {
                            actions.push(TermAction::ToggleSearch);
                        }
                        if widgets::icon_button(
                            ui,
                            Icon::SplitH,
                            16.0,
                            "Split side by side (Ctrl+Shift+D)",
                        )
                        .clicked()
                        {
                            actions.push(TermAction::Split { vertical: false });
                        }
                        if widgets::icon_button(
                            ui,
                            Icon::SplitV,
                            16.0,
                            "Split top and bottom (Ctrl+Shift+E)",
                        )
                        .clicked()
                        {
                            actions.push(TermAction::Split { vertical: true });
                        }
                        if multi
                            && widgets::icon_toggle(
                                ui,
                                Icon::Broadcast,
                                16.0,
                                "Broadcast to all panes (Ctrl+Shift+B)",
                                tab.broadcast,
                            )
                            .clicked()
                        {
                            actions.push(TermAction::ToggleBroadcast);
                        }
                        if let PaneKind::Ssh(hid) = &tab.focused_pane().kind
                            && widgets::icon_button(ui, Icon::Folder, 16.0, "SFTP for this host")
                                .clicked()
                        {
                            actions.push(TermAction::OpenSftp(hid.clone()));
                        }
                    });

                if tab.snippets_open {
                    snippet_panel(ui, id, &snippets, &mut actions);
                }
                if tab.server_open {
                    super::server::panel(ui, id, tab.focused_pane_mut(), now);
                }

                if let Some(query) = &mut tab.search {
                    let mut found = None;
                    egui::Panel::top(egui::Id::unique(("term-search", id)))
                        .show_separator_line(false)
                        .frame(
                            super::surface()
                                .inner_margin(egui::Margin::symmetric(12, 8))
                                .outer_margin(egui::Margin {
                                    bottom: theme::GAP,
                                    ..Default::default()
                                }),
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                // Room for the three buttons next to it first
                                let field_w =
                                    (ui.available_width() - 3.0 * 38.0).clamp(60.0, 260.0);
                                let edit = egui::TextEdit::singleline(query)
                                    .hint_text("Search in the terminal")
                                    .desired_width(field_w)
                                    .margin(vec2(10.0, 6.0));
                                let r = ui.add(edit);
                                if !r.has_focus() && query.is_empty() {
                                    r.request_focus();
                                }
                                let (enter, shift, esc) = ui.input(|i| {
                                    (
                                        i.key_pressed(Key::Enter),
                                        i.modifiers.shift,
                                        i.key_pressed(Key::Escape),
                                    )
                                });
                                if r.changed() {
                                    found = Some(true);
                                }
                                if r.lost_focus() && enter {
                                    found = Some(!shift);
                                    r.request_focus();
                                }
                                if widgets::icon_button(ui, Icon::ChevronUp, 14.0, "Previous match")
                                    .clicked()
                                {
                                    found = Some(false);
                                }
                                if widgets::icon_button(ui, Icon::ChevronDown, 14.0, "Next match")
                                    .clicked()
                                {
                                    found = Some(true);
                                }
                                if widgets::icon_button(ui, Icon::Close, 13.0, "Close search")
                                    .clicked()
                                    || esc
                                {
                                    actions.push(TermAction::ToggleSearch);
                                }
                            });
                        });
                    if let Some(forward) = found {
                        let q = query.clone();
                        let pane = tab.focused_pane_mut();
                        if !pane.view.search(&q, forward) && !q.is_empty() {
                            // Reached the end: start over
                            pane.view.clear_selection();
                            pane.view.search(&q, forward);
                        }
                    }
                }

                // Closed cleanly: a thin bar at the bottom. With an error, the card in the pane shows the way out.
                if matches!(tab.state(), TabState::Closed) && tab.focused_pane().error.is_none() {
                    egui::Panel::bottom(egui::Id::unique(("closed", id)))
                        .show_separator_line(false)
                        .frame(
                            super::surface()
                                .inner_margin(egui::Margin::symmetric(16, 10))
                                .outer_margin(egui::Margin {
                                    top: theme::GAP,
                                    ..Default::default()
                                }),
                        )
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 10.0;
                                ui.label(
                                    RichText::new("\u{E7BA}")
                                        .font(theme::icon_font(16.0))
                                        .color(theme::danger()),
                                );
                                ui.label(RichText::new("The connection is closed."));
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if widgets::primary_button(ui, "Reconnect").clicked() {
                                            actions.push(TermAction::Reconnect);
                                        }
                                        if widgets::secondary_button(ui, "Close tab").clicked() {
                                            actions.push(TermAction::CloseTab);
                                        }
                                    },
                                );
                            });
                        });
                }

                // Panes side by side or top to bottom
                ui.multiply_opacity(fade);
                let mut area = ui.available_rect_before_wrap();
                // The panes sit inside a rounded surface; the inset keeps their corners inside it
                ui.painter().rect(
                    area,
                    theme::SURFACE_RADIUS,
                    bg,
                    egui::Stroke::new(1.0, theme::border()),
                    egui::StrokeKind::Inside,
                );
                area = area.shrink(8.0);
                let n = tab.panes.len();
                let gap = if n > 1 { 2.0 } else { 0.0 };
                let mut input_for_all: Vec<u8> = Vec::new();
                let broadcast = tab.broadcast && n > 1;
                // Focus mode: a bar with all panes at the top, below it only the focused one
                let focus_mode = tab.focus_mode && n > 1;
                if focus_mode {
                    let strip =
                        egui::Rect::from_min_size(area.min, vec2(area.width(), FOCUS_STRIP_H));
                    ui.scope_builder(
                        egui::UiBuilder::new().max_rect(strip.shrink2(vec2(10.0, 4.0))),
                        |ui| {
                            egui::ScrollArea::horizontal()
                                .id_salt(("focus-bar", id))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 6.0;
                                        for (i, p) in tab.panes.iter().enumerate() {
                                            let label = format!("{} {}", i + 1, p.label);
                                            let on = i == tab.focused;
                                            let chip = widgets::chip_at_most(ui, &label, on, 200.0);
                                            if chip.clicked() {
                                                actions.push(TermAction::FocusPane(i));
                                            }
                                        }
                                    });
                                });
                        },
                    );
                    area.min.y += FOCUS_STRIP_H;
                }
                for (i, pane) in tab.panes.iter_mut().enumerate() {
                    let focused = i == tab.focused;
                    if focus_mode && !focused {
                        continue;
                    }
                    let r = if focus_mode {
                        area
                    } else {
                        pane_rect(area, n, i, tab.vertical, gap)
                    };
                    let mut clicked = false;
                    ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                        ui.set_clip_rect(r);
                        let mut body = r;
                        if n > 1 {
                            let (h, close) = pane_header(ui, r, pane, focused, broadcast);
                            clicked |= h;
                            if close {
                                actions.push(TermAction::ClosePane(pane.id));
                            }
                            body.min.y += PANE_HEADER_H;
                        }
                        ui.scope_builder(egui::UiBuilder::new().max_rect(body), |ui| {
                            let want_focus = pane.focus_next && !modal_open && focused;
                            if !modal_open && focused {
                                pane.focus_next = false;
                            }
                            // Keys go to the shell only while connected
                            let mut typed = Vec::new();
                            let connected = matches!(pane.state, TabState::Connected);
                            let entries = if focused && connected && !modal_open {
                                let (data, a) = (&self.data, &mut actions);
                                suggestions::update(ui, data, pane, &mut typed, a)
                            } else {
                                pane.list = None;
                                pane.view.preview = None;
                                Vec::new()
                            };
                            let mut out = pane.view.show(ui, want_focus);
                            suggestions::show(ui, body, pane, &entries, &mut typed);
                            out.input.splice(0..0, typed);
                            if connected && !modal_open && self.data.settings.suggest_commands {
                                for c in out.commands.drain(..) {
                                    actions.push(TermAction::RememberCommand(c, pane_host(pane)));
                                }
                            }
                            pane.view.activity = false;
                            if out.clicked {
                                clicked = true;
                            }
                            if out.zoom != 0 {
                                actions.push(TermAction::Zoom(out.zoom));
                            }
                            if let Some(url) = out.open_url.clone() {
                                actions.push(TermAction::OpenUrl(url));
                            }
                            if out.search {
                                actions.push(TermAction::Search);
                            }
                            if let Some(text) = pane.view.pending_paste()
                                && let Some(accept) = paste_card(ui, body, text)
                            {
                                actions.push(TermAction::Paste(pane.id, accept));
                            }
                            if let Some(text) = out.copied {
                                ctx.copy_text(text);
                            }
                            match pane.state {
                                TabState::Connecting => {
                                    if let Some(a) =
                                        connecting_card(ui, body, pane, waiting.contains(&pane.id))
                                    {
                                        clicked = true;
                                        actions.push(a);
                                    }
                                }
                                TabState::Closed if pane.error.is_some() => {
                                    if let Some(a) = problem_card(ui, body, pane, now) {
                                        clicked = true;
                                        actions.push(a);
                                    }
                                }
                                _ => {}
                            }
                            if matches!(pane.state, TabState::Connected) {
                                if let Some((cols, rows)) = out.resize {
                                    pane.handle.send(SessionCommand::Resize { cols, rows });
                                }
                                if !out.input.is_empty() && !modal_open {
                                    if broadcast {
                                        input_for_all.extend_from_slice(&out.input);
                                    } else {
                                        pane.handle.send(SessionCommand::Input(out.input));
                                    }
                                }
                            }
                        });
                    });
                    if clicked {
                        tab.focused = i;
                    }
                }
                if !input_for_all.is_empty() {
                    for p in &tab.panes {
                        if matches!(p.state, TabState::Connected) {
                            p.handle.send(SessionCommand::Input(input_for_all.clone()));
                        }
                    }
                }
            });

        for action in actions {
            self.term_action(ctx, rt, id, action);
        }
    }

    pub(super) fn term_action(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        id: u64,
        action: TermAction,
    ) {
        match action {
            TermAction::Reconnect => {
                let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
                    return;
                };
                let pane_id = tab.focused_pane().id;
                self.reconnect_pane(ctx, rt, id, pane_id, false);
            }
            TermAction::CloseTab => {
                let pane = self
                    .tabs
                    .iter()
                    .find(|t| t.id == id)
                    .map(|t| t.focused_pane().id);
                if let Some(p) = pane {
                    self.close_pane(id, p);
                }
            }
            TermAction::ClosePane(p) => self.close_pane(id, p),
            TermAction::Split { vertical } => self.split_tab(ctx, rt, id, vertical),
            TermAction::ToggleBroadcast => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.broadcast = !t.broadcast;
                }
            }
            TermAction::ToggleSearch => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.search = if t.search.is_some() {
                        None
                    } else {
                        Some(String::new())
                    };
                    t.focused_pane_mut().view.clear_selection();
                    if t.search.is_none() {
                        t.focused_pane_mut().focus_next = true;
                    }
                }
            }
            TermAction::ToggleSnippets => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.toggle_snippets();
                    t.focused_pane_mut().focus_next = true;
                }
            }
            TermAction::ToggleServer => {
                if let Some(t) = self.tabs.iter_mut().find(|t| t.id == id) {
                    t.toggle_server();
                    t.focused_pane_mut().focus_next = true;
                }
            }
            TermAction::RememberCommand(text, host) => {
                if self.data.remember_command(&text, host) {
                    self.save_soon();
                }
            }
            TermAction::ForgetCommand(text) => {
                self.data.forget_command(&text);
                self.save_soon();
            }
            TermAction::Snippet { script, run } => self.send_snippet(id, &script, run),
            TermAction::OpenSftp(hid) => self.request_sftp(ctx, rt, &hid),
            TermAction::EditHost(hid) => self.open_editor(Some(hid)),
            TermAction::CopyDetails(text) => {
                ctx.copy_text(text);
                self.toast(ctx, "Details copied.", true);
            }
            TermAction::Zoom(steps) => {
                let base = self.data.settings.font_size as f32;
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    let z = tab.zoom.unwrap_or(base) + steps as f32;
                    tab.zoom = Some(z.clamp(ZOOM_MIN, ZOOM_MAX));
                }
            }
            TermAction::OpenUrl(url) => {
                if let Err(e) = open_link(&url) {
                    self.toast(ctx, format!("Could not open the link: {e}"), false);
                }
            }
            TermAction::Search => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    tab.search = Some(String::new());
                }
            }
            TermAction::FocusPane(i) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id)
                    && i < tab.panes.len()
                {
                    tab.focused = i;
                    tab.focus_pane();
                }
            }
            TermAction::SnippetAll { script, run } => self.send_snippet_all(&script, run),
            TermAction::CancelRetry(pane) => {
                if let Some(p) = self
                    .tabs
                    .iter_mut()
                    .flat_map(|t| t.panes.iter_mut())
                    .find(|p| p.id == pane)
                {
                    p.retry_at = None;
                    p.may_retry = false;
                    if matches!(p.state, TabState::Connecting) {
                        p.handle.send(SessionCommand::Close);
                    }
                }
            }
            TermAction::Paste(pane, accept) => {
                if let Some(p) = self
                    .tabs
                    .iter_mut()
                    .flat_map(|t| t.panes.iter_mut())
                    .find(|p| p.id == pane)
                {
                    let bytes = p.view.resolve_paste(accept);
                    if !bytes.is_empty() && matches!(p.state, TabState::Connected) {
                        p.handle.send(SessionCommand::Input(bytes));
                    }
                    p.focus_next = true;
                }
            }
        }
    }

    /// Sends a snippet to every open tab (asks once for placeholders).
    pub(super) fn send_snippet_all(&mut self, script: &str, run: bool) {
        let names = portius_core::model::snippet_variables(script);
        if names.is_empty() {
            let ids: Vec<u64> = self.tabs.iter().map(|t| t.id).collect();
            for id in ids {
                self.send_snippet_now(id, script, run);
            }
        } else if let Some(first) = self.tabs.first().map(|t| t.id) {
            self.snippet_fill = Some(super::dialogs::SnippetFill {
                tab: first,
                script: script.to_string(),
                run,
                values: names.into_iter().map(|n| (n, String::new())).collect(),
                all_tabs: true,
            });
        }
    }

    /// Opens a saved workspace as a tab with its panes.
    pub(super) fn open_workspace(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        ws_id: &Id,
    ) {
        let Some(w) = self
            .data
            .workspaces
            .iter()
            .find(|w| &w.id == ws_id)
            .cloned()
        else {
            return;
        };
        let mut panes = Vec::new();
        for p in w.panes.iter().take(MAX_PANES) {
            let pane = match &p.host {
                Some(h) if self.data.host(h).is_some() => self.ssh_pane(ctx, rt, h),
                Some(_) => None,
                None => Some(self.local_pane(ctx, p.local_shell.clone())),
            };
            panes.extend(pane);
        }
        if panes.is_empty() {
            self.toast(ctx, "The hosts of this workspace no longer exist.", false);
            return;
        }
        let first = panes.remove(0);
        self.push_tab(ctx, first);
        if let Some(tab) = self.tabs.last_mut() {
            tab.panes.extend(panes);
            tab.vertical = w.vertical;
            tab.custom_title = Some(w.label.clone());
        }
    }

    /// Saves the panes of a tab as a workspace.
    pub(super) fn workspace_from_tab(
        &self,
        tab_id: u64,
        label: &str,
    ) -> Option<portius_core::model::Workspace> {
        let tab = self.tabs.iter().find(|t| t.id == tab_id)?;
        let panes = tab
            .panes
            .iter()
            .map(|p| match &p.kind {
                PaneKind::Ssh(h) => portius_core::model::WorkspacePane {
                    host: Some(h.clone()),
                    local_shell: None,
                },
                PaneKind::Local(shell) => portius_core::model::WorkspacePane {
                    host: None,
                    local_shell: Some(shell.clone()),
                },
            })
            .collect();
        Some(portius_core::model::Workspace {
            id: Id::new(),
            label: label.to_string(),
            vertical: tab.vertical,
            panes,
        })
    }

    /// Hosts dragged onto a tab: added as more panes.
    pub(super) fn add_hosts_to_tab(
        &mut self,
        ctx: &egui::Context,
        rt: &tokio::runtime::Handle,
        tab_id: u64,
        hosts: &[Id],
    ) {
        for h in hosts {
            let full = self
                .tabs
                .iter()
                .find(|t| t.id == tab_id)
                .is_none_or(|t| t.panes.len() >= MAX_PANES);
            if full {
                self.toast(ctx, format!("At most {MAX_PANES} panes per tab."), false);
                return;
            }
            if let Some(pane) = self.ssh_pane(ctx, rt, h)
                && let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id)
            {
                tab.panes.push(pane);
                tab.focused = tab.panes.len() - 1;
                self.active = Active::Tab(tab_id);
            }
        }
    }

    /// Sends a snippet; with placeholders a dialog asks for the values first.
    pub(super) fn send_snippet(&mut self, tab_id: u64, script: &str, run: bool) {
        let names = portius_core::model::snippet_variables(script);
        if names.is_empty() {
            self.send_snippet_now(tab_id, script, run);
        } else {
            self.snippet_fill = Some(super::dialogs::SnippetFill {
                tab: tab_id,
                script: script.to_string(),
                run,
                values: names.into_iter().map(|n| (n, String::new())).collect(),
                all_tabs: false,
            });
        }
    }

    pub(super) fn send_snippet_now(&mut self, tab_id: u64, script: &str, run: bool) {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == tab_id) else {
            return;
        };
        let bytes = snippet_bytes(script, run);
        let all = tab.broadcast && tab.panes.len() > 1;
        let focused = tab.focused;
        for (i, p) in tab.panes.iter_mut().enumerate() {
            if (all || i == focused) && matches!(p.state, TabState::Connected) {
                p.handle.send(SessionCommand::Input(bytes.clone()));
            }
        }
        tab.focused_pane_mut().focus_next = true;
    }
}

/// What went wrong while connecting, in words for humans.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Problem {
    pub title: &'static str,
    pub hint: &'static str,
    /// Can be fixed in the host editor
    pub fix_in_editor: bool,
}

pub(super) fn classify(err: &str) -> Problem {
    let p = |title, hint, fix_in_editor| Problem {
        title,
        hint,
        fix_in_editor,
    };
    let e = err.to_lowercase();
    if e.contains("could not be started") {
        p(
            "Program not found",
            "Choose another program under Settings › Local terminal.",
            false,
        )
    } else if e.contains("key cannot be opened") {
        p(
            "Key cannot be opened",
            "The passphrase does not match or the format is unknown.",
            true,
        )
    } else if e.contains("no password or key") {
        p(
            "Credentials missing",
            "Enter a password, a key or an identity for the host.",
            true,
        )
    } else if e.contains("login failed") {
        p(
            "Login rejected",
            "User, password or key is wrong. Check the host's credentials.",
            true,
        )
    } else if e.contains("not confirmed") {
        p(
            "Connection canceled",
            "The server key was not confirmed. Portius does not connect without confirmation.",
            false,
        )
    } else if e.contains("timed out") {
        p(
            "Server not responding",
            "Are the address and port right, and can the server be reached?",
            true,
        )
    } else if e.contains("jump host") {
        p(
            "Jump host unreachable",
            "Check the host's jump host and its credentials.",
            true,
        )
    } else if e.contains("connection to") && e.contains("failed") {
        p(
            "Server unreachable",
            "The connection was refused. Is an SSH service running on this port?",
            true,
        )
    } else {
        p(
            "Connection interrupted",
            "The server closed the connection.",
            false,
        )
    }
}

/// Card in the middle of the pane (floating material), never wider than the pane.
fn floating_card<R>(
    ui: &mut egui::Ui,
    body: egui::Rect,
    width: f32,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let w = width.min(body.width() - 16.0).max(0.0);
    // Roughly centered; the cards are at most about 280 points high
    let est = if body.height() < 320.0 { 150.0 } else { 280.0 };
    let top_y = body.min.y + ((body.height() - est) / 2.0).max(8.0);
    let top = pos2(body.center().x - w / 2.0, top_y);
    let rect = egui::Rect::from_min_max(top, pos2(top.x + w, body.max.y - 8.0));
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        widgets::dialog_frame()
            .show(ui, |ui| {
                ui.set_width(w - 48.0);
                add(ui)
            })
            .inner
    })
    .inner
}

/// Too small for a card: the pane shows one line with icon buttons instead.
fn is_tiny(body: egui::Rect) -> bool {
    body.width() < 300.0 || body.height() < 240.0
}

/// The card of a tiny pane: one line of text (all of it on hover) and
/// icon buttons on the right.
fn tiny_card(
    ui: &mut egui::Ui,
    body: egui::Rect,
    text: &str,
    tip: &str,
    buttons: impl FnOnce(&mut egui::Ui),
) {
    let size = vec2((body.width() - 12.0).clamp(0.0, 380.0), 44.0);
    let rect = egui::Rect::from_center_size(body.center(), size);
    ui.scope_builder(egui::UiBuilder::new().max_rect(rect), |ui| {
        egui::Frame::new()
            .fill(theme::popup())
            .stroke(egui::Stroke::new(1.0, theme::border()))
            .corner_radius(10)
            .inner_margin(egui::Margin::symmetric(10, 4))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    let text = |ui: &mut egui::Ui| {
                        widgets::line(ui, RichText::new(text).font(bold_font(13.0)))
                            .on_hover_text(tip);
                    };
                    widgets::row_end(ui, text, buttons);
                });
            });
    });
}

/// Steps while connecting, with the state of each step.
/// Steps while connecting. An automatic attempt can be stopped here.
fn connecting_card(
    ui: &mut egui::Ui,
    body: egui::Rect,
    pane: &Pane,
    waiting: bool,
) -> Option<TermAction> {
    let now = ui.input(|i| i.time);
    ui.ctx()
        .request_repaint_after(std::time::Duration::from_millis(33));
    let (step, on_host) = match &pane.stage {
        None => (0, pane.host.clone()),
        Some(Stage::Reaching { host, .. }) => (0, host.clone()),
        Some(Stage::Verifying { host, .. }) => (1, host.clone()),
        Some(Stage::SigningIn { host, .. }) => (2, host.clone()),
        Some(Stage::StartingShell) => (3, pane.host.clone()),
    };
    if is_tiny(body) {
        let mut action = None;
        let tip = format!("{}:{}", pane.host, pane.port);
        tiny_card(
            ui,
            body,
            &format!("Connecting to {}", pane.label),
            &tip,
            |ui| {
                if pane.retries > 0
                    && widgets::icon_button(ui, Icon::Stop, 14.0, "Do not reconnect").clicked()
                {
                    action = Some(TermAction::CancelRetry(pane.id));
                }
            },
        );
        return action;
    }
    if pane.raw {
        floating_card(ui, body, 380.0, |ui| {
            ui.label(RichText::new(format!("Connecting to {}", pane.label)).font(bold_font(16.0)));
            ui.label(RichText::new(&pane.host).size(12.5).color(theme::muted()));
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(20.0, 22.0), Sense::hover());
                ui.painter()
                    .circle_filled(r.center(), 8.0, theme::accent().gamma_multiply(0.25));
                ui.painter().circle_filled(
                    r.center(),
                    4.0,
                    theme::accent().gamma_multiply(anim::pulse(now)),
                );
                ui.label("Opening connection");
            });
        });
        return None;
    }
    let mut action = None;
    floating_card(ui, body, 380.0, |ui| {
        ui.label(RichText::new(format!("Connecting to {}", pane.label)).font(bold_font(16.0)));
        let via = match pane.hops {
            0 => String::new(),
            1 => ", via a jump host".into(),
            n => format!(", via {n} jump hosts"),
        };
        ui.label(
            RichText::new(format!("{}:{}{via}", pane.host, pane.port))
                .size(12.5)
                .color(theme::muted()),
        );
        ui.add_space(12.0);
        let jump = on_host != pane.host;
        let user = if pane.user.is_empty() {
            String::new()
        } else {
            format!(" as {}", pane.user)
        };
        let steps = [
            if jump {
                format!("Reach jump host {on_host}")
            } else {
                "Reach server".to_string()
            },
            if waiting {
                "Waiting for your confirmation".to_string()
            } else {
                "Check server key".to_string()
            },
            format!("Log in{user}"),
            "Start shell".to_string(),
        ];
        for (i, text) in steps.iter().enumerate() {
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(vec2(20.0, 22.0), Sense::hover());
                let c = r.center();
                if i < step {
                    ui.painter().circle_filled(c, 8.0, theme::success());
                    icons::paint(
                        ui.painter(),
                        icons::square(c, 10.0),
                        Icon::Check,
                        theme::ink_on(theme::success()),
                        theme::success(),
                    );
                } else if i == step {
                    let col = if waiting && i == 1 {
                        theme::brass()
                    } else {
                        theme::accent()
                    };
                    ui.painter().circle_filled(c, 8.0, col.gamma_multiply(0.25));
                    ui.painter()
                        .circle_filled(c, 4.0, col.gamma_multiply(anim::pulse(now)));
                } else {
                    ui.painter()
                        .circle_stroke(c, 7.0, egui::Stroke::new(1.0, theme::border()));
                }
                let color = match i.cmp(&step) {
                    std::cmp::Ordering::Less => theme::muted(),
                    std::cmp::Ordering::Equal if waiting && i == 1 => theme::brass(),
                    std::cmp::Ordering::Equal => theme::text(),
                    std::cmp::Ordering::Greater => theme::muted().gamma_multiply(0.7),
                };
                ui.label(RichText::new(text).color(color));
            });
        }
        if pane.retries > 0 {
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Reconnecting, attempt {} of {MAX_RETRIES}",
                    pane.retries
                ))
                .color(theme::accent()),
            );
            widgets::dialog_buttons(ui, |ui| {
                if widgets::secondary_button(ui, "Do not reconnect").clicked() {
                    action = Some(TermAction::CancelRetry(pane.id));
                }
            });
        }
    });
    action
}

/// Asks before pasting several lines. `Some(true)` = paste.
fn paste_card(ui: &mut egui::Ui, body: egui::Rect, text: &str) -> Option<bool> {
    let lines: Vec<&str> = text.lines().collect();
    let mut answer = None;
    let title = if lines.len() > 1 {
        format!("Paste {} lines?", lines.len())
    } else {
        "Paste text with a line break?".to_string()
    };
    if is_tiny(body) {
        let tip = "Every line break runs the line right away. Enter pastes, Esc cancels.";
        tiny_card(ui, body, &title, tip, |ui| {
            if widgets::icon_button(ui, Icon::Close, 13.0, "Cancel").clicked() {
                answer = Some(false);
            }
            if widgets::icon_button(ui, Icon::Paste, 14.0, "Paste").clicked() {
                answer = Some(true);
            }
        });
        return answer;
    }
    floating_card(ui, body, 520.0, |ui| {
        widgets::dialog_header(ui, Icon::Paste, theme::icon_tile(), &title);
        ui.label(
            RichText::new("Every line break runs the line right away. Check the text first.")
                .color(theme::text()),
        );
        ui.add_space(8.0);
        egui::Frame::new()
            .fill(theme::field())
            .corner_radius(8)
            .inner_margin(egui::Margin::same(10))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for l in lines.iter().take(6) {
                    let shown = validate::sanitize_display(l);
                    ui.add(
                        egui::Label::new(RichText::new(shown).monospace().size(12.0)).truncate(),
                    );
                }
                if lines.len() > 6 {
                    ui.label(
                        RichText::new(format!("… and {} more", lines.len() - 6))
                            .size(12.0)
                            .color(theme::muted()),
                    );
                }
            });
        ui.label(
            RichText::new("Enter pastes, Esc cancels.")
                .size(12.0)
                .color(theme::muted()),
        );
        widgets::dialog_buttons(ui, |ui| {
            if widgets::primary_button(ui, "Paste").clicked() {
                answer = Some(true);
            }
            if widgets::secondary_button(ui, "Cancel").clicked() {
                answer = Some(false);
            }
        });
    });
    answer
}

/// Opens a link in the default browser. Only http and https, without spaces or quotes.
fn open_link(url: &str) -> std::io::Result<()> {
    let ok = (url.starts_with("https://") || url.starts_with("http://"))
        && url.chars().all(|c| c.is_ascii_graphic() && c != '"');
    if !ok {
        return Err(std::io::Error::other("not a valid link"));
    }
    #[cfg(test)]
    {
        OPENED.with(|o| o.borrow_mut().push(url.to_string()));
        Ok(())
    }
    #[cfg(not(test))]
    {
        crate::platform::open(url.as_ref())
    }
}

#[cfg(test)]
thread_local! {
    /// Links opened in tests (instead of the browser)
    pub(super) static OPENED: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Error as a card: what happened, what you can do.
fn problem_card(ui: &mut egui::Ui, body: egui::Rect, pane: &Pane, now: f64) -> Option<TermAction> {
    let err = pane.error.clone().unwrap_or_default();
    let problem = classify(&err);
    let mut action = None;
    let edit = match &pane.kind {
        PaneKind::Ssh(id) if problem.fix_in_editor => Some(id.clone()),
        _ => None,
    };
    if is_tiny(body) {
        tiny_card(ui, body, problem.title, problem.hint, |ui| {
            let more = widgets::icon_button(ui, Icon::ChevronDown, 14.0, "More actions");
            egui::Popup::menu(&more).show(|ui| {
                if let Some(id) = &edit
                    && widgets::menu_item(ui, Some(Icon::Edit), "Edit host", false).clicked()
                {
                    action = Some(TermAction::EditHost(id.clone()));
                }
                if widgets::menu_item(ui, Some(Icon::Copy), "Copy details", false).clicked() {
                    action = Some(TermAction::CopyDetails(err.clone()));
                }
                if pane.retry_at.is_some()
                    && widgets::menu_item(ui, Some(Icon::Stop), "Do not reconnect", false).clicked()
                {
                    action = Some(TermAction::CancelRetry(pane.id));
                }
                if widgets::menu_item(ui, Some(Icon::Close), "Close tab", true).clicked() {
                    action = Some(TermAction::CloseTab);
                }
            });
            if widgets::icon_button(ui, Icon::Refresh, 14.0, "Reconnect").clicked() {
                action = Some(TermAction::Reconnect);
            }
        });
        return action;
    }
    // In small panes (split view) only the essentials
    let compact = body.height() < 320.0;
    floating_card(ui, body, 640.0, |ui| {
        if compact {
            ui.label(RichText::new(problem.title).font(bold_font(15.0)));
        } else {
            widgets::dialog_header(ui, Icon::Warning, theme::danger_bg(), problem.title);
        }
        ui.label(RichText::new(problem.hint).color(theme::text()));
        if let Some(at) = pane.retry_at {
            let secs = (at - now).ceil().max(0.0) as u32;
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(250));
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!(
                    "Retrying in {secs} s (attempt {} of {MAX_RETRIES})",
                    pane.retries + 1
                ))
                .color(theme::accent()),
            );
        }
        if !compact {
            ui.add_space(8.0);
            let text = validate::sanitize_display(&err);
            widgets::lines(ui, &text, FontId::monospace(11.5), theme::muted(), 4);
        } else {
            ui.add_space(-12.0);
        }
        widgets::dialog_buttons(ui, |ui| {
            if widgets::primary_button(ui, "Reconnect").clicked() {
                action = Some(TermAction::Reconnect);
            }
            if let Some(id) = &edit
                && widgets::secondary_button(ui, "Edit host").clicked()
            {
                action = Some(TermAction::EditHost(id.clone()));
            }
            if widgets::secondary_button(ui, "Copy details").clicked() {
                action = Some(TermAction::CopyDetails(err.clone()));
            }
            if pane.retry_at.is_some()
                && widgets::secondary_button(ui, "Do not reconnect").clicked()
            {
                action = Some(TermAction::CancelRetry(pane.id));
            }
            if widgets::secondary_button(ui, "Close tab").clicked() {
                action = Some(TermAction::CloseTab);
            }
        });
    });
    action
}

/// Height of the pane bar in focus mode.
const FOCUS_STRIP_H: f32 = 38.0;

/// Rectangle of pane `i` of `n`.
pub(super) fn pane_rect(
    area: egui::Rect,
    n: usize,
    i: usize,
    vertical: bool,
    gap: f32,
) -> egui::Rect {
    // From five panes on, a grid; the last row shares the full width
    if n > 4 {
        let cols = (n as f32).sqrt().ceil() as usize;
        let rows = n.div_ceil(cols);
        let row = i / cols;
        let in_row = if row + 1 == rows {
            n - cols * (rows - 1)
        } else {
            cols
        };
        let col = i - row * cols;
        let h = (area.height() - gap * (rows as f32 - 1.0)) / rows as f32;
        let w = (area.width() - gap * (in_row as f32 - 1.0)) / in_row as f32;
        let x = area.min.x + col as f32 * (w + gap);
        let y = area.min.y + row as f32 * (h + gap);
        return egui::Rect::from_min_size(pos2(x, y), vec2(w, h));
    }
    let n = n.max(1) as f32;
    let i = i as f32;
    if vertical {
        let h = (area.height() - gap * (n - 1.0)) / n;
        let y = area.min.y + i * (h + gap);
        egui::Rect::from_min_size(pos2(area.min.x, y), vec2(area.width(), h))
    } else {
        let w = (area.width() - gap * (n - 1.0)) / n;
        let x = area.min.x + i * (w + gap);
        egui::Rect::from_min_size(pos2(x, area.min.y), vec2(w, area.height()))
    }
}

/// Header of a pane in split view: name, state, close.
/// Returns (clicked, close).
fn pane_header(
    ui: &mut egui::Ui,
    r: egui::Rect,
    pane: &Pane,
    focused: bool,
    broadcast: bool,
) -> (bool, bool) {
    let head = egui::Rect::from_min_size(r.min, vec2(r.width(), PANE_HEADER_H));
    let resp = ui.interact(
        head,
        egui::Id::unique(("pane-head", pane.id)),
        Sense::click(),
    );
    let bg = if focused {
        theme::selected()
    } else {
        theme::panel()
    };
    let p = ui.painter();
    p.rect_filled(head, 0.0, bg);
    if focused {
        p.rect_filled(
            egui::Rect::from_min_size(head.left_bottom() - vec2(0.0, 2.0), vec2(head.width(), 2.0)),
            0.0,
            if broadcast {
                theme::warning()
            } else {
                theme::accent()
            },
        );
    }
    let dot = match pane.state {
        TabState::Connecting => theme::warning(),
        TabState::Connected => theme::success(),
        TabState::Closed => theme::danger(),
    };
    p.circle_filled(pos2(head.min.x + 12.0, head.center().y), 4.0, dot);
    let title = pane
        .view
        .title
        .clone()
        .unwrap_or_else(|| pane.label.clone());
    let shown = widgets::elide(ui, &title, FontId::proportional(13.0), head.width() - 60.0);
    p.text(
        pos2(head.min.x + 24.0, head.center().y),
        Align2::LEFT_CENTER,
        shown,
        FontId::proportional(13.0),
        if focused {
            theme::text()
        } else {
            theme::muted()
        },
    );
    widgets::describe_toggle(&resp, &format!("Pane: {title}"), focused);
    let close_rect = icons::square(pos2(head.max.x - 14.0, head.center().y), 20.0);
    let close = ui.interact(
        close_rect,
        egui::Id::unique(("pane-close", pane.id)),
        Sense::click(),
    );
    let h = anim::hover(ui.ctx(), close.id, close.hovered());
    if h > 0.0 {
        ui.painter().rect_filled(
            close_rect,
            5.0,
            anim::lerp_color(Color32::TRANSPARENT, theme::border(), h),
        );
    }
    icons::paint(
        ui.painter(),
        icons::square(close_rect.center(), 12.0),
        Icon::Close,
        theme::muted(),
        bg,
    );
    widgets::describe(&close, egui::Role::Button, &format!("Close pane: {title}"));
    let closed = close.on_hover_text("Close pane").clicked();
    (resp.clicked(), closed)
}

/// Snippet bar on the right of the terminal.
fn snippet_panel(
    ui: &mut egui::Ui,
    tab_id: u64,
    snippets: &[(String, String)],
    actions: &mut Vec<TermAction>,
) {
    egui::Panel::right(egui::Id::unique(("term-snippets", tab_id)))
        .exact_size(SNIPPET_PANEL_W)
        .resizable(false)
        .show_separator_line(false)
        .frame(
            super::surface()
                .inner_margin(egui::Margin::same(14))
                .outer_margin(egui::Margin {
                    left: theme::GAP,
                    ..Default::default()
                }),
        )
        .show(ui, |ui| {
            ui.label(RichText::new("Snippets").font(bold_font(15.0)));
            ui.add_space(8.0);
            if snippets.is_empty() {
                ui.label(
                    RichText::new("No snippets yet. Create them in the vault under Snippets.")
                        .color(theme::muted()),
                );
                return;
            }
            egui::ScrollArea::vertical()
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    for (label, script) in snippets {
                        egui::Frame::new()
                            .fill(theme::card())
                            .corner_radius(theme::RADIUS)
                            .inner_margin(10)
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.label(RichText::new(label).font(bold_font(13.5)));
                                let first = script.lines().next().unwrap_or_default();
                                let first = widgets::cap(first, widgets::MAX_TITLE);
                                let w = ui.available_width();
                                ui.label(
                                    RichText::new(widgets::elide(
                                        ui,
                                        first,
                                        FontId::monospace(12.0),
                                        w,
                                    ))
                                    .monospace()
                                    .size(12.0)
                                    .color(theme::muted()),
                                );
                                ui.horizontal(|ui| {
                                    if widgets::button(ui, Kind::Secondary, "Paste", None, true)
                                        .on_hover_text(format!("{label}: paste without running"))
                                        .clicked()
                                    {
                                        actions.push(TermAction::Snippet {
                                            script: script.clone(),
                                            run: false,
                                        });
                                    }
                                    if widgets::button(ui, Kind::Primary, "Run", None, true)
                                        .on_hover_text(format!("{label}: run"))
                                        .clicked()
                                    {
                                        actions.push(TermAction::Snippet {
                                            script: script.clone(),
                                            run: true,
                                        });
                                    }
                                });
                                if widgets::button(ui, Kind::Secondary, "In all tabs", None, true)
                                    .on_hover_text(format!("{label}: run in all open tabs"))
                                    .clicked()
                                {
                                    actions.push(TermAction::SnippetAll {
                                        script: script.clone(),
                                        run: true,
                                    });
                                }
                                ui.horizontal(|_| {});
                            });
                        ui.add_space(6.0);
                    }
                });
        });
}

/// Connection tab: colored host icon and name; green when active, like Termius.
/// `grow` (0..1) lets a new tab grow in.
/// Returns the response and "close clicked".
pub(super) fn session_tab(
    ui: &mut egui::Ui,
    tab: &SessionTab,
    title: &str,
    selected: bool,
    width: f32,
    grow: f32,
) -> (egui::Response, bool) {
    // Dragging reorders the tabs
    let (rect, resp) = ui.allocate_exact_size(vec2(width * grow, PILL_H), Sense::click_and_drag());
    let ctx = ui.ctx().clone();
    let hovered = resp.hovered();
    let h = anim::hover(&ctx, resp.id, hovered);
    let s = anim::select(&ctx, resp.id, selected);
    let mut p = ui.painter().with_clip_rect(rect.intersect(ui.clip_rect()));
    p.multiply_opacity(grow);
    let idle = anim::lerp_color(theme::tab(), theme::pill_hover(), h);
    let bg = anim::lerp_color(idle, theme::tab_active(), s);
    let round = (PILL_H / 2.0) as u8;
    p.rect_filled(rect, round, bg);
    p.rect_stroke(
        rect,
        round,
        egui::Stroke::new(1.0, theme::border()),
        egui::StrokeKind::Inside,
    );
    // Icon: tile in the color of the OS, green when active
    let icon_rect = icons::square(pos2(rect.min.x + 20.0, rect.center().y), 24.0);
    let tile = anim::lerp_color(os_color(tab.os()), theme::tab_active(), s);
    let glyph = anim::lerp_color(
        theme::ink_on(os_color(tab.os())),
        theme::tab_active_text(),
        s,
    );
    p.rect_filled(icon_rect, 12.0, tile);
    let icon = if tab.is_local() {
        Icon::Terminal
    } else {
        os_icon(tab.os())
    };
    icons::paint(
        &p,
        icons::square(icon_rect.center(), 14.0),
        icon,
        glyph,
        tile,
    );
    // State: pulsing yellow while connecting, red when closed
    let now = ctx.input(|i| i.time);
    let dot = match tab.state() {
        TabState::Connecting => {
            // Something is working: a calm breath, the only endless animation
            ctx.request_repaint_after(std::time::Duration::from_millis(33));
            Some(theme::warning().gamma_multiply(anim::pulse(now)))
        }
        TabState::Closed => Some(theme::danger()),
        TabState::Connected if tab.broadcast && tab.panes.len() > 1 => Some(theme::warning()),
        // New output in a tab that is not visible right now
        TabState::Connected if !selected && tab.panes.iter().any(|p| p.view.activity) => {
            Some(theme::accent())
        }
        TabState::Connected => None,
    };
    if let Some(c) = dot {
        p.circle_filled(icon_rect.right_top() + vec2(-1.0, 1.0), 4.0, bg);
        p.circle_filled(icon_rect.right_top() + vec2(-1.0, 1.0), 3.0, c);
    }
    let close_t = h.max(s);
    let font = FontId::proportional(15.0);
    let text_x = icon_rect.max.x + 10.0;
    let max_w = rect.max.x - text_x - 12.0 - 18.0 * close_t;
    let shown_title = widgets::elide(ui, title, font.clone(), max_w.max(0.0));
    let fg = anim::lerp_color(
        anim::lerp_color(theme::pill_text(), theme::text(), h * 0.6),
        theme::tab_active_text(),
        s,
    );
    p.text(
        pos2(text_x, rect.center().y),
        Align2::LEFT_CENTER,
        &shown_title,
        font,
        fg,
    );
    let mut closed = false;
    if close_t > 0.01 && grow > 0.9 {
        let cr = icons::square(pos2(rect.max.x - 17.0, rect.center().y), 20.0);
        let cresp = ui.interact(cr, resp.id.with("close"), Sense::click());
        let ch = anim::hover(&ctx, cresp.id, cresp.hovered());
        if ch > 0.0 {
            p.rect_filled(
                cr,
                5.0,
                anim::lerp_color(Color32::TRANSPARENT, theme::border(), ch),
            );
        }
        icons::paint(
            &p,
            icons::square(cr.center(), 13.0),
            Icon::Close,
            fg.gamma_multiply(close_t),
            bg,
        );
        widgets::describe(&cresp, egui::Role::Button, &format!("Close tab: {title}"));
        closed = cresp.on_hover_text("Close tab (Ctrl+Shift+W)").clicked();
    }
    widgets::focus_ring(ui, &resp, round);
    widgets::describe_toggle(&resp, title, selected);
    let resp = resp
        .on_hover_text(tab.hover_text())
        .on_hover_cursor(egui::CursorIcon::PointingHand);
    (resp, closed)
}

/// Width of the connection tabs: fixed like Termius, narrower with many tabs.
/// How many tabs fit into `free` at their smallest width.
pub(super) fn tabs_that_fit(free: f32, gap: f32) -> usize {
    ((free + gap) / (TAB_MIN_W + gap)).floor().max(1.0) as usize
}

/// Which tabs are shown in the bar and which go into the overflow menu. The
/// active tab is always shown, in the last place if it would not fit.
pub(super) fn tab_split(
    count: usize,
    active: Option<usize>,
    fit: usize,
) -> (Vec<usize>, Vec<usize>) {
    if count <= fit {
        return ((0..count).collect(), Vec::new());
    }
    let fit = fit.max(1);
    let mut shown: Vec<usize> = (0..fit).collect();
    if let Some(a) = active.filter(|&a| a >= fit) {
        shown[fit - 1] = a;
    }
    let hidden = (0..count).filter(|i| !shown.contains(i)).collect();
    (shown, hidden)
}

pub(super) fn session_tab_width(free: f32, count: usize, gap: f32) -> f32 {
    if count == 0 {
        return TAB_MAX_W;
    }
    let per = (free - gap * (count as f32 - 1.0)) / count as f32;
    per.clamp(TAB_MIN_W, TAB_MAX_W)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn panes_fill_the_area_without_overlap() {
        let area = egui::Rect::from_min_size(pos2(0.0, 0.0), vec2(1000.0, 600.0));
        for vertical in [false, true] {
            for n in 1..=MAX_PANES {
                let rects: Vec<_> = (0..n)
                    .map(|i| pane_rect(area, n, i, vertical, 2.0))
                    .collect();
                for (i, a) in rects.iter().enumerate() {
                    assert!(area.expand(0.01).contains_rect(*a), "{n} {vertical}: {a:?}");
                    for b in rects.iter().skip(i + 1) {
                        assert!(!a.shrink(0.01).intersects(b.shrink(0.01)), "overlap");
                    }
                }
                let last = rects.last().unwrap();
                let end = if vertical { last.max.y } else { last.max.x };
                let full = if vertical { area.max.y } else { area.max.x };
                assert!((end - full).abs() < 0.01, "fills up to the edge");
            }
        }
    }

    #[test]
    fn errors_are_explained_in_plain_words() {
        let c = |e: &str| classify(e).title;
        assert_eq!(
            c("Login failed: wrong user, password or key."),
            "Login rejected"
        );
        assert!(classify("Login failed: x").fix_in_editor);
        assert_eq!(c("Timed out connecting to a:22"), "Server not responding");
        assert_eq!(
            c("Connection to a:22 failed: refused"),
            "Server unreachable"
        );
        assert_eq!(c("Jump host b:22: Login failed"), "Login rejected");
        assert_eq!(
            c("Jump host b:22: Connection to b:22 failed"),
            "Jump host unreachable"
        );
        assert_eq!(c("The host key was not confirmed."), "Connection canceled");
        assert!(!classify("The host key was not confirmed.").fix_in_editor);
        assert_eq!(
            c("PowerShell 7 could not be started: x"),
            "Program not found"
        );
        assert_eq!(
            c("The key cannot be opened (wrong passphrase or unknown format)."),
            "Key cannot be opened"
        );
        assert_eq!(
            c("No password or key is set for this connection."),
            "Credentials missing"
        );
        assert_eq!(c("something"), "Connection interrupted");
    }

    #[test]
    fn snippets_become_keystrokes() {
        assert_eq!(snippet_bytes("ls -la", true), b"ls -la\r");
        assert_eq!(snippet_bytes("a\nb\n", true), b"a\rb\r");
        assert_eq!(snippet_bytes("a\r\nb", true), b"a\rb\r");
        assert_eq!(snippet_bytes("echo x\n", false), b"echo x");
        assert_eq!(snippet_bytes("echo x", false), b"echo x");
    }

    #[test]
    fn session_tabs_are_fixed_width_until_space_runs_out() {
        assert_eq!(session_tab_width(1000.0, 0, 10.0), TAB_MAX_W);
        assert_eq!(session_tab_width(1000.0, 2, 10.0), TAB_MAX_W);
        let w = session_tab_width(500.0, 4, 10.0);
        assert!((w - 117.5).abs() < 0.01);
        assert_eq!(session_tab_width(300.0, 10, 10.0), TAB_MIN_W);
    }

    #[test]
    fn tabs_that_do_not_fit_go_into_the_overflow_menu() {
        assert_eq!(tab_split(3, Some(1), 5), (vec![0, 1, 2], vec![]));
        assert_eq!(tab_split(6, Some(1), 4), (vec![0, 1, 2, 3], vec![4, 5]));
        // The active tab takes the last place when it would be hidden
        assert_eq!(tab_split(6, Some(5), 4), (vec![0, 1, 2, 5], vec![3, 4]));
        assert_eq!(tab_split(6, None, 0), (vec![0], vec![1, 2, 3, 4, 5]));
        let n = tabs_that_fit(1000.0, 8.0);
        assert!(n as f32 * TAB_MIN_W + (n - 1) as f32 * 8.0 <= 1000.0);
        assert!((n + 1) as f32 * TAB_MIN_W + n as f32 * 8.0 > 1000.0);
    }
}
