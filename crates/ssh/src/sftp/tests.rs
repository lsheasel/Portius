//! Client tests against a fake server with an in-memory file system.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt, DuplexStream};

use super::client::{CHUNK, MAX_DIR_ENTRIES, MAX_IN_FLIGHT};
use super::codec::{NameEntry, Request, Response, Writer, kind, pflags, status};
use super::{FileAttrs, PART_SUFFIX, SftpClient, SftpError};

/// Simple, reproducible randomness (xorshift), without a dependency.
pub(super) struct Rng(u64);

impl Rng {
    pub(super) fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }

    pub(super) fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}

const HOME: &str = "/home/test";
const DUPLEX_BUF: usize = 1024 * 1024;

enum Handle {
    File { path: String },
    Dir { entries: Vec<NameEntry>, pos: usize },
}

/// In-memory file system with switches for error cases.
#[derive(Default)]
struct Fs {
    files: HashMap<String, Vec<u8>>,
    dirs: BTreeSet<String>,
    links: HashMap<String, String>,
    modes: HashMap<String, u32>,
    denied: HashSet<String>,
    handles: HashMap<Vec<u8>, Handle>,
    next_handle: u32,
    opened: usize,
    closed: usize,
    /// At most this many bytes per DATA (short reads).
    max_data: Option<usize>,
    /// Collect requests and answer them in reverse order.
    batch: bool,
    max_batch: usize,
    /// Entries per READDIR answer.
    page: usize,
    /// READ from this offset on fails.
    fail_read_at: Option<u64>,
    /// WRITE from this offset on fails.
    fail_write_at: Option<u64>,
    /// Never answer READ requests.
    stall_reads: bool,
    /// Send answers with the wrong id.
    wrong_id: bool,
    /// Offer posix-rename@openssh.com in the handshake.
    posix_rename: bool,
    /// REMOVE requests seen.
    removes: usize,
}

impl Fs {
    fn new() -> Self {
        let mut fs = Fs {
            page: 3,
            ..Default::default()
        };
        for d in ["/", "/home", HOME] {
            fs.dirs.insert(d.to_string());
        }
        fs
    }

    fn add_file(&mut self, path: &str, data: Vec<u8>) {
        self.files.insert(path.to_string(), data);
        self.modes.insert(path.to_string(), 0o100644);
    }

    fn add_dir(&mut self, path: &str) {
        self.dirs.insert(path.to_string());
    }

    fn open_handles(&self) -> usize {
        self.handles.len()
    }

    fn attrs_of(&self, path: &str) -> Option<FileAttrs> {
        if let Some(data) = self.files.get(path) {
            return Some(FileAttrs {
                size: Some(data.len() as u64),
                uid: Some(1000),
                gid: Some(1000),
                permissions: Some(self.modes.get(path).copied().unwrap_or(0o100644)),
                atime: Some(1),
                mtime: Some(2),
            });
        }
        if self.dirs.contains(path) {
            return Some(FileAttrs {
                size: Some(4096),
                permissions: Some(self.modes.get(path).copied().unwrap_or(0o040755)),
                ..Default::default()
            });
        }
        if self.links.contains_key(path) {
            return Some(FileAttrs {
                permissions: Some(0o120777),
                ..Default::default()
            });
        }
        None
    }

    fn exists(&self, path: &str) -> bool {
        self.attrs_of(path).is_some()
    }

    fn children(&self, dir: &str) -> Vec<String> {
        let prefix = if dir == "/" {
            "/".to_string()
        } else {
            format!("{dir}/")
        };
        let mut out: Vec<String> = self
            .files
            .keys()
            .chain(self.dirs.iter())
            .chain(self.links.keys())
            .filter(|p| p.len() > prefix.len() && p.starts_with(&prefix))
            .filter(|p| !p[prefix.len()..].contains('/'))
            .map(|p| p[prefix.len()..].to_string())
            .collect();
        out.sort();
        out
    }

    fn new_handle(&mut self, h: Handle) -> Vec<u8> {
        self.next_handle += 1;
        let name = format!("h{}", self.next_handle).into_bytes();
        self.handles.insert(name.clone(), h);
        self.opened += 1;
        name
    }

