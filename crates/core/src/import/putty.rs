//! PuTTY sessions from a .reg file, as written by
//! `reg export HKCU\Software\SimonTatham\PuTTY\Sessions file.reg`
//! (UTF-16LE with BOM; UTF-8 and REGEDIT4 work too). Proxy through Telnet or a local
//! command, port forwards and commands after connecting are never imported.

use super::{HostsImport, ImportedHost, Warnings, push_checked, read_text, shown};
use crate::model::{FlowControl, Parity, Protocol, Proxy, ProxyKind, SerialSettings};
use crate::secret::Secret;

const TAG: &str = "putty";
/// .reg files with many sessions are large (UTF-16, many values per session).
const MAX_REG_TEXT: usize = 16 << 20;

/// Value from the .reg file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Value {
    Str(String),
    Dword(u32),
    /// hex:, hex(2): and the like, not needed
    Other,
}

struct Section {
    path: String,
    values: Vec<(String, Value)>,
}

impl Section {
    fn get(&self, name: &str) -> Option<&Value> {
        self.values
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(name))
            .map(|(_, v)| v)
    }

    /// String, empty counts as missing.
    fn str(&self, name: &str) -> Option<&str> {
        match self.get(name) {
            Some(Value::Str(s)) if !s.trim().is_empty() => Some(s.as_str()),
            _ => None,
        }
    }

    fn dword(&self, name: &str) -> Option<u32> {
        match self.get(name) {
            Some(Value::Dword(d)) => Some(*d),
            _ => None,
        }
    }
}

/// Reads the sessions from a .reg file (bytes as read from disk).
pub fn parse_putty_reg(bytes: &[u8]) -> HostsImport {
    let mut w = Warnings::default();
    let text = read_text(bytes, MAX_REG_TEXT, &mut w);
    let first = text.lines().map(str::trim).find(|l| !l.is_empty());
    if !matches!(
        first,
        Some("Windows Registry Editor Version 5.00") | Some("REGEDIT4")
    ) {
        w.push("The file does not start like a .reg file, reading it anyway.");
    }

    let mut hosts = Vec::new();
    let mut found = 0;
    for s in parse_sections(&text) {
        let Some(name) = session_name(&s.path) else {
            continue;
        };
        if name == "Default Settings" {
            continue;
        }
        found += 1;
        let Some(h) = session(&name, &s, &mut w) else {
            continue;
        };
        if !push_checked(&mut hosts, h, &mut w) {
            super::too_many(&mut w);
            break;
        }
    }
    if found == 0 {
        w.push("No PuTTY sessions found (key ...\\SimonTatham\\PuTTY\\Sessions\\...).");
    }
    HostsImport {
        hosts,
        warnings: w.finish(),
    }
}

/// Splits the file into keys with their values. Lines ending in `\`
/// continue on the next line.
fn parse_sections(text: &str) -> Vec<Section> {
    let mut out: Vec<Section> = Vec::new();
    let mut logical = String::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        let trimmed = if logical.is_empty() {
            line.trim()
        } else {
            line.trim_start()
        };
        // Only hex values span several lines; strings end with `"`.
        if let Some(cont) = trimmed.strip_suffix('\\') {
            logical.push_str(cont);
            continue;
        }
        logical.push_str(trimmed);
        let l = std::mem::take(&mut logical);
        if l.is_empty() || l.starts_with(';') {
            continue;
        }
        if let Some(path) = l.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            out.push(Section {
                path: path.to_string(),
                values: Vec::new(),
            });
            continue;
        }
        if let (Some(sec), Some((name, value))) = (out.last_mut(), parse_value(&l)) {
            sec.values.push((name, value));
        }
    }
    out
}

/// `"Name"=Value`. The default value `@=` is not needed.
fn parse_value(line: &str) -> Option<(String, Value)> {
    let (name, rest) = parse_quoted(line)?;
    let rest = rest.trim_start().strip_prefix('=')?.trim_start();
    let value = if rest.starts_with('"') {
        Value::Str(parse_quoted(rest)?.0)
    } else if let Some(hex) = rest.strip_prefix("dword:") {
        let hex = hex.trim();
        if hex.is_empty() || hex.len() > 8 {
            return None;
        }
        Value::Dword(u32::from_str_radix(hex, 16).ok()?)
    } else {
        Value::Other
    };
    Some((name, value))
}

