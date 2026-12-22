//! Host keys: display and fingerprint.

use russh::keys::ssh_key::{HashAlg, PublicKey};

/// What the UI needs to know about a key the server presented.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostKeyInfo {
    /// e.g. "ssh-ed25519"
    pub algorithm: String,
    /// Wire format, Base64 (stored like this in known hosts)
    pub key_base64: String,
    /// e.g. "SHA256:abc..." as in OpenSSH
    pub fingerprint: String,
}

impl HostKeyInfo {
    pub fn from_key(key: &PublicKey) -> Self {
        let openssh = key.to_openssh().unwrap_or_default();
        let mut parts = openssh.split_whitespace();
        let algorithm = parts.next().unwrap_or_default().to_string();
        let key_base64 = parts.next().unwrap_or_default().to_string();
        Self {
            algorithm,
            key_base64,
            fingerprint: key.fingerprint(HashAlg::Sha256).to_string(),
        }
    }
}

/// Fingerprint of a stored key, for the "changed" warning.
pub fn fingerprint_of_known(algorithm: &str, key_base64: &str) -> Option<String> {
    PublicKey::from_openssh(&format!("{algorithm} {key_base64}"))
        .ok()
        .map(|k| k.fingerprint(HashAlg::Sha256).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Self-generated public test key (not a secret). The expected
    // fingerprint comes from `ssh-keygen -lf`.
    const PUB: &str =
        "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJkJ+tDFlQcbfv9u81hb8VBcSvmgpURh/LW2uXH2O1/F";
    const FP: &str = "SHA256:E6/hOwEUevQfvscbXfhdGl83x54XcvwB+P7dKzWQo7c";

    #[test]
    fn splits_algorithm_and_key() {
        let key = PublicKey::from_openssh(PUB).unwrap();
        let info = HostKeyInfo::from_key(&key);
        assert_eq!(info.algorithm, "ssh-ed25519");
        assert_eq!(format!("{} {}", info.algorithm, info.key_base64), PUB);
        assert_eq!(info.fingerprint, FP, "must match ssh-keygen");
    }

    #[test]
    fn known_fingerprint_matches_live_fingerprint() {
        let key = PublicKey::from_openssh(PUB).unwrap();
        let info = HostKeyInfo::from_key(&key);
        assert_eq!(
            fingerprint_of_known(&info.algorithm, &info.key_base64).as_deref(),
            Some(info.fingerprint.as_str())
        );
    }

    #[test]
    fn garbage_known_key_gives_none() {
        assert_eq!(fingerprint_of_known("ssh-ed25519", "not-base64!"), None);
    }
}