    /// Handles a request. `None` means: send no answer.
    fn handle(&mut self, payload: &[u8]) -> Option<Response> {
        let req = match Request::decode(payload) {
            Ok(r) => r,
            Err(_) => {
                return Some(Response::Status {
                    id: 0,
                    code: status::BAD_MESSAGE,
                    message: "broken".into(),
                });
            }
        };
        let st = |id: u32, code: u32, msg: &str| Response::Status {
            id,
            code,
            message: msg.to_string(),
        };
        let ok = |id: u32| st(id, status::OK, "");
        let missing = |id: u32| st(id, status::NO_SUCH_FILE, "No such file");
        let path_of = |r: &Request| -> Option<String> {
            match r {
                Request::Open { path, .. }
                | Request::Lstat { path, .. }
                | Request::Setstat { path, .. }
                | Request::Opendir { path, .. }
                | Request::Remove { path, .. }
                | Request::Mkdir { path, .. }
                | Request::Rmdir { path, .. }
                | Request::Stat { path, .. } => Some(path.to_string()),
                Request::Rename { from, .. } | Request::PosixRename { from, .. } => {
                    Some(from.to_string())
                }
                _ => None,
            }
        };
        if let Some(p) = path_of(&req)
            && self.denied.contains(&p)
        {
            let id = request_id(&req);
            return Some(st(id, status::PERMISSION_DENIED, "Permission denied"));
        }

        let resp = match req {
            Request::Init { .. } => st(0, status::BAD_MESSAGE, "duplicate"),
            Request::Open {
                id,
                path,
                pflags: flags,
                attrs,
            } => {
                if flags & pflags::WRITE != 0 {
                    if !self.dirs.contains(&super::parent_remote(path)) {
                        return Some(missing(id));
                    }
                    if !self.files.contains_key(path) {
                        if flags & pflags::CREAT == 0 {
                            return Some(missing(id));
                        }
                        let mode = 0o100000 | attrs.permissions.unwrap_or(0o644);
                        self.modes.insert(path.to_string(), mode);
                        self.files.insert(path.to_string(), Vec::new());
                    } else if flags & pflags::TRUNC != 0 {
                        self.files.insert(path.to_string(), Vec::new());
                    }
                } else if !self.files.contains_key(path) {
                    return Some(missing(id));
                }
                let handle = self.new_handle(Handle::File {
                    path: path.to_string(),
                });
                Response::Handle { id, handle }
            }
            Request::Close { id, handle } => match self.handles.remove(handle) {
                Some(_) => {
                    self.closed += 1;
                    ok(id)
                }
                None => st(id, status::FAILURE, "unknown handle"),
            },
            Request::Read {
                id,
                handle,
                offset,
                len,
            } => {
                if self.stall_reads {
                    return None;
                }
                if self.fail_read_at.is_some_and(|f| offset >= f) {
                    return Some(st(id, status::FAILURE, "Read error"));
                }
                let Some(Handle::File { path }) = self.handles.get(handle) else {
                    return Some(st(id, status::FAILURE, "not a file handle"));
                };
                let data = &self.files[path];
                let offset = offset as usize;
                if offset >= data.len() {
                    return Some(st(id, status::EOF, "EOF"));
                }
                let mut n = (len as usize).min(data.len() - offset);
                if let Some(m) = self.max_data {
                    n = n.min(m);
                }
                Response::Data {
                    id,
                    data: data[offset..offset + n].to_vec(),
                }
            }
            Request::Write {
                id,
                handle,
                offset,
                data,
            } => {
                if self.fail_write_at.is_some_and(|f| offset >= f) {
                    return Some(st(id, status::FAILURE, "Disk full"));
                }
                let Some(Handle::File { path }) = self.handles.get(handle) else {
                    return Some(st(id, status::FAILURE, "not a file handle"));
                };
                let path = path.clone();
                let file = self.files.get_mut(&path).expect("file missing");
                let end = offset as usize + data.len();
                if file.len() < end {
                    file.resize(end, 0);
                }
                file[offset as usize..end].copy_from_slice(data);
                ok(id)
            }
            Request::Stat { id, path } => {
                let target = self
                    .links
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| path.to_string());
                match self.attrs_of(&target) {
                    Some(attrs) => Response::Attrs { id, attrs },
                    None => missing(id),
                }
            }
            Request::Lstat { id, path } => match self.attrs_of(path) {
                Some(attrs) => Response::Attrs { id, attrs },
                None => missing(id),
            },
            Request::Setstat { id, path, attrs } => {
                match (self.attrs_of(path), attrs.permissions) {
                    (Some(old), Some(p)) => {
                        let kind = old.permissions.unwrap_or(0) & 0o170000;
                        self.modes.insert(path.to_string(), kind | p);
                        ok(id)
                    }
                    (Some(_), None) => ok(id),
                    (None, _) => missing(id),
                }
            }
            Request::Opendir { id, path } => {
                if !self.dirs.contains(path) {
                    return Some(missing(id));
                }
                let mut entries = Vec::new();
                for name in [".", ".."] {
                    entries.push(NameEntry {
                        filename: name.to_string(),
                        longname: String::new(),
                        attrs: FileAttrs {
                            permissions: Some(0o040755),
                            ..Default::default()
                        },
                    });
                }
                for name in self.children(path) {
                    let full = super::join_remote(path, &name);
                    let attrs = self.attrs_of(&full).unwrap_or_default();
                    entries.push(NameEntry {
                        filename: name,
                        longname: String::new(),
                        attrs,
                    });
                }
                let handle = self.new_handle(Handle::Dir { entries, pos: 0 });
                Response::Handle { id, handle }
            }
            Request::Readdir { id, handle } => {
                let page = self.page;
                let Some(Handle::Dir { entries, pos }) = self.handles.get_mut(handle) else {
                    return Some(st(id, status::FAILURE, "not a folder handle"));
                };
                if *pos >= entries.len() {
                    return Some(st(id, status::EOF, "EOF"));
                }
                let end = (*pos + page).min(entries.len());
                let chunk = entries[*pos..end].to_vec();
                *pos = end;
                Response::Name { id, entries: chunk }
            }
            Request::Remove { id, path } => {
                self.removes += 1;
                if self.files.remove(path).is_some() || self.links.remove(path).is_some() {
                    self.modes.remove(path);
                    ok(id)
                } else {
                    missing(id)
                }
            }
            Request::Mkdir { id, path, .. } => {
                if self.exists(path) {
                    st(id, status::FAILURE, "File exists")
                } else if !self.dirs.contains(&super::parent_remote(path)) {
                    missing(id)
                } else {
                    self.dirs.insert(path.to_string());
                    ok(id)
                }
            }
            Request::Rmdir { id, path } => {
                if !self.dirs.contains(path) {
                    missing(id)
                } else if !self.children(path).is_empty() {
                    st(id, status::FAILURE, "Directory not empty")
                } else {
                    self.dirs.remove(path);
                    ok(id)
                }
            }
            Request::Realpath { id, path } => {
                let resolved = if path == "." {
                    HOME.to_string()
                } else {
                    self.links.get(path).cloned().unwrap_or(path.to_string())
                };
                Response::Name {
                    id,
                    entries: vec![NameEntry {
                        filename: resolved,
                        longname: String::new(),
                        attrs: FileAttrs::default(),
                    }],
                }
            }
            Request::Rename { id, from, to } => {
                if self.exists(to) {
                    st(id, status::FAILURE, "Target exists")
                } else if let Some(data) = self.files.remove(from) {
                    self.files.insert(to.to_string(), data);
                    if let Some(m) = self.modes.remove(from) {
                        self.modes.insert(to.to_string(), m);
                    }
                    ok(id)
                } else if self.dirs.remove(from) {
                    self.dirs.insert(to.to_string());
                    ok(id)
                } else {
                    missing(id)
                }
            }
            // Like rename(2) for files: replaces a file, not a folder.
            Request::PosixRename { id, from, to } => {
                if self.dirs.contains(to) {
                    st(id, status::FAILURE, "Is a directory")
                } else if let Some(data) = self.files.remove(from) {
                    self.files.insert(to.to_string(), data);
                    if let Some(m) = self.modes.remove(from) {
                        self.modes.insert(to.to_string(), m);
                    }
                    ok(id)
                } else {
                    missing(id)
                }
            }
        };
        Some(resp)
    }
}