/// Quoted string with `\\` and `\"`. Returns the rest.
fn parse_quoted(s: &str) -> Option<(String, &str)> {
    let body = s.strip_prefix('"')?;
    let mut out = String::new();
    let mut it = body.char_indices();
    while let Some((i, c)) = it.next() {
        match c {
            '\\' => match it.next() {
                Some((_, n)) => out.push(n),
                None => return None,
            },
            '"' => return Some((out, &body[i + 1..])),
            _ => out.push(c),
        }
    }
    None
}

/// Session name from the key path, `None` for other keys.
fn session_name(path: &str) -> Option<String> {
    if path.starts_with('-') {
        return None;
    }
    let lower = path.to_ascii_lowercase();
    let marker = "\\simontatham\\putty\\sessions\\";
    let at = lower.find(marker)? + marker.len();
    let enc = &path[at..];
    if enc.is_empty() || enc.contains('\\') {
        return None;
    }
    Some(url_decode(enc))
}

/// `%XX` to bytes; the bytes as UTF-8, otherwise as Windows-1252.
fn url_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && b[i + 1].is_ascii_hexdigit()
            && b[i + 2].is_ascii_hexdigit()
            && let Some(v) = std::str::from_utf8(&b[i + 1..i + 3])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    super::decode_text(&out)
}

/// Builds the host of a session. Unsupported protocols are reported.
fn session(name: &str, s: &Section, w: &mut Warnings) -> Option<ImportedHost> {
    let shown_name = shown(name);
    let protocol = match s
        .str("Protocol")
        .unwrap_or("ssh")
        .to_ascii_lowercase()
        .as_str()
    {
        "ssh" => Protocol::Ssh,
        "telnet" => Protocol::Telnet,
        "serial" => Protocol::Serial,
        other => {
            w.push(format!(
                "{shown_name}: Protocol {} is not supported, skipped.",
                shown(other)
            ));
            return None;
        }
    };

    let mut h = if protocol == Protocol::Serial {
        let mut h = ImportedHost::new(name, protocol, s.str("SerialLine").unwrap_or(""));
        h.serial = Some(serial(&shown_name, s, w));
        h
    } else {
        let Some(raw) = s.str("HostName") else {
            w.push(format!("{shown_name}: No address, skipped."));
            return None;
        };
        let raw = raw.trim();
        let (user, host) = match raw.rsplit_once('@') {
            Some((u, h)) => (Some(u), h),
            None => (None, raw),
        };
        let mut h = ImportedHost::new(name, protocol, host);
        h.username = user.or(s.str("UserName")).map(String::from);
        h.port = s.dword("PortNumber").and_then(|p| {
            let p = u16::try_from(p).ok().filter(|&p| p != 0);
            if p.is_none() {
                w.push(format!("{shown_name}: Port invalid, field left out."));
            }
            p
        });
        h.proxy = proxy(&shown_name, s, w);
        h
    };
    h.tags = vec![TAG.to_string()];

    if let Some(f) = s.str("PublicKeyFile") {
        let file = super::file_name(f);
        w.push(format!(
            "{shown_name}: Please import the key \"{file}\" into the Keychain."
        ));
        h.key_file = Some(file);
    }
    if s.str("PortForwardings").is_some() {
        w.push(format!("{shown_name}: Port forwards are not imported."));
    }
    if s.str("RemoteCommand").is_some() {
        w.push(format!(
            "{shown_name}: Command after connecting (RemoteCommand) is not imported."
        ));
    }
    Some(h)
}

