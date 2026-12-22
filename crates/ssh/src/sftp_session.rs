//! SFTP session. Each transfer gets its own channel, so you can keep browsing during
//! a large download; at most [`MAX_TRANSFERS`] run at once, the rest wait. Local names
//! only come from [`safe_local_name`], so a server can never write outside the target
//! folder. Files are written under a part name and only get the real name when complete.

use crate::connect::{self, Connection, Endpoint, Extras};
use crate::hostkey::HostKeyInfo;
use crate::session::EventSink;
use crate::sftp::{DirEntry, PART_SUFFIX, SftpClient, SftpError, join_remote, safe_local_name};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc, oneshot};

/// Time limit for single operations while browsing.
const OP_TIMEOUT: Duration = Duration::from_secs(30);
/// Deepest folder level for recursive transfers.
pub const MAX_DEPTH: usize = 32;
/// Maximum number of files in a recursive transfer.
pub const MAX_FILES: usize = 20_000;
/// Transfers running at once. Each needs a channel, and OpenSSH allows 10 per
/// connection by default (MaxSessions), one of them is for browsing.
pub const MAX_TRANSFERS: usize = 4;

#[derive(Debug, Clone)]
pub struct SftpParams {
    pub target: Endpoint,
    pub jumps: Vec<Endpoint>,
    pub options: crate::connect::SessionOptions,
}

#[derive(Debug)]
pub enum SftpCommand {
    /// Read a folder ("" or "." = the user's start folder)
    List(String),
    Mkdir(String),
    Remove {
        path: String,
        dir: bool,
    },
    Rename {
        from: String,
        to: String,
    },
    Chmod {
        path: String,
        mode: u32,
    },
    /// Fetch file or folder `remote` into the local folder `local_dir`
    Download {
        id: u64,
        remote: String,
        local_dir: PathBuf,
        cancel: Arc<AtomicBool>,
    },
    /// Send file or folder `local` into the remote folder `remote_dir`
    Upload {
        id: u64,
        local: PathBuf,
        remote_dir: String,
        cancel: Arc<AtomicBool>,
    },
    Close,
}

#[derive(Debug)]
pub enum SftpEvent {
    HostKey {
        host: String,
        port: u16,
        info: HostKeyInfo,
        reply: oneshot::Sender<bool>,
    },
    /// Connected; `home` is the user's start folder.
    Connected {
        home: String,
    },
    Listing {
        path: String,
        entries: Vec<DirEntry>,
    },
    /// An operation (create folder, delete, ...) is done.
    OpDone(String),
    OpFailed(String),
    /// `done` and `total` both 0: the transfer is still waiting for its turn.
    Progress {
        id: u64,
        done: u64,
        total: u64,
    },
    TransferDone {
        id: u64,
        result: Result<u64, String>,
    },
    Closed(Option<String>),
}

pub struct SftpHandle {
    pub commands: mpsc::UnboundedSender<SftpCommand>,
    pub events: std::sync::mpsc::Receiver<SftpEvent>,
}

impl SftpHandle {
    pub fn send(&self, cmd: SftpCommand) {
        let _ = self.commands.send(cmd);
    }
}

impl Drop for SftpHandle {
    fn drop(&mut self) {
        let _ = self.commands.send(SftpCommand::Close);
    }
}

