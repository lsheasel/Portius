//! Saving and loading the vault as a single encrypted file.

use crate::crypto::{CryptoError, KdfParams, VaultKey};
use crate::model::{DATA_VERSION, VaultData};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;
use thiserror::Error;
use zeroize::Zeroizing;

pub const VAULT_FILE: &str = "vault.stv";
/// Environment variable for a custom data folder (development, tests).
pub const DATA_DIR_ENV: &str = "PORTIUS_DATA_DIR";
/// Held locked by the running app (see [`InstanceLock`]).
pub const LOCK_FILE: &str = "portius.lock";
/// Marker next to the vault: "Reduce motion" applies before unlocking.
pub const MOTION_MARKER: &str = "bewegung-reduziert";
/// Name of the app design, for the lock screen (nothing secret).
pub const DESIGN_FILE: &str = "app-design";
/// Folder for downloaded updates.
pub const UPDATE_DIR: &str = "updates";
/// Unsaved drafts in the data folder start with this.
pub const DRAFT_PREFIX: &str = "draft-";

#[derive(Debug, Error)]
pub enum StoreError {
    #[error(transparent)]
    Crypto(#[from] CryptoError),
    #[error("The vault could not be read or written: {0}")]
    Io(#[from] std::io::Error),
    #[error("The vault content is invalid.")]
    InvalidData,
    #[error("A vault already exists.")]
    AlreadyExists,
    #[error("No data folder found.")]
    NoDataDir,
    #[error("The vault file was changed by another program since it was opened.")]
    ChangedOnDisk,
    #[error(
        "This vault was saved by a newer version of Portius (data version {0}). Please update the app."
    )]
    NewerVersion(u32),
    #[error("Portius is already running.")]
    AlreadyRunning,
}

impl StoreError {
    /// The file may be damaged: a wrong password and a damaged key part of
    /// the header can't be told apart, so offering the backup makes sense.
    pub fn may_be_damaged(&self) -> bool {
        matches!(
            self,
            StoreError::InvalidData
                | StoreError::Crypto(
                    CryptoError::WrongPassword
                        | CryptoError::InvalidFormat
                        | CryptoError::Tampered
                        | CryptoError::InvalidKdfParams
                )
        )
    }
}

/// Data folder: `PORTIUS_DATA_DIR` or the usual one of the system.
pub fn data_dir() -> Result<PathBuf, StoreError> {
    if let Some(dir) = std::env::var_os(DATA_DIR_ENV).filter(|d| !d.is_empty()) {
        return Ok(PathBuf::from(dir));
    }
    let dir = default_data_dir().ok_or(StoreError::NoDataDir)?;
    // Predecessor "Shease Termius": take the vault along on first start
    if let Some(old) = old_data_dir() {
        let _ = adopt_old_data(&old, &dir);
    }
    Ok(dir)
}

/// The real data folder, ignoring `PORTIUS_DATA_DIR`, without taking over old data.
pub fn default_data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("de", "Shease", crate::APP_NAME).map(|p| p.config_dir().into())
}

/// Data folder of the predecessor "Shease Termius".
pub fn old_data_dir() -> Option<PathBuf> {
    directories::ProjectDirs::from("de", "Shease", OLD_APP_NAME).map(|p| p.config_dir().into())
}

/// Whether a file or folder name in the data folder belongs to Portius.
pub fn is_own_data(name: &str) -> bool {
    name.starts_with(VAULT_FILE)
        || name.starts_with(DRAFT_PREFIX)
        || [
            crate::logs::LOG_DIR,
            UPDATE_DIR,
            MOTION_MARKER,
            DESIGN_FILE,
            LOCK_FILE,
        ]
        .contains(&name)
}

/// Former name of the app (for taking over the data).
pub const OLD_APP_NAME: &str = "Shease Termius";