fn serial(name: &str, s: &Section, w: &mut Warnings) -> SerialSettings {
    let mut out = SerialSettings {
        port: s.str("SerialLine").unwrap_or("").to_string(),
        ..Default::default()
    };
    if let Some(b) = s.dword("SerialSpeed") {
        out.baud = b;
    }
    if let Some(d) = s.dword("SerialDataBits") {
        out.data_bits = u8::try_from(d).unwrap_or(0);
    }
    match s.dword("SerialStopHalfbits") {
        None | Some(2) => out.stop_bits = 1,
        Some(4) => out.stop_bits = 2,
        Some(3) => w.push(format!("{name}: 1.5 stop bits are not supported, using 1.")),
        Some(v) => w.push(format!(
            "{name}: Stop bits ({v} half bits) unknown, using 1."
        )),
    }
    out.parity = match s.dword("SerialParity") {
        None | Some(0) => Parity::None,
        Some(1) => Parity::Odd,
        Some(2) => Parity::Even,
        Some(v) => {
            let kind = match v {
                3 => "Mark",
                4 => "Space",
                _ => "unknown",
            };
            w.push(format!(
                "{name}: Parity {kind} is not supported, using no parity."
            ));
            Parity::None
        }
    };
    out.flow = match s.dword("SerialFlowControl") {
        None | Some(0) => FlowControl::None,
        Some(1) => FlowControl::Software,
        Some(2) => FlowControl::Hardware,
        Some(v) => {
            let kind = if v == 3 { "DSR/DTR" } else { "unknown" };
            w.push(format!(
                "{name}: Flow control {kind} is not supported, using none."
            ));
            FlowControl::None
        }
    };
    out
}

