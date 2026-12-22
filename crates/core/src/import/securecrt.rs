//! SecureCRT sessions from VanDyke's XML export. Below `<key name="Sessions">`
//! a `<key>` with values counts as a session, one without as a folder. Encrypted
//! passwords, firewalls and port forwards are only reported.
//!
//! Our own XML reader only knows the five predefined entities and character
//! references. DTDs are skipped, custom entities are never resolved.

use super::{HostsImport, ImportedHost, Warnings, push_checked, read_text, shown};
use crate::model::{FlowControl, Parity, Protocol, SerialSettings};

const TAG: &str = "securecrt";
/// XML exports are verbose (many values per session).
const MAX_XML_TEXT: usize = 32 << 20;
/// Deepest nesting in the XML.
const MAX_DEPTH: usize = 64;

/// An XML element with attributes, children and joined text.
#[derive(Debug, Default)]
struct Element {
    name: String,
    attrs: Vec<(String, String)>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }

    /// Value of a child like `<string name="Hostname">` (ignoring case).
    fn value(&self, name: &str) -> Option<&Element> {
        self.children
            .iter()
            .filter(|c| c.name != "key")
            .find(|c| c.attr("name").is_some_and(|n| n.eq_ignore_ascii_case(name)))
    }

    /// Text of a value, empty counts as missing.
    fn string(&self, name: &str) -> Option<&str> {
        self.value(name)
            .map(|e| e.text.trim())
            .filter(|t| !t.is_empty())
    }

    /// Number of a value, decimal or hex with `0x`.
    fn dword(&self, name: &str) -> Option<u32> {
        let t = self.string(name)?;
        match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
            Some(hex) => u32::from_str_radix(hex, 16).ok(),
            None => t.parse().ok(),
        }
    }
}

/// Reads sessions from a SecureCRT XML export (bytes as read from disk).
pub fn parse_securecrt(bytes: &[u8]) -> HostsImport {
    let mut w = Warnings::default();
    let text = read_text(bytes, MAX_XML_TEXT, &mut w);
    let root = match parse_xml(&text) {
        Ok((root, complete)) => {
            if !complete {
                w.push("The XML ends early, reading what is complete.");
            }
            root
        }
        Err(e) => {
            w.push(format!("The XML is malformed: {e}."));
            return HostsImport {
                hosts: Vec::new(),
                warnings: w.finish(),
            };
        }
    };
    let Some(sessions) = find_sessions(&root) else {
        w.push("No SecureCRT sessions found (<key name=\"Sessions\">).");
        return HostsImport {
            hosts: Vec::new(),
            warnings: w.finish(),
        };
    };
    let mut hosts = Vec::new();
    let mut path = Vec::new();
    let mut full = false;
    walk(sessions, &mut path, &mut hosts, &mut w, &mut full);
    if full {
        super::too_many(&mut w);
    }
    HostsImport {
        hosts,
        warnings: w.finish(),
    }
}

/// First `<key name="Sessions">`, breadth-first search.
fn find_sessions(root: &Element) -> Option<&Element> {
    let mut queue: std::collections::VecDeque<&Element> = root.children.iter().collect();
    while let Some(e) = queue.pop_front() {
        if e.name == "key"
            && e.attr("name")
                .is_some_and(|n| n.eq_ignore_ascii_case("Sessions"))
        {
            return Some(e);
        }
        queue.extend(e.children.iter());
    }
    None
}

/// Walks through folders and sessions. `path` is the current folder path.
fn walk(
    folder: &Element,
    path: &mut Vec<String>,
    hosts: &mut Vec<ImportedHost>,
    w: &mut Warnings,
    full: &mut bool,
) {
    for key in folder.children.iter().filter(|c| c.name == "key") {
        if *full {
            return;
        }
        let name = key.attr("name").unwrap_or("").trim();
        if name.is_empty() || name.starts_with("__") {
            continue;
        }
        let is_session = key.children.iter().any(|c| c.name != "key");
        if is_session {
            // "Default" at the top level is the template for new sessions.
            if path.is_empty() && name.eq_ignore_ascii_case("Default") {
                continue;
            }
            if let Some(mut h) = session(name, key, w) {
                h.folder = path.clone();
                if !push_checked(hosts, h, w) {
                    *full = true;
                    return;
                }
            }
        } else if path.len() < MAX_DEPTH {
            path.push(name.to_string());
            walk(key, path, hosts, w, full);
            path.pop();
        }
    }
}

