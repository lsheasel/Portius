//! Argon2id derives the KEK from the master password, and the KEK wraps the
//! random data key (DEK, 256 bit). A new password only re-wraps the DEK.
//! Encryption is XChaCha20-Poly1305 with a random 192-bit nonce per save.
//! The whole file header is AAD, so any change to it is detected.
//!
//! File format (all numbers little endian):
//! ```text
//! magic[8] "SHTVLT01" | version u16 | m_cost_kib u32 | t_cost u32 | p_cost u32
//! | salt[16] | wrap_nonce[24] | wrapped_dek[48] | data_nonce[24] | ciphertext..
//! ```

use argon2::{Algorithm, Argon2, Params, Version};
use chacha20poly1305::aead::{Aead, KeyInit, Payload};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use thiserror::Error;
use zeroize::Zeroizing;

const MAGIC: &[u8; 8] = b"SHTVLT01";
/// Marker of encrypted side files (recordings)
const BLOB_MAGIC: &[u8; 8] = b"SHTBLB01";
const FORMAT_VERSION: u16 = 1;
const SALT_LEN: usize = 16;
const NONCE_LEN: usize = 24;
const KEY_LEN: usize = 32;
const TAG_LEN: usize = 16;
const WRAPPED_LEN: usize = KEY_LEN + TAG_LEN;

const KDF_OFFSET: usize = 8 + 2;
const SALT_OFFSET: usize = KDF_OFFSET + 12;
const WRAP_NONCE_OFFSET: usize = SALT_OFFSET + SALT_LEN;
const WRAPPED_OFFSET: usize = WRAP_NONCE_OFFSET + NONCE_LEN;
const DATA_NONCE_OFFSET: usize = WRAPPED_OFFSET + WRAPPED_LEN;
/// Length of the header up to and including the data nonce.
pub const HEADER_LEN: usize = DATA_NONCE_OFFSET + NONCE_LEN;

/// Limits for parameters read from a file. A tampered file must neither force
/// parameters that are too weak nor bring the machine down with 100 GB of memory.
const MIN_M_COST_KIB: u32 = 19 * 1024;
const MAX_M_COST_KIB: u32 = 1024 * 1024;
const MIN_T_COST: u32 = 2;
const MAX_T_COST: u32 = 16;
const MAX_P_COST: u32 = 16;
/// Upper limit for the plaintext (an SSH client's vault is small).
pub const MAX_PLAINTEXT_LEN: usize = 64 * 1024 * 1024;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CryptoError {
    #[error("The file is not a Portius vault or is damaged.")]
    InvalidFormat,
    #[error("Vault version {0} is not supported by this version of the app.")]
    UnsupportedVersion(u16),
    #[error("The key parameters in the file are not allowed.")]
    InvalidKdfParams,
    /// Also what a damaged salt, nonce or wrapped key looks like: the two
    /// can't be told apart (see `StoreError::may_be_damaged`).
    #[error("Wrong password.")]
    WrongPassword,
    #[error("The vault was modified or is damaged.")]
    Tampered,
    #[error("The system random number generator is not available.")]
    Random,
    #[error("The data is too large.")]
    TooLarge,
}

/// Parameters for Argon2id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KdfParams {
    pub m_cost_kib: u32,
    pub t_cost: u32,
    pub p_cost: u32,
}

impl KdfParams {
    /// Default: 64 MiB, 3 passes, 4 lanes (above the OWASP recommendation).
    pub const DEFAULT: Self = Self {
        m_cost_kib: 64 * 1024,
        t_cost: 3,
        p_cost: 4,
    };

    /// Weakest allowed parameters, only for fast tests.
    pub const MINIMUM: Self = Self {
        m_cost_kib: MIN_M_COST_KIB,
        t_cost: MIN_T_COST,
        p_cost: 1,
    };

    fn validate(self) -> Result<Self, CryptoError> {
        let ok = (MIN_M_COST_KIB..=MAX_M_COST_KIB).contains(&self.m_cost_kib)
            && (MIN_T_COST..=MAX_T_COST).contains(&self.t_cost)
            && (1..=MAX_P_COST).contains(&self.p_cost)
            && self.m_cost_kib >= 8 * self.p_cost;
        if ok {
            Ok(self)
        } else {
            Err(CryptoError::InvalidKdfParams)
        }
    }
}

