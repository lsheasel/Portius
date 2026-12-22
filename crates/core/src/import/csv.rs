//! CSV with hosts, modeled on the Termius template. Columns are recognized by
//! the header row, their order does not matter. Fields follow RFC 4180. The
//! delimiter (`,`, `;` or tab) comes from the header row or from `sep=` in line 1 (Excel).

use super::{HostsImport, ImportedHost, Warnings, parse_port, push_checked, read_text, shown};
use crate::model::Protocol;
use crate::secret::Secret;

/// Columns the export writes, in this order.
pub(crate) const COLUMNS: [&str; 8] = [
    "Groups",
    "Label",
    "Tags",
    "Hostname/IP",
    "Protocol",
    "Port",
    "Username",
    "Password",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Col {
    Group,
    Label,
    Tags,
    Address,
    Protocol,
    Port,
    User,
    Password,
}

/// Column for a name from the header row.
fn column(name: &str) -> Option<Col> {
    let key: String = name
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '_' | '-'))
        .collect::<String>()
        .to_lowercase();
    Some(match key.as_str() {
        "groups" | "group" | "folder" | "folders" | "gruppe" | "gruppen" | "ordner" => Col::Group,
        "label" | "name" | "alias" => Col::Label,
        "tags" | "tag" => Col::Tags,
        "hostname/ip" | "hostname" | "host" | "ip" | "address" | "adresse" | "ip/hostname" => {
            Col::Address
        }
        "protocol" | "protokoll" => Col::Protocol,
        "port" => Col::Port,
        "username" | "user" | "login" | "benutzer" | "benutzername" => Col::User,
        "password" | "passwort" => Col::Password,
        _ => return None,
    })
}

/// A record with the line it starts on.
struct Record {
    line: usize,
    fields: Vec<String>,
}

/// Reads a CSV file (UTF-8, UTF-16 with BOM or Windows-1252).
pub fn parse_csv(bytes: &[u8]) -> HostsImport {
    let mut w = Warnings::default();
    let text = read_text(bytes, super::MAX_TEXT, &mut w);
    let (text, delim, offset) = match sep_hint(&text) {
        Some((d, rest)) => (rest, d, 1),
        None => (text.as_str(), detect_delimiter(&text), 0),
    };
    let records = parse_records(text, delim, offset, &mut w);

    let mut it = records.into_iter();
    let Some(header) = it.next() else {
        w.push("The file contains no lines.");
        return HostsImport {
            hosts: Vec::new(),
            warnings: w.finish(),
        };
    };
    let mut cols: Vec<Option<Col>> = Vec::new();
    let mut unknown: Vec<String> = Vec::new();
    for name in &header.fields {
        let c = column(name).filter(|c| !cols.contains(&Some(*c)));
        if c.is_none() && !name.trim().is_empty() {
            unknown.push(shown(name));
        }
        cols.push(c);
    }
    if !cols.contains(&Some(Col::Address)) {
        w.push("No address column found (expected e.g. \"Hostname/IP\").");
        return HostsImport {
            hosts: Vec::new(),
            warnings: w.finish(),
        };
    }
    if !unknown.is_empty() {
        w.push(format!("Columns not imported: {}.", unknown.join(", ")));
    }

    let mut hosts = Vec::new();
    let mut passwords = 0;
    for rec in it {
        let get = |want: Col| -> &str {
            cols.iter()
                .position(|c| *c == Some(want))
                .and_then(|i| rec.fields.get(i))
                .map(String::as_str)
                .unwrap_or("")
        };
        let n = rec.line;
        let address = get(Col::Address).trim();
        if address.is_empty() {
            w.push(format!("Line {n}: No address, skipped."));
            continue;
        }
        let protocol = match get(Col::Protocol).trim().to_ascii_lowercase().as_str() {
            "" | "ssh" | "ssh2" => Protocol::Ssh,
            "telnet" => Protocol::Telnet,
            other => {
                w.push(format!(
                    "Line {n}: Protocol \"{}\" is not supported from CSV, skipped.",
                    shown(other)
                ));
                continue;
            }
        };
        let label = match get(Col::Label).trim() {
            "" => address,
            l => l,
        };
        let mut h = ImportedHost::new(label, protocol, address);
        let port = get(Col::Port).trim();
        if !port.is_empty() {
            h.port = parse_port(port);
            if h.port.is_none() {
                w.push(format!(
                    "Line {n}: Port \"{}\" invalid, field left out.",
                    shown(port)
                ));
            }
        }
        let user = get(Col::User).trim();
        h.username = (!user.is_empty()).then(|| user.to_string());
        let password = get(Col::Password);
        if !password.is_empty() {
            passwords += 1;
            h.password = Some(Secret::new(password));
        }
        h.tags = get(Col::Tags)
            .split([',', ';'])
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(String::from)
            .collect();
        h.folder = get(Col::Group)
            .split('/')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect();
        if !push_checked(&mut hosts, h, &mut w) {
            super::too_many(&mut w);
            break;
        }
    }
    if passwords > 0 {
        w.push(format!(
            "The file contains plaintext passwords ({passwords}). Please delete the file after the import."
        ));
    }
    HostsImport {
        hosts,
        warnings: w.finish(),
    }
}