fn session(name: &str, s: &Element, w: &mut Warnings) -> Option<ImportedHost> {
    let n = shown(name);
    let proto = s.string("Protocol Name").unwrap_or("SSH2");
    let (protocol, port_key) = match proto.to_ascii_lowercase().as_str() {
        "ssh2" => (Protocol::Ssh, "[SSH2] Port"),
        "ssh1" => {
            w.push(format!(
                "{n}: SSH1 is outdated, the session is imported as SSH2."
            ));
            (Protocol::Ssh, "[SSH1] Port")
        }
        "telnet" => (Protocol::Telnet, "Port"),
        "serial" => (Protocol::Serial, ""),
        other => {
            w.push(format!(
                "{n}: Protocol {} is not supported, skipped.",
                shown(other)
            ));
            return None;
        }
    };

    let mut h = if protocol == Protocol::Serial {
        let mut h = ImportedHost::new(name, protocol, s.string("Com Port").unwrap_or(""));
        h.serial = Some(serial(&n, s, w));
        h
    } else {
        let Some(host) = s.string("Hostname") else {
            w.push(format!("{n}: No address, skipped."));
            return None;
        };
        let mut h = ImportedHost::new(name, protocol, host);
        h.username = s.string("Username").map(String::from);
        let port = s.dword(port_key).or_else(|| s.dword("Port"));
        h.port = port.and_then(|p| {
            let p = u16::try_from(p).ok().filter(|&p| p != 0);
            if p.is_none() {
                w.push(format!("{n}: Port invalid, field left out."));
            }
            p
        });
        h
    };
    h.tags = vec![TAG.to_string()];

    if s.string("Password").is_some() || s.string("Password V2").is_some() {
        w.push(format!("{n}: Encrypted password is not imported."));
    }
    if let Some(fw) = s.string("Firewall Name")
        && !fw.eq_ignore_ascii_case("None")
    {
        w.push(format!(
            "{n}: Firewall or proxy \"{}\" is not imported, please set it up by hand.",
            shown(fw)
        ));
    }
    let key_file = s
        .string("Identity Filename V2")
        .or_else(|| s.string("Identity Filename"))
        .map(|f| f.split("::").next().unwrap_or(f).trim())
        .filter(|f| !f.is_empty());
    if let Some(f) = key_file {
        let file = super::file_name(f);
        w.push(format!(
            "{n}: Please import the key \"{file}\" into the Keychain."
        ));
        h.key_file = Some(file);
    }
    let forwards = [
        "Port Forward Table V2",
        "Reverse Forward Table V2",
        "Port Forward Table",
    ]
    .iter()
    .filter_map(|k| s.value(k))
    .any(|e| !e.children.is_empty() || !e.text.trim().is_empty());
    if forwards {
        w.push(format!("{n}: Port forwards are not imported."));
    }
    Some(h)
}

/// Serial values. Stop bits and parity like the Windows constants
/// (0 = 1 stop bit, 1 = 1.5, 2 = 2; parity 0 none, 1 odd, 2 even).
fn serial(name: &str, s: &Element, w: &mut Warnings) -> SerialSettings {
    let mut out = SerialSettings {
        port: s.string("Com Port").unwrap_or("").to_string(),
        ..Default::default()
    };
    if let Some(b) = s.dword("Baud Rate") {
        out.baud = b;
    }
    if let Some(d) = s.dword("Data Bits") {
        out.data_bits = u8::try_from(d).unwrap_or(0);
    }
    match s.dword("Stop Bits") {
        None | Some(0) => out.stop_bits = 1,
        Some(2) => out.stop_bits = 2,
        Some(1) => w.push(format!("{name}: 1.5 stop bits are not supported, using 1.")),
        Some(v) => w.push(format!("{name}: Stop bits ({v}) unknown, using 1.")),
    }
    out.parity = match s.dword("Parity") {
        None | Some(0) => Parity::None,
        Some(1) => Parity::Odd,
        Some(2) => Parity::Even,
        Some(v) => {
            w.push(format!(
                "{name}: Parity ({v}) is not supported, using no parity."
            ));
            Parity::None
        }
    };
    let on = |k: &str| s.dword(k).is_some_and(|v| v != 0);
    out.flow = if on("CTS Flow") || on("RTS Flow") {
        FlowControl::Hardware
    } else if on("XON Flow") {
        FlowControl::Software
    } else {
        if on("DSR Flow") || on("DTR Flow") {
            w.push(format!(
                "{name}: Flow control DSR/DTR is not supported, using none."
            ));
        }
        FlowControl::None
    };
    out
}

