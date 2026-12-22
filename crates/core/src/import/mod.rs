//! Import from OpenSSH files and other programs (CSV like Termius, PuTTY,
//! MobaXterm, SecureCRT). Only text in, data out: no files, no processes, no
//! network. Everything goes through [`crate::validate`]. Commands from foreign
//! files (proxy through a local command, commands after connecting) are never taken over.

mod csv;
mod known_hosts_file;
mod mobaxterm;
mod putty;
mod securecrt;
mod ssh_config;

pub use csv::parse_csv;
pub use known_hosts_file::{
    HOST_KEY_ALGORITHMS, KnownHostLine, KnownHostsImport, apply_known_hosts, parse_known_hosts,
};
pub use mobaxterm::parse_mobaxterm;
pub use putty::parse_putty_reg;
pub use securecrt::parse_securecrt;
pub use ssh_config::{ConfigHost, ConfigImport, apply_ssh_config, parse_ssh_config};

pub(crate) use csv::COLUMNS as CSV_COLUMNS;

use crate::model::{
    ConnectionSettings, DEFAULT_SSH_PORT, DEFAULT_TELNET_PORT, Group, Host, Id, OsHint, Protocol,
    Proxy, SerialSettings, VaultData,
};
use crate::secret::Secret;
use crate::validate;

/// At most this much text is read (1 MiB), the rest is cut off.
pub const MAX_TEXT: usize = 1 << 20;
/// At most this many hosts from one file.
pub const MAX_HOSTS: usize = 2000;
/// At most this many warnings per run, after that they are only counted.
pub const MAX_WARNINGS: usize = 200;
/// At most this many characters of a foreign value appear in a warning.
const MAX_SHOWN: usize = 64;
/// Deepest folder level taken over from a file.
const MAX_FOLDER_DEPTH: usize = 16;
const MAX_TAGS: usize = 32;
/// Highest baud rate that counts as plausible.
const MAX_BAUD: u32 = 4_000_000;

/// Result of [`apply_ssh_config`], [`apply_known_hosts`] and [`apply_hosts`].
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub added: usize,
    pub skipped_existing: usize,
    /// Newly created groups (only [`apply_hosts`])
    pub groups_added: usize,
    pub warnings: Vec<String>,
}

/// A host from a foreign file, values already checked. Preview for the UI
/// and input for [`apply_hosts`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedHost {
    pub label: String,
    /// Folder path from the file, outermost folder first. Becomes nested
    /// groups when applied.
    pub folder: Vec<String>,
    pub protocol: Protocol,
    /// Address; for serial connections the name of the port (e.g. "COM3").
    pub address: String,
    pub port: Option<u16>,
    pub username: Option<String>,
    pub password: Option<Secret>,
    pub tags: Vec<String>,
    /// Only for `Protocol::Serial`
    pub serial: Option<SerialSettings>,
    pub proxy: Option<Proxy>,
    /// File name of a key from the source (without path). Only a hint, the
    /// file is not read.
    pub key_file: Option<String>,
}

impl ImportedHost {
    fn new(label: &str, protocol: Protocol, address: &str) -> Self {
        Self {
            label: label.to_string(),
            folder: Vec::new(),
            protocol,
            address: address.to_string(),
            port: None,
            username: None,
            password: None,
            tags: Vec::new(),
            serial: None,
            proxy: None,
            key_file: None,
        }
    }
}

/// Preview of an import from CSV, PuTTY, MobaXterm or SecureCRT.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostsImport {
    pub hosts: Vec<ImportedHost>,
    pub warnings: Vec<String>,
}

/// Collects warnings, removes control characters and limits the count.
#[derive(Default)]
struct Warnings {
    list: Vec<String>,
    dropped: usize,
}

impl Warnings {
    fn push(&mut self, msg: impl AsRef<str>) {
        if self.list.len() < MAX_WARNINGS {
            self.list.push(validate::sanitize_display(msg.as_ref()));
        } else {
            self.dropped += 1;
        }
    }