/// `sep=;` as the first line (Excel): delimiter and rest of the text.
fn sep_hint(text: &str) -> Option<(char, &str)> {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    let first = first.trim_end_matches('\r');
    let d = first.strip_prefix("sep=")?;
    let mut chars = d.chars();
    let c = chars.next()?;
    (chars.next().is_none() && matches!(c, ',' | ';' | '\t' | '|')).then_some((c, rest))
}

/// Delimiter from the first line: the most frequent of `,`, `;` and tab
/// outside of quotes. On a tie `,`.
fn detect_delimiter(text: &str) -> char {
    let mut counts = [(',', 0usize), (';', 0), ('\t', 0)];
    let mut quoted = false;
    for c in text.chars() {
        match c {
            '"' => quoted = !quoted,
            '\n' if !quoted => break,
            _ if !quoted => {
                if let Some(e) = counts.iter_mut().find(|(d, _)| *d == c) {
                    e.1 += 1;
                }
            }
            _ => {}
        }
    }
    let mut best = counts[0];
    for e in &counts[1..] {
        if e.1 > best.1 {
            best = *e;
        }
    }
    best.0
}

/// Splits the text into records. Empty lines are skipped. Unquoted fields are
/// trimmed at the edges, quoted fields stay exactly as they are.
fn parse_records(text: &str, delim: char, offset: usize, w: &mut Warnings) -> Vec<Record> {
    let mut out = Vec::new();
    let mut fields: Vec<String> = Vec::new();
    let mut field = String::new();
    let mut quoted = false;
    let mut in_quotes = false;
    let mut line = 1 + offset;
    let mut start = line;
    let mut chars = text.chars().peekable();

    let end_field = |field: &mut String, quoted: &mut bool, fields: &mut Vec<String>| {
        let f = std::mem::take(field);
        fields.push(if *quoted { f } else { f.trim().to_string() });
        *quoted = false;
    };

    while let Some(c) = chars.next() {
        if in_quotes {
            match c {
                '"' if chars.peek() == Some(&'"') => {
                    chars.next();
                    field.push('"');
                }
                '"' => in_quotes = false,
                _ => {
                    if c == '\n' {
                        line += 1;
                    }
                    field.push(c);
                }
            }
            continue;
        }
        match c {
            '"' if !quoted && field.trim().is_empty() => {
                field.clear();
                quoted = true;
                in_quotes = true;
            }
            c if c == delim => end_field(&mut field, &mut quoted, &mut fields),
            '\r' | '\n' => {
                if c == '\r' && chars.peek() == Some(&'\n') {
                    chars.next();
                }
                end_field(&mut field, &mut quoted, &mut fields);
                let row = std::mem::take(&mut fields);
                if row.iter().any(|f| !f.is_empty()) {
                    out.push(Record {
                        line: start,
                        fields: row,
                    });
                }
                line += 1;
                start = line;
            }
            _ => field.push(c),
        }
    }
    if in_quotes {
        w.push(format!(
            "Line {start}: Unclosed quote, rest of the file read as one field."
        ));
    }
    end_field(&mut field, &mut quoted, &mut fields);
    if fields.iter().any(|f| !f.is_empty()) {
        out.push(Record {
            line: start,
            fields,
        });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::apply_hosts;
    use crate::model::VaultData;

    fn has_warning(warnings: &[String], part: &str) -> bool {
        warnings.iter().any(|w| w.contains(part))
    }

    fn fields(text: &str, delim: char) -> Vec<Vec<String>> {
        let mut w = Warnings::default();
        parse_records(text, delim, 0, &mut w)
            .into_iter()
            .map(|r| r.fields)
            .collect()
    }

    #[test]
    fn termius_template_layout() {
        let imp = parse_csv(
            b"Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password\n\
              Customers/Customer A,Web 01,\"prod,web\",10.0.0.5,ssh,2222,deploy,\n\
              ,Switch,,192.0.2.10,telnet,,,\n",
        );
        assert_eq!(imp.hosts.len(), 2, "{:?}", imp.warnings);
        let web = &imp.hosts[0];
        assert_eq!(web.label, "Web 01");
        assert_eq!(web.folder, ["Customers", "Customer A"]);
        assert_eq!(web.tags, ["prod", "web"]);
        assert_eq!(web.address, "10.0.0.5");
        assert_eq!(web.protocol, Protocol::Ssh);
        assert_eq!(web.port, Some(2222));
        assert_eq!(web.username.as_deref(), Some("deploy"));
        assert_eq!(web.password, None);
        let sw = &imp.hosts[1];
        assert_eq!(sw.protocol, Protocol::Telnet);
        assert!(sw.folder.is_empty());
        assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
    }

    #[test]
    fn quoting_rules() {
        let rows = fields(
            "a,\"b,c\",\"x \"\"y\"\" z\",\" keep \", trim ,\"multi\nline\"\r\nnext,\"\"\n",
            ',',
        );
        assert_eq!(
            rows,
            vec![
                vec!["a", "b,c", "x \"y\" z", " keep ", "trim", "multi\nline"],
                vec!["next", ""],
            ]
        );
        // Quotes in the middle of a field stay text
        assert_eq!(fields("ab\"c,d\n", ','), vec![vec!["ab\"c", "d"]]);
        // Empty lines and lines of only delimiters do not count
        assert_eq!(fields("\n\n,,\nx\n", ','), vec![vec!["x"]]);
    }

    #[test]
    fn line_numbers_count_newlines_in_quotes() {
        let imp = parse_csv(b"Label,Host\n\"a\nb\",ok.example\nempty,\n");
        assert!(
            has_warning(&imp.warnings, "Line 4: No address"),
            "{:?}",
            imp.warnings
        );
        assert_eq!(imp.hosts[0].label, "a b", "name becomes one line");
    }

    #[test]
    fn unclosed_quote_is_reported() {
        let imp = parse_csv(b"Host,Label\nsrv,\"open\n");
        assert!(has_warning(&imp.warnings, "Unclosed quote"));
        assert_eq!(imp.hosts.len(), 1);
    }

    #[test]
    fn semicolon_bom_and_header_names() {
        let mut bytes = vec![0xEF, 0xBB, 0xBF];
        bytes.extend_from_slice(
            "HOSTNAME;user_name;GROUP;tags;Notes\r\nsrv.example;root;A / B /;x;y,z;\r\n".as_bytes(),
        );
        let imp = parse_csv(&bytes);
        assert_eq!(imp.hosts.len(), 1, "{:?}", imp.warnings);
        let h = &imp.hosts[0];
        assert_eq!(h.address, "srv.example");
        assert_eq!(h.label, "srv.example");
        assert_eq!(h.username.as_deref(), Some("root"));
        assert_eq!(h.folder, ["A", "B"]);
        assert!(has_warning(&imp.warnings, "Columns not imported: Notes"));
    }

    #[test]
    fn tags_inside_cell_split_on_comma_and_semicolon() {
        let imp = parse_csv("Host;Tags\nh1;\"a, b; C\"\n".as_bytes());
        assert_eq!(imp.hosts[0].tags, ["a", "b", "c"]);
    }

    #[test]
    fn excel_sep_hint_and_tabs() {
        let imp = parse_csv(b"sep=;\nHost;Port\nh;2200\n");
        assert_eq!(imp.hosts[0].port, Some(2200));
        let imp = parse_csv(b"Host\tLabel\nh\tName with, comma\n");
        assert_eq!(imp.hosts[0].label, "Name with, comma");
    }

    #[test]
    fn utf16_and_cp1252_files() {
        let text = "Host,Label\nsrv,Café\n";
        let utf16: Vec<u8> = [0xFF, 0xFE]
            .into_iter()
            .chain(text.encode_utf16().flat_map(u16::to_le_bytes))
            .collect();
        assert_eq!(parse_csv(&utf16).hosts[0].label, "Café");
        assert_eq!(
            parse_csv(b"Host,Label\nsrv,Caf\xE9\n").hosts[0].label,
            "Café"
        );
    }

    #[test]
    fn bad_values_become_warnings() {
        let imp = parse_csv(
            b"Host,Protocol,Port,Username\n\
              -oProxyCommand=calc,ssh,,\n\
              a.example,rdp,,\n\
              b.example,serial,,\n\
              c.example,SSH,99999,-l\n",
        );
        assert_eq!(imp.hosts.len(), 1);
        let c = &imp.hosts[0];
        assert_eq!((c.port, c.username.as_deref()), (None, None));
        assert!(has_warning(&imp.warnings, "Address"));
        assert!(has_warning(&imp.warnings, "Line 3: Protocol \"rdp\""));
        assert!(has_warning(&imp.warnings, "Line 4: Protocol \"serial\""));
        assert!(has_warning(&imp.warnings, "Line 5: Port \"99999\""));
        assert!(has_warning(&imp.warnings, "User \"-l\""));
    }

    #[test]
    fn missing_address_column_and_empty_file() {
        let imp = parse_csv(b"Label,Port\nx,22\n");
        assert!(imp.hosts.is_empty());
        assert!(has_warning(&imp.warnings, "No address column"));
        let imp = parse_csv(b"");
        assert!(has_warning(&imp.warnings, "no lines"));
    }

    #[test]
    fn passwords_are_kept_secret_and_reported() {
        let imp = parse_csv(b"Host,Password\nh,\" p,w \"\"x\"\" \"\n");
        assert_eq!(
            imp.hosts[0].password.as_ref().unwrap().expose(),
            " p,w \"x\" "
        );
        assert!(!format!("{imp:?}").contains("p,w"));
        assert!(has_warning(&imp.warnings, "plaintext passwords (1)"));
        let mut data = VaultData::default();
        apply_hosts(&mut data, &imp, None);
        assert_eq!(
            data.hosts[0].settings.password.as_ref().unwrap().expose(),
            " p,w \"x\" "
        );
    }

    #[test]
    fn duplicate_header_first_wins() {
        let imp = parse_csv(b"Host,Hostname\na.example,b.example\n");
        assert_eq!(imp.hosts[0].address, "a.example");
        assert!(has_warning(&imp.warnings, "Hostname"));
    }
}