/// Reads XML into a tree below an artificial root element. Also returns
/// whether all elements were closed; elements still open at the end are
/// closed, so a truncated export stays readable.
fn parse_xml(text: &str) -> Result<(Element, bool), String> {
    let mut stack: Vec<Element> = vec![Element::default()];
    let mut rest = text;
    while !rest.is_empty() {
        if let Some(r) = rest.strip_prefix("<?") {
            rest = skip_past(r, "?>")?;
        } else if let Some(r) = rest.strip_prefix("<!--") {
            rest = skip_past(r, "-->")?;
        } else if let Some(r) = rest.strip_prefix("<![CDATA[") {
            let end = r.find("]]>").ok_or("CDATA not closed")?;
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&r[..end]);
            }
            rest = &r[end + 3..];
        } else if let Some(r) = rest.strip_prefix("<!") {
            rest = skip_declaration(r)?;
        } else if let Some(r) = rest.strip_prefix("</") {
            let end = r.find('>').ok_or("end tag not closed")?;
            let name = r[..end].trim();
            if stack.len() < 2 {
                return Err(format!("end tag </{}> without a start", shown(name)));
            }
            let el = stack.pop().unwrap_or_default();
            if el.name != name {
                return Err(format!(
                    "</{}> does not match <{}>",
                    shown(name),
                    shown(&el.name)
                ));
            }
            if let Some(parent) = stack.last_mut() {
                parent.children.push(el);
            }
            rest = &r[end + 1..];
        } else if let Some(r) = rest.strip_prefix('<') {
            let (el, closed, after) = parse_start_tag(r)?;
            if closed {
                if let Some(parent) = stack.last_mut() {
                    parent.children.push(el);
                }
            } else {
                if stack.len() > MAX_DEPTH {
                    return Err("nested too deeply".into());
                }
                stack.push(el);
            }
            rest = after;
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            let chunk = decode_entities(&rest[..end]);
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&chunk);
            }
            rest = &rest[end..];
        }
    }
    let complete = stack.len() == 1;
    while stack.len() > 1 {
        let el = stack.pop().unwrap_or_default();
        if let Some(parent) = stack.last_mut() {
            parent.children.push(el);
        }
    }
    Ok((stack.pop().unwrap_or_default(), complete))
}

fn skip_past<'a>(s: &'a str, end: &str) -> Result<&'a str, String> {
    s.find(end)
        .map(|i| &s[i + end.len()..])
        .ok_or_else(|| format!("{end} missing"))
}

/// Skips `<!DOCTYPE ...>` including the internal subset in `[...]`.
fn skip_declaration(s: &str) -> Result<&str, String> {
    let mut depth = 0usize;
    for (i, c) in s.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            '>' if depth == 0 => return Ok(&s[i + 1..]),
            _ => {}
        }
    }
    Err("declaration not closed".into())
}