pub fn spawn_sftp(
    rt: &tokio::runtime::Handle,
    params: SftpParams,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> SftpHandle {
    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (ev_tx, ev_rx) = std::sync::mpsc::channel();
    let events = EventSink { tx: ev_tx, wake };
    rt.spawn(async move {
        let result = run(params, cmd_rx, &events).await;
        events.send(SftpEvent::Closed(result.err()));
    });
    SftpHandle {
        commands: cmd_tx,
        events: ev_rx,
    }
}

type Client = SftpClient<russh::ChannelStream<russh::client::Msg>>;

async fn open_client(conn: &Connection) -> Result<Client, String> {
    let channel = conn
        .handle
        .channel_open_session()
        .await
        .map_err(|e| format!("Could not open channel: {e}"))?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .map_err(|e| format!("The server does not offer SFTP: {e}"))?;
    tokio::time::timeout(OP_TIMEOUT, SftpClient::init(channel.into_stream()))
        .await
        .map_err(|_| "Timed out starting SFTP".to_string())?
        .map_err(|e| format!("SFTP does not start: {e}"))
}

async fn run(
    p: SftpParams,
    mut commands: mpsc::UnboundedReceiver<SftpCommand>,
    events: &EventSink<SftpEvent>,
) -> Result<(), String> {
    let ask = events.asker(|host, port, info, reply| SftpEvent::HostKey {
        host,
        port,
        info,
        reply,
    });
    let extras = Extras {
        options: p.options.clone(),
        ..Extras::default()
    };
    let conn = Arc::new(connect::connect(&p.target, &p.jumps, &ask, extras).await?);
    let mut client = open_client(&conn).await?;
    let home = tokio::time::timeout(OP_TIMEOUT, client.realpath("."))
        .await
        .map_err(|_| "Timed out".to_string())?
        .map_err(|e| e.to_string())?;
    events.send(SftpEvent::Connected { home });

    let slots = Arc::new(Semaphore::new(MAX_TRANSFERS));
    while let Some(cmd) = commands.recv().await {
        match cmd {
            SftpCommand::Close => break,
            SftpCommand::Download {
                id,
                remote,
                local_dir,
                cancel,
            } => {
                let (conn, events, slots) = (conn.clone(), events.clone(), slots.clone());
                tokio::spawn(async move {
                    let result = match take_slot(&slots, id, &cancel, &events).await {
                        Ok(_slot) => {
                            download(&conn, id, &remote, &local_dir, &cancel, &events).await
                        }
                        Err(e) => Err(e),
                    };
                    events.send(SftpEvent::TransferDone { id, result });
                });
            }
            SftpCommand::Upload {
                id,
                local,
                remote_dir,
                cancel,
            } => {
                let (conn, events, slots) = (conn.clone(), events.clone(), slots.clone());
                tokio::spawn(async move {
                    let result = match take_slot(&slots, id, &cancel, &events).await {
                        Ok(_slot) => upload(&conn, id, &local, &remote_dir, &cancel, &events).await,
                        Err(e) => Err(e),
                    };
                    events.send(SftpEvent::TransferDone { id, result });
                });
            }
            other => {
                let outcome = tokio::time::timeout(OP_TIMEOUT, browse(&mut client, other)).await;
                match outcome {
                    Ok(Ok(ev)) => events.send(ev),
                    Ok(Err(e)) => {
                        let broken = matches!(
                            e,
                            SftpError::Unusable | SftpError::TooLarge | SftpError::Io(_)
                        );
                        events.send(SftpEvent::OpFailed(e.to_string()));
                        if broken {
                            client = open_client(&conn).await?;
                        }
                    }
                    Err(_) => {
                        events.send(SftpEvent::OpFailed(
                            "Timed out, the server is not responding.".into(),
                        ));
                        client = open_client(&conn).await?;
                    }
                }
            }
        }
    }
    conn.close().await;
    Ok(())
}

async fn browse(client: &mut Client, cmd: SftpCommand) -> Result<SftpEvent, SftpError> {
    Ok(match cmd {
        SftpCommand::List(path) => {
            let path = if path.is_empty() {
                ".".to_string()
            } else {
                path
            };
            let path = client.realpath(&path).await?;
            let mut entries = client.read_dir(&path).await?;
            sort_entries(&mut entries);
            SftpEvent::Listing { path, entries }
        }
        SftpCommand::Mkdir(path) => {
            client.mkdir(&path).await?;
            SftpEvent::OpDone("Folder created.".into())
        }
        SftpCommand::Remove { path, dir: true } => {
            remove_tree(client, &path, 0).await?;
            SftpEvent::OpDone("Deleted.".into())
        }
        SftpCommand::Remove { path, dir: false } => {
            client.remove(&path).await?;
            SftpEvent::OpDone("Deleted.".into())
        }
        SftpCommand::Rename { from, to } => {
            client.rename(&from, &to).await?;
            SftpEvent::OpDone("Renamed.".into())
        }
        SftpCommand::Chmod { path, mode } => {
            client.set_permissions(&path, mode & 0o7777).await?;
            SftpEvent::OpDone("Permissions changed.".into())
        }
        _ => unreachable!("transfers do not go through browse"),
    })
}

/// Folders first, then by name (case-insensitive).
pub fn sort_entries(entries: &mut [DirEntry]) {
    entries.sort_by(|a, b| {
        b.attrs
            .is_dir()
            .cmp(&a.attrs.is_dir())
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

/// Deletes a folder with its contents. Symbolic links are never followed.
fn remove_tree<'a>(
    client: &'a mut Client,
    path: &'a str,
    depth: usize,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), SftpError>> + Send + 'a>> {
    Box::pin(async move {
        if depth > MAX_DEPTH {
            return Err(SftpError::Protocol("Folders nested too deeply".into()));
        }
        for e in client.read_dir(path).await? {
            let child = join_remote(path, &e.name);
            if e.attrs.is_dir() && !e.attrs.is_symlink() {
                remove_tree(client, &child, depth + 1).await?;
            } else {
                client.remove(&child).await?;
            }
        }
        client.rmdir(path).await
    })
}

/// Waits for a free transfer slot. A transfer that has to wait first reports
/// 0 of 0 bytes, so the UI can show it as waiting. Cancel works while waiting.
async fn take_slot(
    slots: &Arc<Semaphore>,
    id: u64,
    cancel: &AtomicBool,
    events: &EventSink<SftpEvent>,
) -> Result<OwnedSemaphorePermit, String> {
    if let Ok(slot) = slots.clone().try_acquire_owned() {
        return Ok(slot);
    }
    events.send(SftpEvent::Progress {
        id,
        done: 0,
        total: 0,
    });
    // Pinned once, so the transfer keeps its place in the queue.
    let acquire = slots.clone().acquire_owned();
    tokio::pin!(acquire);
    loop {
        tokio::select! {
            slot = &mut acquire => return slot.map_err(|_| "The SFTP session has ended.".to_string()),
            () = tokio::time::sleep(Duration::from_millis(200)) => {
                if cancel.load(Ordering::Relaxed) {
                    return Err(SftpError::Cancelled.to_string());
                }
            }
        }
    }
}

/// `name.portius-part` next to `target`.
fn part_path(target: &Path) -> PathBuf {
    let mut name = target.file_name().unwrap_or_default().to_os_string();
    name.push(PART_SUFFIX);
    target.with_file_name(name)
}

/// The part file of `target`. Deleted when dropped unfinished, also when the task
/// is dropped halfway.
struct PartFile {
    path: PathBuf,
    done: bool,
}

impl PartFile {
    fn new(target: &Path) -> Self {
        Self {
            path: part_path(target),
            done: false,
        }
    }

    /// The part file is complete: give it the real name, replacing an existing file.
    async fn finish(mut self, target: &Path) -> Result<(), String> {
        tokio::fs::rename(&self.path, target)
            .await
            .map_err(|e| format!("Cannot write {}: {}", crate::io_text(&e), target.display()))?;
        self.done = true;
        Ok(())
    }
}

impl Drop for PartFile {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// One planned file of a transfer.
struct Item<S, D> {
    from: S,
    to: D,
    size: u64,
}

fn last_remote_name(path: &str) -> &str {
    path.trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(path)
}

async fn download(
    conn: &Connection,
    id: u64,
    remote: &str,
    local_dir: &Path,
    cancel: &AtomicBool,
    events: &EventSink<SftpEvent>,
) -> Result<u64, String> {
    let mut client = open_client(conn).await?;
    let attrs = client.stat(remote).await.map_err(|e| e.to_string())?;
    let name = safe_local_name(last_remote_name(remote))
        .ok_or_else(|| "This name is not allowed on this computer.".to_string())?;
    // Plan first (size for the progress), then download
    let mut items: Vec<Item<String, PathBuf>> = Vec::new();
    let mut dirs: Vec<PathBuf> = Vec::new();
    if attrs.is_dir() {
        plan_remote(
            &mut client,
            remote,
            &local_dir.join(&name),
            0,
            &mut items,
            &mut dirs,
        )
        .await?;
    } else {
        items.push(Item {
            from: remote.to_string(),
            to: local_dir.join(&name),
            size: attrs.size.unwrap_or(0),
        });
    }
    let total: u64 = items.iter().map(|i| i.size).sum();
    for d in &dirs {
        tokio::fs::create_dir_all(d).await.map_err(|e| {
            format!(
                "Cannot create folder {}: {}",
                crate::io_text(&e),
                d.display()
            )
        })?;
    }
    let mut done = 0u64;
    for item in items {
        let base = done;
        let part = PartFile::new(&item.to);
        let write_error = |e: std::io::Error| {
            format!("Cannot write {}: {}", crate::io_text(&e), item.to.display())
        };
        let mut file = tokio::fs::File::create(&part.path)
            .await
            .map_err(write_error)?;
        let mut progress = |n: u64| {
            events.send(SftpEvent::Progress {
                id,
                done: base + n,
                total,
            });
            !cancel.load(Ordering::Relaxed)
        };
        let n = client
            .download(&item.from, &mut file, &mut progress)
            .await
            .map_err(|e| e.to_string())?;
        tokio::io::AsyncWriteExt::flush(&mut file)
            .await
            .map_err(write_error)?;
        drop(file);
        part.finish(&item.to).await?;
        done = base + n;
    }
    Ok(done)
}

fn plan_remote<'a>(
    client: &'a mut Client,
    remote: &'a str,
    local: &'a Path,
    depth: usize,
    items: &'a mut Vec<Item<String, PathBuf>>,
    dirs: &'a mut Vec<PathBuf>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        if depth > MAX_DEPTH {
            return Err("Folders nested too deeply.".into());
        }
        dirs.push(local.to_path_buf());
        for e in client.read_dir(remote).await.map_err(|e| e.to_string())? {
            if e.attrs.is_symlink() {
                continue; // do not follow links
            }
            let Some(name) = safe_local_name(&e.name) else {
                return Err(format!(
                    "\"{}\" is not an allowed name on this computer.",
                    portius_core::validate::sanitize_display(&e.name)
                ));
            };
            let child = join_remote(remote, &e.name);
            if e.attrs.is_dir() {
                plan_remote(client, &child, &local.join(&name), depth + 1, items, dirs).await?;
            } else {
                if items.len() >= MAX_FILES {
                    return Err(format!(
                        "More than {MAX_FILES} files, please pick smaller folders."
                    ));
                }
                items.push(Item {
                    from: child,
                    to: local.join(&name),
                    size: e.attrs.size.unwrap_or(0),
                });
            }
        }
        Ok(())
    })
}