fn request_id(req: &Request) -> u32 {
    match req {
        Request::Init { .. } => 0,
        Request::Open { id, .. }
        | Request::Close { id, .. }
        | Request::Read { id, .. }
        | Request::Write { id, .. }
        | Request::Lstat { id, .. }
        | Request::Setstat { id, .. }
        | Request::Opendir { id, .. }
        | Request::Readdir { id, .. }
        | Request::Remove { id, .. }
        | Request::Mkdir { id, .. }
        | Request::Rmdir { id, .. }
        | Request::Realpath { id, .. }
        | Request::Stat { id, .. }
        | Request::Rename { id, .. }
        | Request::PosixRename { id, .. } => *id,
    }
}

/// Reads packets cancel-safely: partial data stays in the buffer.
struct PacketReader {
    buf: Vec<u8>,
}

impl PacketReader {
    async fn next(&mut self, stream: &mut DuplexStream) -> Option<Vec<u8>> {
        loop {
            if self.buf.len() >= 4 {
                let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]])
                    as usize;
                if self.buf.len() >= 4 + len {
                    let payload = self.buf[4..4 + len].to_vec();
                    self.buf.drain(..4 + len);
                    return Some(payload);
                }
            }
            let mut tmp = [0u8; 16 * 1024];
            let n = stream.read(&mut tmp).await.ok()?;
            if n == 0 {
                return None;
            }
            self.buf.extend_from_slice(&tmp[..n]);
        }
    }
}

async fn serve(mut stream: DuplexStream, fs: Arc<Mutex<Fs>>) {
    let mut reader = PacketReader { buf: Vec::new() };
    let Some(first) = reader.next(&mut stream).await else {
        return;
    };
    if !matches!(Request::decode(&first), Ok(Request::Init { version: 3 })) {
        return;
    }
    let mut extensions = vec![("other@example.com".to_string(), "1".to_string())];
    if fs.lock().unwrap().posix_rename {
        extensions.push((super::codec::POSIX_RENAME.into(), "1".into()));
    }
    let version = Response::Version {
        version: 3,
        extensions,
    };
    if stream.write_all(&version.encode()).await.is_err() {
        return;
    }
    loop {
        let Some(p) = reader.next(&mut stream).await else {
            return;
        };
        let mut batch = vec![p];
        let batch_mode = fs.lock().unwrap().batch;
        if batch_mode {
            while let Ok(Some(p)) =
                tokio::time::timeout(Duration::from_millis(20), reader.next(&mut stream)).await
            {
                batch.push(p);
            }
        }
        let mut out = Vec::new();
        {
            let mut fs = fs.lock().unwrap();
            fs.max_batch = fs.max_batch.max(batch.len());
            for p in &batch {
                if let Some(mut resp) = fs.handle(p) {
                    if fs.wrong_id {
                        set_id(&mut resp, 4242);
                    }
                    out.push(resp);
                }
            }
        }
        if batch_mode {
            out.reverse();
        }
        for resp in out {
            if stream.write_all(&resp.encode()).await.is_err() {
                return;
            }
        }
    }
}

fn set_id(resp: &mut Response, new: u32) {
    match resp {
        Response::Version { .. } => {}
        Response::Status { id, .. }
        | Response::Handle { id, .. }
        | Response::Data { id, .. }
        | Response::Name { id, .. }
        | Response::Attrs { id, .. } => *id = new,
    }
}