/// Reads a start tag after the `<`. Returns the element, "self-closing"
/// and the rest.
fn parse_start_tag(s: &str) -> Result<(Element, bool, &str), String> {
    let name_end = s
        .find(|c: char| c.is_whitespace() || c == '>' || c == '/')
        .ok_or("tag not closed")?;
    let name = &s[..name_end];
    if name.is_empty() {
        return Err("tag without a name".into());
    }
    let mut el = Element {
        name: name.to_string(),
        ..Default::default()
    };
    let mut rest = &s[name_end..];
    loop {
        rest = rest.trim_start();
        if let Some(r) = rest.strip_prefix("/>") {
            return Ok((el, true, r));
        }
        if let Some(r) = rest.strip_prefix('>') {
            return Ok((el, false, r));
        }
        if rest.is_empty() {
            return Err(format!("tag <{}> not closed", shown(name)));
        }
        let eq = rest
            .find('=')
            .ok_or_else(|| format!("attribute in <{}> without a value", shown(name)))?;
        let attr = rest[..eq].trim();
        if attr.is_empty() || attr.contains(|c: char| c.is_whitespace() || c == '>' || c == '<') {
            return Err(format!("attribute in <{}> invalid", shown(name)));
        }
        let after = rest[eq + 1..].trim_start();
        let quote = after
            .chars()
            .next()
            .filter(|c| *c == '"' || *c == '\'')
            .ok_or_else(|| format!("attribute {} without quotes", shown(attr)))?;
        let body = &after[1..];
        let close = body
            .find(quote)
            .ok_or_else(|| format!("attribute {} not closed", shown(attr)))?;
        el.attrs
            .push((attr.to_string(), decode_entities(&body[..close])));
        rest = &body[close + 1..];
    }
}

