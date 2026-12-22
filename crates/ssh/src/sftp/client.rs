//! SFTP client over any data stream (an SSH channel in the app).

use std::collections::{BTreeMap, HashMap, VecDeque};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::attrs::{DirEntry, FileAttrs};
use super::codec::{MAX_PACKET_LEN, POSIX_RENAME, Request, Response, VERSION, pflags, status};
use super::error::SftpError;

/// Size of a READ or WRITE block.
pub(crate) const CHUNK: u32 = 32 * 1024;
/// At most this many requests in flight at once.
pub(crate) const MAX_IN_FLIGHT: usize = 16;
/// At most this many entries per folder.
pub(crate) const MAX_DIR_ENTRIES: usize = 100_000;
/// At most this many READDIR rounds, even if the server sends empty answers.
const MAX_READDIR_ROUNDS: usize = 100_000;
/// We only send these permission bits to the server.
const MODE_MASK: u32 = 0o7777;
/// Added to a file name while a transfer writes it; the file gets its real name at the end.
pub const PART_SUFFIX: &str = ".portius-part";

/// Progress callback: gets the bytes transferred so far, `false` cancels.
type Progress<'p> = &'p mut (dyn FnMut(u64) -> bool + Send);

/// SFTP session. One request after another, transfers pipelined internally.
pub struct SftpClient<S> {
    stream: S,
    next_id: u32,
    read_buf: Vec<u8>,
    /// A method is running. If this stays set after a dropped future,
    /// the stream is out of sync.
    in_flight: bool,
    /// After a serious error we take no more requests.
    broken: bool,
    /// The server offers [`POSIX_RENAME`].
    posix_rename: bool,
}

impl<S: AsyncRead + AsyncWrite + Unpin + Send> SftpClient<S> {
    /// Handshake: INIT with version 3, the server must answer with VERSION 3.
    pub async fn init(stream: S) -> Result<Self, SftpError> {
        let mut client = SftpClient {
            stream,
            next_id: 1,
            read_buf: Vec::new(),
            in_flight: false,
            broken: false,
            posix_rename: false,
        };
        client.send(&Request::Init { version: VERSION }).await?;
        client.stream.flush().await?;
        match client.recv().await? {
            Response::Version {
                version: VERSION,
                extensions,
            } => {
                client.posix_rename = extensions
                    .iter()
                    .any(|(name, data)| name == POSIX_RENAME && data == "1");
                Ok(client)
            }
            Response::Version { version, .. } => Err(SftpError::Protocol(format!(
                "Server speaks SFTP version {version}, version 3 is required"
            ))),
            _ => Err(SftpError::protocol(
                "The server did not answer the handshake",
            )),
        }
    }

    /// Absolute, normalized path, e.g. the home directory for ".".
    pub async fn realpath(&mut self, path: &str) -> Result<String, SftpError> {
        self.begin()?;
        let r = async {
            let resp = self.call(|id| Request::Realpath { id, path }).await?;
            match resp {
                Response::Name { mut entries, .. } if !entries.is_empty() => {
                    Ok(entries.swap_remove(0).filename)
                }
                other => Err(unexpected(other)),
            }
        }
        .await;
        self.end(r)
    }

    /// Contents of a folder, without "." and "..".
    pub async fn read_dir(&mut self, path: &str) -> Result<Vec<DirEntry>, SftpError> {
        self.begin()?;
        let r = async {
            let resp = self.call(|id| Request::Opendir { id, path }).await?;
            let handle = expect_handle(resp)?;
            let listed = self.read_dir_entries(&handle).await;
            self.close_after(&handle, listed).await
        }
        .await;
        self.end(r)
    }

    pub async fn stat(&mut self, path: &str) -> Result<FileAttrs, SftpError> {
        self.begin()?;
        let r = async {
            let resp = self.call(|id| Request::Stat { id, path }).await?;
            expect_attrs(resp)
        }
        .await;
        self.end(r)
    }

    /// Like `stat`, but does not follow a symbolic link.
    pub async fn lstat(&mut self, path: &str) -> Result<FileAttrs, SftpError> {
        self.begin()?;
        let r = async {
            let resp = self.call(|id| Request::Lstat { id, path }).await?;
            expect_attrs(resp)
        }
        .await;
        self.end(r)
    }

    pub async fn mkdir(&mut self, path: &str) -> Result<(), SftpError> {
        self.simple(|id| Request::Mkdir {
            id,
            path,
            attrs: FileAttrs::default(),
        })
        .await
    }