async fn connect(fs: Fs) -> (SftpClient<DuplexStream>, Arc<Mutex<Fs>>) {
    let fs = Arc::new(Mutex::new(fs));
    let (client_side, server_side) = tokio::io::duplex(DUPLEX_BUF);
    tokio::spawn(serve(server_side, fs.clone()));
    let client = SftpClient::init(client_side).await.expect("handshake");
    (client, fs)
}

/// Server that reads one request after the handshake and then sends `script`.
async fn connect_raw(script: Vec<u8>) -> SftpClient<DuplexStream> {
    let (client_side, mut server) = tokio::io::duplex(DUPLEX_BUF);
    tokio::spawn(async move {
        let mut reader = PacketReader { buf: Vec::new() };
        reader.next(&mut server).await;
        let _ = server
            .write_all(
                &Response::Version {
                    version: 3,
                    extensions: vec![],
                }
                .encode(),
            )
            .await;
        reader.next(&mut server).await;
        let _ = server.write_all(&script).await;
        // After that the server is gone.
    });
    SftpClient::init(client_side).await.expect("handshake")
}

fn pattern(len: usize) -> Vec<u8> {
    let mut rng = Rng::new(len as u64);
    (0..len).map(|_| rng.next() as u8).collect()
}

fn no_progress() -> impl FnMut(u64) -> bool + Send {
    |_| true
}

#[tokio::test]
async fn handshake_and_realpath() {
    let (mut c, _) = connect(Fs::new()).await;
    assert_eq!(c.realpath(".").await.unwrap(), HOME);
    assert_eq!(c.realpath("/tmp").await.unwrap(), "/tmp");
}

#[tokio::test]
async fn wrong_version_is_rejected() {
    let (client_side, mut server) = tokio::io::duplex(1024);
    tokio::spawn(async move {
        let mut reader = PacketReader { buf: Vec::new() };
        reader.next(&mut server).await;
        let _ = server
            .write_all(
                &Response::Version {
                    version: 2,
                    extensions: vec![],
                }
                .encode(),
            )
            .await;
    });
    let err = SftpClient::init(client_side)
        .await
        .err()
        .expect("expected an error");
    assert!(matches!(err, SftpError::Protocol(_)), "{err:?}");
}

#[tokio::test]
async fn read_dir_without_dots() {
    let mut fs = Fs::new();
    for name in ["a.txt", "b.txt", "c.txt", "d.txt"] {
        fs.add_file(&format!("{HOME}/{name}"), vec![1; 10]);
    }
    fs.add_dir(&format!("{HOME}/sub"));
    let (mut c, fs) = connect(fs).await;
    let entries = c.read_dir(HOME).await.unwrap();
    let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["a.txt", "b.txt", "c.txt", "d.txt", "sub"]);
    assert!(entries[0].attrs.is_file());
    assert_eq!(entries[0].attrs.size, Some(10));
    assert!(entries[4].attrs.is_dir());
    let fs = fs.lock().unwrap();
    assert_eq!(fs.open_handles(), 0, "folder handle was not closed");
    assert_eq!(fs.opened, fs.closed);
}

#[tokio::test]
async fn folder_with_too_many_entries() {
    let mut fs = Fs::new();
    fs.add_dir("/big");
    for i in 0..=MAX_DIR_ENTRIES {
        fs.files.insert(format!("/big/f{i}"), Vec::new());
    }
    fs.page = 2000;
    let (mut c, fs) = connect(fs).await;
    let err = c.read_dir("/big").await.unwrap_err();
    assert!(matches!(err, SftpError::TooManyEntries(_)), "{err:?}");
    assert_eq!(fs.lock().unwrap().open_handles(), 0);
    // The connection stays usable after this error.
    assert!(c.read_dir("/").await.is_ok());
}

#[tokio::test]
async fn stat_and_lstat() {
    let mut fs = Fs::new();
    fs.add_file("/f", vec![0; 77]);
    fs.links.insert("/link".into(), "/f".into());
    let (mut c, _) = connect(fs).await;
    let a = c.stat("/f").await.unwrap();
    assert_eq!(a.size, Some(77));
    assert!(a.is_file());
    assert!(c.stat("/link").await.unwrap().is_file());
    assert!(c.lstat("/link").await.unwrap().is_symlink());
    assert!(c.lstat("/").await.unwrap().is_dir());
}

#[tokio::test]
async fn create_rename_delete_folder() {
    let mut fs = Fs::new();
    fs.add_file("/file", b"x".to_vec());
    let (mut c, fs) = connect(fs).await;
    c.mkdir("/new").await.unwrap();
    assert!(fs.lock().unwrap().dirs.contains("/new"));
    c.rename("/new", "/renamed").await.unwrap();
    c.rename("/file", "/renamed/file").await.unwrap();
    assert!(fs.lock().unwrap().files.contains_key("/renamed/file"));
    let err = c.rmdir("/renamed").await.unwrap_err();
    assert_eq!(err.to_string(), "Server says: Directory not empty");
    c.remove("/renamed/file").await.unwrap();
    c.rmdir("/renamed").await.unwrap();
    let fs = fs.lock().unwrap();
    assert!(!fs.dirs.contains("/renamed"));
    assert!(fs.files.is_empty());
}