/// `&amp;` `&lt;` `&gt;` `&quot;` `&apos;` and `&#N;` `&#xH;`. Anything unknown
/// is left as it is.
fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';').filter(|&e| e <= 12) else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent.strip_prefix('#').and_then(|num| {
                let code = match num.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok(),
                    None => num.parse().ok(),
                }?;
                char::from_u32(code)
            }),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &tail[end + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn has_warning(warnings: &[String], part: &str) -> bool {
        warnings.iter().any(|w| w.contains(part))
    }

    fn export(sessions: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\r\n<VanDyke version=\"3.0\">\r\n\
             <key name=\"Sessions\">\r\n{sessions}</key>\r\n</VanDyke>\r\n"
        )
    }

    #[test]
    fn sessions_in_nested_folders() {
        let xml = export(
            r#"<key name="Default"><string name="Hostname">template</string></key>
<key name="Customers">
  <key name="Customer &amp; Partner">
    <key name="web01">
      <dword name="[SSH2] Port">2222</dword>
      <string name="Hostname">Web.Example.com</string>
      <string name="Username">deploy</string>
      <string name="Protocol Name">SSH2</string>
      <string name="Password V2">02:abcdef0123456789</string>
      <string name="Firewall Name">None</string>
    </key>
  </key>
  <key name="telnet-box">
    <string name="Protocol Name">Telnet</string>
    <string name="Hostname">192.0.2.1</string>
    <dword name="Port">23</dword>
  </key>
</key>
<key name="top"><string name="Hostname">top.example</string></key>
"#,
        );
        let imp = parse_securecrt(xml.as_bytes());
        assert_eq!(imp.hosts.len(), 3, "{:?}", imp.warnings);
        let web = &imp.hosts[0];
        assert_eq!(web.label, "web01");
        assert_eq!(web.folder, ["Customers", "Customer & Partner"]);
        assert_eq!(web.address, "web.example.com");
        assert_eq!(web.port, Some(2222));
        assert_eq!(web.username.as_deref(), Some("deploy"));
        assert_eq!(web.password, None);
        assert_eq!(web.tags, ["securecrt"]);
        let tel = &imp.hosts[1];
        assert_eq!(tel.protocol, Protocol::Telnet);
        assert_eq!(tel.folder, ["Customers"]);
        assert_eq!(tel.port, Some(23));
        let top = &imp.hosts[2];
        assert!(top.folder.is_empty());
        assert_eq!(
            top.protocol,
            Protocol::Ssh,
            "without a protocol SSH2 applies"
        );
        assert!(has_warning(&imp.warnings, "web01: Encrypted password"));
        assert!(!format!("{imp:?}").contains("abcdef"));
        assert_eq!(imp.warnings.len(), 1, "{:?}", imp.warnings);
    }

    #[test]
    fn serial_and_unsupported_things() {
        let xml = export(
            r#"<key name="console">
  <string name="Protocol Name">Serial</string>
  <string name="Com Port">COM5</string>
  <dword name="Baud Rate">115200</dword>
  <dword name="Data Bits">7</dword>
  <dword name="Parity">1</dword>
  <dword name="Stop Bits">2</dword>
  <dword name="CTS Flow">1</dword>
</key>
<key name="raw"><string name="Protocol Name">RLogin</string><string name="Hostname">a</string></key>
<key name="legacy"><string name="Protocol Name">SSH1</string><string name="Hostname">old</string><dword name="[SSH1] Port">0x16</dword></key>
<key name="fw">
  <string name="Hostname">fw.example</string>
  <string name="Firewall Name">Session:bastion</string>
  <string name="Identity Filename V2">C:\Users\me\.ssh\id_ed25519::rawkey</string>
  <array name="Port Forward Table V2"><string>8080|localhost|80</string></array>
</key>
<key name="empty"><string name="Hostname"></string></key>
"#,
        );
        let imp = parse_securecrt(xml.as_bytes());
        assert_eq!(imp.hosts.len(), 3, "{:?}", imp.warnings);
        let c = &imp.hosts[0];
        assert_eq!(c.protocol, Protocol::Serial);
        assert_eq!(c.address, "COM5");
        let s = c.serial.as_ref().unwrap();
        assert_eq!((s.baud, s.data_bits, s.stop_bits), (115200, 7, 2));
        assert_eq!((s.parity, s.flow), (Parity::Odd, FlowControl::Hardware));
        assert_eq!(imp.hosts[1].port, Some(22));
        assert_eq!(imp.hosts[2].key_file.as_deref(), Some("id_ed25519"));
        assert!(has_warning(&imp.warnings, "raw: Protocol rlogin"));
        assert!(has_warning(&imp.warnings, "legacy: SSH1 is outdated"));
        assert!(has_warning(
            &imp.warnings,
            "fw: Firewall or proxy \"Session:bastion\""
        ));
        assert!(has_warning(
            &imp.warnings,
            "fw: Please import the key \"id_ed25519\" into the Keychain"
        ));
        assert!(has_warning(&imp.warnings, "fw: Port forwards"));
        assert!(has_warning(&imp.warnings, "empty: No address"));
    }

    #[test]
    fn xml_reader_basics() {
        let (root, complete) = parse_xml(
            "<?xml version='1.0'?><!DOCTYPE x [<!ENTITY a \"b\">]><!-- c --><a x='1 &lt; 2' y=\"&#65;&#x42;\"><b/>t&amp;&unknown;<![CDATA[<raw>]]></a>",
        )
        .unwrap();
        assert!(complete);
        let a = &root.children[0];
        assert_eq!(a.attr("x"), Some("1 < 2"));
        assert_eq!(a.attr("y"), Some("AB"));
        assert_eq!(a.children[0].name, "b");
        assert_eq!(a.text, "t&&unknown;<raw>");
    }

    #[test]
    fn xml_errors_and_truncation() {
        assert!(parse_xml("<a></b>").is_err());
        assert!(parse_xml("</a>").is_err());
        assert!(parse_xml("<a x=1>").is_err());
        assert!(parse_xml("<a").is_err());
        assert!(parse_xml(&"<a>".repeat(MAX_DEPTH + 5)).is_err());
        let (_, complete) = parse_xml("<a><b>").unwrap();
        assert!(!complete);

        let imp = parse_securecrt(b"<VanDyke><key name=\"Sessions\"></VanDyke>");
        assert!(has_warning(&imp.warnings, "malformed"));
        let cut = "<VanDyke><key name=\"Sessions\"><key name=\"a\"><string name=\"Hostname\">a.example</string></key><key name=\"b\">";
        let imp = parse_securecrt(cut.as_bytes());
        assert_eq!(imp.hosts.len(), 1);
        assert!(has_warning(&imp.warnings, "ends early"));
        let imp = parse_securecrt(b"<VanDyke/>");
        assert!(has_warning(&imp.warnings, "No SecureCRT sessions"));
    }

    #[test]
    fn utf16_export() {
        let xml = export(r#"<key name="Café"><string name="Hostname">h</string></key>"#);
        let bytes: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(xml.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        let imp = parse_securecrt(&bytes);
        assert_eq!(imp.hosts[0].label, "Café");
    }
}