/// Unlocked key of a vault. Holds the DEK and the wrapped DEK so that saving
/// again works without the password and without Argon2.
pub struct VaultKey {
    dek: Zeroizing<[u8; KEY_LEN]>,
    kdf: KdfParams,
    salt: [u8; SALT_LEN],
    wrap_nonce: [u8; NONCE_LEN],
    wrapped_dek: [u8; WRAPPED_LEN],
}

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("VaultKey")
            .field("kdf", &self.kdf)
            .finish_non_exhaustive()
    }
}

fn random<const N: usize>() -> Result<[u8; N], CryptoError> {
    let mut buf = [0u8; N];
    getrandom::fill(&mut buf).map_err(|_| CryptoError::Random)?;
    Ok(buf)
}

fn derive_kek(
    password: &[u8],
    salt: &[u8; SALT_LEN],
    kdf: KdfParams,
) -> Result<Zeroizing<[u8; KEY_LEN]>, CryptoError> {
    let params = Params::new(kdf.m_cost_kib, kdf.t_cost, kdf.p_cost, Some(KEY_LEN))
        .map_err(|_| CryptoError::InvalidKdfParams)?;
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut kek = Zeroizing::new([0u8; KEY_LEN]);
    argon
        .hash_password_into(password, salt, kek.as_mut())
        .map_err(|_| CryptoError::InvalidKdfParams)?;
    Ok(kek)
}

fn cipher(key: &[u8; KEY_LEN]) -> XChaCha20Poly1305 {
    XChaCha20Poly1305::new(&(*key).into())
}

fn nonce(bytes: &[u8; NONCE_LEN]) -> XNonce {
    (*bytes).into()
}

impl VaultKey {
    pub fn create(password: &[u8], kdf: KdfParams) -> Result<Self, CryptoError> {
        let kdf = kdf.validate()?;
        let dek = Zeroizing::new(random::<KEY_LEN>()?);
        Self::wrap(dek, password, kdf)
    }

    fn wrap(
        dek: Zeroizing<[u8; KEY_LEN]>,
        password: &[u8],
        kdf: KdfParams,
    ) -> Result<Self, CryptoError> {
        let salt = random::<SALT_LEN>()?;
        let wrap_nonce = random::<NONCE_LEN>()?;
        let kek = derive_kek(password, &salt, kdf)?;
        let mut key = Self {
            dek,
            kdf,
            salt,
            wrap_nonce,
            wrapped_dek: [0u8; WRAPPED_LEN],
        };
        let aad = key.wrap_aad();
        let wrapped = cipher(&kek)
            .encrypt(
                &nonce(&key.wrap_nonce),
                Payload {
                    msg: key.dek.as_ref(),
                    aad: &aad,
                },
            )
            .map_err(|_| CryptoError::InvalidFormat)?;
        key.wrapped_dek.copy_from_slice(&wrapped);
        Ok(key)
    }

    /// Header up to and including the salt: authenticated when wrapping the DEK.
    fn wrap_aad(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(SALT_OFFSET + SALT_LEN);
        out.extend_from_slice(MAGIC);
        out.extend_from_slice(&FORMAT_VERSION.to_le_bytes());
        out.extend_from_slice(&self.kdf.m_cost_kib.to_le_bytes());
        out.extend_from_slice(&self.kdf.t_cost.to_le_bytes());
        out.extend_from_slice(&self.kdf.p_cost.to_le_bytes());
        out.extend_from_slice(&self.salt);
        out
    }