    fn finish(mut self) -> Vec<String> {
        if self.dropped > 0 {
            self.list
                .push(format!("{} more warnings not shown.", self.dropped));
        }
        self.list
    }
}

/// Foreign value for a warning: one line, no control characters, shortened.
fn shown(value: &str) -> String {
    let clean = validate::sanitize_display(value);
    if clean.chars().count() > MAX_SHOWN {
        let mut s: String = clean.chars().take(MAX_SHOWN).collect();
        s.push('…');
        s
    } else {
        clean
    }
}

/// Cuts the text to [`MAX_TEXT`] bytes, at a line boundary.
fn limit_text<'a>(text: &'a str, w: &mut Warnings) -> &'a str {
    limit_text_to(text, MAX_TEXT, w)
}

/// Cuts the text to `max` bytes, at a line boundary.
fn limit_text_to<'a>(text: &'a str, max: usize, w: &mut Warnings) -> &'a str {
    if text.len() <= max {
        return text;
    }
    w.push(format!(
        "The file is larger than {} MiB, only the beginning is read.",
        max >> 20
    ));
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    if text.as_bytes()[end] == b'\n' {
        return &text[..end];
    }
    match text[..end].rfind('\n') {
        Some(i) => &text[..i],
        None => "",
    }
}

/// Reads bytes as text (at most `max` bytes of text, at a line boundary).
fn read_text(bytes: &[u8], max: usize, w: &mut Warnings) -> String {
    let cap = max.saturating_mul(4);
    let bytes = if bytes.len() > cap {
        w.push(format!(
            "The file is larger than {} MiB, only the beginning is read.",
            max >> 20
        ));
        &bytes[..cap]
    } else {
        bytes
    };
    let text = decode_text(bytes);
    limit_text_to(&text, max, w).to_string()
}

/// Turns file content into text: UTF-16 with BOM (what `reg export` writes),
/// UTF-8 with or without BOM, UTF-16LE without BOM, otherwise Windows-1252.
pub fn decode_text(bytes: &[u8]) -> String {
    if let Some(rest) = bytes.strip_prefix(&[0xFF, 0xFE]) {
        return decode_utf16(rest, u16::from_le_bytes);
    }
    if let Some(rest) = bytes.strip_prefix(&[0xFE, 0xFF]) {
        return decode_utf16(rest, u16::from_be_bytes);
    }
    // UTF-16LE without BOM: ASCII characters followed by a zero (would otherwise be valid UTF-8)
    if bytes.len() >= 4 && bytes[0] != 0 && bytes[1] == 0 && bytes[3] == 0 {
        return decode_utf16(bytes, u16::from_le_bytes);
    }
    let bytes = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_string();
    }
    decode_cp1252(bytes)
}

