//! Generating and checking SSH keys. Keys are generated in OpenSSH format (with a
//! passphrase like `ssh-keygen`: bcrypt-pbkdf and AES-256-CTR). Imported keys are only
//! checked and stored as the original text, so nothing gets lost.

use getrandom::SysRng;
use getrandom::rand_core::UnwrapErr;
use portius_core::secret::Secret;
use russh::keys::ssh_key::{Algorithm, EcdsaCurve, HashAlg, LineEnding, PrivateKey, PublicKey};
use russh::keys::{Error as KeysError, decode_secret_key};
use thiserror::Error;

/// Largest key file that is accepted.
pub const MAX_KEY_TEXT: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Ed25519,
    EcdsaP256,
    Rsa4096,
}

impl KeyKind {
    pub const ALL: [KeyKind; 3] = [KeyKind::Ed25519, KeyKind::EcdsaP256, KeyKind::Rsa4096];

    pub fn label(self) -> &'static str {
        match self {
            KeyKind::Ed25519 => "Ed25519 (recommended)",
            KeyKind::EcdsaP256 => "ECDSA P-256",
            KeyKind::Rsa4096 => "RSA 4096",
        }
    }

    fn algorithm(self) -> Algorithm {
        match self {
            KeyKind::Ed25519 => Algorithm::Ed25519,
            KeyKind::EcdsaP256 => Algorithm::Ecdsa {
                curve: EcdsaCurve::NistP256,
            },
            KeyKind::Rsa4096 => Algorithm::Rsa { hash: None },
        }
    }
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum KeyError {
    #[error("The key is protected by a passphrase. Please enter the passphrase.")]
    NeedsPassphrase,
    #[error("The passphrase does not match this key.")]
    WrongPassphrase,
    #[error("This is not a private key in a known format (OpenSSH, PEM, PKCS#8, PuTTY).")]
    Invalid,
    #[error("The key file is too large.")]
    TooLarge,
    #[error("The key could not be generated: {0}")]
    Generate(String),
}

#[derive(Debug, Clone)]
pub struct NewKey {
    pub private_openssh: Secret,
    pub public_openssh: String,
    pub fingerprint: String,
}

/// The result of checking an existing key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyInfo {
    /// Public key as one line, e.g. "ssh-ed25519 AAAA... comment"
    pub public_openssh: String,
    pub algorithm: String,
    pub fingerprint: String,
    pub encrypted: bool,
}

fn public_line(key: &PublicKey) -> String {
    key.to_openssh().unwrap_or_default()
}

/// Generates a new key. If `passphrase` is empty or `None`, it stays
/// unencrypted. RSA 4096 takes a few seconds in a debug build.
pub fn generate(
    kind: KeyKind,
    comment: &str,
    passphrase: Option<&str>,
) -> Result<NewKey, KeyError> {
    let mut rng = UnwrapErr(SysRng);
    let mut key = PrivateKey::random(&mut rng, kind.algorithm())
        .map_err(|e| KeyError::Generate(e.to_string()))?;
    key.set_comment(portius_core::validate::sanitize_display(comment));
    let public_openssh = public_line(key.public_key());
    let fingerprint = key.public_key().fingerprint(HashAlg::Sha256).to_string();
    let key = match passphrase.filter(|p| !p.is_empty()) {
        Some(p) => key
            .encrypt(&mut SysRng, p)
            .map_err(|e| KeyError::Generate(e.to_string()))?,
        None => key,
    };
    let pem = key
        .to_openssh(LineEnding::LF)
        .map_err(|e| KeyError::Generate(e.to_string()))?;
    Ok(NewKey {
        private_openssh: Secret::new(pem.as_str()),
        public_openssh,
        fingerprint,
    })
}

/// Checks a private key and returns the public part.
pub fn inspect(private_text: &str, passphrase: Option<&str>) -> Result<KeyInfo, KeyError> {
    if private_text.len() > MAX_KEY_TEXT {
        return Err(KeyError::TooLarge);
    }
    let passphrase = passphrase.filter(|p| !p.is_empty());
    let (key, encrypted) = match decode_secret_key(private_text, None) {
        Ok(k) => (k, false),
        Err(KeysError::KeyIsEncrypted) => match passphrase {
            None => return Err(KeyError::NeedsPassphrase),
            Some(p) => (
                decode_secret_key(private_text, Some(p)).map_err(|_| KeyError::WrongPassphrase)?,
                true,
            ),
        },
        Err(_) => {
            // Some formats do not report "encrypted" on their own: try again with the passphrase
            match passphrase.map(|p| decode_secret_key(private_text, Some(p))) {
                Some(Ok(k)) => (k, true),
                _ => return Err(KeyError::Invalid),
            }
        }
    };
    let public = key.public_key();
    Ok(KeyInfo {
        public_openssh: public_line(public),
        algorithm: public.algorithm().as_str().to_string(),
        fingerprint: public.fingerprint(HashAlg::Sha256).to_string(),
        encrypted,
    })
}

