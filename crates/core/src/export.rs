//! Export as OpenSSH config and as CSV. The effective values from
//! [`VaultData::resolve`] are written, so the file connects like Portius even
//! without groups. Passwords never go into the ssh_config, into the CSV only on request.

use crate::import::CSV_COLUMNS;
use crate::model::{Host, Id, Protocol, ProxyKind, VaultData};
use crate::validate;
use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;

/// Alias for `Host`: from the name, spaces become `-`, only letters,
/// digits, `.`, `-` and `_`. No wildcard, no negation, no leading `-`.
fn alias_base(label: &str) -> String {
    let mut s = String::new();
    for c in label.trim().chars() {
        if c.is_whitespace() {
            if !s.is_empty() && !s.ends_with('-') {
                s.push('-');
            }
        } else if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
            s.push(c);
        }
    }
    let s = s.trim_start_matches(['-', '.']).trim_end_matches('-');
    if s.is_empty() {
        "host".to_string()
    } else {
        s.to_string()
    }
}

/// Unique aliases for all SSH hosts (ignoring case), with `-2`, `-3` and
/// so on for ties.
fn aliases(hosts: &[&Host]) -> HashMap<Id, String> {
    let mut taken: HashSet<String> = HashSet::new();
    let mut out = HashMap::new();
    for h in hosts {
        let base = alias_base(&h.label);
        let mut alias = base.clone();
        let mut n = 2;
        while !taken.insert(alias.to_lowercase()) {
            alias = format!("{base}-{n}");
            n += 1;
        }
        out.insert(h.id.clone(), alias);
    }
    out
}

/// Value without whitespace, quotes, `#` and control characters, so it can
/// stand in the ssh_config without quoting.
fn plain(value: &str) -> bool {
    !value.is_empty()
        && !value.starts_with('-')
        && !value
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '\'' | '#' | '\\'))
}

/// Name of an environment variable: letter or `_`, then digits too.
fn env_name_ok(name: &str) -> bool {
    let mut it = name.chars();
    it.next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && it.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// `SetEnv` argument, quoted with `\"` and `\\` when needed.
fn set_env_arg(name: &str, value: &str) -> String {
    let arg = format!("{name}={value}");
    if value
        .chars()
        .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\' | '#'))
    {
        let escaped = arg.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    } else {
        arg
    }
}

fn protocol_name(p: Protocol) -> &'static str {
    match p {
        Protocol::Ssh => "SSH",
        Protocol::Telnet => "Telnet",
        Protocol::Serial => "serial",
    }
}