/// Proxy of the session. Only SOCKS5 and HTTP; everything else is reported.
fn proxy(name: &str, s: &Section, w: &mut Warnings) -> Option<Proxy> {
    let kind = match s.dword("ProxyMethod").unwrap_or(0) {
        0 => return None,
        2 => ProxyKind::Socks5,
        3 => ProxyKind::Http,
        1 => {
            w.push(format!(
                "{name}: SOCKS4 proxy is not supported, proxy left out."
            ));
            return None;
        }
        4 => {
            w.push(format!(
                "{name}: Telnet proxy sends a command and is not imported for security reasons."
            ));
            return None;
        }
        5 => {
            w.push(format!(
                "{name}: Proxy through a local command is not imported for security reasons."
            ));
            return None;
        }
        v => {
            w.push(format!(
                "{name}: Proxy type {v} is not supported (for an SSH proxy, please set up a jump host), proxy left out."
            ));
            return None;
        }
    };
    let Some(host) = s.str("ProxyHost") else {
        w.push(format!("{name}: Proxy without an address, proxy left out."));
        return None;
    };
    let port = s
        .dword("ProxyPort")
        .and_then(|p| u16::try_from(p).ok())
        .unwrap_or(0);
    Some(Proxy {
        kind,
        host: host.to_string(),
        port,
        username: s.str("ProxyUsername").map(String::from),
        password: s.str("ProxyPassword").map(Secret::new),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_warning(warnings: &[String], part: &str) -> bool {
        warnings.iter().any(|w| w.contains(part))
    }

    fn utf16(text: &str) -> Vec<u8> {
        [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    }

    const KEY: &str = r"HKEY_CURRENT_USER\Software\SimonTatham\PuTTY\Sessions";

    fn reg(body: &str) -> String {
        format!("Windows Registry Editor Version 5.00\r\n\r\n[{KEY}]\r\n\r\n{body}")
    }

    #[test]
    fn utf16_export_with_url_encoded_names() {
        let text = reg(&format!(
            "[{KEY}\\Default%20Settings]\r\n\"HostName\"=\"default.example\"\r\n\r\n\
             [{KEY}\\My%20Server%20%28prod%29]\r\n\"Present\"=dword:00000001\r\n\
             \"HostName\"=\"deploy@Web.Example.com\"\r\n\"PortNumber\"=dword:000008ae\r\n\
             \"UserName\"=\"ignored\"\r\n\"Protocol\"=\"ssh\"\r\n\"ProxyMethod\"=dword:00000000\r\n\r\n\
             [{KEY}\\Caf%C3%A9]\r\n\"HostName\"=\"10.0.0.1\"\r\n\"UserName\"=\"admin\"\r\n\
             \"Protocol\"=\"telnet\"\r\n\"PortNumber\"=dword:00000017\r\n"
        ));
        let imp = parse_putty_reg(&utf16(&text));
        assert_eq!(imp.hosts.len(), 2, "{:?}", imp.warnings);
        let a = &imp.hosts[0];
        assert_eq!(a.label, "My Server (prod)");
        assert_eq!(a.address, "web.example.com");
        assert_eq!(a.username.as_deref(), Some("deploy"));
        assert_eq!(a.port, Some(2222));
        assert_eq!(a.protocol, Protocol::Ssh);
        assert_eq!(a.tags, ["putty"]);
        assert_eq!(a.proxy, None);
        let b = &imp.hosts[1];
        assert_eq!(b.label, "Café");
        assert_eq!(b.protocol, Protocol::Telnet);
        assert_eq!(b.port, Some(23));
        assert_eq!(b.username.as_deref(), Some("admin"));
        assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
    }

    #[test]
    fn utf8_and_regedit4_and_escaped_strings() {
        let text = format!(
            "REGEDIT4\n\n[{KEY}\\a]\n\"HostName\"=\"srv\"\n\"PublicKeyFile\"=\"C:\\\\Users\\\\me\\\\my\\\"key.ppk\"\n"
        );
        let imp = parse_putty_reg(text.as_bytes());
        assert_eq!(imp.hosts.len(), 1, "{:?}", imp.warnings);
        assert_eq!(imp.hosts[0].key_file.as_deref(), Some("my\"key.ppk"));
        assert!(has_warning(
            &imp.warnings,
            "a: Please import the key \"my\"key.ppk\" into the Keychain."
        ));
        assert!(!format!("{imp:?}").contains("Users"), "no path");
    }

    #[test]
    fn serial_session() {
        let text = reg(&format!(
            "[{KEY}\\Switch]\r\n\"Protocol\"=\"serial\"\r\n\"SerialLine\"=\"COM3\"\r\n\
             \"SerialSpeed\"=dword:0001c200\r\n\"SerialDataBits\"=dword:00000007\r\n\
             \"SerialStopHalfbits\"=dword:00000004\r\n\"SerialParity\"=dword:00000002\r\n\
             \"SerialFlowControl\"=dword:00000001\r\n\"HostName\"=\"\"\r\n\r\n\
             [{KEY}\\Old]\r\n\"Protocol\"=\"serial\"\r\n\"SerialLine\"=\"COM1\"\r\n\
             \"SerialStopHalfbits\"=dword:00000003\r\n\"SerialParity\"=dword:00000003\r\n\
             \"SerialFlowControl\"=dword:00000003\r\n"
        ));
        let imp = parse_putty_reg(&utf16(&text));
        assert_eq!(imp.hosts.len(), 2, "{:?}", imp.warnings);
        let h = &imp.hosts[0];
        assert_eq!(h.protocol, Protocol::Serial);
        assert_eq!(h.address, "COM3");
        let s = h.serial.as_ref().unwrap();
        assert_eq!(s.port, "COM3");
        assert_eq!((s.baud, s.data_bits, s.stop_bits), (115200, 7, 2));
        assert_eq!((s.parity, s.flow), (Parity::Even, FlowControl::Software));
        let old = imp.hosts[1].serial.as_ref().unwrap();
        assert_eq!((old.baud, old.data_bits, old.stop_bits), (9600, 8, 1));
        assert_eq!((old.parity, old.flow), (Parity::None, FlowControl::None));
        assert!(has_warning(&imp.warnings, "Old: 1.5 stop bits"));
        assert!(has_warning(&imp.warnings, "Old: Parity Mark"));
        assert!(has_warning(&imp.warnings, "Old: Flow control DSR/DTR"));
    }

    #[test]
    fn proxies_supported_and_refused() {
        let s = |name: &str, method: u32| {
            format!(
                "[{KEY}\\{name}]\r\n\"HostName\"=\"{name}.example\"\r\n\"ProxyMethod\"=dword:{method:08x}\r\n\
                 \"ProxyHost\"=\"proxy.example\"\r\n\"ProxyPort\"=dword:00000438\r\n\
                 \"ProxyUsername\"=\"pu\"\r\n\"ProxyPassword\"=\"pp\"\r\n\
                 \"ProxyTelnetCommand\"=\"calc.exe\"\r\n\r\n"
            )
        };
        let body: String = [
            ("s5", 2),
            ("http", 3),
            ("s4", 1),
            ("tel", 4),
            ("cmd", 5),
            ("new", 6),
        ]
        .iter()
        .map(|(n, m)| s(n, *m))
        .collect();
        let imp = parse_putty_reg(&utf16(&reg(&body)));
        assert_eq!(
            imp.hosts.len(),
            6,
            "the host stays, only the proxy is dropped"
        );
        let p = imp.hosts[0].proxy.as_ref().unwrap();
        assert_eq!(p.kind, ProxyKind::Socks5);
        assert_eq!((p.host.as_str(), p.port), ("proxy.example", 1080));
        assert_eq!(p.username.as_deref(), Some("pu"));
        assert_eq!(p.password.as_ref().unwrap().expose(), "pp");
        assert_eq!(imp.hosts[1].proxy.as_ref().unwrap().kind, ProxyKind::Http);
        assert!(imp.hosts[2..].iter().all(|h| h.proxy.is_none()));
        assert!(has_warning(&imp.warnings, "s4: SOCKS4"));
        assert!(has_warning(&imp.warnings, "tel: Telnet proxy"));
        assert!(has_warning(
            &imp.warnings,
            "cmd: Proxy through a local command"
        ));
        assert!(has_warning(&imp.warnings, "new: Proxy type 6"));
        assert!(
            !format!("{imp:?}").contains("calc"),
            "the command ends up nowhere"
        );
    }

    #[test]
    fn unsupported_protocols_and_extras_are_reported() {
        let text = reg(&format!(
            "[{KEY}\\raw]\r\n\"HostName\"=\"a\"\r\n\"Protocol\"=\"raw\"\r\n\r\n\
             [{KEY}\\rl]\r\n\"HostName\"=\"a\"\r\n\"Protocol\"=\"rlogin\"\r\n\r\n\
             [{KEY}\\empty]\r\n\"HostName\"=\"\"\r\n\r\n\
             [{KEY}\\fwd]\r\n\"HostName\"=\"b\"\r\n\"PortForwardings\"=\"L8080=localhost:80\"\r\n\
             \"RemoteCommand\"=\"rm -rf /\"\r\n\r\n\
             [{KEY}\\evil]\r\n\"HostName\"=\"-oProxyCommand=calc\"\r\n"
        ));
        let imp = parse_putty_reg(&utf16(&text));
        assert_eq!(imp.hosts.len(), 1);
        assert_eq!(imp.hosts[0].label, "fwd");
        assert!(has_warning(&imp.warnings, "raw: Protocol raw"));
        assert!(has_warning(&imp.warnings, "rl: Protocol rlogin"));
        assert!(has_warning(&imp.warnings, "empty: No address"));
        assert!(has_warning(&imp.warnings, "fwd: Port forwards"));
        assert!(has_warning(&imp.warnings, "fwd: Command after connecting"));
        assert!(has_warning(&imp.warnings, "evil: Address"));
    }

    #[test]
    fn other_keys_continuations_and_deletions_are_ignored() {
        let text = format!(
            "Windows Registry Editor Version 5.00\r\n\r\n\
             [HKEY_CURRENT_USER\\Software\\SimonTatham\\PuTTY\\SshHostKeys]\r\n\"x\"=\"y\"\r\n\r\n\
             [{KEY}\\a]\r\n\"HostName\"=\"a.example\"\r\n\"Blob\"=hex:01,02,\\\r\n  03,04\r\n\
             \"PortNumber\"=dword:00000016\r\n\r\n\
             [{KEY}\\a\\Sub]\r\n\"HostName\"=\"b.example\"\r\n\r\n\
             [-{KEY}\\gone]\r\n"
        );
        let imp = parse_putty_reg(text.as_bytes());
        assert_eq!(imp.hosts.len(), 1, "{:?}", imp.warnings);
        assert_eq!(imp.hosts[0].port, Some(22));
    }

    #[test]
    fn not_a_reg_file() {
        let imp = parse_putty_reg(b"hello");
        assert!(imp.hosts.is_empty());
        assert!(has_warning(&imp.warnings, "not start like a .reg file"));
        assert!(has_warning(&imp.warnings, "No PuTTY sessions"));
    }

    #[test]
    fn url_decoding() {
        assert_eq!(url_decode("a%20b%25c"), "a b%c");
        assert_eq!(url_decode("%ZZ%2"), "%ZZ%2");
        assert_eq!(url_decode("Caf%E9"), "Café");
        assert_eq!(url_decode("Caf%C3%A9"), "Café");
    }
}