/// Fingerprint of a line "type base64 [comment]".
pub fn public_fingerprint(public_openssh: &str) -> Option<String> {
    PublicKey::from_openssh(public_openssh.trim())
        .ok()
        .map(|k| k.fingerprint(HashAlg::Sha256).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_ed25519_key_roundtrips() {
        let k = generate(KeyKind::Ed25519, "test@shease", None).unwrap();
        assert!(k.public_openssh.starts_with("ssh-ed25519 AAAA"));
        assert!(k.public_openssh.ends_with(" test@shease"));
        assert!(k.fingerprint.starts_with("SHA256:"));
        let info = inspect(k.private_openssh.expose(), None).unwrap();
        assert_eq!(info.public_openssh, k.public_openssh);
        assert_eq!(info.fingerprint, k.fingerprint);
        assert!(!info.encrypted);
        assert_eq!(public_fingerprint(&k.public_openssh), Some(k.fingerprint));
    }

    #[test]
    fn two_keys_are_different() {
        let a = generate(KeyKind::Ed25519, "", None).unwrap();
        let b = generate(KeyKind::Ed25519, "", None).unwrap();
        assert_ne!(a.fingerprint, b.fingerprint);
    }

    #[test]
    fn ecdsa_key_is_generated() {
        let k = generate(KeyKind::EcdsaP256, "x", None).unwrap();
        assert!(k.public_openssh.starts_with("ecdsa-sha2-nistp256 "));
        assert!(inspect(k.private_openssh.expose(), None).is_ok());
    }

    #[test]
    fn rsa_4096_key_is_generated_and_readable() {
        let k = generate(KeyKind::Rsa4096, "rsa", None).unwrap();
        assert!(k.public_openssh.starts_with("ssh-rsa AAAA"));
        // 4096 bits: the public part is much longer than with 2048
        assert!(
            k.public_openssh.len() > 700,
            "{} characters",
            k.public_openssh.len()
        );
        let info = inspect(k.private_openssh.expose(), None).unwrap();
        assert_eq!(info.fingerprint, k.fingerprint);
    }

    #[test]
    fn passphrase_protects_the_key() {
        let k = generate(KeyKind::Ed25519, "c", Some("correct-123")).unwrap();
        assert_eq!(
            inspect(k.private_openssh.expose(), None),
            Err(KeyError::NeedsPassphrase)
        );
        assert_eq!(
            inspect(k.private_openssh.expose(), Some("wrong")),
            Err(KeyError::WrongPassphrase)
        );
        let info = inspect(k.private_openssh.expose(), Some("correct-123")).unwrap();
        assert!(info.encrypted);
        assert_eq!(info.public_openssh, k.public_openssh);
    }

    #[test]
    fn empty_passphrase_means_unencrypted() {
        let k = generate(KeyKind::Ed25519, "", Some("")).unwrap();
        assert!(!inspect(k.private_openssh.expose(), None).unwrap().encrypted);
    }

    #[test]
    fn garbage_and_public_keys_are_rejected() {
        assert_eq!(inspect("hello", None), Err(KeyError::Invalid));
        let k = generate(KeyKind::Ed25519, "", None).unwrap();
        assert_eq!(inspect(&k.public_openssh, None), Err(KeyError::Invalid));
        assert_eq!(
            inspect(&"A".repeat(MAX_KEY_TEXT + 1), None),
            Err(KeyError::TooLarge)
        );
        assert_eq!(public_fingerprint("ssh-ed25519 broken"), None);
    }

    #[test]
    fn comment_is_sanitized() {
        let k = generate(KeyKind::Ed25519, "a\x1b[31mb\nc", None).unwrap();
        assert!(k.public_openssh.ends_with(" a[31mb c"));
    }
}