    /// Encrypts the plaintext into a complete vault file.
    pub fn seal(&self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if plaintext.len() > MAX_PLAINTEXT_LEN {
            return Err(CryptoError::TooLarge);
        }
        let data_nonce = random::<NONCE_LEN>()?;
        let mut out = self.wrap_aad();
        out.extend_from_slice(&self.wrap_nonce);
        out.extend_from_slice(&self.wrapped_dek);
        out.extend_from_slice(&data_nonce);
        debug_assert_eq!(out.len(), HEADER_LEN);
        let ct = cipher(&self.dek)
            .encrypt(
                &nonce(&data_nonce),
                Payload {
                    msg: plaintext,
                    aad: &out,
                },
            )
            .map_err(|_| CryptoError::TooLarge)?;
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Encrypts side data (e.g. a recording) with the vault's data key: its own
    /// marker, a fresh nonce, marker and nonce as AAD.
    pub fn seal_blob(&self, plaintext: &[u8]) -> Result<Vec<u8>, CryptoError> {
        if plaintext.len() > MAX_PLAINTEXT_LEN {
            return Err(CryptoError::TooLarge);
        }
        let n = random::<NONCE_LEN>()?;
        let mut out = BLOB_MAGIC.to_vec();
        out.extend_from_slice(&n);
        let ct = cipher(&self.dek)
            .encrypt(
                &nonce(&n),
                Payload {
                    msg: plaintext,
                    aad: &out,
                },
            )
            .map_err(|_| CryptoError::TooLarge)?;
        out.extend_from_slice(&ct);
        Ok(out)
    }

    /// Counterpart of [`VaultKey::seal_blob`].
    pub fn open_blob(&self, file: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        let head = BLOB_MAGIC.len() + NONCE_LEN;
        if file.len() < head + TAG_LEN || &file[..BLOB_MAGIC.len()] != BLOB_MAGIC {
            return Err(CryptoError::InvalidFormat);
        }
        let n: [u8; NONCE_LEN] = file[BLOB_MAGIC.len()..head].try_into().expect("Nonce");
        cipher(&self.dek)
            .decrypt(
                &nonce(&n),
                Payload {
                    msg: &file[head..],
                    aad: &file[..head],
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| CryptoError::Tampered)
    }

    /// Checks the parts of the header that can be checked without a key.
    fn check_header(file: &[u8]) -> Result<(), CryptoError> {
        if file.len() < HEADER_LEN + TAG_LEN || &file[..8] != MAGIC {
            return Err(CryptoError::InvalidFormat);
        }
        if file.len() > HEADER_LEN + TAG_LEN + MAX_PLAINTEXT_LEN {
            return Err(CryptoError::TooLarge);
        }
        let version = u16::from_le_bytes([file[8], file[9]]);
        if version != FORMAT_VERSION {
            return Err(CryptoError::UnsupportedVersion(version));
        }
        Ok(())
    }

    /// Decrypts the data part of a vault file with a known data key.
    fn open_data(dek: &[u8; KEY_LEN], file: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        let data_nonce: [u8; NONCE_LEN] = file[DATA_NONCE_OFFSET..HEADER_LEN]
            .try_into()
            .expect("Nonce");
        cipher(dek)
            .decrypt(
                &nonce(&data_nonce),
                Payload {
                    msg: &file[HEADER_LEN..],
                    aad: &file[..HEADER_LEN],
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| CryptoError::Tampered)
    }

    /// Whether `file` is an intact vault file with this data key (same vault,
    /// whatever password wraps it). Needs no password and no Argon2.
    pub fn opens(&self, file: &[u8]) -> bool {
        self.open(file).is_ok()
    }

    /// Content of a vault file with this data key.
    pub fn open(&self, file: &[u8]) -> Result<Zeroizing<Vec<u8>>, CryptoError> {
        Self::check_header(file)?;
        Self::open_data(&self.dek, file)
    }

    /// Unlocks a vault file. Damage to the magic, the version, the length or
    /// key parameters out of range is reported as such. Damage to the salt,
    /// the nonce or the wrapped key looks exactly like a wrong password: both
    /// come out as [`CryptoError::WrongPassword`].
    pub fn unlock(file: &[u8], password: &[u8]) -> Result<(Self, Zeroizing<Vec<u8>>), CryptoError> {
        Self::check_header(file)?;
        let u32_at = |o: usize| u32::from_le_bytes(file[o..o + 4].try_into().expect("4 bytes"));
        let kdf = KdfParams {
            m_cost_kib: u32_at(KDF_OFFSET),
            t_cost: u32_at(KDF_OFFSET + 4),
            p_cost: u32_at(KDF_OFFSET + 8),
        }
        .validate()?;
        let arr = |o: usize, n: usize| &file[o..o + n];
        let salt: [u8; SALT_LEN] = arr(SALT_OFFSET, SALT_LEN).try_into().expect("Salt");
        let wrap_nonce: [u8; NONCE_LEN] =
            arr(WRAP_NONCE_OFFSET, NONCE_LEN).try_into().expect("Nonce");
        let wrapped_dek: [u8; WRAPPED_LEN] =
            arr(WRAPPED_OFFSET, WRAPPED_LEN).try_into().expect("DEK");

        let kek = derive_kek(password, &salt, kdf)?;
        let dek_vec = Zeroizing::new(
            cipher(&kek)
                .decrypt(
                    &nonce(&wrap_nonce),
                    Payload {
                        msg: &wrapped_dek,
                        aad: &file[..SALT_OFFSET + SALT_LEN],
                    },
                )
                .map_err(|_| CryptoError::WrongPassword)?,
        );
        let mut dek = Zeroizing::new([0u8; KEY_LEN]);
        dek.copy_from_slice(&dek_vec);

        let plaintext = Self::open_data(&dek, file)?;
        Ok((
            Self {
                dek,
                kdf,
                salt,
                wrap_nonce,
                wrapped_dek,
            },
            plaintext,
        ))
    }

    /// New master password: the DEK stays, only its wrapping changes.
    pub fn change_password(
        &self,
        new_password: &[u8],
        kdf: KdfParams,
    ) -> Result<Self, CryptoError> {
        let kdf = kdf.validate()?;
        Self::wrap(Zeroizing::new(*self.dek), new_password, kdf)
    }

    pub fn kdf(&self) -> KdfParams {
        self.kdf
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PW: &[u8] = b"correct horse battery staple";

    fn key() -> VaultKey {
        VaultKey::create(PW, KdfParams::MINIMUM).unwrap()
    }

    #[test]
    fn seal_and_unlock_roundtrip() {
        let k = key();
        let file = k.seal(b"{\"hosts\":[]}").unwrap();
        let (_, pt) = VaultKey::unlock(&file, PW).unwrap();
        assert_eq!(pt.as_slice(), b"{\"hosts\":[]}");
    }

    #[test]
    fn plaintext_not_visible_in_file() {
        let file = key().seal(b"root-password-very-secret").unwrap();
        let hay = String::from_utf8_lossy(&file);
        assert!(!hay.contains("root-password"));
    }

    #[test]
    fn wrong_password_is_rejected() {
        let file = key().seal(b"x").unwrap();
        assert_eq!(
            VaultKey::unlock(&file, b"wrong").unwrap_err(),
            CryptoError::WrongPassword
        );
    }

    #[test]
    fn empty_password_against_real_vault_is_rejected() {
        let file = key().seal(b"x").unwrap();
        assert_eq!(
            VaultKey::unlock(&file, b"").unwrap_err(),
            CryptoError::WrongPassword
        );
    }

    #[test]
    fn flipped_ciphertext_byte_is_detected() {
        let mut file = key().seal(b"some data here").unwrap();
        let last = file.len() - 1;
        file[last] ^= 0x01;
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::Tampered
        );
    }

    #[test]
    fn changed_data_nonce_is_detected() {
        let mut file = key().seal(b"some data").unwrap();
        file[DATA_NONCE_OFFSET] ^= 0x80;
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::Tampered
        );
    }

    #[test]
    fn changed_salt_is_detected() {
        let mut file = key().seal(b"x").unwrap();
        file[SALT_OFFSET] ^= 0x01;
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::WrongPassword
        );
    }

    #[test]
    fn weakened_kdf_params_are_refused() {
        let mut file = key().seal(b"x").unwrap();
        // Set t_cost to 1: too weak, rejected before any computation
        file[KDF_OFFSET + 4..KDF_OFFSET + 8].copy_from_slice(&1u32.to_le_bytes());
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::InvalidKdfParams
        );
    }

