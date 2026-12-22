//! MobaXterm sessions from .mobaconf, .mxtsessions or `MobaXterm.ini`. They live
//! in `[Bookmarks]` and `[Bookmarks_N]`: `SubRep=` is the folder path (separated
//! by `\`), every other line `Name=#Icon#Kind%Address%Port%User%...` is a
//! session. SSH and Telnet are imported. Serial sessions are only reported, their
//! field layout is not reliably known. `[Passwords]` is not read.

use super::{HostsImport, ImportedHost, Warnings, parse_port, push_checked, read_text, shown};
use crate::model::Protocol;

const TAG: &str = "mobaxterm";
/// MobaXterm.ini contains much more than the sessions.
const MAX_INI_TEXT: usize = 8 << 20;

/// A [Bookmarks...] section: folder path and sessions (name, value).
#[derive(Default)]
struct Section {
    folder: Vec<String>,
    sessions: Vec<(String, String)>,
}

/// Reads sessions from a MobaXterm file (bytes as read from disk;
/// MobaXterm writes Windows-1252 or UTF-8).
pub fn parse_mobaxterm(bytes: &[u8]) -> HostsImport {
    let mut w = Warnings::default();
    let text = read_text(bytes, MAX_INI_TEXT, &mut w);
    let mut hosts = Vec::new();
    let mut found = 0;
    let mut full = false;

    let mut sections: Vec<Section> = Vec::new();
    let mut in_bookmarks = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|r| r.strip_suffix(']')) {
            in_bookmarks = is_bookmarks(name);
            if in_bookmarks {
                sections.push(Section::default());
            }
            continue;
        }
        if !in_bookmarks {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let Some(sec) = sections.last_mut() else {
            continue;
        };
        if key.trim().eq_ignore_ascii_case("SubRep") {
            sec.folder = value
                .split('\\')
                .map(|p| unescape(p.trim()))
                .filter(|p| !p.is_empty())
                .collect();
        } else if value.trim_start().starts_with('#') {
            sec.sessions
                .push((unescape(key.trim()), value.trim().to_string()));
        }
    }

    'outer: for sec in &sections {
        for (name, value) in &sec.sessions {
            found += 1;
            let Some(mut h) = session(name, value, &mut w) else {
                continue;
            };
            h.folder = sec.folder.clone();
            h.tags = vec![TAG.to_string()];
            if !push_checked(&mut hosts, h, &mut w) {
                full = true;
                break 'outer;
            }
        }
    }
    if full {
        super::too_many(&mut w);
    }
    if found == 0 {
        w.push("No MobaXterm sessions found (section [Bookmarks]).");
    }
    HostsImport {
        hosts,
        warnings: w.finish(),
    }
}

/// `Bookmarks` or `Bookmarks_N`.
fn is_bookmarks(section: &str) -> bool {
    let s = section.trim();
    if s.eq_ignore_ascii_case("Bookmarks") {
        return true;
    }
    match s.get(..10) {
        Some(p) if p.eq_ignore_ascii_case("Bookmarks_") => {
            let n = &s[10..];
            !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())
        }
        _ => false,
    }
}

/// Escape sequences MobaXterm uses to write separators inside values.
fn unescape(s: &str) -> String {
    s.replace("__DIEZE__", "#")
        .replace("__PIPE__", "|")
        .replace("__PERCENT__", "%")
}

/// Name of a session kind for messages.
fn kind_name(kind: &str) -> String {
    let name = match kind {
        "2" => "Rsh",
        "3" => "XDMCP",
        "4" => "RDP",
        "5" => "VNC",
        "6" => "FTP",
        "7" => "SFTP",
        "8" => "serial",
        "9" => "File",
        "10" => "Shell",
        "11" => "Browser",
        "12" => "Mosh",
        "13" => "AWS S3",
        "14" => "WSL",
        other => return format!("number {}", shown(other)),
    };
    name.to_string()
}