/// Copies the predecessor's data into the new folder if there is no vault
/// there yet. The old folder is left untouched. Returns whether it copied.
/// Every file lands through a synced temp file, the vault last, so an
/// interrupted copy is simply done again on the next start.
pub fn adopt_old_data(old: &Path, new: &Path) -> std::io::Result<bool> {
    if new.join(VAULT_FILE).exists() || !old.join(VAULT_FILE).is_file() {
        return Ok(false);
    }
    fn copy_dir(from: &Path, to: &Path, top: bool) -> std::io::Result<()> {
        fs::create_dir_all(to)?;
        for e in fs::read_dir(from)? {
            let e = e?;
            if top && e.file_name() == VAULT_FILE {
                continue;
            }
            let target = to.join(e.file_name());
            if e.file_type()?.is_dir() {
                copy_dir(&e.path(), &target, false)?;
            } else if !target.exists() {
                write_atomic(&target, &fs::read(e.path())?)?;
            }
        }
        Ok(())
    }
    copy_dir(old, new, true)?;
    write_atomic(&new.join(VAULT_FILE), &fs::read(old.join(VAULT_FILE))?)?;
    Ok(true)
}

/// `path` with `suffix` added to its full name.
fn with_suffix(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Writes through a synced temp file and a rename, so the target is either
/// the old or the complete new content.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = with_suffix(path, ".tmp");
    {
        let mut options = fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        // Nobody else on the computer has to read any of it
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
        let mut f = options.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    fs::rename(&tmp, path)
}

/// A free name to keep a file aside: `<name>.old-<unix time>`.
fn aside_name(path: &Path) -> PathBuf {
    let secs = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let base = with_suffix(path, &format!(".old-{secs}"));
    let mut name = base.clone();
    let mut n = 1;
    while name.exists() {
        n += 1;
        name = with_suffix(&base, &format!("-{n}"));
    }
    name
}

/// Renames a file to `<name>.old-<unix time>`. A missing file is fine.
pub fn set_aside(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        fs::rename(path, aside_name(path))?;
    }
    Ok(())
}

/// Only one Portius per data folder: two would each save their own copy of
/// the vault, and the last save would win. Held for the life of the value;
/// Windows releases it when the process ends, even after a crash.
#[derive(Debug)]
pub struct InstanceLock {
    _file: fs::File,
}

impl InstanceLock {
    /// Fails with [`StoreError::AlreadyRunning`] while another instance holds it.
    pub fn acquire(dir: &Path) -> Result<InstanceLock, StoreError> {
        fs::create_dir_all(dir)?;
        #[cfg(unix)]
        fs::set_permissions(dir, std::os::unix::fs::PermissionsExt::from_mode(0o700))?;
        let file = fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join(LOCK_FILE))?;
        match file.try_lock() {
            Ok(()) => Ok(InstanceLock { _file: file }),
            Err(fs::TryLockError::WouldBlock) => Err(StoreError::AlreadyRunning),
            Err(fs::TryLockError::Error(e)) => Err(e.into()),
        }
    }
}

/// Size and time of the vault file as we last read or wrote it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Stamp {
    len: u64,
    modified: Option<SystemTime>,
}

fn stamp(path: &Path) -> Option<Stamp> {
    let m = fs::metadata(path).ok().filter(|m| m.is_file())?;
    Some(Stamp {
        len: m.len(),
        modified: m.modified().ok(),
    })
}

/// Reads the vault data. A vault from a newer version is refused, because
/// saving it here would drop what this version doesn't know.
fn parse(plaintext: &[u8]) -> Result<VaultData, StoreError> {
    #[derive(serde::Deserialize)]
    struct Head {
        #[serde(default)]
        version: u32,
    }
    let head: Head = serde_json::from_slice(plaintext).map_err(|_| StoreError::InvalidData)?;
    if head.version > DATA_VERSION {
        return Err(StoreError::NewerVersion(head.version));
    }
    let mut data: VaultData =
        serde_json::from_slice(plaintext).map_err(|_| StoreError::InvalidData)?;
    data.version = DATA_VERSION;
    Ok(data)
}

/// The vault file. Clones share what they know about the file on disk, so
/// a clone can unlock on another thread and the original can save.
#[derive(Debug, Clone)]
pub struct VaultStore {
    path: PathBuf,
    disk: Arc<Mutex<Option<Stamp>>>,
}