async fn upload(
    conn: &Connection,
    id: u64,
    local: &Path,
    remote_dir: &str,
    cancel: &AtomicBool,
    events: &EventSink<SftpEvent>,
) -> Result<u64, String> {
    let mut client = open_client(conn).await?;
    let name = local
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| "The file name is invalid.".to_string())?
        .to_string();
    let mut items: Vec<Item<PathBuf, String>> = Vec::new();
    let mut dirs: Vec<String> = Vec::new();
    let meta = tokio::fs::metadata(local)
        .await
        .map_err(|e| format!("Cannot read {}: {}", crate::io_text(&e), local.display()))?;
    let target = join_remote(remote_dir, &name);
    if meta.is_dir() {
        plan_local(local, &target, 0, &mut items, &mut dirs).await?;
    } else {
        items.push(Item {
            from: local.to_path_buf(),
            to: target,
            size: meta.len(),
        });
    }
    let total: u64 = items.iter().map(|i| i.size).sum();
    for d in &dirs {
        // If the folder already exists, that is fine
        if client.mkdir(d).await.is_err() && !client.stat(d).await.is_ok_and(|a| a.is_dir()) {
            return Err(format!("Cannot create folder {d} on the server."));
        }
    }
    let mut done = 0u64;
    for item in items {
        let base = done;
        let mut file = tokio::fs::File::open(&item.from).await.map_err(|e| {
            format!(
                "Cannot read {}: {}",
                crate::io_text(&e),
                item.from.display()
            )
        })?;
        let mut progress = |n: u64| {
            events.send(SftpEvent::Progress {
                id,
                done: base + n,
                total,
            });
            !cancel.load(Ordering::Relaxed)
        };
        let n = client
            .upload(&mut file, &item.to, 0o644, &mut progress)
            .await
            .map_err(|e| e.to_string())?;
        done = base + n;
    }
    Ok(done)
}