/// Builds the host of a session `#Icon#Kind%Address%Port%User%...`.
fn session(name: &str, value: &str, w: &mut Warnings) -> Option<ImportedHost> {
    let shown_name = shown(name);
    let mut groups = value.trim_start_matches('#').split('#');
    let _icon = groups.next();
    let main = groups.next().unwrap_or("");
    let fields: Vec<&str> = main.split('%').collect();
    let kind = fields.first().map(|k| k.trim()).unwrap_or("");
    let protocol = match kind {
        "0" => Protocol::Ssh,
        "1" => Protocol::Telnet,
        "8" => {
            w.push(format!(
                "{shown_name}: Serial sessions from MobaXterm are not imported yet, please create them by hand."
            ));
            return None;
        }
        other => {
            w.push(format!(
                "{shown_name}: Session kind {} is not supported, skipped.",
                kind_name(other)
            ));
            return None;
        }
    };
    let field = |i: usize| fields.get(i).map(|f| f.trim()).unwrap_or("");
    let host = field(1);
    if host.is_empty() {
        w.push(format!("{shown_name}: No address, skipped."));
        return None;
    }
    let mut h = ImportedHost::new(name, protocol, host);
    let port = field(2);
    if !port.is_empty() {
        h.port = parse_port(port);
        if h.port.is_none() {
            w.push(format!(
                "{shown_name}: Port \"{}\" invalid, field left out.",
                shown(port)
            ));
        }
    }
    if protocol == Protocol::Ssh {
        let user = unescape(field(3));
        if !user.is_empty() && user != "<default>" {
            h.username = Some(user);
        }
    }
    Some(h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::apply_hosts;
    use crate::model::VaultData;

    fn has_warning(warnings: &[String], part: &str) -> bool {
        warnings.iter().any(|w| w.contains(part))
    }

    const SSH_TAIL: &str = "%%-1%-1%%%22%%0%0%0%%%-1%0%0%0%%1080%%0%0%1#MobaFont%10%0%0%-1%15%236,236,236%30,30,30%180,180,192%0%-1%0%%xterm%-1%-1%_Std_Colors_0_%80%24%0%1%-1%<none>%%0%0%-1#0# #-1";

    #[test]
    fn bookmarks_with_nested_folders() {
        let text = format!(
            "[Bookmarks]\r\nSubRep=\r\nImgNum=42\r\nRoot Host=#109#0%root.example%22%admin{SSH_TAIL}\r\n\r\n\
             [Bookmarks_1]\r\nSubRep=Customers\r\nImgNum=41\r\nWeb 01=#109#0%10.0.0.5%2222%deploy{SSH_TAIL}\r\n\r\n\
             [Bookmarks_2]\r\nSubRep=Customers\\Customer A\r\nImgNum=41\r\nOld device=#98#1%192.0.2.7%23%%%2%%%%%0%0%%1080%#MobaFont%10#0# #-1\r\n"
        );
        let imp = parse_mobaxterm(text.as_bytes());
        assert_eq!(imp.hosts.len(), 3, "{:?}", imp.warnings);
        let root = &imp.hosts[0];
        assert_eq!(root.label, "Root Host");
        assert!(root.folder.is_empty());
        assert_eq!(root.address, "root.example");
        assert_eq!(root.port, Some(22));
        assert_eq!(root.username.as_deref(), Some("admin"));
        assert_eq!(root.tags, ["mobaxterm"]);
        let web = &imp.hosts[1];
        assert_eq!(web.folder, ["Customers"]);
        assert_eq!(
            (web.port, web.username.as_deref()),
            (Some(2222), Some("deploy"))
        );
        let tel = &imp.hosts[2];
        assert_eq!(tel.protocol, Protocol::Telnet);
        assert_eq!(tel.folder, ["Customers", "Customer A"]);
        assert_eq!((tel.address.as_str(), tel.port), ("192.0.2.7", Some(23)));
        assert_eq!(tel.username, None);
        assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);

        let mut data = VaultData::default();
        let r = apply_hosts(&mut data, &imp, None);
        assert_eq!((r.added, r.groups_added), (3, 2));
        let sub = data.groups.iter().find(|g| g.name == "Customer A").unwrap();
        let customers = data.groups.iter().find(|g| g.name == "Customers").unwrap();
        assert_eq!(sub.parent, Some(customers.id.clone()));
    }

    #[test]
    fn other_kinds_are_reported_and_other_sections_ignored() {
        let text = "[Misc]\nfoo=#109#0%should.not%22%x\n\
                    [Bookmarks]\nSubRep=\nRDP=#91#4%win.example%3389%admin%0\nSerial=#131#8%COM3%115200%3%0%0%1%2%\n\
                    Browser=#140#11%https://x%\nBroken=#109#0%%22%\nEvil=#109#0%-oProxyCommand=calc%22%\n\
                    Port=#109#0%p.example%abc%\nImgNum=42\n\
                    [Passwords]\nadmin@win.example=_encrypted_\n";
        let imp = parse_mobaxterm(text.as_bytes());
        assert_eq!(imp.hosts.len(), 1, "{:?}", imp.warnings);
        assert_eq!(imp.hosts[0].address, "p.example");
        assert_eq!(imp.hosts[0].port, None);
        assert!(has_warning(&imp.warnings, "RDP: Session kind RDP"));
        assert!(has_warning(&imp.warnings, "Serial: Serial sessions"));
        assert!(has_warning(&imp.warnings, "Browser: Session kind Browser"));
        assert!(has_warning(&imp.warnings, "Broken: No address"));
        assert!(has_warning(&imp.warnings, "Evil: Address"));
        assert!(has_warning(&imp.warnings, "Port: Port \"abc\""));
        assert!(!format!("{imp:?}").contains("_encrypted_"));
    }

    #[test]
    fn cp1252_and_escapes() {
        let mut bytes = b"[Bookmarks_3]\r\nSubRep=Caf\xE9\\Room __DIEZE__1\r\n".to_vec();
        bytes.extend_from_slice(b"Printer=#109#0%printer.lan%%<default>%\r\n");
        let imp = parse_mobaxterm(&bytes);
        assert_eq!(imp.hosts.len(), 1, "{:?}", imp.warnings);
        assert_eq!(imp.hosts[0].folder, ["Café", "Room #1"]);
        assert_eq!(imp.hosts[0].port, None);
        assert_eq!(imp.hosts[0].username, None);
    }

    #[test]
    fn empty_file_is_reported() {
        let imp = parse_mobaxterm(b"[Bookmarks]\nSubRep=\nImgNum=42\n");
        assert!(imp.hosts.is_empty());
        assert!(has_warning(&imp.warnings, "No MobaXterm sessions"));
        assert!(!is_bookmarks("Bookmarks_x"));
        assert!(is_bookmarks("bookmarks_12"));
    }
}