/// One `Host` block per SSH host. Jump hosts appear by their aliases as
/// `ProxyJump`, first hop first. Telnet and serial hosts are skipped with a
/// comment. A proxy (SOCKS, HTTP) would need `ProxyCommand` and is only
/// noted as a comment.
pub fn export_ssh_config(data: &VaultData) -> String {
    let ssh: Vec<&Host> = data
        .hosts
        .iter()
        .filter(|h| h.protocol == Protocol::Ssh)
        .collect();
    let alias = aliases(&ssh);
    let mut out = String::new();
    out.push_str("# Exported from Portius\n");
    out.push_str("# Passwords and private keys are not included.\n");
    out.push_str("# Values from groups and identities are applied to every host.\n");

    for h in &data.hosts {
        let label = validate::sanitize_display(&h.label);
        if h.protocol != Protocol::Ssh {
            let _ = writeln!(
                out,
                "\n# Skipped: \"{label}\" ({}, not possible with OpenSSH)",
                protocol_name(h.protocol)
            );
            continue;
        }
        let (Some(r), Some(a)) = (data.resolve(&h.id), alias.get(&h.id)) else {
            continue;
        };
        let _ = writeln!(out, "\nHost {a}");
        if *a != label {
            let _ = writeln!(out, "    # {label}");
        }
        if plain(&r.address) {
            let _ = writeln!(out, "    HostName {}", r.address);
        } else {
            out.push_str("    # HostName left out (invalid characters)\n");
        }
        match r.username.as_deref() {
            Some(u) if plain(u) => {
                let _ = writeln!(out, "    User {u}");
            }
            Some(_) => out.push_str("    # User left out (invalid characters)\n"),
            None => {}
        }
        if r.port != crate::model::DEFAULT_SSH_PORT {
            let _ = writeln!(out, "    Port {}", r.port);
        }
        match data.jump_chain(&h.id) {
            Ok(chain) if chain.is_empty() => {}
            Ok(chain) => {
                let names: Option<Vec<&str>> = chain
                    .iter()
                    .map(|j| alias.get(j).map(String::as_str))
                    .collect();
                match names {
                    Some(n) => {
                        let _ = writeln!(out, "    ProxyJump {}", n.join(","));
                    }
                    None => {
                        out.push_str("    # ProxyJump left out: a jump host is not an SSH host\n")
                    }
                }
            }
            Err(e) => {
                let _ = writeln!(out, "    # ProxyJump left out: {e}");
            }
        }
        if r.agent_forwarding {
            out.push_str("    ForwardAgent yes\n");
        }
        for v in &r.env {
            if env_name_ok(&v.name) && !v.value.chars().any(char::is_control) {
                let _ = writeln!(out, "    SetEnv {}", set_env_arg(&v.name, &v.value));
            } else {
                let _ = writeln!(
                    out,
                    "    # SetEnv {} left out (invalid characters)",
                    validate::sanitize_display(&v.name)
                );
            }
        }
        if let Some(p) = &r.proxy {
            let kind = match p.kind {
                ProxyKind::Socks5 => "SOCKS5",
                ProxyKind::Http => "HTTP",
            };
            let _ = writeln!(
                out,
                "    # Proxy {kind} {}:{} not exported (OpenSSH would need a ProxyCommand)",
                validate::sanitize_display(&p.host),
                p.port
            );
        }
        if let Some(k) = r.key.as_ref().and_then(|k| data.key(k)) {
            let _ = writeln!(
                out,
                "    # Key: {} (in Portius, not exported)",
                validate::sanitize_display(&k.label)
            );
        }
    }
    out
}

/// Field for CSV: quoted when needed, `"` is doubled.
fn csv_field(value: &str) -> String {
    let needs = value.contains([',', ';', '"', '\n', '\r', '\t']) || value.trim() != value;
    if needs {
        format!("\"{}\"", value.replace('"', "\"\""))
    } else {
        value.to_string()
    }
}

/// Folder path of a host with `/`, outermost group first. A `/` in a group
/// name becomes `-`, otherwise reading it back would add an extra level.
fn group_path(data: &VaultData, host: &Host) -> String {
    let mut names: Vec<String> = data
        .group_chain(host.group.as_ref())
        .iter()
        .map(|g| g.name.trim().replace('/', "-"))
        .collect();
    names.reverse();
    names.join("/")
}