#[tokio::test]
async fn change_permissions() {
    let mut fs = Fs::new();
    fs.add_file("/script", Vec::new());
    let (mut c, fs) = connect(fs).await;
    // Type bits in the call are not sent to the server.
    c.set_permissions("/script", 0o170755).await.unwrap();
    assert_eq!(fs.lock().unwrap().modes["/script"], 0o100755);
    let a = c.stat("/script").await.unwrap();
    assert_eq!(
        super::format_permissions(a.permissions.unwrap()),
        "-rwxr-xr-x"
    );
}

#[tokio::test]
async fn status_errors_are_clear_and_harmless() {
    let mut fs = Fs::new();
    fs.add_file("/secret", Vec::new());
    fs.denied.insert("/secret".into());
    let (mut c, _) = connect(fs).await;
    let err = c.stat("/missing").await.unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 2, .. }));
    assert_eq!(err.to_string(), "File or folder not found");
    let err = c.remove("/secret").await.unwrap_err();
    assert_eq!(err.to_string(), "Permission denied");
    let err = c.mkdir("/").await.unwrap_err();
    assert_eq!(err.to_string(), "Server says: File exists");
    let err = c.read_dir("/missing").await.unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 2, .. }));
    let err = c.rmdir("/missing").await.unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 2, .. }));
    let err = c.rename("/missing", "/x").await.unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 2, .. }));
    let err = c.set_permissions("/missing", 0o644).await.unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 2, .. }));
    // After status errors things go on normally.
    assert_eq!(c.realpath(".").await.unwrap(), HOME);
}

const BIG: usize = 1024 * 1024 + 123;

#[tokio::test]
async fn download_with_pipeline() {
    let content = pattern(BIG);
    let mut fs = Fs::new();
    fs.add_file("/big.bin", content.clone());
    fs.batch = true;
    let (mut c, fs) = connect(fs).await;
    let mut out = Vec::new();
    let mut seen = Vec::new();
    let mut progress = |n: u64| {
        seen.push(n);
        true
    };
    let n = c
        .download("/big.bin", &mut out, &mut progress)
        .await
        .unwrap();
    assert_eq!(n, BIG as u64);
    assert!(out == content, "content differs");
    assert_eq!(seen.last().copied(), Some(BIG as u64));
    assert!(
        seen.windows(2).all(|w| w[0] < w[1]),
        "progress not increasing"
    );
    let fs = fs.lock().unwrap();
    assert_eq!(fs.max_batch, MAX_IN_FLIGHT, "pipeline not fully used");
    assert_eq!(fs.open_handles(), 0);
}

#[tokio::test]
async fn upload_with_pipeline() {
    let content = pattern(BIG);
    let mut fs = Fs::new();
    fs.batch = true;
    let (mut c, fs) = connect(fs).await;
    let mut seen = Vec::new();
    let mut progress = |n: u64| {
        seen.push(n);
        true
    };
    let mut src: &[u8] = &content;
    let n = c
        .upload(&mut src, "/up.bin", 0o640, &mut progress)
        .await
        .unwrap();
    assert_eq!(n, BIG as u64);
    assert_eq!(seen.last().copied(), Some(BIG as u64));
    let fs = fs.lock().unwrap();
    assert!(fs.files["/up.bin"] == content, "content differs");
    assert_eq!(fs.modes["/up.bin"], 0o100640);
    assert_eq!(fs.files.len(), 1, "part file left behind");
    assert_eq!(fs.max_batch, MAX_IN_FLIGHT, "pipeline not fully used");
    assert_eq!(fs.open_handles(), 0);
}

#[tokio::test]
async fn upload_overwrites() {
    let mut fs = Fs::new();
    fs.add_file("/old", vec![7; 100_000]);
    fs.modes.insert("/old".into(), 0o100755);
    let (mut c, fs) = connect(fs).await;
    let mut src: &[u8] = b"new";
    c.upload(&mut src, "/old", 0o600, &mut no_progress())
        .await
        .unwrap();
    let fs = fs.lock().unwrap();
    assert_eq!(fs.files["/old"], b"new");
    assert_eq!(
        fs.modes["/old"], 0o100755,
        "an existing file keeps its mode"
    );
    assert_eq!(fs.files.len(), 1, "part file left behind");
}

#[tokio::test]
async fn upload_replaces_in_one_step_with_posix_rename() {
    let mut fs = Fs::new();
    fs.posix_rename = true;
    fs.add_file("/f", b"old".to_vec());
    fs.modes.insert("/f".into(), 0o100700);
    let (mut c, fs) = connect(fs).await;
    let mut src: &[u8] = b"new";
    c.upload(&mut src, "/f", 0o644, &mut no_progress())
        .await
        .unwrap();
    {
        let fs = fs.lock().unwrap();
        assert_eq!(fs.files["/f"], b"new");
        assert_eq!(fs.modes["/f"], 0o100700);
        assert_eq!(fs.removes, 0, "the target was removed first");
        assert_eq!(fs.files.len(), 1);
    }

    // Onto a folder: refused, the folder and nothing else stays
    fs.lock().unwrap().add_dir("/d");
    let mut src: &[u8] = b"new";
    let err = c
        .upload(&mut src, "/d", 0o644, &mut no_progress())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Server says: Is a directory");
    let fs = fs.lock().unwrap();
    assert!(fs.dirs.contains("/d"));
    assert_eq!(fs.removes, 1, "only the part file was removed");
    assert_eq!(fs.files.len(), 1);
}