fn plan_local<'a>(
    local: &'a Path,
    remote: &'a str,
    depth: usize,
    items: &'a mut Vec<Item<PathBuf, String>>,
    dirs: &'a mut Vec<String>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
    Box::pin(async move {
        if depth > MAX_DEPTH {
            return Err("Folders nested too deeply.".into());
        }
        dirs.push(remote.to_string());
        let mut rd = tokio::fs::read_dir(local)
            .await
            .map_err(|e| format!("Cannot read {}: {}", crate::io_text(&e), local.display()))?;
        while let Some(e) = rd.next_entry().await.map_err(|e| e.to_string())? {
            let ft = e.file_type().await.map_err(|e| e.to_string())?;
            if ft.is_symlink() {
                continue;
            }
            let Some(name) = e.file_name().to_str().map(str::to_string) else {
                continue;
            };
            let child = join_remote(remote, &name);
            if ft.is_dir() {
                plan_local(&e.path(), &child, depth + 1, items, dirs).await?;
            } else {
                if items.len() >= MAX_FILES {
                    return Err(format!(
                        "More than {MAX_FILES} files, please pick smaller folders."
                    ));
                }
                let size = e.metadata().await.map(|m| m.len()).unwrap_or(0);
                items.push(Item {
                    from: e.path(),
                    to: child,
                    size,
                });
            }
        }
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sftp::FileAttrs;

    fn entry(name: &str, dir: bool) -> DirEntry {
        DirEntry {
            name: name.into(),
            attrs: FileAttrs {
                permissions: Some(if dir { 0o040755 } else { 0o100644 }),
                ..Default::default()
            },
        }
    }

    #[test]
    fn folders_come_first_then_names_without_case() {
        let mut v = vec![
            entry("b.txt", false),
            entry("Zeta", true),
            entry("A.txt", false),
            entry("alpha", true),
        ];
        sort_entries(&mut v);
        let names: Vec<_> = v.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["alpha", "Zeta", "A.txt", "b.txt"]);
    }

    fn sink() -> (EventSink<SftpEvent>, std::sync::mpsc::Receiver<SftpEvent>) {
        let (tx, rx) = std::sync::mpsc::channel();
        (
            EventSink {
                tx,
                wake: Arc::new(|| {}),
            },
            rx,
        )
    }

    #[tokio::test]
    async fn transfers_over_the_limit_wait_and_can_be_canceled() {
        let slots = Arc::new(Semaphore::new(1));
        let (events, rx) = sink();
        let go = AtomicBool::new(false);
        let first = take_slot(&slots, 1, &go, &events).await.unwrap();
        assert!(
            rx.try_recv().is_err(),
            "a free slot does not report waiting"
        );

        // The second one waits and says so, then runs when the first ends
        let waiting = {
            let (slots, events) = (slots.clone(), events.clone());
            tokio::spawn(async move {
                let go = AtomicBool::new(false);
                take_slot(&slots, 2, &go, &events).await.map(drop)
            })
        };
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(matches!(
            rx.try_recv(),
            Ok(SftpEvent::Progress {
                id: 2,
                done: 0,
                total: 0
            })
        ));
        assert!(!waiting.is_finished());
        drop(first);
        waiting.await.unwrap().unwrap();

        // A waiting transfer that gets canceled does not wait for its turn
        let _busy = take_slot(&slots, 3, &go, &events).await.unwrap();
        let cancel = AtomicBool::new(true);
        let err = tokio::time::timeout(
            Duration::from_secs(2),
            take_slot(&slots, 4, &cancel, &events),
        )
        .await
        .expect("cancel while waiting")
        .unwrap_err();
        assert_eq!(err, "Transfer canceled");
    }

    #[test]
    fn part_name_sits_next_to_the_target() {
        let p = part_path(Path::new("C:/x/report.txt"));
        assert_eq!(p, Path::new("C:/x/report.txt.portius-part"));
    }

    #[tokio::test]
    async fn part_file_replaces_the_target_only_when_finished() {
        let dir = std::env::temp_dir().join(format!("portius-part-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let target = dir.join("f.txt");
        std::fs::write(&target, b"old").unwrap();

        // Dropped halfway (cancel, error, task gone): the part goes, the old file stays
        let part = PartFile::new(&target);
        std::fs::write(part_path(&target), b"half").unwrap();
        drop(part);
        assert!(!part_path(&target).exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"old");

        let part = PartFile::new(&target);
        std::fs::write(part_path(&target), b"new").unwrap();
        part.finish(&target).await.unwrap();
        assert!(!part_path(&target).exists());
        assert_eq!(std::fs::read(&target).unwrap(), b"new");

        // A folder in the way: the part goes away, the folder stays
        let folder = dir.join("sub");
        std::fs::create_dir(&folder).unwrap();
        let part = PartFile::new(&folder);
        std::fs::write(part_path(&folder), b"x").unwrap();
        assert!(part.finish(&folder).await.is_err());
        assert!(!part_path(&folder).exists());
        assert!(folder.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn last_name_of_remote_path() {
        assert_eq!(last_remote_name("/home/u/file.txt"), "file.txt");
        assert_eq!(last_remote_name("/home/u/dir/"), "dir");
        assert_eq!(last_remote_name("x"), "x");
        // A name the server sends as ".." is rejected locally
        assert_eq!(safe_local_name(last_remote_name("/a/..")), None);
    }
}