/// CSV in the layout of the Termius template, as [`crate::import::parse_csv`] reads it.
/// CRLF line endings, no BOM. Without `with_passwords` the password column stays
/// empty. Serial hosts are left out, the format cannot describe them.
pub fn export_csv(data: &VaultData, with_passwords: bool) -> String {
    let mut out = CSV_COLUMNS.join(",");
    out.push_str("\r\n");
    for h in &data.hosts {
        let protocol = match h.protocol {
            Protocol::Ssh => "ssh",
            Protocol::Telnet => "telnet",
            Protocol::Serial => continue,
        };
        let Some(r) = data.resolve(&h.id) else {
            continue;
        };
        let tags: Vec<String> = h.tags.iter().map(|t| t.replace([',', ';'], "-")).collect();
        let password = if with_passwords {
            r.password.as_ref().map(|p| p.expose()).unwrap_or("")
        } else {
            ""
        };
        let row = [
            group_path(data, h),
            h.label.clone(),
            tags.join(","),
            r.address.clone(),
            protocol.to_string(),
            r.port.to_string(),
            r.username.clone().unwrap_or_default(),
            password.to_string(),
        ];
        let cells: Vec<String> = row.iter().map(|c| csv_field(c)).collect();
        out.push_str(&cells.join(","));
        out.push_str("\r\n");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::import::{apply_hosts, parse_csv, parse_ssh_config};
    use crate::model::{
        ConnectionSettings, EnvVar, Group, Identity, OsHint, Proxy, SerialSettings, SshKey,
    };
    use crate::secret::Secret;

    fn host(label: &str, address: &str) -> Host {
        Host {
            id: Id::new(),
            label: label.into(),
            address: address.into(),
            group: None,
            tags: vec![],
            os: OsHint::default(),
            settings: ConnectionSettings::default(),
            notes: String::new(),
            protocol: Protocol::Ssh,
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

    /// Vault with groups, identity, key, jump hosts and secrets.
    fn sample() -> VaultData {
        let mut data = VaultData::default();
        let key = SshKey {
            id: Id::new(),
            label: "Deploy-Key".into(),
            private_openssh: Secret::new("-----BEGIN OPENSSH PRIVATE KEY-----secret"),
            public_openssh: "ssh-ed25519 AAAA".into(),
            passphrase: Some(Secret::new("passphrase-secret")),
            certificate: None,
        };
        let ident = Identity {
            id: Id::new(),
            label: "ops".into(),
            username: "ops".into(),
            password: Some(Secret::new("identity-secret")),
            key: Some(key.id.clone()),
        };
        let mut customers = group("Customers", None);
        customers.settings.port = Some(2222);
        customers.settings.identity = Some(ident.id.clone());
        let customer_a = group("Customer A", Some(customers.id.clone()));

        let mut bastion = host("Bastion Host", "bastion.example");
        bastion.settings.username = Some("jump".into());
        let mut inner = host("inner", "10.0.0.2");
        inner.settings.jump_host = Some(bastion.id.clone());
        let mut web = host("Web 01", "10.0.0.5");
        web.group = Some(customer_a.id.clone());
        web.tags = vec!["prod".into(), "web".into()];
        web.settings.jump_host = Some(inner.id.clone());
        web.settings.agent_forwarding = Some(true);
        web.settings.env = vec![
            EnvVar {
                name: "LANG".into(),
                value: "de_DE.UTF-8".into(),
            },
            EnvVar {
                name: "MOTTO".into(),
                value: "a \"b\" c".into(),
            },
            EnvVar {
                name: "BAD NAME".into(),
                value: "x".into(),
            },
        ];
        web.settings.proxy = Some(Proxy {
            kind: ProxyKind::Socks5,
            host: "proxy.example".into(),
            port: 1080,
            username: None,
            password: Some(Secret::new("proxy-secret")),
        });
        let mut db = host("db, \"main\"", "db.example");
        db.group = Some(customers.id.clone());
        db.settings.password = Some(Secret::new("host-secret"));
        let mut switch = host("Switch", "192.0.2.10");
        switch.protocol = Protocol::Telnet;
        let mut console = host("Console", "COM3");
        console.protocol = Protocol::Serial;
        console.serial = Some(SerialSettings {
            port: "COM3".into(),
            ..Default::default()
        });
        let dup = host("web 01", "dup.example");

        data.keys.push(key);
        data.identities.push(ident);
        data.groups = vec![customers, customer_a];
        data.hosts = vec![bastion, inner, web, db, switch, console, dup];
        data
    }

    const SECRETS: [&str; 5] = [
        "secret",
        "BEGIN OPENSSH",
        "identity-secret",
        "host-secret",
        "proxy-secret",
    ];

    #[test]
    fn ssh_config_has_blocks_with_effective_values() {
        let text = export_ssh_config(&sample());
        assert!(text.starts_with("# Exported from Portius\n"));
        assert!(text.contains(
            "\nHost Web-01\n    # Web 01\n    HostName 10.0.0.5\n    User ops\n    Port 2222\n    ProxyJump Bastion-Host,inner\n    ForwardAgent yes\n"
        ), "{text}");
        assert!(text.contains("    SetEnv LANG=de_DE.UTF-8\n"));
        assert!(
            text.contains("    SetEnv \"MOTTO=a \\\"b\\\" c\"\n"),
            "{text}"
        );
        assert!(text.contains("    # SetEnv BAD NAME left out"));
        assert!(text.contains("    # Proxy SOCKS5 proxy.example:1080 not exported"));
        assert!(text.contains("    # Key: Deploy-Key (in Portius, not exported)"));
        assert!(text.contains(
            "\nHost Bastion-Host\n    # Bastion Host\n    HostName bastion.example\n    User jump\n"
        ));
        assert!(text.contains("\nHost inner\n    HostName 10.0.0.2\n    ProxyJump Bastion-Host\n"));
        assert!(text.contains("\nHost db-main\n"), "{text}");
        assert!(text.contains("\nHost web-01-2\n"), "unique aliases: {text}");
        assert!(text.contains("# Skipped: \"Switch\" (Telnet"));
        assert!(text.contains("# Skipped: \"Console\" (serial"));
        assert!(!text.contains("Port 22\n"), "default port is left out");
        assert!(!text.contains("ProxyCommand "), "never as an option");
        for s in SECRETS {
            assert!(!text.contains(s), "{s} must not be in the file");
        }
    }

    #[test]
    fn ssh_config_reads_back_with_own_parser() {
        let text = export_ssh_config(&sample());
        let imp = parse_ssh_config(&text);
        let web = imp.hosts.iter().find(|h| h.alias == "Web-01").unwrap();
        assert_eq!(web.hostname, "10.0.0.5");
        assert_eq!(web.port, Some(2222));
        assert_eq!(web.user.as_deref(), Some("ops"));
        assert_eq!(web.proxy_jump.as_deref(), Some("Bastion-Host,inner"));
        assert_eq!(imp.hosts.len(), 5);
        assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
    }

    #[test]
    fn ssh_config_reports_jump_loops_and_non_ssh_jumps() {
        let mut data = VaultData::default();
        let mut a = host("a", "a.example");
        let mut b = host("b", "b.example");
        a.settings.jump_host = Some(b.id.clone());
        b.settings.jump_host = Some(a.id.clone());
        let mut tel = host("tel", "t.example");
        tel.protocol = Protocol::Telnet;
        let mut c = host("c", "c.example");
        c.settings.jump_host = Some(tel.id.clone());
        data.hosts = vec![a, b, tel, c];
        let text = export_ssh_config(&data);
        assert!(
            text.contains("# ProxyJump left out: The jump hosts point to each other in a loop")
        );
        assert!(text.contains("# ProxyJump left out: a jump host is not an SSH host"));
        assert!(!text.contains("    ProxyJump "));
    }

    #[test]
    fn aliases_are_safe() {
        assert_eq!(alias_base("  Web 01 (prod) "), "Web-01-prod");
        assert_eq!(alias_base("*.example.com"), "example.com");
        assert_eq!(alias_base("!neg?"), "neg");
        assert_eq!(alias_base("-oProxyCommand=calc"), "oProxyCommandcalc");
        assert_eq!(alias_base("\u{1b}[31m"), "31m");
        assert_eq!(alias_base("***"), "host");
        assert_eq!(alias_base("Café"), "Café");
    }

    #[test]
    fn csv_without_passwords_never_contains_secrets() {
        let text = export_csv(&sample(), false);
        let mut lines = text.split("\r\n");
        assert_eq!(
            lines.next(),
            Some("Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password")
        );
        assert!(
            text.contains("Customers/Customer A,Web 01,\"prod,web\",10.0.0.5,ssh,2222,ops,\r\n"),
            "{text}"
        );
        assert!(
            text.contains("Customers,\"db, \"\"main\"\"\",,db.example,ssh,2222,ops,\r\n"),
            "{text}"
        );
        assert!(text.contains(",Switch,,192.0.2.10,telnet,23,,\r\n"));
        assert!(!text.contains("Console"), "serial hosts are left out");
        for s in SECRETS {
            assert!(!text.contains(s), "{s}");
        }
    }

    #[test]
    fn csv_with_passwords_has_effective_password() {
        let text = export_csv(&sample(), true);
        assert!(text.contains(",ssh,2222,ops,host-secret\r\n"), "{text}");
        assert!(
            text.contains(",ssh,2222,ops,identity-secret\r\n"),
            "from the identity"
        );
        assert!(!text.contains("BEGIN OPENSSH"), "never private keys");
        assert!(!text.contains("proxy-secret"));
    }

    /// Group path, name, address, protocol, port, user, tags, password
    type Row = (
        String,
        String,
        String,
        Protocol,
        u16,
        Option<String>,
        Vec<String>,
        Option<String>,
    );

    /// Effective values of the hosts, to compare across the round trip.
    fn effective(data: &VaultData) -> Vec<Row> {
        let mut out: Vec<_> = data
            .hosts
            .iter()
            .filter(|h| h.protocol != Protocol::Serial)
            .map(|h| {
                let r = data.resolve(&h.id).unwrap();
                let mut path: Vec<String> = data
                    .group_chain(h.group.as_ref())
                    .iter()
                    .map(|g| g.name.clone())
                    .collect();
                path.reverse();
                (
                    path.join("/"),
                    h.label.clone(),
                    r.address,
                    h.protocol,
                    r.port,
                    r.username,
                    h.tags.clone(),
                    r.password.map(|p| p.expose().to_string()),
                )
            })
            .collect();
        out.sort_by(|a, b| a.1.cmp(&b.1));
        out
    }

    #[test]
    fn csv_round_trip_gives_same_hosts() {
        let data = sample();
        let text = export_csv(&data, true);
        let imp = parse_csv(text.as_bytes());
        assert_eq!(imp.hosts.len(), 6, "{:?}", imp.warnings);
        let mut back = VaultData::default();
        let r = apply_hosts(&mut back, &imp, None);
        assert_eq!(
            (r.added, r.skipped_existing, r.groups_added),
            (6, 0, 2),
            "{:?}",
            r.warnings
        );
        assert_eq!(effective(&back), effective(&data));

        // Without passwords: everything the same except the passwords
        let imp = parse_csv(export_csv(&data, false).as_bytes());
        assert!(imp.hosts.iter().all(|h| h.password.is_none()));
        assert!(!imp.warnings.iter().any(|w| w.contains("plaintext")));
    }

    #[test]
    fn csv_fields_with_special_characters_survive() {
        let mut data = VaultData::default();
        let g = group("a/b", None);
        let mut h = host(" Name; with \"everything\",\nand break ", "x.example");
        h.group = Some(g.id.clone());
        h.settings.password = Some(Secret::new("p\"w,;\r\n x"));
        data.groups.push(g);
        data.hosts.push(h);
        let text = export_csv(&data, true);
        let imp = parse_csv(text.as_bytes());
        let back = &imp.hosts[0];
        assert_eq!(back.folder, ["a-b"]);
        assert_eq!(back.label, "Name; with \"everything\", and break");
        assert_eq!(back.password.as_ref().unwrap().expose(), "p\"w,;\r\n x");
    }

    #[test]
    fn empty_vault_exports_only_headers() {
        let data = VaultData::default();
        assert_eq!(
            export_csv(&data, true),
            "Groups,Label,Tags,Hostname/IP,Protocol,Port,Username,Password\r\n"
        );
        assert!(!export_ssh_config(&data).contains("\nHost "));
    }
}