#[tokio::test]
async fn upload_without_posix_rename_removes_then_renames() {
    let mut fs = Fs::new();
    fs.add_file("/f", b"old".to_vec());
    let (mut c, fs) = connect(fs).await;
    let mut src: &[u8] = b"new";
    c.upload(&mut src, "/f", 0o644, &mut no_progress())
        .await
        .unwrap();
    let fs = fs.lock().unwrap();
    assert_eq!(fs.files["/f"], b"new");
    assert_eq!(fs.removes, 1);
}

#[tokio::test]
async fn a_stale_part_file_is_overwritten() {
    for posix_rename in [false, true] {
        let mut fs = Fs::new();
        fs.posix_rename = posix_rename;
        fs.add_file("/f", b"old".to_vec());
        fs.add_file(&format!("/f{PART_SUFFIX}"), vec![9; 100_000]);
        let (mut c, fs) = connect(fs).await;
        let mut src: &[u8] = b"new";
        c.upload(&mut src, "/f", 0o644, &mut no_progress())
            .await
            .unwrap();
        let fs = fs.lock().unwrap();
        assert_eq!(fs.files["/f"], b"new", "stale bytes in the result");
        assert_eq!(fs.files.len(), 1, "part file left behind");
    }
}

#[tokio::test]
async fn upload_through_a_link_replaces_the_linked_file() {
    let mut fs = Fs::new();
    fs.add_file("/real", b"old".to_vec());
    fs.links.insert("/link".into(), "/real".into());
    let (mut c, fs) = connect(fs).await;
    let mut src: &[u8] = b"new";
    c.upload(&mut src, "/link", 0o644, &mut no_progress())
        .await
        .unwrap();
    let fs = fs.lock().unwrap();
    assert_eq!(fs.files["/real"], b"new");
    assert_eq!(fs.links["/link"], "/real", "the link stays a link");
    assert_eq!(fs.files.len(), 1);
}

#[tokio::test]
async fn upload_writes_in_place_when_only_the_file_is_writable() {
    let mut fs = Fs::new();
    fs.add_file("/f", b"old".to_vec());
    fs.denied.insert(format!("/f{PART_SUFFIX}"));
    let (mut c, fs) = connect(fs).await;
    let mut src: &[u8] = b"new";
    c.upload(&mut src, "/f", 0o644, &mut no_progress())
        .await
        .unwrap();
    assert_eq!(fs.lock().unwrap().files["/f"], b"new");

    // A new file in such a folder is refused, nothing is written.
    fs.lock().unwrap().denied.insert(format!("/g{PART_SUFFIX}"));
    let mut src: &[u8] = b"new";
    let err = c
        .upload(&mut src, "/g", 0o644, &mut no_progress())
        .await
        .unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 3, .. }), "{err:?}");
    assert_eq!(fs.lock().unwrap().files.len(), 1);
}

#[tokio::test]
async fn upload_onto_a_folder_fails_and_cleans_up() {
    let mut fs = Fs::new();
    fs.add_dir("/d");
    fs.add_file("/d/inside", b"keep".to_vec());
    let (mut c, fs) = connect(fs).await;
    let mut src: &[u8] = b"new";
    let err = c
        .upload(&mut src, "/d", 0o644, &mut no_progress())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Server says: Target exists");
    let fs = fs.lock().unwrap();
    assert!(fs.dirs.contains("/d"));
    assert_eq!(fs.files.len(), 1, "part file left behind");
    assert_eq!(fs.open_handles(), 0);
}

#[tokio::test]
async fn short_reads() {
    // Reverse order and short answers together.
    let content = pattern(300_007);
    let mut fs = Fs::new();
    fs.add_file("/k", content.clone());
    fs.max_data = Some(1000);
    fs.batch = true;
    let (mut c, fs) = connect(fs).await;
    let mut out = Vec::new();
    let n = c
        .download("/k", &mut out, &mut no_progress())
        .await
        .unwrap();
    assert_eq!(n, content.len() as u64);
    assert!(out == content, "content differs");
    assert_eq!(fs.lock().unwrap().open_handles(), 0);

    // Large file, odd block size, answers in order.
    let content = pattern(BIG);
    {
        let mut fs = fs.lock().unwrap();
        fs.add_file("/k2", content.clone());
        fs.max_data = Some(CHUNK as usize - 1);
        fs.batch = false;
    }
    let mut out = Vec::new();
    let n = c
        .download("/k2", &mut out, &mut no_progress())
        .await
        .unwrap();
    assert_eq!(n, BIG as u64);
    assert!(out == content, "content differs");
}

#[tokio::test]
async fn empty_file() {
    let mut fs = Fs::new();
    fs.add_file("/empty", Vec::new());
    let (mut c, fs) = connect(fs).await;
    let mut seen = Vec::new();
    let mut progress = |n: u64| {
        seen.push(n);
        true
    };
    let mut out = Vec::new();
    assert_eq!(
        c.download("/empty", &mut out, &mut progress).await.unwrap(),
        0
    );
    assert_eq!(seen, [0]);
    let mut src: &[u8] = b"";
    assert_eq!(
        c.upload(&mut src, "/empty2", 0o644, &mut no_progress())
            .await
            .unwrap(),
        0
    );
    let fs = fs.lock().unwrap();
    assert!(fs.files["/empty2"].is_empty());
    assert_eq!(fs.open_handles(), 0);
}