impl VaultStore {
    pub fn in_dir(dir: &Path) -> Self {
        Self {
            path: dir.join(VAULT_FILE),
            disk: Arc::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The previous version of the vault, kept by every save.
    pub fn backup_path(&self) -> PathBuf {
        with_suffix(&self.path, ".bak")
    }

    pub fn exists(&self) -> bool {
        self.path.is_file()
    }

    pub fn backup_exists(&self) -> bool {
        self.backup_path().is_file()
    }

    /// The vault is gone but its backup is still there.
    pub fn only_backup_exists(&self) -> bool {
        !self.exists() && self.backup_exists()
    }

    fn remember(&self, s: Option<Stamp>) {
        *self.disk.lock().unwrap_or_else(|e| e.into_inner()) = s;
    }

    /// Creates a new vault. A backup without its vault belongs to another
    /// vault: it is kept aside as `vault.stv.bak.old-<unix time>`.
    pub fn create(
        &self,
        password: &[u8],
        kdf: KdfParams,
    ) -> Result<(VaultKey, VaultData), StoreError> {
        if self.exists() {
            return Err(StoreError::AlreadyExists);
        }
        set_aside(&self.backup_path())?;
        let key = VaultKey::create(password, kdf)?;
        let data = VaultData::default();
        self.save(&key, &data)?;
        Ok((key, data))
    }

    pub fn unlock(&self, password: &[u8]) -> Result<(VaultKey, VaultData), StoreError> {
        self.unlock_file(&self.path, password)
    }

    /// Unlocks the backup instead of the vault (when the vault is missing or
    /// damaged). The next save writes it back as the vault and keeps the
    /// unreadable vault aside as `vault.stv.old-<unix time>`.
    pub fn open_backup(&self, password: &[u8]) -> Result<(VaultKey, VaultData), StoreError> {
        let (key, data) = self.unlock_file(&self.backup_path(), password)?;
        self.remember(stamp(&self.path));
        Ok((key, data))
    }

    /// Keeps the vault and its backup aside, so a new one can be created.
    pub fn set_aside(&self) -> std::io::Result<()> {
        set_aside(&self.path)?;
        set_aside(&self.backup_path())
    }

    fn unlock_file(
        &self,
        file: &Path,
        password: &[u8],
    ) -> Result<(VaultKey, VaultData), StoreError> {
        // Taken before reading: a change in between shows up on the next save
        let before = stamp(file);
        let bytes = fs::read(file)?;
        let (key, plaintext) = VaultKey::unlock(&bytes, password)?;
        let data = parse(&plaintext)?;
        if file == self.path {
            self.remember(before);
        }
        Ok((key, data))
    }

    /// The next save overwrites the file even if it changed on disk
    /// (after [`StoreError::ChangedOnDisk`], when the user chose to).
    pub fn allow_overwrite(&self) {
        self.remember(None);
    }

    /// Creates a backup copy. It stays encrypted with the master password;
    /// an existing target is not overwritten.
    pub fn export_backup(&self, dest: &Path) -> Result<(), StoreError> {
        if dest.exists() {
            return Err(StoreError::AlreadyExists);
        }
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        fs::copy(&self.path, dest)?;
        Ok(())
    }

    /// Creates a backup copy with a password of its own (for a vault that
    /// has no master password).
    pub fn export_backup_with(
        &self,
        dest: &Path,
        key: &VaultKey,
        password: &[u8],
    ) -> Result<(), StoreError> {
        if dest.exists() {
            return Err(StoreError::AlreadyExists);
        }
        let plaintext = key.open(&fs::read(&self.path)?)?;
        let sealed = key.change_password(password, key.kdf())?.seal(&plaintext)?;
        if let Some(dir) = dest.parent() {
            fs::create_dir_all(dir)?;
        }
        Ok(write_atomic(dest, &sealed)?)
    }

    /// Reads a backup with its password (the master password at the time of the backup).
    pub fn read_backup(file: &Path, password: &[u8]) -> Result<VaultData, StoreError> {
        let bytes = fs::read(file)?;
        let (_key, plaintext) = VaultKey::unlock(&bytes, password)?;
        parse(&plaintext)
    }

    /// Writes atomically: first to a temp file, then rename. The previous
    /// version is kept as `.bak`, but only if it opens with this key; a
    /// `.bak` of another vault is never overwritten but kept aside.
    /// Refuses with [`StoreError::ChangedOnDisk`] if the file changed since
    /// this store (or a clone) last read or wrote it.
    pub fn save(&self, key: &VaultKey, data: &VaultData) -> Result<(), StoreError> {
        let mut plaintext = Zeroizing::new(Vec::with_capacity(64 * 1024));
        serde_json::to_writer(&mut *plaintext, data).map_err(|_| StoreError::InvalidData)?;
        let sealed = key.seal(&plaintext)?;

        let mut known = self.disk.lock().unwrap_or_else(|e| e.into_inner());
        let now = stamp(&self.path);
        if known.is_some() && now.is_some() && *known != now {
            return Err(StoreError::ChangedOnDisk);
        }
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        if now.is_some() {
            let current = fs::read(&self.path)?;
            if key.opens(&current) {
                let bak = self.backup_path();
                if bak.exists() && !fs::read(&bak).is_ok_and(|b| key.opens(&b)) {
                    fs::rename(&bak, aside_name(&bak))?;
                }
                write_atomic(&bak, &current)?;
            } else {
                fs::copy(&self.path, aside_name(&self.path))?;
            }
        }
        write_atomic(&self.path, &sealed)?;
        *known = stamp(&self.path);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{Host, Id, OsHint};
    use crate::secret::Secret;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new(name: &str) -> Self {
            let p =
                std::env::temp_dir().join(format!("portius-test-{name}-{}", Id::new().as_str()));
            fs::create_dir_all(&p).unwrap();
            Self(p)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn create_save_unlock_roundtrip() {
        let dir = TempDir::new("roundtrip");
        let store = VaultStore::in_dir(&dir.0);
        let (key, mut data) = store.create(b"pw", KdfParams::MINIMUM).unwrap();
        let mut host = Host {
            id: Id::new(),
            label: "web01".into(),
            address: "10.0.0.5".into(),
            group: None,
            tags: vec!["prod".into()],
            os: OsHint::Ubuntu,
            settings: Default::default(),
            notes: String::new(),
            protocol: Default::default(),
            serial: None,
        };
        host.settings.password = Some(Secret::new("top-secret"));
        data.hosts.push(host);
        store.save(&key, &data).unwrap();

        let raw = fs::read(store.path()).unwrap();
        let raw_text = String::from_utf8_lossy(&raw);
        assert!(!raw_text.contains("top-secret") && !raw_text.contains("web01"));

        let (_, loaded) = store.unlock(b"pw").unwrap();
        assert_eq!(loaded, data);
        assert!(store.path().with_extension("stv.bak").is_file());
        assert!(!store.path().with_extension("stv.tmp").exists());
    }

    #[test]
    fn backup_is_encrypted_restorable_and_never_overwrites() {
        let dir = TempDir::new("backup");
        let store = VaultStore::in_dir(&dir.0);
        let (key, mut data) = store.create(b"pw-old", KdfParams::MINIMUM).unwrap();
        data.snippets.push(crate::model::Snippet {
            id: Id::new(),
            label: "secret-name".into(),
            script: "ls".into(),
            package: String::new(),
            targets: Vec::new(),
        });
        store.save(&key, &data).unwrap();
        let dest = dir.0.join("backup").join("copy.stv");
        store.export_backup(&dest).unwrap();
        assert!(!String::from_utf8_lossy(&fs::read(&dest).unwrap()).contains("secret-name"));
        assert!(matches!(
            store.export_backup(&dest),
            Err(StoreError::AlreadyExists)
        ));
        assert_eq!(VaultStore::read_backup(&dest, b"pw-old").unwrap(), data);
        assert!(VaultStore::read_backup(&dest, b"wrong").is_err());
        assert!(VaultStore::read_backup(&dir.0.join("missing.stv"), b"pw-old").is_err());
    }

    #[test]
    fn data_of_the_old_name_is_adopted_once_and_never_overwritten() {
        let dir = TempDir::new("move");
        let old = dir.0.join("old");
        let new = dir.0.join("new");
        fs::create_dir_all(old.join("logs")).unwrap();
        fs::write(old.join(VAULT_FILE), "old vault").unwrap();
        fs::write(old.join("logs").join("a.stl"), "log").unwrap();
        assert!(adopt_old_data(&old, &new).unwrap());
        assert_eq!(
            fs::read_to_string(new.join(VAULT_FILE)).unwrap(),
            "old vault"
        );
        assert!(new.join("logs").join("a.stl").is_file());
        assert!(old.join(VAULT_FILE).is_file(), "the original stays");
        // A new vault is never overwritten
        fs::write(new.join(VAULT_FILE), "new vault").unwrap();
        assert!(!adopt_old_data(&old, &new).unwrap());
        assert_eq!(
            fs::read_to_string(new.join(VAULT_FILE)).unwrap(),
            "new vault"
        );
        assert!(!adopt_old_data(&dir.0.join("missing"), &dir.0.join("x")).unwrap());
    }

    #[test]
    fn create_refuses_to_overwrite() {
        let dir = TempDir::new("overwrite");
        let store = VaultStore::in_dir(&dir.0);
        store.create(b"pw", KdfParams::MINIMUM).unwrap();
        assert!(matches!(
            store.create(b"x", KdfParams::MINIMUM),
            Err(StoreError::AlreadyExists)
        ));
    }

    #[test]
    fn wrong_password_keeps_vault_locked() {
        let dir = TempDir::new("wrongpw");
        let store = VaultStore::in_dir(&dir.0);
        store.create(b"pw", KdfParams::MINIMUM).unwrap();
        assert!(matches!(
            store.unlock(b"nope"),
            Err(StoreError::Crypto(CryptoError::WrongPassword))
        ));
    }

    fn files_starting_with(dir: &Path, prefix: &str) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = fs::read_dir(dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
            .map(|e| e.path())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_second_instance_lock_fails_until_the_first_is_dropped() {
        let dir = TempDir::new("lock");
        let first = InstanceLock::acquire(&dir.0).unwrap();
        assert!(matches!(
            InstanceLock::acquire(&dir.0),
            Err(StoreError::AlreadyRunning)
        ));
        drop(first);
        let again = InstanceLock::acquire(&dir.0).unwrap();
        assert!(dir.0.join(LOCK_FILE).is_file());
        drop(again);
        let other = TempDir::new("lock-other");
        let _a = InstanceLock::acquire(&dir.0).unwrap();
        let _b = InstanceLock::acquire(&other.0).expect("another folder is independent");
    }

    #[test]
    fn a_save_never_overwrites_a_file_changed_by_someone_else() {
        let dir = TempDir::new("changed");
        let store = VaultStore::in_dir(&dir.0);
        let (key, data) = store.create(b"pw", KdfParams::MINIMUM).unwrap();
        // A second program (or a clone that knows nothing) saves in between
        let other = VaultStore::in_dir(&dir.0);
        let (key2, mut data2) = other.unlock(b"pw").unwrap();
        data2.favorites.push(Id::new());
        other.save(&key2, &data2).unwrap();
        assert!(matches!(
            store.save(&key, &data),
            Err(StoreError::ChangedOnDisk)
        ));
        assert_eq!(store.unlock(b"pw").unwrap().1, data2, "nothing lost");
        // After a fresh unlock the store knows the file again
        store.save(&key, &data).unwrap();
        // Same length, other content: still noticed by the time
        let before = fs::read(store.path()).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(20));
        let mut changed = before.clone();
        let last = changed.len() - 1;
        changed[last] ^= 1;
        fs::write(store.path(), &changed).unwrap();
        assert!(matches!(
            store.save(&key, &data),
            Err(StoreError::ChangedOnDisk)
        ));
        store.allow_overwrite();
        store.save(&key, &data).unwrap();
    }

    #[test]
    fn clones_share_what_they_know_about_the_file() {
        let dir = TempDir::new("clone");
        let store = VaultStore::in_dir(&dir.0);
        let (key, data) = store.create(b"pw", KdfParams::MINIMUM).unwrap();
        let clone = store.clone();
        std::thread::spawn(move || clone.unlock(b"pw").map(|_| ()))
            .join()
            .unwrap()
            .unwrap();
        store.save(&key, &data).unwrap();
        let clone = store.clone();
        clone.save(&key, &data).unwrap();
        store.save(&key, &data).expect("the clone's save is known");
    }

    #[test]
    fn the_backup_can_be_opened_and_is_written_back_as_the_vault() {
        let dir = TempDir::new("open-backup");
        let store = VaultStore::in_dir(&dir.0);
        assert!(!store.backup_exists() && !store.only_backup_exists());
        let (key, mut data) = store.create(b"pw", KdfParams::MINIMUM).unwrap();
        data.favorites.push(Id::new());
        store.save(&key, &data).unwrap();
        assert_eq!(store.backup_path(), dir.0.join("vault.stv.bak"));
        assert!(store.backup_exists());

        // The vault is damaged in the key part of its header
        let mut raw = fs::read(store.path()).unwrap();
        raw[40] ^= 0xff;
        fs::write(store.path(), &raw).unwrap();
        let err = VaultStore::in_dir(&dir.0).unlock(b"pw").unwrap_err();
        assert!(err.may_be_damaged(), "{err}");

        let fresh = VaultStore::in_dir(&dir.0);
        let (key, old) = fresh.open_backup(b"pw").unwrap();
        assert!(
            old.favorites.is_empty(),
            "the backup is the previous version"
        );
        let good_backup = fs::read(fresh.backup_path()).unwrap();
        fresh.save(&key, &old).unwrap();
        assert_eq!(fresh.unlock(b"pw").unwrap().1, old);
        assert_eq!(
            fs::read(fresh.backup_path()).unwrap(),
            good_backup,
            "the damaged vault does not replace the good backup"
        );
        let aside = files_starting_with(&dir.0, "vault.stv.old-");
        assert_eq!(aside.len(), 1);
        assert_eq!(
            fs::read(&aside[0]).unwrap(),
            raw,
            "the damaged file is kept"
        );
    }

    #[test]
    fn only_a_backup_is_reported_and_opens_without_a_vault() {
        let dir = TempDir::new("only-backup");
        let store = VaultStore::in_dir(&dir.0);
        let (key, data) = store.create(b"pw", KdfParams::MINIMUM).unwrap();
        store.save(&key, &data).unwrap();
        fs::remove_file(store.path()).unwrap();
        assert!(store.only_backup_exists() && !store.exists());
        let (key, data) = store.open_backup(b"pw").unwrap();
        assert!(matches!(
            store.open_backup(b"wrong"),
            Err(StoreError::Crypto(CryptoError::WrongPassword))
        ));
        store.save(&key, &data).unwrap();
        assert!(store.exists() && !store.only_backup_exists());
    }

    #[test]
    fn a_new_vault_keeps_the_backup_of_the_old_one() {
        let dir = TempDir::new("new-over-backup");
        let store = VaultStore::in_dir(&dir.0);
        let (key, data) = store.create(b"old", KdfParams::MINIMUM).unwrap();
        store.save(&key, &data).unwrap();
        fs::remove_file(store.path()).unwrap();
        let old_backup = fs::read(store.backup_path()).unwrap();

        let (key, data) = store.create(b"new", KdfParams::MINIMUM).unwrap();
        assert!(!store.backup_exists(), "the old backup is moved aside");
        store.save(&key, &data).unwrap();
        store.save(&key, &data).unwrap();
        let aside = files_starting_with(&dir.0, "vault.stv.bak.old-");
        assert_eq!(aside.len(), 1);
        assert_eq!(fs::read(&aside[0]).unwrap(), old_backup);
        assert!(VaultStore::read_backup(&aside[0], b"old").is_ok());
        assert!(VaultStore::read_backup(&store.backup_path(), b"new").is_ok());
    }

    #[test]
    fn a_backup_of_another_vault_is_never_overwritten() {
        let dir = TempDir::new("foreign-backup");
        let other = TempDir::new("foreign-source");
        let foreign = VaultStore::in_dir(&other.0);
        foreign.create(b"other", KdfParams::MINIMUM).unwrap();
        let store = VaultStore::in_dir(&dir.0);
        let (key, data) = store.create(b"pw", KdfParams::MINIMUM).unwrap();
        fs::copy(foreign.path(), store.backup_path()).unwrap();
        store.save(&key, &data).unwrap();
        let aside = files_starting_with(&dir.0, "vault.stv.bak.old-");
        assert_eq!(aside.len(), 1);
        assert_eq!(
            fs::read(&aside[0]).unwrap(),
            fs::read(foreign.path()).unwrap()
        );
        assert!(key.opens(&fs::read(store.backup_path()).unwrap()));
        // A backup of the same vault (even with an older password) is replaced as usual
        store.save(&key, &data).unwrap();
        assert_eq!(files_starting_with(&dir.0, "vault.stv.bak.old-").len(), 1);
    }

    #[test]
    fn interrupted_adoption_leaves_no_vault_and_is_done_again() {
        let dir = TempDir::new("adopt-atomic");
        let old = dir.0.join("old");
        let new = dir.0.join("new");
        fs::create_dir_all(old.join("zz")).unwrap();
        fs::write(old.join(VAULT_FILE), "old vault").unwrap();
        fs::write(old.join("zz").join("x"), "x").unwrap();
        // A file where the folder "zz" should go makes the copy fail
        fs::create_dir_all(&new).unwrap();
        fs::write(new.join("zz"), "in the way").unwrap();
        assert!(adopt_old_data(&old, &new).is_err());
        assert!(!new.join(VAULT_FILE).exists(), "the vault lands last");
        // A half-written vault from an earlier crash is only a temp file
        fs::write(new.join("vault.stv.tmp"), "old v").unwrap();
        fs::remove_file(new.join("zz")).unwrap();
        assert!(adopt_old_data(&old, &new).unwrap(), "retried");
        assert_eq!(
            fs::read_to_string(new.join(VAULT_FILE)).unwrap(),
            "old vault"
        );
        assert!(new.join("zz").join("x").is_file());
        assert!(files_starting_with(&new, "vault.stv.tmp").is_empty());
    }

    #[test]
    fn an_old_vault_without_a_data_version_is_saved_with_the_current_one() {
        let dir = TempDir::new("version-old");
        let store = VaultStore::in_dir(&dir.0);
        let key = VaultKey::create(b"pw", KdfParams::MINIMUM).unwrap();
        fs::write(store.path(), key.seal(br#"{"hosts":[]}"#).unwrap()).unwrap();
        let (key, data) = store.unlock(b"pw").unwrap();
        assert_eq!(data.version, DATA_VERSION);
        let zero = key.seal(br#"{"version":0}"#).unwrap();
        fs::write(store.path(), zero).unwrap();
        store.allow_overwrite();
        let (key, data) = store.unlock(b"pw").unwrap();
        assert_eq!(data.version, DATA_VERSION, "upgraded on load");
        store.save(&key, &data).unwrap();
        let (_, plain) = VaultKey::unlock(&fs::read(store.path()).unwrap(), b"pw").unwrap();
        let json: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(json["version"], DATA_VERSION);
    }

    #[test]
    fn a_vault_from_a_newer_version_is_refused() {
        let dir = TempDir::new("version-new");
        let store = VaultStore::in_dir(&dir.0);
        let key = VaultKey::create(b"pw", KdfParams::MINIMUM).unwrap();
        let newer = format!(r#"{{"version":{},"future":[1,2]}}"#, DATA_VERSION + 1);
        let file = key.seal(newer.as_bytes()).unwrap();
        fs::write(store.path(), &file).unwrap();
        assert!(matches!(
            store.unlock(b"pw"),
            Err(StoreError::NewerVersion(v)) if v == DATA_VERSION + 1
        ));
        assert!(matches!(
            VaultStore::read_backup(store.path(), b"pw"),
            Err(StoreError::NewerVersion(_))
        ));
        fs::copy(store.path(), store.backup_path()).unwrap();
        assert!(matches!(
            store.open_backup(b"pw"),
            Err(StoreError::NewerVersion(_))
        ));
        assert_eq!(fs::read(store.path()).unwrap(), file, "untouched");
    }

    #[test]
    fn only_portius_files_count_as_own_data() {
        for name in [
            "vault.stv",
            "vault.stv.bak",
            "vault.stv.tmp",
            "vault.stv.bak.old-1700000000",
            "logs",
            "updates",
            "bewegung-reduziert",
            "app-design",
            "portius.lock",
            "draft-host.json",
        ] {
            assert!(is_own_data(name), "{name}");
        }
        for name in ["notes.txt", "my vault.stv", "logs2", "Documents"] {
            assert!(!is_own_data(name), "{name}");
        }
    }

    #[test]
    fn missing_vault_is_io_error() {
        let dir = TempDir::new("missing");
        assert!(matches!(
            VaultStore::in_dir(&dir.0).unlock(b"pw"),
            Err(StoreError::Io(_))
        ));
    }
}