    pub async fn rmdir(&mut self, path: &str) -> Result<(), SftpError> {
        self.simple(|id| Request::Rmdir { id, path }).await
    }

    pub async fn remove(&mut self, path: &str) -> Result<(), SftpError> {
        self.simple(|id| Request::Remove { id, path }).await
    }

    pub async fn rename(&mut self, from: &str, to: &str) -> Result<(), SftpError> {
        self.simple(|id| Request::Rename { id, from, to }).await
    }

    /// Sets the permissions (only the lower 12 bits of `mode`).
    pub async fn set_permissions(&mut self, path: &str, mode: u32) -> Result<(), SftpError> {
        let attrs = FileAttrs {
            permissions: Some(mode & MODE_MASK),
            ..Default::default()
        };
        self.simple(|id| Request::Setstat { id, path, attrs }).await
    }

    /// `progress(bytes_so_far)` cancels by returning `false`.
    pub async fn download<W: AsyncWrite + Unpin>(
        &mut self,
        remote: &str,
        local: &mut W,
        progress: &mut (dyn FnMut(u64) -> bool + Send),
    ) -> Result<u64, SftpError> {
        self.begin()?;
        let r = async {
            let attrs = FileAttrs::default();
            let resp = self
                .call(|id| Request::Open {
                    id,
                    path: remote,
                    pflags: pflags::READ,
                    attrs,
                })
                .await?;
            let handle = expect_handle(resp)?;
            let copied = self.read_loop(&handle, local, progress).await;
            self.close_after(&handle, copied).await
        }
        .await;
        self.end(r)
    }

    /// Writes `remote` through a part file next to it ([`PART_SUFFIX`]) that only
    /// replaces `remote` once everything arrived, so a canceled or failed upload
    /// leaves an existing file as it was. A stale part file is overwritten. A new file gets permissions `mode`, an
    /// existing one keeps its own. A symbolic link stays, the file it points to is
    /// replaced.
    pub async fn upload<R: AsyncRead + Unpin>(
        &mut self,
        local: &mut R,
        remote: &str,
        mode: u32,
        progress: &mut (dyn FnMut(u64) -> bool + Send),
    ) -> Result<u64, SftpError> {
        let mut target = remote.to_string();
        let mut old = existing(self.lstat(remote).await)?;
        if old.as_ref().is_some_and(FileAttrs::is_symlink) {
            target = self.realpath(remote).await?;
            old = existing(self.stat(&target).await)?;
        }
        let old_mode = old
            .as_ref()
            .and_then(|a| a.permissions)
            .map(|p| p & MODE_MASK);
        let mode = old_mode.unwrap_or(mode);
        let part = format!("{target}{PART_SUFFIX}");
        let handle = match self.open_write(&part, mode).await {
            Ok(h) => h,
            // Only the file is writable, not its folder: write in place as before.
            Err(SftpError::Status {
                code: status::PERMISSION_DENIED,
                ..
            }) if old.is_some() => {
                let handle = self.open_write(&target, mode).await?;
                return self.write_handle(&handle, local, progress).await;
            }
            Err(e) => return Err(e),
        };
        let mut result = self.write_handle(&handle, local, progress).await;
        if let (Ok(_), Some(m)) = (&result, old_mode) {
            // The server applies its umask when it creates the part file.
            if let Err(e) = self.set_permissions(&part, m).await {
                result = Err(e);
            }
        }
        if result.is_ok()
            && let Err(e) = self.rename_over(&part, &target).await
        {
            // Plain SFTP version 3 rename does not replace an existing file (OpenSSH
            // refuses), so without the extension remove the old one and rename right after.
            if e.breaks_connection()
                || self.posix_rename
                || old.is_none()
                || self.remove(&target).await.is_err()
            {
                result = Err(e);
            } else {
                // If this fails, the new content is still in the part file.
                return self.rename(&part, &target).await.and(result);
            }
        }
        if let Err(e) = &result
            && !e.breaks_connection()
        {
            let _ = self.remove(&part).await;
        }
        result
    }

    /// Renames `from` to `to`, replacing `to` in one step if the server can.
    async fn rename_over(&mut self, from: &str, to: &str) -> Result<(), SftpError> {
        if self.posix_rename {
            self.simple(|id| Request::PosixRename { id, from, to })
                .await
        } else {
            self.rename(from, to).await
        }
    }

