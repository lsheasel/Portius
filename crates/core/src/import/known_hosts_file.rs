//! Import `~/.ssh/known_hosts`, but only what is unambiguous: plaintext hosts, known
//! key types, valid Base64. Hashed entries cannot be reversed, `@cert-authority`
//! and `@revoked` are not supported. Existing keys stay unchanged.

use super::{ApplyReport, Warnings, host_port, limit_text, parse_port, shown};
use crate::known_hosts::HostKeyStatus;
use crate::model::{DEFAULT_SSH_PORT, VaultData};
use crate::validate;
use std::collections::{HashMap, HashSet};

/// Allowed key types, preferred first. If a host has several keys in the
/// file, the one with the preferred type is taken.
pub const HOST_KEY_ALGORITHMS: [&str; 9] = [
    "ssh-ed25519",
    "ecdsa-sha2-nistp256",
    "ecdsa-sha2-nistp384",
    "ecdsa-sha2-nistp521",
    "ssh-rsa",
    "rsa-sha2-512",
    "rsa-sha2-256",
    "sk-ssh-ed25519@openssh.com",
    "sk-ecdsa-sha2-nistp256@openssh.com",
];

/// An entry from the file, host already checked and lower case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KnownHostLine {
    pub host: String,
    pub port: u16,
    pub algorithm: String,
    pub key_base64: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownHostsImport {
    pub entries: Vec<KnownHostLine>,
    pub skipped_hashed: usize,
    pub skipped_invalid: usize,
    pub warnings: Vec<String>,
}

pub fn parse_known_hosts(text: &str) -> KnownHostsImport {
    let mut out = KnownHostsImport::default();
    let mut w = Warnings::default();
    let text = limit_text(text, &mut w);
    let mut seen = HashSet::new();
    for (i, raw) in text.lines().enumerate() {
        let n = i + 1;
        let line = raw.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let Some(names) = parts.next() else {
            continue;
        };
        if let Some(marker) = names.strip_prefix('@') {
            out.skipped_invalid += 1;
            w.push(format!("Line {n}: @{} is not imported.", shown(marker)));
            continue;
        }
        if names.starts_with('|') {
            out.skipped_hashed += 1;
            continue;
        }
        let (Some(alg), Some(key)) = (parts.next(), parts.next()) else {
            out.skipped_invalid += 1;
            w.push(format!("Line {n}: Incomplete, skipped."));
            continue;
        };
        if !HOST_KEY_ALGORITHMS.contains(&alg) {
            out.skipped_invalid += 1;
            w.push(format!(
                "Line {n}: Key type {} unknown, skipped.",
                shown(alg)
            ));
            continue;
        }
        if !is_base64(key) {
            out.skipped_invalid += 1;
            w.push(format!("Line {n}: Key is not valid Base64, skipped."));
            continue;
        }
        // Inside the key itself, RSA keys are always called "ssh-rsa".
        let alg = if alg.starts_with("rsa-sha2-") {
            "ssh-rsa"
        } else {
            alg
        };

        let mut taken = 0;
        let mut patterns = false;
        for name in names.split(',').filter(|s| !s.is_empty()) {
            if name.contains(['*', '?']) || name.starts_with('!') || name.starts_with('|') {
                patterns = true;
                continue;
            }
            let Some((host, port)) = parse_name(name) else {
                w.push(format!(
                    "Line {n}: Address \"{}\" invalid, skipped.",
                    shown(name)
                ));
                continue;
            };
            taken += 1;
            if seen.insert((host.clone(), port, alg, key)) {
                out.entries.push(KnownHostLine {
                    host,
                    port,
                    algorithm: alg.to_string(),
                    key_base64: key.to_string(),
                });
            }
        }
        if patterns {
            w.push(format!("Line {n}: Patterns (*, ?, !) are not imported."));
        }
        if taken == 0 {
            out.skipped_invalid += 1;
        }
    }
    out.warnings = w.finish();
    out
}

/// `host` or `[host]:port`, checked via `validate::hostname`.
fn parse_name(name: &str) -> Option<(String, u16)> {
    if let Some(rest) = name.strip_prefix('[') {
        let (h, after) = rest.split_once(']')?;
        let port = match after {
            "" => DEFAULT_SSH_PORT,
            a => parse_port(a.strip_prefix(':')?)?,
        };
        return Some((validate::hostname(h).ok()?, port));
    }
    Some((validate::hostname(name).ok()?, DEFAULT_SSH_PORT))
}

/// Base64 per RFC 4648 with padding, as OpenSSH writes it.
fn is_base64(s: &str) -> bool {
    let b = s.as_bytes();
    if b.is_empty() || !b.len().is_multiple_of(4) {
        return false;
    }
    let pad = b.iter().rev().take_while(|&&c| c == b'=').count();
    pad <= 2
        && b[..b.len() - pad]
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || *c == b'+' || *c == b'/')
}

/// Rank of a key type, lower is preferred.
fn rank(algorithm: &str) -> usize {
    HOST_KEY_ALGORITHMS
        .iter()
        .position(|a| *a == algorithm)
        .unwrap_or(usize::MAX)
}

