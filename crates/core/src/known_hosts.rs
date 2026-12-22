//! Known host keys (trust on first use). An unknown host must be confirmed.
//! A different key aborts, on purpose also a different key type: otherwise
//! an attacker could switch to a type we do not know yet.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KnownHost {
    /// Host name or IP, lower case.
    pub host: String,
    pub port: u16,
    /// Key type, e.g. "ssh-ed25519".
    pub algorithm: String,
    /// Public key in OpenSSH wire format, Base64.
    pub key_base64: String,
    /// Time of confirmation (Unix seconds).
    pub added_unix: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostKeyStatus {
    Trusted,
    Unknown,
    Changed { previous: KnownHost },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct KnownHosts(Vec<KnownHost>);

fn norm(host: &str) -> String {
    host.trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase()
}

impl KnownHosts {
    pub fn entries(&self) -> &[KnownHost] {
        &self.0
    }

    pub fn check(&self, host: &str, port: u16, algorithm: &str, key_base64: &str) -> HostKeyStatus {
        let host = norm(host);
        let mut first_for_host = None;
        for e in self.0.iter().filter(|e| e.host == host && e.port == port) {
            if e.algorithm == algorithm && e.key_base64 == key_base64 {
                return HostKeyStatus::Trusted;
            }
            first_for_host.get_or_insert(e);
        }
        match first_for_host {
            Some(prev) => HostKeyStatus::Changed {
                previous: prev.clone(),
            },
            None => HostKeyStatus::Unknown,
        }
    }

    /// First trust in an unknown host. Does nothing if the host already has
    /// entries: that is what `replace` is for, which is chosen on purpose.
    pub fn trust_new(
        &mut self,
        host: &str,
        port: u16,
        algorithm: &str,
        key_base64: &str,
        now: u64,
    ) -> bool {
        if self.check(host, port, algorithm, key_base64) != HostKeyStatus::Unknown {
            return false;
        }
        self.push(host, port, algorithm, key_base64, now);
        true
    }

    /// Replaces all keys of a host (after a changed key was explicitly
    /// confirmed).
    pub fn replace(&mut self, host: &str, port: u16, algorithm: &str, key_base64: &str, now: u64) {
        self.remove(host, port);
        self.push(host, port, algorithm, key_base64, now);
    }

    pub fn remove(&mut self, host: &str, port: u16) {
        let host = norm(host);
        self.0.retain(|e| !(e.host == host && e.port == port));
    }

    fn push(&mut self, host: &str, port: u16, algorithm: &str, key_base64: &str, now: u64) {
        self.0.push(KnownHost {
            host: norm(host),
            port,
            algorithm: algorithm.to_string(),
            key_base64: key_base64.to_string(),
            added_unix: now,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const K1: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIJkJ+tDFlQcbfv9u81hb8VBcSvmgpURh/LW2uXH2O1/F";
    const K2: &str = "AAAAC3NzaC1lZDI1NTE5AAAAIDI6nhliwD71F+eEmpHHcakC4zDpoJxjF1EQnjiXI38H";

    #[test]
    fn unknown_then_trusted() {
        let mut kh = KnownHosts::default();
        assert_eq!(
            kh.check("srv", 22, "ssh-ed25519", K1),
            HostKeyStatus::Unknown
        );
        assert!(kh.trust_new("srv", 22, "ssh-ed25519", K1, 1));
        assert_eq!(
            kh.check("srv", 22, "ssh-ed25519", K1),
            HostKeyStatus::Trusted
        );
    }

    #[test]
    fn changed_key_is_reported_with_previous() {
        let mut kh = KnownHosts::default();
        kh.trust_new("srv", 22, "ssh-ed25519", K1, 1);
        match kh.check("srv", 22, "ssh-ed25519", K2) {
            HostKeyStatus::Changed { previous } => assert_eq!(previous.key_base64, K1),
            other => panic!("expected Changed, got {other:?}"),
        }
    }

    #[test]
    fn different_algorithm_counts_as_changed() {
        let mut kh = KnownHosts::default();
        kh.trust_new("srv", 22, "ssh-ed25519", K1, 1);
        assert!(matches!(
            kh.check("srv", 22, "ssh-rsa", K2),
            HostKeyStatus::Changed { .. }
        ));
    }

    #[test]
    fn trust_new_never_overwrites_existing_host() {
        let mut kh = KnownHosts::default();
        kh.trust_new("srv", 22, "ssh-ed25519", K1, 1);
        assert!(!kh.trust_new("srv", 22, "ssh-ed25519", K2, 2));
        assert!(!kh.trust_new("SRV", 22, "ssh-rsa", K2, 2));
        assert_eq!(kh.entries().len(), 1);
    }

    #[test]
    fn port_is_part_of_identity() {
        let mut kh = KnownHosts::default();
        kh.trust_new("srv", 22, "ssh-ed25519", K1, 1);
        assert_eq!(
            kh.check("srv", 2222, "ssh-ed25519", K2),
            HostKeyStatus::Unknown
        );
    }

    #[test]
    fn host_names_are_normalized() {
        let mut kh = KnownHosts::default();
        kh.trust_new("Server.Example.COM", 22, "ssh-ed25519", K1, 1);
        assert_eq!(
            kh.check("server.example.com", 22, "ssh-ed25519", K1),
            HostKeyStatus::Trusted
        );
        kh.trust_new("[::1]", 22, "ssh-ed25519", K1, 1);
        assert_eq!(
            kh.check("::1", 22, "ssh-ed25519", K1),
            HostKeyStatus::Trusted
        );
    }

    #[test]
    fn replace_after_confirmed_change() {
        let mut kh = KnownHosts::default();
        kh.trust_new("srv", 22, "ssh-ed25519", K1, 1);
        kh.replace("srv", 22, "ssh-ed25519", K2, 2);
        assert_eq!(
            kh.check("srv", 22, "ssh-ed25519", K2),
            HostKeyStatus::Trusted
        );
        assert!(matches!(
            kh.check("srv", 22, "ssh-ed25519", K1),
            HostKeyStatus::Changed { .. }
        ));
        assert_eq!(kh.entries().len(), 1);
    }
}