    /// Opens `path` for writing, creates it with `mode` or empties it.
    async fn open_write(&mut self, path: &str, mode: u32) -> Result<Vec<u8>, SftpError> {
        self.begin()?;
        let r = async {
            let attrs = FileAttrs {
                permissions: Some(mode & MODE_MASK),
                ..Default::default()
            };
            let flags = pflags::WRITE | pflags::CREAT | pflags::TRUNC;
            let resp = self
                .call(|id| Request::Open {
                    id,
                    path,
                    pflags: flags,
                    attrs,
                })
                .await?;
            expect_handle(resp)
        }
        .await;
        self.end(r)
    }

    /// Writes `local` into the open `handle` and closes it.
    async fn write_handle<R: AsyncRead + Unpin>(
        &mut self,
        handle: &[u8],
        local: &mut R,
        progress: Progress<'_>,
    ) -> Result<u64, SftpError> {
        self.begin()?;
        let r = async {
            let copied = self.write_loop(handle, local, progress).await;
            self.close_after(handle, copied).await
        }
        .await;
        self.end(r)
    }

    fn begin(&mut self) -> Result<(), SftpError> {
        if self.in_flight {
            // An earlier call was dropped halfway through.
            self.broken = true;
        }
        if self.broken {
            return Err(SftpError::Unusable);
        }
        self.in_flight = true;
        Ok(())
    }

    fn end<T>(&mut self, r: Result<T, SftpError>) -> Result<T, SftpError> {
        if let Err(e) = &r
            && e.breaks_connection()
        {
            self.broken = true;
        }
        self.in_flight = false;
        r
    }

