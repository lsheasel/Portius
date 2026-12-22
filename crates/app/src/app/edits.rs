//! Server files opened in a local program. Each one lives in its own temp
//! folder with a small record next to it, so a change that was never
//! uploaded (crash, lock, lost connection) is offered again the next time
//! SFTP opens that host. Folders of files that are on the server are removed.

use portius_core::model::Id;
use portius_ssh::sftp::FileAttrs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Folder in %TEMP% for opened files (the name earlier versions used).
pub(super) const EDIT_DIR: &str = "portius-bearbeiten";

/// Size and change time of a server file, as the listing shows them.
pub(super) type RemoteStamp = (Option<u64>, Option<u32>);

pub(super) fn remote_stamp(attrs: &FileAttrs) -> RemoteStamp {
    (attrs.size, attrs.mtime)
}

/// What the record next to the folder holds.
#[derive(serde::Serialize, serde::Deserialize)]
struct Record {
    host: Id,
    remote_dir: String,
    name: String,
    /// Name of the local file in the folder
    file: String,
    #[serde(default)]
    remote: Option<RemoteStamp>,
    /// Local change time (ns since 1970) when it last matched the server
    #[serde(default)]
    synced_ns: Option<u64>,
}

/// A server file that is open locally in a program.
pub(super) struct EditWatch {
    /// Key: the download that fetched it
    pub transfer: u64,
    pub host: Id,
    /// Its own temp folder
    pub dir: PathBuf,
    pub local: PathBuf,
    /// Folder on the server
    pub remote_dir: String,
    pub name: String,
    /// With "Open with" (choose a program)
    pub choose_app: bool,
    /// Local change time when it last matched the server (None: not downloaded yet)
    pub stamp: Option<SystemTime>,
    /// Change time already asked about
    pub seen: Option<SystemTime>,
    /// The server file at the download or the last upload
    pub remote: Option<RemoteStamp>,
    /// Running upload and the change time it sends
    pub upload: Option<(u64, SystemTime)>,
    /// To be sent once connected again
    pub pending: bool,
    /// Came back from an earlier session
    pub recovered: bool,
}

pub(super) fn modified(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

fn to_ns(t: SystemTime) -> Option<u64> {
    let d = t.duration_since(UNIX_EPOCH).ok()?;
    u64::try_from(d.as_nanos()).ok()
}

fn record_path(dir: &Path) -> PathBuf {
    dir.with_extension("json")
}

impl EditWatch {
    pub(super) fn new(
        transfer: u64,
        host: Id,
        dir: PathBuf,
        file: &str,
        remote_dir: String,
        name: String,
    ) -> Self {
        Self {
            transfer,
            host,
            local: dir.join(file),
            dir,
            remote_dir,
            name,
            choose_app: false,
            stamp: None,
            seen: None,
            remote: None,
            upload: None,
            pending: false,
            recovered: false,
        }
    }

    pub(super) fn modified(&self) -> Option<SystemTime> {
        modified(&self.local)
    }

    /// Changed here and not on the server yet.
    pub(super) fn unsent(&self) -> bool {
        self.stamp.is_some() && self.modified().is_some_and(|m| Some(m) != self.stamp)
    }

    /// Writes the record, so an earlier session can be picked up again.
    pub(super) fn save_record(&self) {
        let rec = Record {
            host: self.host.clone(),
            remote_dir: self.remote_dir.clone(),
            name: self.name.clone(),
            file: self
                .local
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            remote: self.remote,
            synced_ns: self.stamp.and_then(to_ns),
        };
        if let Ok(json) = serde_json::to_vec(&rec) {
            let _ = std::fs::write(record_path(&self.dir), json);
        }
    }

    /// Removes the temp folder and its record.
    pub(super) fn remove_files(&self) {
        remove_files(&self.dir);
    }
}

fn remove_files(dir: &Path) {
    if std::fs::remove_dir_all(dir).is_ok() || !dir.exists() {
        let _ = std::fs::remove_file(record_path(dir));
    }
}

/// Opened files that earlier sessions left in `root`.
pub(super) fn leftovers(root: &Path) -> Vec<EditWatch> {
    let Ok(rd) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in rd.flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "json") {
            continue;
        }
        let dir = path.with_extension("");
        let rec = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Record>(&b).ok());
        let Some(rec) = rec.filter(|r| safe_file_name(&r.file)) else {
            continue;
        };
        let mut w = EditWatch::new(0, rec.host, dir, &rec.file, rec.remote_dir, rec.name);
        w.remote = rec.remote;
        w.stamp = rec.synced_ns.map(|n| UNIX_EPOCH + Duration::from_nanos(n));
        out.push(w);
    }
    out
}

/// A record may only point into its own folder.
fn safe_file_name(name: &str) -> bool {
    portius_ssh::sftp::safe_local_name(name).is_some()
}

/// Removes what earlier sessions left and is on the server anyway (or was
/// never downloaded). Changed files stay until SFTP to their host offers them.
pub(super) fn sweep(root: &Path) {
    for w in leftovers(root) {
        if !w.unsent() {
            w.remove_files();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn root() -> PathBuf {
        let r = std::env::temp_dir()
            .join("portius-ui-tests")
            .join(format!("edits-unit-{}", Id::new().as_str()));
        std::fs::create_dir_all(&r).unwrap();
        r
    }

    fn watch(root: &Path, file: &str) -> EditWatch {
        let dir = root.join(Id::new().as_str());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(file), "a=1").unwrap();
        let mut w = EditWatch::new(1, Id::new(), dir, file, "/etc".into(), file.into());
        w.stamp = w.modified();
        w.remote = Some((Some(3), Some(1_700_000_000)));
        w.save_record();
        w
    }

    #[test]
    fn a_changed_file_survives_the_sweep_and_an_unchanged_one_goes() {
        let root = root();
        let changed = watch(&root, "changed.conf");
        let same = watch(&root, "same.conf");
        std::thread::sleep(Duration::from_millis(20));
        std::fs::write(&changed.local, "a=2").unwrap();
        sweep(&root);
        assert!(changed.local.exists());
        assert!(!same.dir.exists() && !record_path(&same.dir).exists());
        let back = leftovers(&root);
        assert_eq!(back.len(), 1);
        let w = &back[0];
        assert!(w.unsent());
        assert_eq!(
            (w.host.clone(), w.name.as_str()),
            (changed.host, "changed.conf")
        );
        assert_eq!(w.remote, Some((Some(3), Some(1_700_000_000))));
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_record_cannot_point_outside_its_folder() {
        assert!(safe_file_name("app.conf"));
        for bad in ["", "..", "../x"] {
            assert!(!safe_file_name(bad), "{bad}");
        }
        #[cfg(windows)]
        assert!(!safe_file_name("a\\b") && !safe_file_name("C:x"));
    }
}
