//! A vault without a master password: a random secret takes the place of the
//! password. It lies next to the vault. Windows encrypts it for the user's
//! account (DPAPI), so a copied vault stays closed everywhere else. On Linux
//! and macOS only the user can read the file, like an SSH key.

use portius_core::model::Id;
use portius_core::secret::Secret;
use portius_core::store::{VaultStore, set_aside, write_atomic};
use std::path::PathBuf;
#[cfg(windows)]
use windows_sys::Win32::Foundation::LocalFree;
#[cfg(windows)]
use windows_sys::Win32::Security::Cryptography::{
    CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
};

pub(super) fn path(store: &VaultStore) -> PathBuf {
    let mut p = store.path().as_os_str().to_owned();
    p.push(".key");
    p.into()
}

/// The secret, if there is one and it belongs to this account.
pub(super) fn read(store: &VaultStore) -> Option<Secret> {
    let open = protection(&std::fs::read(path(store)).ok()?, false).ok()?;
    let text = String::from_utf8(open).ok()?;
    let whole = text.len() == 64 && text.bytes().all(|b| b.is_ascii_alphanumeric());
    whole.then(|| Secret::new(text))
}

/// Makes a new secret and writes it. An old one may belong to a vault that
/// was set aside, so it is kept.
pub(super) fn write(store: &VaultStore) -> std::io::Result<Secret> {
    let secret = Secret::new(format!("{}{}", Id::new().as_str(), Id::new().as_str()));
    let sealed = protection(secret.expose().as_bytes(), true)?;
    if let Some(dir) = store.path().parent() {
        std::fs::create_dir_all(dir)?;
    }
    retire(store)?;
    write_atomic(&path(store), &sealed)?;
    Ok(secret)
}

pub(super) fn remove(store: &VaultStore) {
    let _ = std::fs::remove_file(path(store));
}

pub(super) fn retire(store: &VaultStore) -> std::io::Result<()> {
    set_aside(&path(store))
}

/// `write_atomic` already keeps the file from other users.
#[cfg(not(windows))]
fn protection(data: &[u8], _protect: bool) -> std::io::Result<Vec<u8>> {
    Ok(data.to_vec())
}

#[cfg(windows)]
fn protection(data: &[u8], protect: bool) -> std::io::Result<Vec<u8>> {
    let input = CRYPT_INTEGER_BLOB {
        cbData: u32::try_from(data.len()).map_err(std::io::Error::other)?,
        pbData: data.as_ptr().cast_mut(),
    };
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: std::ptr::null_mut(),
    };
    // SAFETY: `input` points to `data` for the whole call and is only read.
    // On success Windows allocates `out`, which is copied, wiped and freed once.
    unsafe {
        let (text, blob, prompt) = (std::ptr::null(), std::ptr::null(), std::ptr::null());
        let flags = CRYPTPROTECT_UI_FORBIDDEN;
        let ok = if protect {
            CryptProtectData(
                &input,
                text,
                blob,
                std::ptr::null(),
                prompt,
                flags,
                &mut out,
            )
        } else {
            let text = std::ptr::null_mut();
            CryptUnprotectData(
                &input,
                text,
                blob,
                std::ptr::null(),
                prompt,
                flags,
                &mut out,
            )
        };
        if ok == 0 {
            return Err(std::io::Error::last_os_error());
        }
        let bytes = std::slice::from_raw_parts_mut(out.pbData, out.cbData as usize);
        let copy = bytes.to_vec();
        bytes.fill(0);
        LocalFree(out.pbData.cast());
        Ok(copy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_secret_is_protected_in_its_file() {
        let dir = std::env::temp_dir().join(format!("portius-keyfile-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = VaultStore::in_dir(&dir);
        assert!(read(&store).is_none());
        let secret = write(&store).unwrap();
        assert_eq!(secret.expose().len(), 64);
        assert_eq!(read(&store).unwrap().expose(), secret.expose());
        let raw = std::fs::read(path(&store)).unwrap();
        #[cfg(windows)]
        {
            let plain = secret.expose().as_bytes();
            assert!(!raw.windows(plain.len()).any(|w| w == plain));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(raw.len(), 64);
            let mode = std::fs::metadata(path(&store))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }

        // A new one keeps the old file aside
        assert_ne!(write(&store).unwrap().expose(), secret.expose());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2);

        std::fs::write(path(&store), b"from another computer").unwrap();
        assert!(read(&store).is_none());
        let name = path(&store);
        let name = name.file_name().unwrap().to_string_lossy();
        assert!(portius_core::store::is_own_data(&name));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