    async fn simple<'a>(
        &mut self,
        build: impl FnOnce(u32) -> Request<'a>,
    ) -> Result<(), SftpError> {
        self.begin()?;
        let r = async {
            let resp = self.call(build).await?;
            expect_ok(resp)
        }
        .await;
        self.end(r)
    }

    fn take_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.wrapping_add(1);
        id
    }

    /// One request, one answer with the same id.
    async fn call<'a>(
        &mut self,
        build: impl FnOnce(u32) -> Request<'a>,
    ) -> Result<Response, SftpError> {
        let id = self.take_id();
        self.send(&build(id)).await?;
        self.stream.flush().await?;
        let resp = self.recv().await?;
        if resp.id() != Some(id) {
            return Err(SftpError::protocol("Answer with unknown request id"));
        }
        Ok(resp)
    }

    async fn send(&mut self, req: &Request<'_>) -> Result<(), SftpError> {
        let packet = req.encode();
        self.stream.write_all(&packet).await?;
        Ok(())
    }

    /// Reads a packet. Packets that are too large make the connection unusable.
    async fn recv(&mut self) -> Result<Response, SftpError> {
        let len = self.stream.read_u32().await?;
        if len == 0 {
            return Err(SftpError::protocol("Empty packet"));
        }
        if len > MAX_PACKET_LEN {
            return Err(SftpError::TooLarge);
        }
        self.read_buf.resize(len as usize, 0);
        self.stream.read_exact(&mut self.read_buf).await?;
        Response::decode(&self.read_buf).map_err(|e| SftpError::Protocol(e.0.to_string()))
    }

    /// Closes the handle, even after an error, as long as the stream is still in sync.
    async fn close_after<T>(
        &mut self,
        handle: &[u8],
        result: Result<T, SftpError>,
    ) -> Result<T, SftpError> {
        if let Err(e) = &result
            && e.breaks_connection()
        {
            return result;
        }
        let closed = match self.call(|id| Request::Close { id, handle }).await {
            Ok(resp) => expect_ok(resp),
            Err(e) => Err(e),
        };
        match (result, closed) {
            (Ok(v), Ok(())) => Ok(v),
            // The first error counts, unless the stream is now broken.
            (Err(e), Err(c)) if c.breaks_connection() && !e.breaks_connection() => {
                self.broken = true;
                Err(e)
            }
            (Err(e), _) => Err(e),
            (Ok(_), Err(c)) => Err(c),
        }
    }

    async fn read_dir_entries(&mut self, handle: &[u8]) -> Result<Vec<DirEntry>, SftpError> {
        let mut out = Vec::new();
        for _ in 0..MAX_READDIR_ROUNDS {
            let resp = self.call(|id| Request::Readdir { id, handle }).await?;
            match resp {
                Response::Name { entries, .. } => {
                    for e in entries {
                        if e.filename == "." || e.filename == ".." {
                            continue;
                        }
                        if out.len() >= MAX_DIR_ENTRIES {
                            return Err(SftpError::TooManyEntries(MAX_DIR_ENTRIES));
                        }
                        out.push(DirEntry {
                            name: e.filename,
                            attrs: e.attrs,
                        });
                    }
                }
                Response::Status {
                    code: status::EOF, ..
                } => return Ok(out),
                other => return Err(unexpected(other)),
            }
        }
        Err(SftpError::TooManyEntries(MAX_DIR_ENTRIES))
    }

    /// Download with up to 16 open READ requests. Answers may arrive in any
    /// order; writing always happens in file order.
    async fn read_loop<W: AsyncWrite + Unpin>(
        &mut self,
        handle: &[u8],
        local: &mut W,
        progress: Progress<'_>,
    ) -> Result<u64, SftpError> {
        // Id to (offset, length) of the open request.
        let mut open: HashMap<u32, (u64, u32)> = HashMap::new();
        // Leftovers after short reads, requested again first.
        let mut retry: VecDeque<(u64, u32)> = VecDeque::new();
        // Blocks that arrived but are not up yet.
        let mut pending: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        let mut next_offset: u64 = 0;
        let mut eof_at: Option<u64> = None;
        let mut written: u64 = 0;
        let mut reported = false;
        // Non-serious error: no new requests, collect the open ones, then report.
        let mut stop: Option<SftpError> = None;

        loop {
            if stop.is_none() {
                let mut sent = false;
                while open.len() < MAX_IN_FLIGHT {
                    let (offset, len) = if let Some(r) = retry.pop_front() {
                        r
                    } else if eof_at.is_none() {
                        let o = next_offset;
                        next_offset += u64::from(CHUNK);
                        (o, CHUNK)
                    } else {
                        break;
                    };
                    if eof_at.is_some_and(|e| offset >= e) {
                        continue;
                    }
                    let id = self.take_id();
                    self.send(&Request::Read {
                        id,
                        handle,
                        offset,
                        len,
                    })
                    .await?;
                    open.insert(id, (offset, len));
                    sent = true;
                }
                if sent {
                    self.stream.flush().await?;
                }
            }
            if open.is_empty() {
                break;
            }

            let resp = self.recv().await?;
            let Some((offset, len)) = resp.id().and_then(|id| open.remove(&id)) else {
                return Err(SftpError::protocol("Answer with unknown request id"));
            };
            if stop.is_some() {
                continue;
            }
            match resp {
                Response::Data { data, .. } => {
                    let n = data.len() as u64;
                    if n == 0 || n > u64::from(len) {
                        return Err(SftpError::protocol("Data block has the wrong length"));
                    }
                    if n < u64::from(len) {
                        // Short read: request the rest again.
                        retry.push_back((offset + n, len - n as u32));
                    }
                    if eof_at.is_some_and(|e| offset >= e) {
                        // Lies past the known end of file.
                        continue;
                    }
                    pending.insert(offset, data);
                    match write_ready(&mut pending, &mut written, eof_at, local).await {
                        Ok(true) => {
                            reported = true;
                            if !progress(written) {
                                stop = Some(SftpError::Cancelled);
                            }
                        }
                        Ok(false) => {}
                        Err(e) => stop = Some(e),
                    }
                }
                Response::Status {
                    code: status::EOF, ..
                } => {
                    eof_at = Some(eof_at.map_or(offset, |e| e.min(offset)));
                    // Drop blocks past the end of file.
                    pending.retain(|&o, _| o < offset);
                }
                Response::Status {
                    code: status::OK, ..
                } => {
                    return Err(SftpError::protocol("Status message instead of data"));
                }
                Response::Status { code, message, .. } => {
                    stop = Some(SftpError::status(code, &message));
                }
                other => return Err(unexpected(other)),
            }
        }

        if let Some(e) = stop {
            return Err(e);
        }
        if eof_at != Some(written) {
            return Err(SftpError::protocol("Gap in the received data"));
        }
        local.flush().await.map_err(SftpError::Local)?;
        if !reported {
            // Empty file: report the end once. Canceling has no effect here anymore.
            let _ = progress(written);
        }
        Ok(written)
    }

    /// Upload with up to 16 open WRITE requests. Progress only counts
    /// acknowledged bytes.
    async fn write_loop<R: AsyncRead + Unpin>(
        &mut self,
        handle: &[u8],
        local: &mut R,
        progress: Progress<'_>,
    ) -> Result<u64, SftpError> {
        let mut open: HashMap<u32, u32> = HashMap::new();
        let mut offset: u64 = 0;
        let mut acked: u64 = 0;
        let mut local_done = false;
        let mut reported = false;
        let mut stop: Option<SftpError> = None;
        let mut buf = vec![0u8; CHUNK as usize];

        loop {
            if stop.is_none() && !local_done {
                let mut sent = false;
                while open.len() < MAX_IN_FLIGHT {
                    let n = match read_full(local, &mut buf).await {
                        Ok(n) => n,
                        Err(e) => {
                            stop = Some(SftpError::Local(e));
                            break;
                        }
                    };
                    if n > 0 {
                        let id = self.take_id();
                        let data = &buf[..n];
                        self.send(&Request::Write {
                            id,
                            handle,
                            offset,
                            data,
                        })
                        .await?;
                        open.insert(id, n as u32);
                        offset += n as u64;
                        sent = true;
                    }
                    if n < buf.len() {
                        local_done = true;
                        break;
                    }
                }
                if sent {
                    self.stream.flush().await?;
                }
            }
            if open.is_empty() {
                break;
            }

            let resp = self.recv().await?;
            let Some(len) = resp.id().and_then(|id| open.remove(&id)) else {
                return Err(SftpError::protocol("Answer with unknown request id"));
            };
            if stop.is_some() {
                continue;
            }
            match resp {
                Response::Status {
                    code: status::OK, ..
                } => {
                    acked += u64::from(len);
                    reported = true;
                    if !progress(acked) {
                        stop = Some(SftpError::Cancelled);
                    }
                }
                Response::Status { code, message, .. } => {
                    stop = Some(SftpError::status(code, &message));
                }
                other => return Err(unexpected(other)),
            }
        }

        if let Some(e) = stop {
            return Err(e);
        }
        if !reported {
            let _ = progress(acked);
        }
        Ok(acked)
    }
}

