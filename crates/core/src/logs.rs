//! Session recordings: each session's content lives in its own file,
//! encrypted with the vault's data key. The metadata (host, time,
//! bookmark, comment) is stored in the vault itself.

use std::fs;
use std::path::{Path, PathBuf};

use crate::crypto::VaultKey;
use crate::model::{Id, LogEntry, VaultData};
use crate::store::StoreError;

/// Folder next to the vault file.
pub const LOG_DIR: &str = "logs";
/// At most this much output per recording (the end is kept).
pub const MAX_LOG_BYTES: usize = 4 * 1024 * 1024;
/// At most this many recordings; the oldest without a bookmark go first.
pub const MAX_LOGS: usize = 200;

pub struct LogStore {
    dir: PathBuf,
}

impl LogStore {
    /// `data_dir`: folder of the vault file.
    pub fn in_dir(data_dir: &Path) -> Self {
        Self {
            dir: data_dir.join(LOG_DIR),
        }
    }

    fn file(&self, id: &Id) -> PathBuf {
        // Ids are hex only; still, allow nothing but [0-9a-z-] in file names
        let safe: String = id
            .as_str()
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        self.dir.join(format!("{safe}.stl"))
    }

    pub fn save(&self, key: &VaultKey, id: &Id, bytes: &[u8]) -> Result<(), StoreError> {
        fs::create_dir_all(&self.dir)?;
        let sealed = key.seal_blob(tail(bytes))?;
        let tmp = self.file(id).with_extension("tmp");
        fs::write(&tmp, sealed)?;
        fs::rename(&tmp, self.file(id))?;
        Ok(())
    }

    pub fn load(&self, key: &VaultKey, id: &Id) -> Result<Vec<u8>, StoreError> {
        let file = fs::read(self.file(id))?;
        Ok(key.open_blob(&file)?.to_vec())
    }

    pub fn remove(&self, id: &Id) {
        let _ = fs::remove_file(self.file(id));
    }

    /// When the file was last written (Unix time), if it exists.
    pub fn written_unix(&self, id: &Id) -> Option<u64> {
        let t = fs::metadata(self.file(id)).ok()?.modified().ok()?;
        t.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs())
    }
}

/// The end of a recording, at most [`MAX_LOG_BYTES`].
pub fn tail(bytes: &[u8]) -> &[u8] {
    &bytes[bytes.len().saturating_sub(MAX_LOG_BYTES)..]
}

impl VaultData {
    /// Adds a recording. Per host (local: per name) only the newest one
    /// without a bookmark is kept; one still running (no end yet) stays too.
    /// Returns the ids whose files can go.
    pub fn add_log(&mut self, entry: LogEntry) -> Vec<Id> {
        let same = |e: &LogEntry| match (&entry.host, &e.host) {
            (Some(a), Some(b)) => a == b,
            (None, None) => e.label == entry.label,
            _ => false,
        };
        let mut gone: Vec<Id> = self
            .logs
            .iter()
            .filter(|e| !e.bookmarked && e.ended_unix.is_some() && same(e))
            .map(|e| e.id.clone())
            .collect();
        self.logs.retain(|e| !gone.contains(&e.id));
        self.logs.insert(0, entry);
        while self.logs.len() > MAX_LOGS {
            match self.logs.iter().rposition(|e| !e.bookmarked) {
                Some(i) => gone.push(self.logs.remove(i).id),
                None => break,
            }
        }
        gone
    }

    pub fn remove_log(&mut self, id: &Id) {
        self.logs.retain(|e| &e.id != id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::KdfParams;

    fn entry(host: Option<&Id>, label: &str, bookmarked: bool) -> LogEntry {
        LogEntry {
            id: Id::new(),
            host: host.cloned(),
            label: label.into(),
            started_unix: 1,
            ended_unix: Some(2),
            bytes: 0,
            bookmarked,
            comment: String::new(),
        }
    }

    #[test]
    fn only_the_newest_log_per_host_stays_unless_bookmarked() {
        let mut v = VaultData::default();
        let h = Id::new();
        let first = entry(Some(&h), "web", false);
        let first_id = first.id.clone();
        assert!(v.add_log(first).is_empty());
        let second = entry(Some(&h), "web", false);
        let second_id = second.id.clone();
        assert_eq!(
            v.add_log(second),
            vec![first_id],
            "the older one without a bookmark goes"
        );
        // Bookmarked: stays, even when new ones arrive
        v.logs[0].bookmarked = true;
        assert!(v.add_log(entry(Some(&h), "web", false)).is_empty());
        assert!(v.logs.iter().any(|e| e.id == second_id));
        // Local: kept apart by name
        v.add_log(entry(None, "PowerShell", false));
        v.add_log(entry(None, "cmd", false));
        assert_eq!(v.add_log(entry(None, "PowerShell", false)).len(), 1);
        assert_eq!(v.logs.len(), 4);
    }

    #[test]
    fn a_running_log_is_not_replaced() {
        let mut v = VaultData::default();
        let h = Id::new();
        let mut running = entry(Some(&h), "web", false);
        running.ended_unix = None;
        let running_id = running.id.clone();
        v.add_log(running);
        assert!(v.add_log(entry(Some(&h), "web", false)).is_empty());
        assert!(v.logs.iter().any(|e| e.id == running_id));
    }

    #[test]
    fn the_number_of_logs_is_limited() {
        let mut v = VaultData::default();
        for _ in 0..MAX_LOGS + 5 {
            v.add_log(entry(Some(&Id::new()), "x", false));
        }
        assert_eq!(v.logs.len(), MAX_LOGS);
    }

    #[test]
    fn logs_are_stored_encrypted_and_cut_to_the_end() {
        let dir = std::env::temp_dir().join(format!("portius-logs-{}", Id::new().as_str()));
        let store = LogStore::in_dir(&dir);
        let key = VaultKey::create(b"pw", KdfParams::MINIMUM).unwrap();
        let id = Id::new();
        let mut bytes = b"secret-output ".to_vec();
        bytes.resize(MAX_LOG_BYTES + 100, b'x');
        bytes.extend_from_slice(b"THE-END");
        store.save(&key, &id, &bytes).unwrap();
        let raw = fs::read(store.file(&id)).unwrap();
        assert!(
            !String::from_utf8_lossy(&raw).contains("THE-END"),
            "encrypted"
        );
        let back = store.load(&key, &id).unwrap();
        assert_eq!(back.len(), MAX_LOG_BYTES);
        assert!(back.ends_with(b"THE-END"));
        assert!(store.written_unix(&id).is_some_and(|t| t > 1_700_000_000));
        assert_eq!(store.written_unix(&Id::new()), None);
        let other = VaultKey::create(b"pw", KdfParams::MINIMUM).unwrap();
        assert!(store.load(&other, &id).is_err(), "foreign key");
        store.remove(&id);
        assert!(store.load(&key, &id).is_err());
        let _ = fs::remove_dir_all(&dir);
    }
}