    #[test]
    fn huge_memory_kdf_params_are_refused() {
        let mut file = key().seal(b"x").unwrap();
        file[KDF_OFFSET..KDF_OFFSET + 4].copy_from_slice(&u32::MAX.to_le_bytes());
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::InvalidKdfParams
        );
    }

    #[test]
    fn same_params_but_valid_bump_is_detected_via_aad() {
        let mut file = key().seal(b"x").unwrap();
        // Valid but different parameters: the AAD no longer matches
        file[KDF_OFFSET + 4..KDF_OFFSET + 8].copy_from_slice(&3u32.to_le_bytes());
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::WrongPassword
        );
    }

    #[test]
    fn garbage_and_truncated_files_are_invalid() {
        assert_eq!(
            VaultKey::unlock(b"", PW).unwrap_err(),
            CryptoError::InvalidFormat
        );
        assert_eq!(
            VaultKey::unlock(&[0u8; 500], PW).unwrap_err(),
            CryptoError::InvalidFormat
        );
        let file = key().seal(b"x").unwrap();
        assert_eq!(
            VaultKey::unlock(&file[..HEADER_LEN], PW).unwrap_err(),
            CryptoError::InvalidFormat
        );
    }

    #[test]
    fn unknown_version_is_reported() {
        let mut file = key().seal(b"x").unwrap();
        file[8..10].copy_from_slice(&9u16.to_le_bytes());
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::UnsupportedVersion(9)
        );
    }

    #[test]
    fn every_seal_uses_a_fresh_nonce() {
        let k = key();
        let a = k.seal(b"same").unwrap();
        let b = k.seal(b"same").unwrap();
        assert_ne!(
            a[DATA_NONCE_OFFSET..HEADER_LEN],
            b[DATA_NONCE_OFFSET..HEADER_LEN]
        );
        assert_ne!(a[HEADER_LEN..], b[HEADER_LEN..]);
    }

    #[test]
    fn reopened_key_can_seal_again() {
        let file = key().seal(b"one").unwrap();
        let (k2, _) = VaultKey::unlock(&file, PW).unwrap();
        let file2 = k2.seal(b"two").unwrap();
        let (_, pt) = VaultKey::unlock(&file2, PW).unwrap();
        assert_eq!(pt.as_slice(), b"two");
    }

    #[test]
    fn change_password_keeps_data_and_locks_out_old_password() {
        let k = key();
        let k2 = k
            .change_password(b"new password", KdfParams::MINIMUM)
            .unwrap();
        let file = k2.seal(b"data").unwrap();
        assert_eq!(
            VaultKey::unlock(&file, PW).unwrap_err(),
            CryptoError::WrongPassword
        );
        let (_, pt) = VaultKey::unlock(&file, b"new password").unwrap();
        assert_eq!(pt.as_slice(), b"data");
    }

    #[test]
    fn create_refuses_weak_params() {
        let weak = KdfParams {
            m_cost_kib: 1024,
            t_cost: 1,
            p_cost: 1,
        };
        assert_eq!(
            VaultKey::create(PW, weak).unwrap_err(),
            CryptoError::InvalidKdfParams
        );
    }

    #[test]
    fn each_header_part_reports_its_own_damage() {
        let file = key().seal(b"x").unwrap();
        let damaged = |at: usize| {
            let mut f = file.clone();
            f[at] ^= 0x01;
            VaultKey::unlock(&f, PW).unwrap_err()
        };
        assert_eq!(damaged(0), CryptoError::InvalidFormat, "magic");
        assert!(matches!(damaged(8), CryptoError::UnsupportedVersion(_)));
        assert_eq!(damaged(KDF_OFFSET + 8), CryptoError::InvalidKdfParams);
        // Salt, wrap nonce and wrapped key: no way to tell from a wrong password
        for at in [SALT_OFFSET, WRAP_NONCE_OFFSET, WRAPPED_OFFSET] {
            assert_eq!(damaged(at), CryptoError::WrongPassword, "{at}");
        }
        assert_eq!(damaged(DATA_NONCE_OFFSET), CryptoError::Tampered);
        assert_eq!(
            VaultKey::unlock(&file[..file.len() - 1], PW).unwrap_err(),
            CryptoError::Tampered,
            "cut short"
        );
    }

    #[test]
    fn opens_recognises_the_same_vault_without_the_password() {
        let k = key();
        let file = k.seal(b"data").unwrap();
        assert!(k.opens(&file));
        let other = k.change_password(b"other", KdfParams::MINIMUM).unwrap();
        assert!(other.opens(&file), "same data key, other password");
        assert!(!key().opens(&file), "another vault");
        let mut bad = file.clone();
        bad[HEADER_LEN] ^= 1;
        assert!(!k.opens(&bad));
        assert!(!k.opens(&file[..HEADER_LEN]));
        assert!(!k.opens(b""));
    }

    #[test]
    fn debug_does_not_leak_key() {
        let s = format!("{:?}", key());
        assert!(s.contains("VaultKey") && !s.contains("dek"));
    }
}