/// Writes all blocks that directly follow `written`. `true` if
/// something was written.
async fn write_ready<W: AsyncWrite + Unpin>(
    pending: &mut BTreeMap<u64, Vec<u8>>,
    written: &mut u64,
    eof_at: Option<u64>,
    local: &mut W,
) -> Result<bool, SftpError> {
    let mut any = false;
    while let Some(entry) = pending.first_entry() {
        if *entry.key() != *written {
            break;
        }
        let mut data = entry.remove();
        if let Some(e) = eof_at {
            // Only write up to the known end of file.
            let max = usize::try_from(e.saturating_sub(*written)).unwrap_or(usize::MAX);
            data.truncate(max);
        }
        local.write_all(&data).await.map_err(SftpError::Local)?;
        *written += data.len() as u64;
        any = true;
    }
    Ok(any)
}

/// Fills `buf` as far as possible. Less than `buf.len()` means end of file.
async fn read_full<R: AsyncRead + Unpin>(local: &mut R, buf: &mut [u8]) -> std::io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        let n = local.read(&mut buf[filled..]).await?;
        if n == 0 {
            break;
        }
        filled += n;
    }
    Ok(filled)
}

fn expect_ok(resp: Response) -> Result<(), SftpError> {
    match resp {
        Response::Status {
            code: status::OK, ..
        } => Ok(()),
        other => Err(unexpected(other)),
    }
}

fn expect_handle(resp: Response) -> Result<Vec<u8>, SftpError> {
    match resp {
        Response::Handle { handle, .. } => Ok(handle),
        other => Err(unexpected(other)),
    }
}

fn expect_attrs(resp: Response) -> Result<FileAttrs, SftpError> {
    match resp {
        Response::Attrs { attrs, .. } => Ok(attrs),
        other => Err(unexpected(other)),
    }
}

/// The attributes, `None` if the path does not exist (or cannot be looked at).
fn existing(r: Result<FileAttrs, SftpError>) -> Result<Option<FileAttrs>, SftpError> {
    match r {
        Ok(a) => Ok(Some(a)),
        Err(e) if e.breaks_connection() => Err(e),
        Err(_) => Ok(None),
    }
}

/// Pass status errors on; everything else is a protocol error.
fn unexpected(resp: Response) -> SftpError {
    match resp {
        Response::Status { code, message, .. } if code != status::OK => {
            SftpError::status(code, &message)
        }
        _ => SftpError::protocol("Unexpected answer from the server"),
    }
}
