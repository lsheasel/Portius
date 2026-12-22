//! Data model of the vault.

use crate::known_hosts::KnownHosts;
use crate::secret::Secret;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

/// Current version of the data model (not of the file), saved as `version`.
/// Raise it when an older app would lose data by saving the vault: a vault
/// with a higher version is refused (see `store::StoreError::NewerVersion`).
pub const DATA_VERSION: u32 = 1;
pub const DEFAULT_SSH_PORT: u16 = 22;
pub const DEFAULT_TELNET_PORT: u16 = 23;
/// Depth at which a group chain counts as a loop.
const MAX_GROUP_DEPTH: usize = 32;
/// Maximum number of jump hosts in front of a host.
pub const MAX_JUMPS: usize = 8;

/// Why the chain of jump hosts cannot be built.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum JumpError {
    #[error("The jump hosts point to each other in a loop.")]
    Loop,
    #[error("A jump host is no longer in the vault.")]
    Missing,
    #[error("Too many jump hosts in a row (at most 8).")]
    TooLong,
}

/// Random ID of 16 bytes, hex encoded (32 characters).
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct Id(String);

impl Id {
    pub fn new() -> Self {
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).expect("system random number generator");
        Self(b.iter().map(|x| format!("{x:02x}")).collect())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl Default for Id {
    fn default() -> Self {
        Self::new()
    }
}

impl TryFrom<String> for Id {
    type Error = String;
    fn try_from(s: String) -> Result<Self, String> {
        if s.len() == 32
            && s.bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        {
            Ok(Self(s))
        } else {
            Err("invalid ID".into())
        }
    }
}

impl From<Id> for String {
    fn from(id: Id) -> String {
        id.0
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Ssh,
    /// Unencrypted, only for old devices on your own network
    Telnet,
    /// Serial interface (COM port), e.g. for switches
    Serial,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProxyKind {
    #[default]
    Socks5,
    /// HTTP CONNECT
    Http,
}

/// Proxy that the first connection goes through.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Proxy {
    pub kind: ProxyKind,
    pub host: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<Secret>,
}

/// Environment variable set when connecting (like SendEnv).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnvVar {
    pub name: String,
    pub value: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Parity {
    #[default]
    None,
    Odd,
    Even,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FlowControl {
    #[default]
    None,
    /// RTS/CTS
    Hardware,
    /// XON/XOFF
    Software,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SerialSettings {
    /// e.g. "COM3"
    pub port: String,
    pub baud: u32,
    /// 5 to 8
    pub data_bits: u8,
    /// 1 or 2
    pub stop_bits: u8,
    pub parity: Parity,
    pub flow: FlowControl,
}

impl Default for SerialSettings {
    fn default() -> Self {
        Self {
            port: String::new(),
            baud: 9600,
            data_bits: 8,
            stop_bits: 1,
            parity: Parity::None,
            flow: FlowControl::None,
        }
    }
}

/// Settings a group passes down to its hosts. `None` means "inherit".
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionSettings {
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<Secret>,
    pub key: Option<Id>,
    pub identity: Option<Id>,
    pub jump_host: Option<Id>,
    pub agent_forwarding: Option<bool>,
    pub startup_snippet: Option<Id>,
    pub theme: Option<String>,
    /// Proxy for the first connection
    pub proxy: Option<Proxy>,
    /// Environment variables; own ones win when the name is the same
    pub env: Vec<EnvVar>,
}

impl ConnectionSettings {
    /// Fills empty fields from `parent`. Own values win.
    fn inherit_from(&mut self, parent: &ConnectionSettings) {
        macro_rules! fill {
            ($($f:ident),*) => { $( if self.$f.is_none() { self.$f = parent.$f.clone(); } )* };
        }
        fill!(
            port,
            username,
            password,
            key,
            identity,
            jump_host,
            agent_forwarding,
            startup_snippet,
            theme,
            proxy
        );
        for v in &parent.env {
            if !self.env.iter().any(|e| e.name == v.name) {
                self.env.push(v.clone());
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub id: Id,
    pub name: String,
    #[serde(default)]
    pub parent: Option<Id>,
    #[serde(default)]
    pub settings: ConnectionSettings,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OsHint {
    #[default]
    Unknown,
    Linux,
    Ubuntu,
    Debian,
    Centos,
    Redhat,
    Fedora,
    Arch,
    Alpine,
    Windows,
    Freebsd,
    Macos,
}

/// Command that tells which system a server runs: `/etc/os-release` on Linux and
/// FreeBSD, `uname -s` on macOS and older systems, `ver` on Windows (cmd).
pub const OS_PROBE: &str = "cat /etc/os-release 2>/dev/null || uname -s 2>/dev/null || ver";

impl OsHint {
    /// Reads the output of [`OS_PROBE`].
    pub fn detect(output: &str) -> OsHint {
        let value = |key: &str| {
            output.lines().find_map(|l| {
                let v = l.trim().strip_prefix(key)?.strip_prefix('=')?;
                Some(v.trim().trim_matches(['"', '\'']).to_ascii_lowercase())
            })
        };
        let id = value("ID").unwrap_or_default();
        let like = value("ID_LIKE").unwrap_or_default();
        for word in std::iter::once(id.as_str()).chain(like.split_whitespace()) {
            let os = match word {
                "ubuntu" => OsHint::Ubuntu,
                "debian" | "raspbian" => OsHint::Debian,
                "centos" => OsHint::Centos,
                "rhel" | "rocky" | "almalinux" | "ol" => OsHint::Redhat,
                "fedora" => OsHint::Fedora,
                "arch" | "manjaro" | "endeavouros" => OsHint::Arch,
                "alpine" => OsHint::Alpine,
                "freebsd" => OsHint::Freebsd,
                _ => continue,
            };
            return os;
        }
        let first = output
            .lines()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .unwrap_or("");
        if output.contains("Microsoft Windows") {
            OsHint::Windows
        } else if first == "Darwin" {
            OsHint::Macos
        } else if first == "FreeBSD" {
            OsHint::Freebsd
        } else if first == "Linux" || !id.is_empty() {
            OsHint::Linux
        } else {
            OsHint::Unknown
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Host {
    pub id: Id,
    pub label: String,
    pub address: String,
    #[serde(default)]
    pub group: Option<Id>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub os: OsHint,
    #[serde(default)]
    pub settings: ConnectionSettings,
    /// Free-form notes (e.g. "Maintenance on Sundays")
    #[serde(default)]
    pub notes: String,
    #[serde(default)]
    pub protocol: Protocol,
    /// Only for `Protocol::Serial`
    #[serde(default)]
    pub serial: Option<SerialSettings>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Identity {
    pub id: Id,
    pub label: String,
    pub username: String,
    #[serde(default)]
    pub password: Option<Secret>,
    #[serde(default)]
    pub key: Option<Id>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshKey {
    pub id: Id,
    pub label: String,
    pub private_openssh: Secret,
    pub public_openssh: String,
    #[serde(default)]
    pub passphrase: Option<Secret>,
    /// OpenSSH certificate for the key ("ssh-ed25519-cert-v01@openssh.com ...")
    #[serde(default)]
    pub certificate: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub id: Id,
    pub label: String,
    pub script: String,
    /// Package (folder); empty = no package
    #[serde(default)]
    pub package: String,
    /// Remembered hosts for running on several hosts
    #[serde(default)]
    pub targets: Vec<Id>,
}

/// A pane in a workspace template.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspacePane {
    /// Host; None = local terminal
    pub host: Option<Id>,
    /// Program of the local terminal (only without a host)
    #[serde(default)]
    pub local_shell: Option<String>,
}

/// Saved layout of several terminals in one tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: Id,
    pub label: String,
    #[serde(default)]
    pub vertical: bool,
    pub panes: Vec<WorkspacePane>,
}

/// Recording of a session (the content is stored encrypted in its own file).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogEntry {
    pub id: Id,
    pub host: Option<Id>,
    pub label: String,
    pub started_unix: u64,
    #[serde(default)]
    pub ended_unix: Option<u64>,
    #[serde(default)]
    pub bytes: u64,
    /// Bookmarked: not replaced by the next session
    #[serde(default)]
    pub bookmarked: bool,
    #[serde(default)]
    pub comment: String,
}

/// Placeholders in a snippet's script: `{{name}}`. In order of first
/// appearance, without duplicates. Names are letters, digits, `_`, `-` and
/// spaces; everything else stays text.
pub fn snippet_variables(script: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = script;
    while let Some(start) = rest.find("{{") {
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else { break };
        let name = after[..end].trim();
        let ok = !name.is_empty()
            && name.len() <= 40
            && name
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ' '));
        if ok {
            if !out.iter().any(|n| n == name) {
                out.push(name.to_string());
            }
            rest = &after[end + 2..];
        } else {
            rest = after;
        }
    }
    out
}

/// Fills in values for the placeholders. Unknown placeholders are left as they are.
pub fn fill_snippet(script: &str, values: &[(String, String)]) -> String {
    let mut out = script.to_string();
    for (name, value) in values {
        for pattern in [format!("{{{{{name}}}}}"), format!("{{{{ {name} }}}}")] {
            out = out.replace(&pattern, value);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ForwardKind {
    Local,
    Remote,
    Dynamic,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PortForward {
    pub id: Id,
    pub label: String,
    pub host: Id,
    pub kind: ForwardKind,
    pub bind_address: String,
    pub bind_port: u16,
    #[serde(default)]
    pub destination_host: String,
    #[serde(default)]
    pub destination_port: u16,
}

/// Maximum number of entries in the connection history (the oldest drop out).
pub const MAX_HISTORY: usize = 500;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HistoryOutcome {
    /// Still running or closed cleanly
    Ok,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryEntry {
    pub id: Id,
    /// Host in the vault, if it (still) exists
    #[serde(default)]
    pub host: Option<Id>,
    pub label: String,
    pub address: String,
    pub port: u16,
    #[serde(default)]
    pub username: String,
    /// "ssh", "sftp" or "local"
    pub kind: String,
    pub started_unix: u64,
    #[serde(default)]
    pub ended_unix: Option<u64>,
    pub outcome: HistoryOutcome,
    /// Error message, without secrets
    #[serde(default)]
    pub error: Option<String>,
}

/// Order of the hosts in the overview.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HostSort {
    #[default]
    Name,
    /// Most recently connected first
    Recent,
    Address,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CursorStyle {
    #[default]
    Block,
    Beam,
    Underline,
}

/// App settings (stored in the vault too).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    /// Name of the app design (see the UI), apart from the terminal theme
    pub design: String,
    /// Name of the terminal theme (see the UI)
    pub terminal_theme: String,
    /// Terminal font size in points
    pub font_size: u8,
    /// Lines in the terminal scrollback
    pub scrollback: u32,
    pub cursor_style: CursorStyle,
    pub cursor_blink: bool,
    pub copy_on_select: bool,
    /// Right click pastes when nothing is selected (otherwise menu)
    pub right_click_paste: bool,
    /// Ask before pasting several lines
    pub paste_warning: bool,
    pub auto_reconnect: bool,
    /// Lock automatically after this many minutes without input, 0 = never
    pub auto_lock_minutes: u32,
    pub keep_history: bool,
    /// Program for the local terminal (empty = PowerShell)
    pub local_shell: String,
    /// Reduce motion (short fades instead of movement)
    pub reduce_motion: bool,
    pub host_sort: HostSort,
    /// Keep-alive in seconds, 0 = off
    pub keepalive_secs: u32,
    /// Record sessions (encrypted, per host the latest and bookmarked ones)
    pub session_logs: bool,
    /// Look for new versions on GitHub and download them
    pub auto_update: bool,
    /// Remember typed commands and suggest them
    pub suggest_commands: bool,
}

pub const FONT_SIZE_MIN: u8 = 8;
pub const FONT_SIZE_MAX: u8 = 32;
pub const SCROLLBACK_MAX: u32 = 100_000;

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            design: String::new(),
            terminal_theme: String::new(),
            font_size: 14,
            scrollback: 5000,
            cursor_style: CursorStyle::Block,
            cursor_blink: false,
            copy_on_select: true,
            right_click_paste: false,
            paste_warning: true,
            auto_reconnect: true,
            auto_lock_minutes: 0,
            keep_history: true,
            local_shell: String::new(),
            reduce_motion: false,
            host_sort: HostSort::Name,
            keepalive_secs: 30,
            session_logs: true,
            auto_update: true,
            suggest_commands: true,
        }
    }
}

impl AppSettings {
    /// Brings values from a foreign or old file into valid bounds.
    pub fn clamped(mut self) -> Self {
        self.font_size = self.font_size.clamp(FONT_SIZE_MIN, FONT_SIZE_MAX);
        self.scrollback = self.scrollback.min(SCROLLBACK_MAX);
        self.auto_lock_minutes = self.auto_lock_minutes.min(24 * 60);
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct VaultData {
    pub version: u32,
    pub groups: Vec<Group>,
    pub hosts: Vec<Host>,
    pub identities: Vec<Identity>,
    pub keys: Vec<SshKey>,
    pub snippets: Vec<Snippet>,
    pub port_forwards: Vec<PortForward>,
    pub known_hosts: KnownHosts,
    pub history: Vec<HistoryEntry>,
    /// Typed commands for suggestions, the newest first
    pub commands: Vec<crate::commands::Command>,
    pub settings: AppSettings,
    /// Favorites in their order (shown at the top of the overview)
    pub favorites: Vec<Id>,
    pub workspaces: Vec<Workspace>,
    /// Recordings (metadata; the content lives in separate files)
    pub logs: Vec<LogEntry>,
    /// Unsaved input of open editors, in the app's own format. Empty when
    /// nothing is open; restored after a crash or an auto lock.
    #[serde(skip_serializing_if = "Secret::is_empty")]
    pub drafts: Secret,
}

impl Default for VaultData {
    fn default() -> Self {
        Self {
            version: DATA_VERSION,
            groups: Vec::new(),
            hosts: Vec::new(),
            identities: Vec::new(),
            keys: Vec::new(),
            snippets: Vec::new(),
            port_forwards: Vec::new(),
            known_hosts: KnownHosts::default(),
            history: Vec::new(),
            commands: Vec::new(),
            settings: AppSettings::default(),
            favorites: Vec::new(),
            workspaces: Vec::new(),
            logs: Vec::new(),
            drafts: Secret::default(),
        }
    }
}

/// Fully resolved connection data of a host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedHost {
    pub address: String,
    pub port: u16,
    pub username: Option<String>,
    pub password: Option<Secret>,
    pub key: Option<Id>,
    pub jump_host: Option<Id>,
    pub agent_forwarding: bool,
    pub startup_snippet: Option<Id>,
    pub theme: Option<String>,
    pub proxy: Option<Proxy>,
    pub env: Vec<EnvVar>,
    pub protocol: Protocol,
    pub serial: Option<SerialSettings>,
}

impl VaultData {
    pub fn host(&self, id: &Id) -> Option<&Host> {
        self.hosts.iter().find(|h| &h.id == id)
    }

    pub fn group(&self, id: &Id) -> Option<&Group> {
        self.groups.iter().find(|g| &g.id == id)
    }

    pub fn identity(&self, id: &Id) -> Option<&Identity> {
        self.identities.iter().find(|i| &i.id == id)
    }

    pub fn key(&self, id: &Id) -> Option<&SshKey> {
        self.keys.iter().find(|k| &k.id == id)
    }

    /// Chain of a host's groups, nearest first. Stops at loops.
    pub fn group_chain(&self, start: Option<&Id>) -> Vec<&Group> {
        let mut chain = Vec::new();
        let mut seen = HashSet::new();
        let mut cur = start;
        while let Some(id) = cur {
            if chain.len() >= MAX_GROUP_DEPTH || !seen.insert(id) {
                break;
            }
            let Some(g) = self.group(id) else { break };
            chain.push(g);
            cur = g.parent.as_ref();
        }
        chain
    }

    /// Resolves a host's settings: host, then groups upwards, then the
    /// identity (user, password, key), then defaults.
    pub fn resolve(&self, host_id: &Id) -> Option<ResolvedHost> {
        let host = self.host(host_id)?;
        let mut s = host.settings.clone();
        for g in self.group_chain(host.group.as_ref()) {
            s.inherit_from(&g.settings);
        }
        if let Some(identity) = s.identity.as_ref().and_then(|id| self.identity(id)) {
            if s.username.is_none() {
                s.username = Some(identity.username.clone());
            }
            if s.password.is_none() {
                s.password = identity.password.clone();
            }
            if s.key.is_none() {
                s.key = identity.key.clone();
            }
        }
        Some(ResolvedHost {
            address: host.address.clone(),
            port: s.port.unwrap_or(match host.protocol {
                Protocol::Telnet => DEFAULT_TELNET_PORT,
                _ => DEFAULT_SSH_PORT,
            }),
            username: s.username,
            password: s.password,
            key: s.key,
            jump_host: s.jump_host.filter(|j| j != host_id),
            agent_forwarding: s.agent_forwarding.unwrap_or(false),
            startup_snippet: s.startup_snippet,
            theme: s.theme,
            proxy: s.proxy.filter(|p| !p.host.trim().is_empty() && p.port != 0),
            env: s.env,
            protocol: host.protocol,
            serial: host.serial.clone(),
        })
    }

    /// Removes a host and everything that refers to it.
    pub fn remove_host(&mut self, id: &Id) {
        self.hosts.retain(|h| &h.id != id);
        self.favorites.retain(|f| f != id);
        self.port_forwards.retain(|p| &p.host != id);
        for h in &mut self.hosts {
            if h.settings.jump_host.as_ref() == Some(id) {
                h.settings.jump_host = None;
            }
        }
        for g in &mut self.groups {
            if g.settings.jump_host.as_ref() == Some(id) {
                g.settings.jump_host = None;
            }
        }
    }

    pub fn snippet(&self, id: &Id) -> Option<&Snippet> {
        self.snippets.iter().find(|s| &s.id == id)
    }

    /// Removes a key and all references to it.
    pub fn remove_key(&mut self, id: &Id) {
        self.keys.retain(|k| &k.id != id);
        let clear = |s: &mut ConnectionSettings| {
            if s.key.as_ref() == Some(id) {
                s.key = None;
            }
        };
        self.hosts.iter_mut().for_each(|h| clear(&mut h.settings));
        self.groups.iter_mut().for_each(|g| clear(&mut g.settings));
        for i in &mut self.identities {
            if i.key.as_ref() == Some(id) {
                i.key = None;
            }
        }
    }

    /// Removes an identity and all references to it.
    pub fn remove_identity(&mut self, id: &Id) {
        self.identities.retain(|i| &i.id != id);
        let clear = |s: &mut ConnectionSettings| {
            if s.identity.as_ref() == Some(id) {
                s.identity = None;
            }
        };
        self.hosts.iter_mut().for_each(|h| clear(&mut h.settings));
        self.groups.iter_mut().for_each(|g| clear(&mut g.settings));
    }

    /// Removes a snippet and all references to it (startup snippet).
    pub fn remove_snippet(&mut self, id: &Id) {
        self.snippets.retain(|s| &s.id != id);
        let clear = |s: &mut ConnectionSettings| {
            if s.startup_snippet.as_ref() == Some(id) {
                s.startup_snippet = None;
            }
        };
        self.hosts.iter_mut().for_each(|h| clear(&mut h.settings));
        self.groups.iter_mut().for_each(|g| clear(&mut g.settings));
    }

    /// Jump hosts of a host in the order they are connected (first hop first,
    /// without the host itself). Each jump host may have a jump host of its
    /// own; loops are detected.
    pub fn jump_chain(&self, host_id: &Id) -> Result<Vec<Id>, JumpError> {
        let mut chain = Vec::new();
        let mut seen = HashSet::from([host_id.clone()]);
        let mut cur = self.resolve(host_id).ok_or(JumpError::Missing)?.jump_host;
        while let Some(id) = cur {
            if chain.len() >= MAX_JUMPS {
                return Err(JumpError::TooLong);
            }
            if !seen.insert(id.clone()) {
                return Err(JumpError::Loop);
            }
            let next = self.resolve(&id).ok_or(JumpError::Missing)?.jump_host;
            chain.push(id);
            cur = next;
        }
        chain.reverse();
        Ok(chain)
    }

    /// OpenSSH command that reaches this host the same way (without the password).
    pub fn ssh_command(&self, host_id: &Id) -> Option<String> {
        let target = |id: &Id| {
            let r = self.resolve(id)?;
            let user = r.username.map(|u| format!("{u}@")).unwrap_or_default();
            let addr = if r.address.contains(':') {
                format!("[{}]", r.address)
            } else {
                r.address.clone()
            };
            Some((user, addr, r.port))
        };
        let (user, addr, port) = target(host_id)?;
        let mut cmd = String::from("ssh");
        if port != 22 {
            cmd.push_str(&format!(" -p {port}"));
        }
        let jumps = self.jump_chain(host_id).unwrap_or_default();
        if !jumps.is_empty() {
            let list: Vec<String> = jumps
                .iter()
                .filter_map(|j| {
                    let (u, a, p) = target(j)?;
                    Some(if p == 22 {
                        format!("{u}{a}")
                    } else {
                        format!("{u}{a}:{p}")
                    })
                })
                .collect();
            cmd.push_str(&format!(" -J {}", list.join(",")));
        }
        cmd.push_str(&format!(" {user}{addr}"));
        Some(cmd)
    }

    /// All tags, sorted and without duplicates.
    pub fn all_tags(&self) -> Vec<String> {
        let mut tags: Vec<String> = self
            .hosts
            .iter()
            .flat_map(|h| h.tags.iter().cloned())
            .collect();
        tags.sort_by_key(|t| t.to_lowercase());
        tags.dedup_by(|a, b| a.eq_ignore_ascii_case(b));
        tags
    }

    /// Display path of a group: "Production / Web".
    pub fn group_path(&self, id: &Id) -> String {
        let mut names: Vec<String> = self
            .group_chain(Some(id))
            .iter()
            .map(|g| g.name.clone())
            .collect();
        names.reverse();
        names.join(" / ")
    }

    /// Removes a tag from all hosts (ignoring case). Returns the number of hosts.
    pub fn remove_tag(&mut self, tag: &str) -> usize {
        let mut n = 0;
        for h in &mut self.hosts {
            let before = h.tags.len();
            h.tags.retain(|t| !t.eq_ignore_ascii_case(tag));
            n += usize::from(h.tags.len() != before);
        }
        n
    }

    /// Renames a tag on all hosts; duplicates merge.
    pub fn rename_tag(&mut self, old: &str, new: &str) -> usize {
        let mut n = 0;
        for h in &mut self.hosts {
            if h.tags.iter().any(|t| t.eq_ignore_ascii_case(old)) {
                h.tags
                    .retain(|t| !t.eq_ignore_ascii_case(old) && !t.eq_ignore_ascii_case(new));
                h.tags.push(new.to_string());
                n += 1;
            }
        }
        n
    }

    /// Moves a host into a group (None = top level).
    pub fn move_host(&mut self, host_id: &Id, group: Option<Id>) -> bool {
        if group.as_ref().is_some_and(|g| self.group(g).is_none()) {
            return false;
        }
        match self.hosts.iter_mut().find(|h| &h.id == host_id) {
            Some(h) if h.group != group => {
                h.group = group;
                true
            }
            _ => false,
        }
    }

    pub fn is_favorite(&self, id: &Id) -> bool {
        self.favorites.contains(id)
    }

    /// Favorite on or off. Returns the new state.
    pub fn toggle_favorite(&mut self, id: &Id) -> bool {
        if self.is_favorite(id) {
            self.favorites.retain(|f| f != id);
            false
        } else if self.host(id).is_some() {
            self.favorites.push(id.clone());
            true
        } else {
            false
        }
    }

    /// When each host was last connected (from the history).
    pub fn last_connected(&self) -> std::collections::HashMap<Id, u64> {
        let mut m = std::collections::HashMap::new();
        for e in &self.history {
            if let Some(h) = &e.host {
                let t = m.entry(h.clone()).or_insert(e.started_unix);
                *t = (*t).max(e.started_unix);
            }
        }
        m
    }

    /// Sorts hosts in the chosen order (stable, ignoring case).
    pub fn sort_hosts(&self, hosts: &mut [Host], how: HostSort) {
        match how {
            HostSort::Name => hosts.sort_by_key(|h| h.label.to_lowercase()),
            HostSort::Address => hosts.sort_by_key(|h| h.address.to_lowercase()),
            HostSort::Recent => {
                let last = self.last_connected();
                hosts.sort_by(|a, b| {
                    let la = last.get(&a.id).copied().unwrap_or(0);
                    let lb = last.get(&b.id).copied().unwrap_or(0);
                    lb.cmp(&la)
                        .then_with(|| a.label.to_lowercase().cmp(&b.label.to_lowercase()))
                });
            }
        }
    }

    /// New entry in the history (at the front), at most [`MAX_HISTORY`].
    pub fn push_history(&mut self, entry: HistoryEntry) {
        self.history.insert(0, entry);
        self.history.truncate(MAX_HISTORY);
    }

    /// Copies a host (new id, name with "(copy)"). Returns the new id.
    pub fn duplicate_host(&mut self, id: &Id) -> Option<Id> {
        let mut copy = self.host(id)?.clone();
        copy.id = Id::new();
        let label = format!("{} (copy)", copy.label);
        copy.label = label.chars().take(crate::validate::MAX_LABEL).collect();
        let new_id = copy.id.clone();
        self.hosts.push(copy);
        Some(new_id)
    }

    /// Number of hosts directly in a group (without subgroups).
    pub fn hosts_in_group(&self, id: &Id) -> usize {
        self.hosts
            .iter()
            .filter(|h| h.group.as_ref() == Some(id))
            .count()
    }

    /// Removes a group. Hosts and subgroups move up to the parent group and
    /// take over what they inherited from it, so they connect as before.
    pub fn remove_group(&mut self, id: &Id) {
        let Some(gone) = self.group(id).cloned() else {
            return;
        };
        self.groups.retain(|g| &g.id != id);
        for g in &mut self.groups {
            if g.parent.as_ref() == Some(id) {
                g.parent = gone.parent.clone();
                g.settings.inherit_from(&gone.settings);
            }
        }
        for h in &mut self.hosts {
            if h.group.as_ref() == Some(id) {
                h.group = gone.parent.clone();
                h.settings.inherit_from(&gone.settings);
            }
        }
    }

    /// Full-text search for the list and the command palette (name, address, tags, group).
    pub fn search_hosts(&self, query: &str) -> Vec<&Host> {
        let terms: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.hosts
            .iter()
            .filter(|h| {
                let group = h
                    .group
                    .as_ref()
                    .and_then(|g| self.group(g))
                    .map(|g| g.name.as_str());
                let hay = format!(
                    "{} {} {} {} {}",
                    h.label,
                    h.address,
                    h.tags.join(" "),
                    group.unwrap_or(""),
                    h.notes
                )
                .to_lowercase();
                terms.iter().all(|t| hay.contains(t.as_str()))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn os_is_read_from_the_probe_output() {
        let release = |s: &str| OsHint::detect(s);
        assert_eq!(
            release("NAME=\"Ubuntu\"\nID=ubuntu\nID_LIKE=debian\n"),
            OsHint::Ubuntu
        );
        assert_eq!(
            release("PRETTY_NAME=\"Debian GNU/Linux 12\"\nID=debian\n"),
            OsHint::Debian
        );
        assert_eq!(
            release("ID=linuxmint\nID_LIKE=\"ubuntu debian\"\n"),
            OsHint::Ubuntu
        );
        assert_eq!(release("ID=kali\nID_LIKE=debian\n"), OsHint::Debian);
        assert_eq!(
            release("ID=\"rocky\"\nID_LIKE=\"rhel centos fedora\"\n"),
            OsHint::Redhat
        );
        assert_eq!(release("ID=fedora\nVERSION_ID=41\n"), OsHint::Fedora);
        assert_eq!(release("ID=alpine\n"), OsHint::Alpine);
        assert_eq!(release("ID=arch\n"), OsHint::Arch);
        assert_eq!(release("ID=nixos\n"), OsHint::Linux);
        assert_eq!(release("Darwin\n"), OsHint::Macos);
        assert_eq!(release("FreeBSD\n"), OsHint::Freebsd);
        assert_eq!(release("Linux\n"), OsHint::Linux);
        assert_eq!(
            release("\r\nMicrosoft Windows [Version 10.0.26100]\r\n"),
            OsHint::Windows
        );
        assert_eq!(release("sh: cat: not found\n"), OsHint::Unknown);
        assert_eq!(release(""), OsHint::Unknown);
        // VERSION_ID must not be read as ID
        assert_eq!(release("VERSION_ID=12\n"), OsHint::Unknown);
    }

    fn host(label: &str, group: Option<Id>) -> Host {
        Host {
            id: Id::new(),
            label: label.into(),
            address: format!("{label}.example.com"),
            group,
            tags: vec![],
            os: OsHint::Linux,
            settings: ConnectionSettings::default(),
            notes: String::new(),
            protocol: Default::default(),
            serial: None,
        }
    }

    fn group(name: &str, parent: Option<Id>) -> Group {
        Group {
            id: Id::new(),
            name: name.into(),
            parent,
            settings: ConnectionSettings::default(),
        }
    }

    #[test]
    fn id_format_is_validated_on_load() {
        let id = Id::new();
        assert_eq!(id.as_str().len(), 32);
        let ok: Result<Id, _> = serde_json::from_str(&format!("\"{}\"", id.as_str()));
        assert!(ok.is_ok());
        for bad in [
            "\"../../etc/passwd\"",
            "\"ABC\"",
            "\"\"",
            "\"0123456789abcdef0123456789abcdeg\"",
        ] {
            assert!(serde_json::from_str::<Id>(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn host_inherits_from_group_chain_nearest_wins() {
        let mut v = VaultData::default();
        let mut root = group("Customers", None);
        root.settings.username = Some("admin".into());
        root.settings.port = Some(2222);
        let mut sub = group("Customer A", Some(root.id.clone()));
        sub.settings.username = Some("customer-a".into());
        let h = host("web01", Some(sub.id.clone()));
        let hid = h.id.clone();
        v.groups = vec![root, sub];
        v.hosts.push(h);

        let r = v.resolve(&hid).unwrap();
        assert_eq!(r.username.as_deref(), Some("customer-a"));
        assert_eq!(r.port, 2222);
        assert!(!r.agent_forwarding);
    }

    #[test]
    fn host_own_settings_override_groups() {
        let mut v = VaultData::default();
        let mut g = group("G", None);
        g.settings.username = Some("group".into());
        let mut h = host("h", Some(g.id.clone()));
        h.settings.username = Some("own".into());
        let hid = h.id.clone();
        v.groups.push(g);
        v.hosts.push(h);
        assert_eq!(v.resolve(&hid).unwrap().username.as_deref(), Some("own"));
    }

    #[test]
    fn identity_fills_username_password_and_key() {
        let mut v = VaultData::default();
        let key_id = Id::new();
        let ident = Identity {
            id: Id::new(),
            label: "Deploy".into(),
            username: "deploy".into(),
            password: Some(Secret::new("pw")),
            key: Some(key_id.clone()),
        };
        let mut h = host("h", None);
        h.settings.identity = Some(ident.id.clone());
        let hid = h.id.clone();
        v.identities.push(ident);
        v.hosts.push(h);
        let r = v.resolve(&hid).unwrap();
        assert_eq!(r.username.as_deref(), Some("deploy"));
        assert_eq!(r.password.unwrap().expose(), "pw");
        assert_eq!(r.key, Some(key_id));
    }

    #[test]
    fn group_cycle_does_not_hang() {
        let mut v = VaultData::default();
        let mut a = group("A", None);
        let b = group("B", Some(a.id.clone()));
        a.parent = Some(b.id.clone());
        let h = host("h", Some(a.id.clone()));
        let hid = h.id.clone();
        v.groups = vec![a, b];
        v.hosts.push(h);
        assert_eq!(v.group_chain(v.host(&hid).unwrap().group.as_ref()).len(), 2);
        assert_eq!(v.resolve(&hid).unwrap().port, 22);
    }

    #[test]
    fn host_cannot_be_its_own_jump_host() {
        let mut v = VaultData::default();
        let mut h = host("h", None);
        h.settings.jump_host = Some(h.id.clone());
        let hid = h.id.clone();
        v.hosts.push(h);
        assert_eq!(v.resolve(&hid).unwrap().jump_host, None);
    }

    #[test]
    fn removing_group_moves_children_up() {
        let mut v = VaultData::default();
        let root = group("root", None);
        let mid = group("mid", Some(root.id.clone()));
        let leaf = group("leaf", Some(mid.id.clone()));
        let h = host("h", Some(mid.id.clone()));
        let (rid, mid_id, leaf_id, hid) = (
            root.id.clone(),
            mid.id.clone(),
            leaf.id.clone(),
            h.id.clone(),
        );
        v.groups = vec![root, mid, leaf];
        v.hosts.push(h);
        v.remove_group(&mid_id);
        assert_eq!(v.group(&leaf_id).unwrap().parent, Some(rid.clone()));
        assert_eq!(v.host(&hid).unwrap().group, Some(rid));
    }

    #[test]
    fn drafts_are_stored_only_when_there_are_some() {
        let mut v = VaultData::default();
        let plain = serde_json::to_string(&v).unwrap();
        assert!(!plain.contains("drafts"), "old versions see nothing new");
        v.drafts = Secret::new("{\"host\":1}");
        let back: VaultData = serde_json::from_str(&serde_json::to_string(&v).unwrap()).unwrap();
        assert_eq!(back.drafts, v.drafts);
        let old: VaultData = serde_json::from_str(&plain).unwrap();
        assert!(old.drafts.is_empty());
    }

    #[test]
    fn removing_group_keeps_what_its_hosts_inherited() {
        let mut v = VaultData::default();
        let mut root = group("root", None);
        root.settings.username = Some("root-user".into());
        root.settings.port = Some(2200);
        let mut mid = group("mid", Some(root.id.clone()));
        mid.settings.username = Some("mid-user".into());
        mid.settings.jump_host = Some(Id::new());
        mid.settings.env = vec![EnvVar {
            name: "A".into(),
            value: "mid".into(),
        }];
        let leaf = group("leaf", Some(mid.id.clone()));
        let mut own = host("own", Some(mid.id.clone()));
        own.settings.username = Some("own-user".into());
        let hosts = [
            own,
            host("plain", Some(mid.id.clone())),
            host("deep", Some(leaf.id.clone())),
        ];
        let mid_id = mid.id.clone();
        v.groups = vec![root, mid, leaf];
        v.hosts.extend(hosts);
        let before: Vec<ResolvedHost> = v.hosts.iter().map(|h| v.resolve(&h.id).unwrap()).collect();
        v.remove_group(&mid_id);
        let after: Vec<ResolvedHost> = v.hosts.iter().map(|h| v.resolve(&h.id).unwrap()).collect();
        assert_eq!(before, after, "every host connects as before");
        assert_eq!(after[0].username.as_deref(), Some("own-user"));
        assert_eq!(after[1].username.as_deref(), Some("mid-user"));
        assert_eq!(after[2].port, 2200, "still from the root group");
    }

    #[test]
    fn hosts_in_group_counts_only_direct_members() {
        let mut v = VaultData::default();
        let outer = group("outer", None);
        let inner = group("inner", Some(outer.id.clone()));
        let (outer_id, inner_id) = (outer.id.clone(), inner.id.clone());
        v.groups = vec![outer, inner];
        v.hosts.push(host("a", Some(outer_id.clone())));
        v.hosts.push(host("b", Some(outer_id.clone())));
        v.hosts.push(host("c", Some(inner_id.clone())));
        v.hosts.push(host("d", None));
        assert_eq!(v.hosts_in_group(&outer_id), 2);
        assert_eq!(v.hosts_in_group(&inner_id), 1);
        assert_eq!(v.hosts_in_group(&Id::new()), 0);
    }

    #[test]
    fn removing_host_clears_references() {
        let mut v = VaultData::default();
        let jump = host("jump", None);
        let mut h = host("h", None);
        h.settings.jump_host = Some(jump.id.clone());
        let jid = jump.id.clone();
        let hid = h.id.clone();
        v.port_forwards.push(PortForward {
            id: Id::new(),
            label: "db".into(),
            host: jid.clone(),
            kind: ForwardKind::Local,
            bind_address: "127.0.0.1".into(),
            bind_port: 5432,
            destination_host: "db".into(),
            destination_port: 5432,
        });
        v.hosts = vec![jump, h];
        v.remove_host(&jid);
        assert!(v.port_forwards.is_empty());
        assert_eq!(v.host(&hid).unwrap().settings.jump_host, None);
    }

    #[test]
    fn search_matches_all_terms_across_fields() {
        let mut v = VaultData::default();
        let g = group("Production", None);
        let mut a = host("web01", Some(g.id.clone()));
        a.tags = vec!["nginx".into()];
        let b = host("db01", None);
        v.groups.push(g);
        v.hosts = vec![a, b];
        assert_eq!(v.search_hosts("web").len(), 1);
        assert_eq!(v.search_hosts("production nginx").len(), 1);
        assert_eq!(v.search_hosts("EXAMPLE").len(), 2);
        assert_eq!(v.search_hosts("db01 nginx").len(), 0);
        assert_eq!(v.search_hosts("").len(), 2);
    }

    fn key(label: &str) -> SshKey {
        SshKey {
            id: Id::new(),
            label: label.into(),
            private_openssh: Secret::new("-----BEGIN OPENSSH PRIVATE KEY-----"),
            public_openssh: "ssh-ed25519 AAAA".into(),
            passphrase: None,
            certificate: None,
        }
    }

    #[test]
    fn removing_key_clears_every_reference() {
        let mut v = VaultData::default();
        let k = key("k");
        let kid = k.id.clone();
        let mut g = group("g", None);
        g.settings.key = Some(kid.clone());
        let mut h = host("h", None);
        h.settings.key = Some(kid.clone());
        let ident = Identity {
            id: Id::new(),
            label: "i".into(),
            username: "u".into(),
            password: None,
            key: Some(kid.clone()),
        };
        v.keys.push(k);
        v.groups.push(g);
        v.hosts.push(h);
        v.identities.push(ident);
        v.remove_key(&kid);
        assert!(v.keys.is_empty());
        assert_eq!(v.groups[0].settings.key, None);
        assert_eq!(v.hosts[0].settings.key, None);
        assert_eq!(v.identities[0].key, None);
    }

    #[test]
    fn removing_identity_and_snippet_clears_references() {
        let mut v = VaultData::default();
        let ident = Identity {
            id: Id::new(),
            label: "i".into(),
            username: "u".into(),
            password: None,
            key: None,
        };
        let snip = Snippet {
            id: Id::new(),
            label: "s".into(),
            script: "uptime".into(),
            package: String::new(),
            targets: Vec::new(),
        };
        let (iid, sid) = (ident.id.clone(), snip.id.clone());
        let mut h = host("h", None);
        h.settings.identity = Some(iid.clone());
        h.settings.startup_snippet = Some(sid.clone());
        let mut g = group("g", None);
        g.settings.identity = Some(iid.clone());
        g.settings.startup_snippet = Some(sid.clone());
        v.identities.push(ident);
        v.snippets.push(snip);
        v.hosts.push(h);
        v.groups.push(g);
        v.remove_identity(&iid);
        v.remove_snippet(&sid);
        assert!(v.identities.is_empty() && v.snippets.is_empty());
        assert_eq!(v.hosts[0].settings.identity, None);
        assert_eq!(v.hosts[0].settings.startup_snippet, None);
        assert_eq!(v.groups[0].settings.identity, None);
        assert_eq!(v.groups[0].settings.startup_snippet, None);
    }

    #[test]
    fn jump_chain_lists_hops_from_first_to_last() {
        let mut v = VaultData::default();
        let a = host("a", None);
        let mut b = host("b", None);
        b.settings.jump_host = Some(a.id.clone());
        let mut t = host("t", None);
        t.settings.jump_host = Some(b.id.clone());
        let (aid, bid, tid) = (a.id.clone(), b.id.clone(), t.id.clone());
        v.hosts = vec![a, b, t];
        assert_eq!(v.jump_chain(&tid), Ok(vec![aid.clone(), bid.clone()]));
        assert_eq!(v.jump_chain(&aid), Ok(vec![]));
    }

    #[test]
    fn jump_chain_detects_loops_and_missing_hosts() {
        let mut v = VaultData::default();
        let mut a = host("a", None);
        let mut b = host("b", None);
        a.settings.jump_host = Some(b.id.clone());
        b.settings.jump_host = Some(a.id.clone());
        let aid = a.id.clone();
        let mut c = host("c", None);
        c.settings.jump_host = Some(Id::new());
        let cid = c.id.clone();
        v.hosts = vec![a, b, c];
        assert_eq!(v.jump_chain(&aid), Err(JumpError::Loop));
        assert_eq!(v.jump_chain(&cid), Err(JumpError::Missing));
    }

    #[test]
    fn history_is_capped_and_newest_first() {
        let mut v = VaultData::default();
        for i in 0..(MAX_HISTORY + 5) {
            v.push_history(HistoryEntry {
                id: Id::new(),
                host: None,
                label: format!("h{i}"),
                address: "a".into(),
                port: 22,
                username: "u".into(),
                kind: "ssh".into(),
                started_unix: i as u64,
                ended_unix: None,
                outcome: HistoryOutcome::Ok,
                error: None,
            });
        }
        assert_eq!(v.history.len(), MAX_HISTORY);
        assert_eq!(v.history[0].label, format!("h{}", MAX_HISTORY + 4));
    }

    #[test]
    fn duplicate_host_gets_new_id_and_copy_label() {
        let mut v = VaultData::default();
        let h = host("web", None);
        let hid = h.id.clone();
        v.hosts.push(h);
        let copy = v.duplicate_host(&hid).unwrap();
        assert_ne!(copy, hid);
        assert_eq!(v.host(&copy).unwrap().label, "web (copy)");
        assert_eq!(v.hosts.len(), 2);
        assert_eq!(v.duplicate_host(&Id::new()), None);
    }

    #[test]
    fn snippet_variables_are_found_in_order_without_duplicates() {
        let v = snippet_variables(
            "cd {{path}} && tail -n {{ lines }} {{path}}/app.log {{a.b}} {{}} {{open",
        );
        assert_eq!(v, ["path", "lines"]);
        assert!(snippet_variables("echo ${HOME} {x}").is_empty());
        let filled = fill_snippet(
            "cd {{path}} && tail -n {{ lines }} {{path}} {{rest}}",
            &[
                ("path".into(), "/var/log".into()),
                ("lines".into(), "50".into()),
            ],
        );
        assert_eq!(filled, "cd /var/log && tail -n 50 /var/log {{rest}}");
    }

    #[test]
    fn ssh_command_matches_openssh_including_jump_hosts() {
        let mut v = VaultData::default();
        let mut bastion = host("bastion", None);
        bastion.address = "bastion.example".into();
        bastion.settings.username = Some("ops".into());
        bastion.settings.port = Some(2200);
        let mut web = host("web", None);
        web.address = "10.0.0.5".into();
        web.settings.username = Some("deploy".into());
        web.settings.jump_host = Some(bastion.id.clone());
        let mut v6 = host("v6", None);
        v6.address = "fe80::1".into();
        v6.settings.port = Some(2222);
        let (b, w, s6) = (bastion.id.clone(), web.id.clone(), v6.id.clone());
        v.hosts = vec![bastion, web, v6];
        assert_eq!(
            v.ssh_command(&b).unwrap(),
            "ssh -p 2200 ops@bastion.example"
        );
        assert_eq!(
            v.ssh_command(&w).unwrap(),
            "ssh -J ops@bastion.example:2200 deploy@10.0.0.5"
        );
        assert_eq!(v.ssh_command(&s6).unwrap(), "ssh -p 2222 [fe80::1]");
        assert!(v.ssh_command(&Id::new()).is_none());
    }

    #[test]
    fn tags_are_listed_once_and_hosts_move_between_groups() {
        let mut v = VaultData::default();
        let g = Group {
            id: Id::new(),
            name: "G".into(),
            parent: None,
            settings: Default::default(),
        };
        let mut a = host("a", None);
        a.tags = vec!["prod".into(), "Web".into()];
        let mut b = host("b", None);
        b.tags = vec!["web".into(), "db".into()];
        let id = a.id.clone();
        v.groups.push(g.clone());
        v.hosts = vec![a, b];
        assert_eq!(v.all_tags(), ["db", "prod", "Web"]);
        assert!(v.move_host(&id, Some(g.id.clone())));
        assert!(!v.move_host(&id, Some(g.id.clone())), "already there");
        assert!(!v.move_host(&id, Some(Id::new())), "unknown group");
        assert!(v.move_host(&id, None));
    }

    #[test]
    fn tags_are_renamed_and_removed_everywhere() {
        let mut v = VaultData::default();
        let mut a = host("a", None);
        a.tags = vec!["Prod".into(), "web".into()];
        let mut b = host("b", None);
        b.tags = vec!["prod".into(), "live".into()];
        v.hosts = vec![a, b];
        assert_eq!(v.rename_tag("prod", "live"), 2);
        assert_eq!(v.hosts[0].tags, ["web", "live"]);
        assert_eq!(v.hosts[1].tags, ["live"], "duplicates merge");
        assert_eq!(v.remove_tag("LIVE"), 2);
        assert_eq!(v.hosts[0].tags, ["web"]);
        assert!(v.hosts[1].tags.is_empty());
        let p = Group {
            id: Id::new(),
            name: "Production".into(),
            parent: None,
            settings: Default::default(),
        };
        let c = Group {
            id: Id::new(),
            name: "Web".into(),
            parent: Some(p.id.clone()),
            settings: Default::default(),
        };
        let cid = c.id.clone();
        v.groups = vec![p, c];
        assert_eq!(v.group_path(&cid), "Production / Web");
    }

    #[test]
    fn proxy_and_env_are_inherited_from_groups() {
        let mut v = VaultData::default();
        let mut g = Group {
            id: Id::new(),
            name: "G".into(),
            parent: None,
            settings: Default::default(),
        };
        g.settings.proxy = Some(Proxy {
            kind: ProxyKind::Http,
            host: "p".into(),
            port: 3128,
            ..Default::default()
        });
        g.settings.env = vec![
            EnvVar {
                name: "LANG".into(),
                value: "C".into(),
            },
            EnvVar {
                name: "TZ".into(),
                value: "UTC".into(),
            },
        ];
        let mut h = host("h", Some(g.id.clone()));
        h.settings.env = vec![EnvVar {
            name: "LANG".into(),
            value: "de_DE.UTF-8".into(),
        }];
        let id = h.id.clone();
        v.groups.push(g);
        v.hosts.push(h);
        let r = v.resolve(&id).unwrap();
        assert_eq!(r.proxy.unwrap().port, 3128);
        let env: Vec<(String, String)> = r.env.into_iter().map(|e| (e.name, e.value)).collect();
        assert_eq!(
            env,
            [
                ("LANG".into(), "de_DE.UTF-8".into()),
                ("TZ".into(), "UTC".into())
            ]
        );
        // Telnet defaults to port 23
        v.hosts[0].protocol = Protocol::Telnet;
        assert_eq!(v.resolve(&id).unwrap().port, 23);
    }

    #[test]
    fn notes_are_searchable() {
        let mut v = VaultData::default();
        let mut a = host("a", None);
        a.notes = "Maintenance on Sundays".into();
        v.hosts.push(a);
        assert_eq!(v.search_hosts("sundays").len(), 1);
    }

    #[test]
    fn favorites_toggle_and_vanish_with_the_host() {
        let mut v = VaultData::default();
        let h = host("web", None);
        let id = h.id.clone();
        v.hosts.push(h);
        assert!(v.toggle_favorite(&id));
        assert!(v.is_favorite(&id));
        assert!(!v.toggle_favorite(&id));
        assert!(
            !v.toggle_favorite(&Id::new()),
            "an unknown host does not become a favorite"
        );
        v.toggle_favorite(&id);
        v.remove_host(&id);
        assert!(v.favorites.is_empty());
    }

    #[test]
    fn hosts_sort_by_name_address_and_recent_use() {
        let mut v = VaultData::default();
        let mut a = host("beta", None);
        a.address = "z.example".into();
        let mut b = host("Alpha", None);
        b.address = "y.example".into();
        let c = host("gamma", None);
        v.hosts = vec![a.clone(), b.clone(), c.clone()];
        let entry = |h: &Host, t: u64| HistoryEntry {
            id: Id::new(),
            host: Some(h.id.clone()),
            label: h.label.clone(),
            address: h.address.clone(),
            port: 22,
            username: "u".into(),
            kind: "ssh".into(),
            started_unix: t,
            ended_unix: None,
            outcome: HistoryOutcome::Ok,
            error: None,
        };
        v.history = vec![entry(&c, 50), entry(&a, 100), entry(&c, 10)];
        let names = |hs: &[Host]| hs.iter().map(|h| h.label.clone()).collect::<Vec<_>>();
        let mut hs = v.hosts.clone();
        v.sort_hosts(&mut hs, HostSort::Name);
        assert_eq!(names(&hs), ["Alpha", "beta", "gamma"]);
        v.sort_hosts(&mut hs, HostSort::Address);
        assert_eq!(names(&hs), ["gamma", "Alpha", "beta"]);
        v.sort_hosts(&mut hs, HostSort::Recent);
        assert_eq!(
            names(&hs),
            ["beta", "gamma", "Alpha"],
            "never connected comes last"
        );
        assert_eq!(v.last_connected()[&c.id], 50, "the newest entry counts");
    }

    #[test]
    fn settings_are_clamped() {
        let s = AppSettings {
            font_size: 200,
            scrollback: u32::MAX,
            auto_lock_minutes: u32::MAX,
            ..Default::default()
        }
        .clamped();
        assert_eq!(s.font_size, FONT_SIZE_MAX);
        assert_eq!(s.scrollback, SCROLLBACK_MAX);
        assert_eq!(s.auto_lock_minutes, 24 * 60);
        assert_eq!(
            AppSettings {
                font_size: 1,
                ..Default::default()
            }
            .clamped()
            .font_size,
            FONT_SIZE_MIN
        );
    }

    #[test]
    fn vault_data_roundtrips_and_tolerates_missing_fields() {
        let mut v = VaultData::default();
        v.hosts.push(host("h", None));
        let json = serde_json::to_vec(&v).unwrap();
        assert_eq!(serde_json::from_slice::<VaultData>(&json).unwrap(), v);
        let minimal: VaultData = serde_json::from_str("{}").unwrap();
        assert_eq!(minimal.version, DATA_VERSION);
    }
}