fn decode_utf16(bytes: &[u8], f: fn([u8; 2]) -> u16) -> String {
    let units = bytes.as_chunks::<2>().0.iter().map(|c| f(*c));
    char::decode_utf16(units)
        .map(|r| r.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// Windows-1252 (the Western European code page of Windows).
fn decode_cp1252(bytes: &[u8]) -> String {
    const HIGH: [u16; 32] = [
        0x20AC, 0x0081, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160,
        0x2039, 0x0152, 0x008D, 0x017D, 0x008F, 0x0090, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022,
        0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x009D, 0x017E, 0x0178,
    ];
    bytes
        .iter()
        .map(|&b| match b {
            0x80..=0x9F => char::from_u32(HIGH[usize::from(b - 0x80)].into())
                .unwrap_or(char::REPLACEMENT_CHARACTER),
            _ => char::from(b),
        })
        .collect()
}

/// Port of digits only (no sign, no service names), 1 to 65535.
fn parse_port(s: &str) -> Option<u16> {
    if s.is_empty() || s.len() > 5 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    validate::port(s.parse().ok()?).ok()
}

/// `host:port` for messages, IPv6 in square brackets.
fn host_port(host: &str, port: u16) -> String {
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Only the file name of a path (Windows or Unix).
fn file_name(path: &str) -> String {
    let name = path.rsplit(['\\', '/']).next().unwrap_or(path);
    shown(name)
}

/// Name of a serial port: `COM3`, `\\.\COM10` or `/dev/ttyUSB0`.
fn serial_port_name(input: &str) -> Option<String> {
    let s = input.trim();
    let s = s.strip_prefix(r"\\.\").unwrap_or(s);
    let ok = !s.is_empty()
        && s.len() <= 64
        && !s.starts_with('-')
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/'));
    if !ok {
        return None;
    }
    let upper = s.to_ascii_uppercase();
    Some(match upper.strip_prefix("COM") {
        Some(n) if !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()) => upper,
        _ => s.to_string(),
    })
}

/// Checks a host from a foreign file and puts it into shape. Invalid fields
/// are left out, without a valid address the host is skipped. Used when
/// reading and once more when applying.
fn checked(mut h: ImportedHost, w: &mut Warnings) -> Option<ImportedHost> {
    let name = if h.label.trim().is_empty() {
        shown(&h.address)
    } else {
        shown(&h.label)
    };

    if h.protocol == Protocol::Serial {
        let mut serial = h.serial.take().unwrap_or_default();
        let raw = if serial.port.trim().is_empty() {
            h.address.clone()
        } else {
            serial.port.clone()
        };
        let Some(port) = serial_port_name(&raw) else {
            w.push(format!(
                "{name}: Serial port \"{}\" invalid, host skipped.",
                shown(&raw)
            ));
            return None;
        };
        serial.port = port.clone();
        h.address = port;
        if serial.baud == 0 || serial.baud > MAX_BAUD {
            w.push(format!(
                "{name}: Baud rate {} invalid, using 9600.",
                serial.baud
            ));
            serial.baud = 9600;
        }
        if !(5..=8).contains(&serial.data_bits) {
            w.push(format!(
                "{name}: {} data bits invalid, using 8.",
                serial.data_bits
            ));
            serial.data_bits = 8;
        }
        if !matches!(serial.stop_bits, 1 | 2) {
            w.push(format!(
                "{name}: {} stop bits invalid, using 1.",
                serial.stop_bits
            ));
            serial.stop_bits = 1;
        }
        h.serial = Some(serial);
        h.port = None;
        if h.proxy.take().is_some() {
            w.push(format!("{name}: Proxy ignored for a serial connection."));
        }
    } else {
        h.serial = None;
        match validate::hostname(&h.address) {
            Ok(a) => h.address = a,
            Err(e) => {
                w.push(format!(
                    "{name}: Address \"{}\" invalid ({e}), host skipped.",
                    shown(&h.address)
                ));
                return None;
            }
        }
    }

    h.label = match validate::label(&h.label) {
        Ok(l) => l,
        Err(_) => match validate::label(&h.address) {
            Ok(l) => l,
            Err(e) => {
                w.push(format!("{name}: {e} Host skipped."));
                return None;
            }
        },
    };

    if let Some(p) = h.port
        && validate::port(p.into()).is_err()
    {
        w.push(format!("{name}: Port invalid, field left out."));
        h.port = None;
    }

    h.username = h
        .username
        .take()
        .filter(|u| !u.trim().is_empty())
        .and_then(|u| match validate::username(&u) {
            Ok(u) => Some(u),
            Err(e) => {
                w.push(format!(
                    "{name}: User \"{}\" invalid ({e}), field left out.",
                    shown(&u)
                ));
                None
            }
        });
    h.password = h.password.take().filter(|p| !p.is_empty());

    let mut tags: Vec<String> = Vec::new();
    for t in &h.tags {
        if t.trim().is_empty() {
            continue;
        }
        match validate::tag(t) {
            Ok(t) if !tags.contains(&t) => {
                if tags.len() < MAX_TAGS {
                    tags.push(t);
                }
            }
            Ok(_) => {}
            Err(e) => w.push(format!(
                "{name}: Tag \"{}\" invalid ({e}), left out.",
                shown(t)
            )),
        }
    }
    h.tags = tags;

    let mut folder = Vec::new();
    for part in h.folder.iter().map(|p| p.trim()).filter(|p| !p.is_empty()) {
        match validate::label(part) {
            Ok(p) => folder.push(p),
            Err(e) => w.push(format!(
                "{name}: Folder \"{}\" invalid ({e}), level left out.",
                shown(part)
            )),
        }
    }
    if folder.len() > MAX_FOLDER_DEPTH {
        w.push(format!(
            "{name}: Folder deeper than {MAX_FOLDER_DEPTH} levels, rest left out."
        ));
        folder.truncate(MAX_FOLDER_DEPTH);
    }
    h.folder = folder;

    if let Some(p) = h.proxy.take() {
        h.proxy = checked_proxy(p, &name, w);
    }
    h.key_file = h
        .key_file
        .take()
        .map(|f| file_name(&f))
        .filter(|f| !f.is_empty());
    Some(h)
}

fn checked_proxy(mut p: Proxy, name: &str, w: &mut Warnings) -> Option<Proxy> {
    let host = match validate::hostname(&p.host) {
        Ok(h) => h,
        Err(e) => {
            w.push(format!(
                "{name}: Proxy \"{}\" invalid ({e}), proxy left out.",
                shown(&p.host)
            ));
            return None;
        }
    };
    if validate::port(p.port.into()).is_err() {
        w.push(format!("{name}: Proxy port invalid, proxy left out."));
        return None;
    }
    p.host = host;
    p.username = p
        .username
        .take()
        .filter(|u| !u.trim().is_empty())
        .and_then(|u| match validate::username(&u) {
            Ok(u) => Some(u),
            Err(e) => {
                w.push(format!("{name}: Proxy user invalid ({e}), field left out."));
                None
            }
        });
    p.password = p.password.take().filter(|s| !s.is_empty());
    Some(p)
}

/// Appends a checked host to the preview, at most [`MAX_HOSTS`].
fn push_checked(hosts: &mut Vec<ImportedHost>, h: ImportedHost, w: &mut Warnings) -> bool {
    if hosts.len() >= MAX_HOSTS {
        return false;
    }
    if let Some(h) = checked(h, w) {
        hosts.push(h);
    }
    true
}

fn too_many(w: &mut Warnings) {
    w.push(format!(
        "More than {MAX_HOSTS} hosts, only the first {MAX_HOSTS} are imported."
    ));
}

/// Known host with effective values, to detect duplicates.
#[derive(PartialEq, Eq)]
struct Known {
    protocol: Protocol,
    address: String,
    /// 0 for serial connections
    port: u16,
    user: Option<String>,
}

/// Port and user as they would apply after inheriting from the group chain
/// (like [`VaultData::resolve`]: host, groups, identity, default).
fn effective(
    data: &VaultData,
    group: Option<&Id>,
    protocol: Protocol,
    port: Option<u16>,
    user: Option<String>,
) -> (u16, Option<String>) {
    let chain = data.group_chain(group);
    let port = match protocol {
        Protocol::Serial => 0,
        Protocol::Telnet => port
            .or_else(|| chain.iter().find_map(|g| g.settings.port))
            .unwrap_or(DEFAULT_TELNET_PORT),
        Protocol::Ssh => port
            .or_else(|| chain.iter().find_map(|g| g.settings.port))
            .unwrap_or(DEFAULT_SSH_PORT),
    };
    let user = user
        .or_else(|| chain.iter().find_map(|g| g.settings.username.clone()))
        .or_else(|| {
            chain
                .iter()
                .find_map(|g| g.settings.identity.as_ref())
                .and_then(|id| data.identity(id))
                .map(|i| i.username.clone())
        });
    (port, user)
}

/// Looks up the folder path below `base`. Returns the deepest existing group
/// and the names of the levels still missing. Names ignore case.
fn find_folder<'a>(
    data: &VaultData,
    base: Option<&Id>,
    path: &'a [String],
) -> (Option<Id>, &'a [String]) {
    let mut cur = base.cloned();
    for (i, name) in path.iter().enumerate() {
        let wanted = name.trim().to_lowercase();
        let found = data
            .groups
            .iter()
            .find(|g| g.parent == cur && g.name.trim().to_lowercase() == wanted);
        match found {
            Some(g) => cur = Some(g.id.clone()),
            None => return (cur, &path[i..]),
        }
    }
    (cur, &[])
}

/// Applies the preview of an import to the vault. Folders become nested
/// groups below `group` (if set); existing groups with the same name and the
/// same parent are reused. Duplicates (same protocol, address, effective port
/// and user) are skipped, also within the same file.
pub fn apply_hosts(data: &mut VaultData, import: &HostsImport, group: Option<&Id>) -> ApplyReport {
    let mut w = Warnings::default();
    let base = match group {
        Some(g) if data.group(g).is_none() => {
            w.push("The chosen group does not exist, hosts are created without a group.");
            None
        }
        g => g.cloned(),
    };
    let mut index: Vec<Known> = data
        .hosts
        .iter()
        .filter_map(|h| {
            let r = data.resolve(&h.id)?;
            Some(Known {
                protocol: h.protocol,
                address: r.address.to_ascii_lowercase(),
                port: if h.protocol == Protocol::Serial {
                    0
                } else {
                    r.port
                },
                user: r.username,
            })
        })
        .collect();
    let mut report = ApplyReport::default();

    for (i, raw) in import.hosts.iter().enumerate() {
        if i >= MAX_HOSTS {
            too_many(&mut w);
            break;
        }
        let Some(h) = checked(raw.clone(), &mut w) else {
            continue;
        };
        let (existing, missing) = find_folder(data, base.as_ref(), &h.folder);
        let (port, user) = effective(
            data,
            existing.as_ref(),
            h.protocol,
            h.port,
            h.username.clone(),
        );
        let known = Known {
            protocol: h.protocol,
            address: h.address.to_ascii_lowercase(),
            port,
            user,
        };
        if index.contains(&known) {
            report.skipped_existing += 1;
            continue;
        }
        index.push(known);

        let mut parent = existing;
        for name in missing {
            let g = Group {
                id: Id::new(),
                name: name.clone(),
                parent: parent.clone(),
                settings: ConnectionSettings::default(),
            };
            parent = Some(g.id.clone());
            data.groups.push(g);
            report.groups_added += 1;
        }
        let notes = h
            .key_file
            .as_ref()
            .map(|f| format!("Key file in the source: {f}"))
            .unwrap_or_default();
        data.hosts.push(Host {
            id: Id::new(),
            label: h.label,
            address: h.address,
            group: parent,
            tags: h.tags,
            os: OsHint::default(),
            settings: ConnectionSettings {
                port: h.port,
                username: h.username,
                password: h.password,
                proxy: h.proxy,
                ..Default::default()
            },
            notes,
            protocol: h.protocol,
            serial: h.serial,
        });
        report.added += 1;
    }
    report.warnings = w.finish();
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{FlowControl, Identity, Parity, ProxyKind};

    #[test]
    fn text_is_cut_at_line_boundary() {
        let line = "a".repeat(1023) + "\n";
        let text = line.repeat(1100);
        let mut w = Warnings::default();
        let cut = limit_text(&text, &mut w);
        assert!(cut.len() <= MAX_TEXT);
        assert!(cut.lines().all(|l| l.len() == 1023));
        assert_eq!(w.finish().len(), 1);
    }

    #[test]
    fn warnings_are_capped_and_sanitized() {
        let mut w = Warnings::default();
        for _ in 0..(MAX_WARNINGS + 3) {
            w.push("x\x1b[31m\ny");
        }
        let list = w.finish();
        assert_eq!(list.len(), MAX_WARNINGS + 1);
        assert_eq!(list[0], "x[31m y");
        assert!(list.last().unwrap().starts_with("3 more"));
    }

    #[test]
    fn ports_only_digits() {
        assert_eq!(parse_port("2222"), Some(2222));
        for bad in ["", "0", "+22", "65536", "ssh", "22 ", "999999"] {
            assert_eq!(parse_port(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn decode_handles_bom_utf16_and_cp1252() {
        let utf16le: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain("Café".encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(decode_text(&utf16le), "Café");
        let utf16be: Vec<u8> = [0xFE, 0xFF]
            .into_iter()
            .chain("ab".encode_utf16().flat_map(u16::to_be_bytes))
            .collect();
        assert_eq!(decode_text(&utf16be), "ab");
        let no_bom: Vec<u8> = "[x]\r\n"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_text(&no_bom), "[x]\r\n");
        assert_eq!(decode_text(b"\xEF\xBB\xBFabc"), "abc");
        assert_eq!(decode_text("é".as_bytes()), "é");
        assert_eq!(decode_text(b"Caf\xE9 na\xEFve \x80"), "Café naïve \u{20AC}");
    }

    #[test]
    fn file_name_and_serial_port() {
        assert_eq!(
            file_name(r"C:\Users\x\.ssh\id_ed25519.ppk"),
            "id_ed25519.ppk"
        );
        assert_eq!(file_name("/home/x/id_rsa"), "id_rsa");
        assert_eq!(serial_port_name(" com3 ").as_deref(), Some("COM3"));
        assert_eq!(serial_port_name(r"\\.\COM10").as_deref(), Some("COM10"));
        assert_eq!(
            serial_port_name("/dev/ttyUSB0").as_deref(),
            Some("/dev/ttyUSB0")
        );
        for bad in ["", "-x", "COM 1", "a;b"] {
            assert_eq!(serial_port_name(bad), None, "{bad:?}");
        }
    }

    fn imported(label: &str, address: &str) -> ImportedHost {
        ImportedHost::new(label, Protocol::Ssh, address)
    }

    #[test]
    fn checked_validates_every_field() {
        let mut w = Warnings::default();
        let mut h = imported("  ", "Web.Example.com");
        h.username = Some("ro ot".into());
        h.tags = vec!["Prod".into(), "prod".into(), " ".into()];
        h.folder = vec![" Customers ".into(), "".into(), "\x1b".into()];
        h.proxy = Some(Proxy {
            kind: ProxyKind::Http,
            host: "-evil".into(),
            port: 8080,
            username: None,
            password: None,
        });
        h.key_file = Some(r"C:\keys\id.ppk".into());
        let h = checked(h, &mut w).unwrap();
        assert_eq!(h.label, "web.example.com");
        assert_eq!(h.address, "web.example.com");
        assert_eq!(h.username, None);
        assert_eq!(h.tags, ["prod"]);
        assert_eq!(h.folder, ["Customers"]);
        assert_eq!(h.proxy, None);
        assert_eq!(h.key_file.as_deref(), Some("id.ppk"));
        let list = w.finish();
        assert!(list.iter().any(|m| m.contains("User")), "{list:?}");
        assert!(list.iter().any(|m| m.contains("Proxy")), "{list:?}");
        assert!(list.iter().any(|m| m.contains("Folder")), "{list:?}");

        let mut w = Warnings::default();
        assert!(checked(imported("x", "-oProxyCommand=calc"), &mut w).is_none());
    }

    #[test]
    fn checked_fixes_serial_values() {
        let mut w = Warnings::default();
        let mut h = ImportedHost::new("Switch", Protocol::Serial, "");
        h.port = Some(22);
        h.serial = Some(SerialSettings {
            port: "com4".into(),
            baud: 0,
            data_bits: 9,
            stop_bits: 3,
            parity: Parity::Even,
            flow: FlowControl::Hardware,
        });
        let h = checked(h, &mut w).unwrap();
        let s = h.serial.unwrap();
        assert_eq!(h.address, "COM4");
        assert_eq!(h.port, None);
        assert_eq!((s.baud, s.data_bits, s.stop_bits), (9600, 8, 1));
        assert_eq!((s.parity, s.flow), (Parity::Even, FlowControl::Hardware));
        assert_eq!(w.finish().len(), 3);
    }

    #[test]
    fn apply_builds_nested_groups_and_reuses_existing() {
        let mut data = VaultData::default();
        let customers = Group {
            id: Id::new(),
            name: "customers".into(),
            parent: None,
            settings: ConnectionSettings::default(),
        };
        let kid = customers.id.clone();
        data.groups.push(customers);
        let mut a = imported("a", "a.example");
        a.folder = vec!["Customers".into(), "Customer A".into()];
        let mut b = imported("b", "b.example");
        b.folder = vec!["Customers".into(), "Customer A".into()];
        let c = imported("c", "c.example");
        let imp = HostsImport {
            hosts: vec![a, b, c],
            warnings: vec![],
        };
        let r = apply_hosts(&mut data, &imp, None);
        assert_eq!((r.added, r.groups_added), (3, 1), "{:?}", r.warnings);
        assert_eq!(data.groups.len(), 2);
        let sub = data.groups.iter().find(|g| g.name == "Customer A").unwrap();
        assert_eq!(sub.parent, Some(kid));
        let ha = data.hosts.iter().find(|h| h.label == "a").unwrap();
        let hb = data.hosts.iter().find(|h| h.label == "b").unwrap();
        assert_eq!(ha.group, Some(sub.id.clone()));
        assert_eq!(hb.group, ha.group);
        assert_eq!(
            data.hosts.iter().find(|h| h.label == "c").unwrap().group,
            None
        );
    }

    #[test]
    fn apply_skips_duplicates_with_inherited_values() {
        let mut data = VaultData::default();
        let ident = Identity {
            id: Id::new(),
            label: "i".into(),
            username: "ops".into(),
            password: None,
            key: None,
        };
        let mut g = Group {
            id: Id::new(),
            name: "G".into(),
            parent: None,
            settings: ConnectionSettings::default(),
        };
        g.settings.port = Some(2222);
        g.settings.identity = Some(ident.id.clone());
        data.identities.push(ident);
        let gid = g.id.clone();
        data.groups.push(g);
        data.hosts.push(Host {
            id: Id::new(),
            label: "old".into(),
            address: "srv".into(),
            group: Some(gid.clone()),
            tags: vec![],
            os: OsHint::default(),
            settings: ConnectionSettings::default(),
            notes: String::new(),
            protocol: Protocol::Ssh,
            serial: None,
        });
        // Same effective port and user, only given explicitly
        let mut same = imported("new", "SRV");
        same.port = Some(2222);
        same.username = Some("ops".into());
        same.folder = vec!["g".into()];
        // Telnet on the same address is a different host
        let mut telnet = ImportedHost::new("t", Protocol::Telnet, "srv");
        telnet.folder = vec!["G".into()];
        let imp = HostsImport {
            hosts: vec![same, telnet.clone(), telnet],
            warnings: vec![],
        };
        let r = apply_hosts(&mut data, &imp, None);
        assert_eq!((r.added, r.skipped_existing), (1, 2), "{:?}", r.warnings);
        let again = apply_hosts(&mut data, &imp, None);
        assert_eq!((again.added, again.skipped_existing), (0, 3));
    }

    #[test]
    fn apply_revalidates_and_reports_missing_group() {
        let mut data = VaultData::default();
        let mut bad = imported("x", "a b");
        bad.port = Some(0);
        let mut ok = imported("ok", "ok.example");
        ok.port = Some(0);
        ok.key_file = Some("id_rsa".into());
        let imp = HostsImport {
            hosts: vec![bad, ok],
            warnings: vec![],
        };
        let r = apply_hosts(&mut data, &imp, Some(&Id::new()));
        assert_eq!(r.added, 1);
        assert!(r.warnings.iter().any(|w| w.contains("group")));
        assert!(r.warnings.iter().any(|w| w.contains("x: Address")));
        let h = &data.hosts[0];
        assert_eq!(h.settings.port, None);
        assert_eq!(h.group, None);
        assert!(h.notes.contains("id_rsa"));
    }
}