/// Takes over keys via [`crate::known_hosts::KnownHosts::trust_new`].
/// If a host is already known with a different key, it stays unchanged.
/// One key is taken per host and port (the preferred type).
pub fn apply_known_hosts(
    data: &mut VaultData,
    import: &KnownHostsImport,
    now_unix: u64,
) -> ApplyReport {
    let mut report = ApplyReport::default();
    let mut w = Warnings::default();

    let mut order: Vec<(String, u16)> = Vec::new();
    let mut by_host: HashMap<(String, u16), Vec<&KnownHostLine>> = HashMap::new();
    for e in &import.entries {
        let valid = validate::hostname(&e.host).ok().filter(|_| {
            e.port != 0
                && HOST_KEY_ALGORITHMS.contains(&e.algorithm.as_str())
                && is_base64(&e.key_base64)
        });
        let Some(host) = valid else {
            w.push(format!("{}: Entry invalid, not imported.", shown(&e.host)));
            continue;
        };
        let k = (host, e.port);
        if !by_host.contains_key(&k) {
            order.push(k.clone());
        }
        by_host.entry(k).or_default().push(e);
    }

    let mut extra = 0;
    for k in order {
        let (host, port) = (&k.0, k.1);
        let mut list = by_host.remove(&k).unwrap_or_default();
        list.sort_by_key(|e| rank(&e.algorithm));
        let statuses: Vec<HostKeyStatus> = list
            .iter()
            .map(|e| {
                data.known_hosts
                    .check(host, port, &e.algorithm, &e.key_base64)
            })
            .collect();
        let trusted = statuses
            .iter()
            .filter(|s| **s == HostKeyStatus::Trusted)
            .count();
        if trusted > 0 {
            report.skipped_existing += trusted;
            extra += list.len() - trusted;
            continue;
        }
        if matches!(statuses.first(), Some(HostKeyStatus::Changed { .. })) {
            w.push(format!(
                "{} has a different key in the vault, not imported.",
                host_port(host, port)
            ));
            continue;
        }
        let Some(best) = list.first() else {
            continue;
        };
        if data
            .known_hosts
            .trust_new(host, port, &best.algorithm, &best.key_base64, now_unix)
        {
            report.added += 1;
            extra += list.len() - 1;
        }
    }
    if extra > 0 {
        w.push(format!(
            "{extra} more keys not imported, one key applies per host and port."
        ));
    }
    report.warnings = w.finish();
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    const K1: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJkJ+tDFlQcbfv9u81hb8VBcSvmgpURh/LW2uXH2O1/F";
    const K2: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIDI6nhliwD71F+eEmpHHcakC4zDpoJxjF1EQnjiXI38H";
    const RSA: &str = "AAAAB3NzaC1yc2EAAAADAQABAAABAQ==";

    fn has_warning(warnings: &[String], part: &str) -> bool {
        warnings.iter().any(|w| w.contains(part))
    }

    #[test]
    fn conflict_with_existing_key_is_not_overwritten() {
        let mut data = VaultData::default();
        data.known_hosts.trust_new("srv", 22, "ssh-ed25519", K1, 1);
        let imp = parse_known_hosts(&format!("srv ssh-ed25519 {K2}\n"));
        let r = apply_known_hosts(&mut data, &imp, 99);
        assert_eq!(r.added, 0);
        assert!(
            r.warnings
                .contains(&"srv:22 has a different key in the vault, not imported.".into()),
            "{:?}",
            r.warnings
        );
        assert_eq!(data.known_hosts.entries().len(), 1);
        assert_eq!(data.known_hosts.entries()[0].key_base64, K1);
    }

    #[test]
    fn invalid_base64_and_unknown_algorithm_are_skipped() {
        let imp = parse_known_hosts(&format!(
            "a ssh-ed25519 not-base64!\nb ssh-ed25519 AAA\nc ssh-dss {K1}\nd ssh-ed25519 A===\nok ssh-ed25519 {K1}\n"
        ));
        assert_eq!(imp.entries.len(), 1);
        assert_eq!(imp.entries[0].host, "ok");
        assert_eq!(imp.skipped_invalid, 4);
        assert!(has_warning(
            &imp.warnings,
            "Line 1: Key is not valid Base64"
        ));
        assert!(has_warning(
            &imp.warnings,
            "Line 3: Key type ssh-dss unknown"
        ));
    }

    #[test]
    fn invalid_names_markers_and_patterns_are_skipped() {
        let imp = parse_known_hosts(&format!(
            "-oProxyCommand=calc ssh-ed25519 {K1}\n@cert-authority *.example.com ssh-ed25519 {K1}\n@revoked srv ssh-ed25519 {K1}\n*.example.com,!x ssh-ed25519 {K1}\nonly-host\n"
        ));
        assert!(imp.entries.is_empty());
        assert_eq!(imp.skipped_invalid, 5);
        assert!(has_warning(&imp.warnings, "Line 2: @cert-authority"));
        assert!(has_warning(&imp.warnings, "Line 3: @revoked"));
        assert!(has_warning(&imp.warnings, "Line 4: Patterns"));
        assert!(has_warning(&imp.warnings, "Line 5: Incomplete"));
    }

    #[test]
    fn apply_revalidates_entries() {
        let mut data = VaultData::default();
        let imp = KnownHostsImport {
            entries: vec![KnownHostLine {
                host: "-x".into(),
                port: 22,
                algorithm: "ssh-ed25519".into(),
                key_base64: K1.into(),
            }],
            ..Default::default()
        };
        let r = apply_known_hosts(&mut data, &imp, 1);
        assert_eq!(r.added, 0);
        assert!(data.known_hosts.entries().is_empty());
    }

    #[test]
    fn bracketed_port_list_and_comments() {
        let imp = parse_known_hosts(&format!(
            "# Comment\n\n[Git.Example.com]:2222 ssh-ed25519 {K1} comment\nweb,10.0.0.1,[::1]:2200 ssh-ed25519 {K2}\n[bare] ssh-ed25519 {K1}\n"
        ));
        let got: Vec<(&str, u16)> = imp
            .entries
            .iter()
            .map(|e| (e.host.as_str(), e.port))
            .collect();
        assert_eq!(
            got,
            vec![
                ("git.example.com", 2222),
                ("web", 22),
                ("10.0.0.1", 22),
                ("::1", 2200),
                ("bare", 22)
            ]
        );
        assert_eq!(imp.skipped_invalid, 0);
        assert!(imp.warnings.is_empty(), "{:?}", imp.warnings);
    }

    #[test]
    fn hashed_entries_are_counted() {
        let imp = parse_known_hosts(&format!(
            "|1|F1E1KeoE/eEWhi10WpGv4OdiO6Y=|3988QV0VE8wmZL7suNrYQLITLCg= ssh-ed25519 {K1}\n|1|abc=|def= ssh-rsa {RSA}\n"
        ));
        assert!(imp.entries.is_empty());
        assert_eq!(imp.skipped_hashed, 2);
        assert_eq!(imp.skipped_invalid, 0);
    }

    #[test]
    fn rsa_sha2_is_stored_as_ssh_rsa() {
        let imp = parse_known_hosts(&format!("h rsa-sha2-512 {RSA}\n"));
        assert_eq!(imp.entries[0].algorithm, "ssh-rsa");
    }

    #[test]
    fn bad_ports_are_rejected() {
        let imp = parse_known_hosts(&format!(
            "[h]:0 ssh-ed25519 {K1}\n[h]:x ssh-ed25519 {K1}\n[h]2222 ssh-ed25519 {K1}\n"
        ));
        assert!(imp.entries.is_empty());
        assert_eq!(imp.skipped_invalid, 3);
    }

    #[test]
    fn apply_adds_new_and_skips_known() {
        let mut data = VaultData::default();
        data.known_hosts.trust_new("old", 22, "ssh-ed25519", K1, 1);
        let imp = parse_known_hosts(&format!(
            "old ssh-ed25519 {K1}\n[new]:2222 ssh-ed25519 {K2}\n"
        ));
        let r = apply_known_hosts(&mut data, &imp, 42);
        assert_eq!((r.added, r.skipped_existing), (1, 1));
        assert!(r.warnings.is_empty(), "{:?}", r.warnings);
        assert_eq!(
            data.known_hosts.check("new", 2222, "ssh-ed25519", K2),
            HostKeyStatus::Trusted
        );
        let again = apply_known_hosts(&mut data, &imp, 43);
        assert_eq!((again.added, again.skipped_existing), (0, 2));
    }

    #[test]
    fn several_keys_per_host_take_preferred_type() {
        let mut data = VaultData::default();
        let imp = parse_known_hosts(&format!("srv ssh-rsa {RSA}\nsrv ssh-ed25519 {K1}\n"));
        let r = apply_known_hosts(&mut data, &imp, 1);
        assert_eq!(r.added, 1);
        assert_eq!(data.known_hosts.entries()[0].algorithm, "ssh-ed25519");
        assert!(has_warning(&r.warnings, "1 more keys"));
        // The vault already knows ed25519: no conflict because of the RSA key
        let r = apply_known_hosts(&mut data, &imp, 2);
        assert_eq!((r.added, r.skipped_existing), (0, 1));
        assert!(!has_warning(&r.warnings, "different key"));
    }

    #[test]
    fn duplicate_lines_are_merged() {
        let imp = parse_known_hosts(&format!("a ssh-ed25519 {K1}\na,A ssh-ed25519 {K1}\n"));
        assert_eq!(imp.entries.len(), 1);
    }

    #[test]
    fn base64_check() {
        assert!(is_base64(K1));
        assert!(is_base64("AAAA"));
        assert!(is_base64("AA=="));
        for bad in ["", "A", "AAA", "A===", "AA=A", "AAA-", "AA AA"] {
            assert!(!is_base64(bad), "{bad:?}");
        }
    }
}