#[tokio::test]
async fn exact_multiple_of_block_size() {
    let content = pattern(CHUNK as usize * 20);
    let mut fs = Fs::new();
    fs.add_file("/v", content.clone());
    let (mut c, fs) = connect(fs).await;
    let mut out = Vec::new();
    c.download("/v", &mut out, &mut no_progress())
        .await
        .unwrap();
    assert!(out == content);
    let mut src: &[u8] = &content;
    c.upload(&mut src, "/v2", 0o644, &mut no_progress())
        .await
        .unwrap();
    assert!(fs.lock().unwrap().files["/v2"] == content);
}

#[tokio::test]
async fn cancel_download() {
    let mut fs = Fs::new();
    fs.add_file("/big.bin", pattern(BIG));
    let (mut c, fs) = connect(fs).await;
    let mut out = Vec::new();
    let mut progress = |n: u64| n < 300_000;
    let err = c
        .download("/big.bin", &mut out, &mut progress)
        .await
        .unwrap_err();
    assert!(matches!(err, SftpError::Cancelled), "{err:?}");
    assert!(out.len() < BIG);
    {
        let fs = fs.lock().unwrap();
        assert_eq!(fs.open_handles(), 0, "handle open after cancel");
        assert_eq!(fs.closed, 1);
    }
    // The stream is still in sync.
    assert_eq!(c.stat("/big.bin").await.unwrap().size, Some(BIG as u64));
}

#[tokio::test]
async fn cancel_upload() {
    let content = pattern(BIG);
    let mut fs = Fs::new();
    fs.add_file("/up.bin", b"old".to_vec());
    let (mut c, fs) = connect(fs).await;
    let mut progress = |n: u64| n < 300_000;
    let mut src: &[u8] = &content;
    let err = c
        .upload(&mut src, "/up.bin", 0o644, &mut progress)
        .await
        .unwrap_err();
    assert!(matches!(err, SftpError::Cancelled), "{err:?}");
    {
        let fs = fs.lock().unwrap();
        assert_eq!(fs.open_handles(), 0, "handle open after cancel");
        assert_eq!(fs.closed, 1);
        assert_eq!(fs.files["/up.bin"], b"old", "the old file is untouched");
        assert_eq!(fs.files.len(), 1, "part file left behind");
    }
    assert_eq!(c.realpath(".").await.unwrap(), HOME);
}

#[tokio::test]
async fn read_error_midway_closes_handle() {
    let mut fs = Fs::new();
    fs.add_file("/f", pattern(BIG));
    fs.fail_read_at = Some(5 * u64::from(CHUNK));
    let (mut c, fs) = connect(fs).await;
    let mut out = Vec::new();
    let err = c
        .download("/f", &mut out, &mut no_progress())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Server says: Read error");
    assert_eq!(fs.lock().unwrap().open_handles(), 0);
    assert!(c.stat("/f").await.is_ok());
}

#[tokio::test]
async fn write_error_midway_closes_handle() {
    let content = pattern(BIG);
    let mut fs = Fs::new();
    fs.add_file("/f", b"old".to_vec());
    fs.fail_write_at = Some(3 * u64::from(CHUNK));
    let (mut c, fs) = connect(fs).await;
    let mut src: &[u8] = &content;
    let err = c
        .upload(&mut src, "/f", 0o644, &mut no_progress())
        .await
        .unwrap_err();
    assert_eq!(err.to_string(), "Server says: Disk full");
    // The error contains no file contents.
    assert!(!format!("{err:?}").contains(&format!("{:?}", &content[..8])));
    assert_eq!(fs.lock().unwrap().open_handles(), 0);
    assert!(c.stat("/f").await.is_ok());
    let fs = fs.lock().unwrap();
    assert_eq!(fs.files["/f"], b"old", "the old file is untouched");
    assert_eq!(fs.files.len(), 1, "part file left behind");
}

#[tokio::test]
async fn missing_files_during_transfer() {
    let (mut c, fs) = connect(Fs::new()).await;
    let mut out = Vec::new();
    let err = c
        .download("/missing", &mut out, &mut no_progress())
        .await
        .unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 2, .. }));
    let mut src: &[u8] = b"x";
    let err = c
        .upload(&mut src, "/no/folder/x", 0o644, &mut no_progress())
        .await
        .unwrap_err();
    assert!(matches!(err, SftpError::Status { code: 2, .. }));
    assert_eq!(fs.lock().unwrap().opened, 0);
}

/// Local target that fails after a few bytes.
struct FailingWriter {
    left: usize,
}

impl tokio::io::AsyncWrite for FailingWriter {
    fn poll_write(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
        buf: &[u8],
    ) -> std::task::Poll<std::io::Result<usize>> {
        if self.left == 0 {
            return std::task::Poll::Ready(Err(std::io::Error::other("Disk full")));
        }
        let n = buf.len().min(self.left);
        self.left -= n;
        std::task::Poll::Ready(Ok(n))
    }

    fn poll_flush(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }

    fn poll_shutdown(
        self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<std::io::Result<()>> {
        std::task::Poll::Ready(Ok(()))
    }
}

#[tokio::test]
async fn local_write_error() {
    let mut fs = Fs::new();
    fs.add_file("/f", pattern(BIG));
    let (mut c, fs) = connect(fs).await;
    let mut out = FailingWriter { left: 100_000 };
    let err = c
        .download("/f", &mut out, &mut no_progress())
        .await
        .unwrap_err();
    assert!(matches!(err, SftpError::Local(_)), "{err:?}");
    assert!(err.to_string().starts_with("Local file error"));
    assert_eq!(fs.lock().unwrap().open_handles(), 0);
    assert!(c.stat("/f").await.is_ok());
}

#[tokio::test]
async fn packet_too_large() {
    let mut script = Vec::new();
    script.extend_from_slice(&(10 * 1024 * 1024u32).to_be_bytes());
    script.extend_from_slice(&[kind::DATA; 64]);
    let mut c = connect_raw(script).await;
    let err = c.stat("/x").await.unwrap_err();
    assert!(matches!(err, SftpError::TooLarge), "{err:?}");
    let err = c.stat("/x").await.unwrap_err();
    assert!(matches!(err, SftpError::Unusable), "{err:?}");
}

#[tokio::test]
async fn packet_just_over_the_limit() {
    let len = super::codec::MAX_PACKET_LEN + 1;
    let mut script = len.to_be_bytes().to_vec();
    script.push(kind::DATA);
    let mut c = connect_raw(script).await;
    assert!(matches!(c.realpath(".").await, Err(SftpError::TooLarge)));
}

#[tokio::test]
async fn truncated_packet() {
    let full = Response::Attrs {
        id: 1,
        attrs: FileAttrs::default(),
    }
    .encode();
    let mut script = 100u32.to_be_bytes().to_vec();
    script.extend_from_slice(&full[4..]);
    let mut c = connect_raw(script).await;
    let err = c.stat("/x").await.unwrap_err();
    assert!(matches!(err, SftpError::Io(_)), "{err:?}");
    assert!(matches!(c.stat("/x").await, Err(SftpError::Unusable)));
}

#[tokio::test]
async fn broken_content_in_packet() {
    // Valid length field, but the string is longer than the packet.
    let mut w = Writer::packet(kind::NAME);
    w.u32(1).u32(1).u32(5000);
    let mut c = connect_raw(w.finish()).await;
    let err = c.realpath(".").await.unwrap_err();
    assert!(matches!(err, SftpError::Protocol(_)), "{err:?}");
}

#[tokio::test]
async fn unknown_request_id() {
    let mut fs = Fs::new();
    fs.wrong_id = true;
    let (mut c, _) = connect(fs).await;
    let err = c.stat("/").await.unwrap_err();
    assert!(matches!(err, SftpError::Protocol(_)), "{err:?}");
    assert!(matches!(c.stat("/").await, Err(SftpError::Unusable)));
}

#[tokio::test]
async fn unknown_id_during_download() {
    let mut fs = Fs::new();
    fs.add_file("/f", pattern(100_000));
    let (mut c, fs) = connect(fs).await;
    // Opening and the first block work, then the answers carry wrong ids
    // (at READ or only at CLOSE, depending on timing).
    let mut progress = move |_: u64| {
        fs.lock().unwrap().wrong_id = true;
        true
    };
    let mut out = Vec::new();
    let err = c.download("/f", &mut out, &mut progress).await.unwrap_err();
    assert!(matches!(err, SftpError::Protocol(_)), "{err:?}");
    assert!(matches!(c.stat("/f").await, Err(SftpError::Unusable)));
}

#[tokio::test]
async fn random_packets_without_panic() {
    let mut rng = Rng::new(0xdead_beef);
    for round in 0..300 {
        let len = (rng.next() % 200) as usize;
        let mut script: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if round % 2 == 0 && script.len() > 9 {
            // Plausible length field and valid type, so the decoder gets to work.
            let body = (script.len() - 4) as u32;
            script[..4].copy_from_slice(&body.to_be_bytes());
            let types = [101u8, 102, 103, 104, 105, 2, 200];
            script[4] = types[(rng.next() % 7) as usize];
            script[5..9].copy_from_slice(&1u32.to_be_bytes());
        }
        let mut c = connect_raw(script).await;
        let mut out = Vec::new();
        let r = match round % 3 {
            0 => c.read_dir("/").await.map(|_| ()),
            1 => c
                .download("/x", &mut out, &mut no_progress())
                .await
                .map(|_| ()),
            _ => c.stat("/x").await.map(|_| ()),
        };
        // May only end with an error, never with a panic or a hang.
        assert!(r.is_err() || round % 2 == 0);
    }
}

#[tokio::test]
async fn dropped_call_makes_connection_unusable() {
    let mut fs = Fs::new();
    fs.add_file("/f", pattern(BIG));
    fs.stall_reads = true;
    let (mut c, _) = connect(fs).await;
    let mut out = Vec::new();
    let mut progress = no_progress();
    let r = tokio::time::timeout(
        Duration::from_millis(50),
        c.download("/f", &mut out, &mut progress),
    )
    .await;
    assert!(r.is_err(), "download should have hung");
    assert!(matches!(c.stat("/f").await, Err(SftpError::Unusable)));
}
