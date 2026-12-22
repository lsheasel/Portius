//! Encoding and decoding SFTP packets (version 3), without IO. A packet is `u32 length`,
//! `u8 type`, rest; the length counts type and rest. Only the part after the length field is decoded.

use super::attrs::FileAttrs;

/// Largest payload we accept from the server.
pub(crate) const MAX_PAYLOAD: u32 = 256 * 1024;
/// Largest packet length including the header (type, id, length fields).
pub(crate) const MAX_PACKET_LEN: u32 = MAX_PAYLOAD + 64;
pub(crate) const VERSION: u32 = 3;
/// OpenSSH extension: rename that replaces an existing target in one step.
pub(crate) const POSIX_RENAME: &str = "posix-rename@openssh.com";

/// Packet types.
pub(crate) mod kind {
    pub const INIT: u8 = 1;
    pub const VERSION: u8 = 2;
    pub const OPEN: u8 = 3;
    pub const CLOSE: u8 = 4;
    pub const READ: u8 = 5;
    pub const WRITE: u8 = 6;
    pub const LSTAT: u8 = 7;
    pub const SETSTAT: u8 = 9;
    pub const OPENDIR: u8 = 11;
    pub const READDIR: u8 = 12;
    pub const REMOVE: u8 = 13;
    pub const MKDIR: u8 = 14;
    pub const RMDIR: u8 = 15;
    pub const REALPATH: u8 = 16;
    pub const STAT: u8 = 17;
    pub const RENAME: u8 = 18;
    pub const EXTENDED: u8 = 200;
    pub const STATUS: u8 = 101;
    pub const HANDLE: u8 = 102;
    pub const DATA: u8 = 103;
    pub const NAME: u8 = 104;
    pub const ATTRS: u8 = 105;
}

/// Status codes.
pub(crate) mod status {
    pub const OK: u32 = 0;
    pub const EOF: u32 = 1;
    pub const NO_SUCH_FILE: u32 = 2;
    pub const PERMISSION_DENIED: u32 = 3;
    pub const FAILURE: u32 = 4;
    pub const BAD_MESSAGE: u32 = 5;
    pub const NO_CONNECTION: u32 = 6;
    pub const CONNECTION_LOST: u32 = 7;
    pub const OP_UNSUPPORTED: u32 = 8;
}

/// Flags for opening a file.
pub(crate) mod pflags {
    pub const READ: u32 = 0x01;
    pub const WRITE: u32 = 0x02;
    pub const CREAT: u32 = 0x08;
    pub const TRUNC: u32 = 0x10;
}

/// Flags in the file attributes.
mod aflags {
    pub const SIZE: u32 = 0x01;
    pub const UIDGID: u32 = 0x02;
    pub const PERMISSIONS: u32 = 0x04;
    pub const ACMODTIME: u32 = 0x08;
    pub const EXTENDED: u32 = 0x8000_0000;
}

/// Data does not fit the protocol. The text never contains payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DecodeError(pub &'static str);

type DResult<T> = Result<T, DecodeError>;

/// Writes a packet; the length field is set at the end.
pub(crate) struct Writer {
    buf: Vec<u8>,
}

impl Writer {
    pub(crate) fn packet(kind: u8) -> Self {
        let mut buf = Vec::with_capacity(64);
        buf.extend_from_slice(&[0, 0, 0, 0, kind]);
        Writer { buf }
    }

    pub(crate) fn u32(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub(crate) fn u64(&mut self, v: u64) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub(crate) fn bytes(&mut self, v: &[u8]) -> &mut Self {
        // Our own packets stay far below 4 GiB.
        let len = u32::try_from(v.len()).unwrap_or(u32::MAX);
        self.u32(len);
        self.buf.extend_from_slice(v);
        self
    }

    pub(crate) fn str(&mut self, v: &str) -> &mut Self {
        self.bytes(v.as_bytes())
    }

    pub(crate) fn attrs(&mut self, a: &FileAttrs) -> &mut Self {
        let mut flags = 0;
        if a.size.is_some() {
            flags |= aflags::SIZE;
        }
        if a.uid.is_some() && a.gid.is_some() {
            flags |= aflags::UIDGID;
        }
        if a.permissions.is_some() {
            flags |= aflags::PERMISSIONS;
        }
        if a.atime.is_some() && a.mtime.is_some() {
            flags |= aflags::ACMODTIME;
        }
        self.u32(flags);
        if let Some(size) = a.size {
            self.u64(size);
        }
        if let (Some(uid), Some(gid)) = (a.uid, a.gid) {
            self.u32(uid).u32(gid);
        }
        if let Some(p) = a.permissions {
            self.u32(p);
        }
        if let (Some(at), Some(mt)) = (a.atime, a.mtime) {
            self.u32(at).u32(mt);
        }
        self
    }

    pub(crate) fn finish(mut self) -> Vec<u8> {
        let len = u32::try_from(self.buf.len() - 4).unwrap_or(u32::MAX);
        self.buf[..4].copy_from_slice(&len.to_be_bytes());
        self.buf
    }
}

/// Reads from a packet; every length is checked against the rest.
pub(crate) struct Reader<'a> {
    data: &'a [u8],
}

impl<'a> Reader<'a> {
    pub(crate) fn new(data: &'a [u8]) -> Self {
        Reader { data }
    }

    pub(crate) fn remaining(&self) -> usize {
        self.data.len()
    }

    fn take(&mut self, n: usize) -> DResult<&'a [u8]> {
        if n > self.data.len() {
            return Err(DecodeError("Packet is too short"));
        }
        let (head, rest) = self.data.split_at(n);
        self.data = rest;
        Ok(head)
    }

    pub(crate) fn u8(&mut self) -> DResult<u8> {
        Ok(self.take(1)?[0])
    }

    pub(crate) fn u32(&mut self) -> DResult<u32> {
        let b = self.take(4)?;
        Ok(u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
    }

    pub(crate) fn u64(&mut self) -> DResult<u64> {
        let b = self.take(8)?;
        let mut arr = [0u8; 8];
        arr.copy_from_slice(b);
        Ok(u64::from_be_bytes(arr))
    }

    pub(crate) fn bytes(&mut self) -> DResult<&'a [u8]> {
        let len = self.u32()? as usize;
        if len > self.data.len() {
            return Err(DecodeError("String longer than the packet"));
        }
        self.take(len)
    }

    /// String; invalid UTF-8 is replaced.
    pub(crate) fn lossy(&mut self) -> DResult<String> {
        Ok(String::from_utf8_lossy(self.bytes()?).into_owned())
    }

    pub(crate) fn attrs(&mut self) -> DResult<FileAttrs> {
        let flags = self.u32()?;
        let mut a = FileAttrs::default();
        if flags & aflags::SIZE != 0 {
            a.size = Some(self.u64()?);
        }
        if flags & aflags::UIDGID != 0 {
            a.uid = Some(self.u32()?);
            a.gid = Some(self.u32()?);
        }
        if flags & aflags::PERMISSIONS != 0 {
            a.permissions = Some(self.u32()?);
        }
        if flags & aflags::ACMODTIME != 0 {
            a.atime = Some(self.u32()?);
            a.mtime = Some(self.u32()?);
        }
        if flags & aflags::EXTENDED != 0 {
            // Skip extended attributes. Each pair uses at least 8 bytes,
            // so the loop ends at the end of the packet at the latest.
            let count = self.u32()?;
            for _ in 0..count {
                self.bytes()?;
                self.bytes()?;
            }
        }
        Ok(a)
    }
}

/// Client requests. They borrow their data so nothing gets copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Request<'a> {
    Init {
        version: u32,
    },
    Open {
        id: u32,
        path: &'a str,
        pflags: u32,
        attrs: FileAttrs,
    },
    Close {
        id: u32,
        handle: &'a [u8],
    },
    Read {
        id: u32,
        handle: &'a [u8],
        offset: u64,
        len: u32,
    },
    Write {
        id: u32,
        handle: &'a [u8],
        offset: u64,
        data: &'a [u8],
    },
    Lstat {
        id: u32,
        path: &'a str,
    },
    Setstat {
        id: u32,
        path: &'a str,
        attrs: FileAttrs,
    },
    Opendir {
        id: u32,
        path: &'a str,
    },
    Readdir {
        id: u32,
        handle: &'a [u8],
    },
    Remove {
        id: u32,
        path: &'a str,
    },
    Mkdir {
        id: u32,
        path: &'a str,
        attrs: FileAttrs,
    },
    Rmdir {
        id: u32,
        path: &'a str,
    },
    Realpath {
        id: u32,
        path: &'a str,
    },
    Stat {
        id: u32,
        path: &'a str,
    },
    Rename {
        id: u32,
        from: &'a str,
        to: &'a str,
    },
    /// [`POSIX_RENAME`], only if the server offers it.
    PosixRename {
        id: u32,
        from: &'a str,
        to: &'a str,
    },
}

impl Request<'_> {
    /// Finished packet with length field.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut w;
        match self {
            Request::Init { version } => {
                w = Writer::packet(kind::INIT);
                w.u32(*version);
            }
            Request::Open {
                id,
                path,
                pflags,
                attrs,
            } => {
                w = Writer::packet(kind::OPEN);
                w.u32(*id).str(path).u32(*pflags).attrs(attrs);
            }
            Request::Close { id, handle } => {
                w = Writer::packet(kind::CLOSE);
                w.u32(*id).bytes(handle);
            }
            Request::Read {
                id,
                handle,
                offset,
                len,
            } => {
                w = Writer::packet(kind::READ);
                w.u32(*id).bytes(handle).u64(*offset).u32(*len);
            }
            Request::Write {
                id,
                handle,
                offset,
                data,
            } => {
                w = Writer::packet(kind::WRITE);
                w.u32(*id).bytes(handle).u64(*offset).bytes(data);
            }
            Request::Lstat { id, path } => {
                w = Writer::packet(kind::LSTAT);
                w.u32(*id).str(path);
            }
            Request::Setstat { id, path, attrs } => {
                w = Writer::packet(kind::SETSTAT);
                w.u32(*id).str(path).attrs(attrs);
            }
            Request::Opendir { id, path } => {
                w = Writer::packet(kind::OPENDIR);
                w.u32(*id).str(path);
            }
            Request::Readdir { id, handle } => {
                w = Writer::packet(kind::READDIR);
                w.u32(*id).bytes(handle);
            }
            Request::Remove { id, path } => {
                w = Writer::packet(kind::REMOVE);
                w.u32(*id).str(path);
            }
            Request::Mkdir { id, path, attrs } => {
                w = Writer::packet(kind::MKDIR);
                w.u32(*id).str(path).attrs(attrs);
            }
            Request::Rmdir { id, path } => {
                w = Writer::packet(kind::RMDIR);
                w.u32(*id).str(path);
            }
            Request::Realpath { id, path } => {
                w = Writer::packet(kind::REALPATH);
                w.u32(*id).str(path);
            }
            Request::Stat { id, path } => {
                w = Writer::packet(kind::STAT);
                w.u32(*id).str(path);
            }
            Request::Rename { id, from, to } => {
                w = Writer::packet(kind::RENAME);
                w.u32(*id).str(from).str(to);
            }
            Request::PosixRename { id, from, to } => {
                w = Writer::packet(kind::EXTENDED);
                w.u32(*id).str(POSIX_RENAME).str(from).str(to);
            }
        }
        w.finish()
    }
}

#[cfg(test)]
impl<'a> Request<'a> {
    /// Counterpart of `encode`, without length field. Only for the test server.
    pub(crate) fn decode(payload: &'a [u8]) -> DResult<Self> {
        let mut r = Reader::new(payload);
        let path = |r: &mut Reader<'a>| -> DResult<&'a str> {
            std::str::from_utf8(r.bytes()?).map_err(|_| DecodeError("Path is not UTF-8"))
        };
        let req = match r.u8()? {
            kind::INIT => Request::Init { version: r.u32()? },
            kind::OPEN => Request::Open {
                id: r.u32()?,
                path: path(&mut r)?,
                pflags: r.u32()?,
                attrs: r.attrs()?,
            },
            kind::CLOSE => Request::Close {
                id: r.u32()?,
                handle: r.bytes()?,
            },
            kind::READ => Request::Read {
                id: r.u32()?,
                handle: r.bytes()?,
                offset: r.u64()?,
                len: r.u32()?,
            },
            kind::WRITE => Request::Write {
                id: r.u32()?,
                handle: r.bytes()?,
                offset: r.u64()?,
                data: r.bytes()?,
            },
            kind::LSTAT => Request::Lstat {
                id: r.u32()?,
                path: path(&mut r)?,
            },
            kind::SETSTAT => Request::Setstat {
                id: r.u32()?,
                path: path(&mut r)?,
                attrs: r.attrs()?,
            },
            kind::OPENDIR => Request::Opendir {
                id: r.u32()?,
                path: path(&mut r)?,
            },
            kind::READDIR => Request::Readdir {
                id: r.u32()?,
                handle: r.bytes()?,
            },
            kind::REMOVE => Request::Remove {
                id: r.u32()?,
                path: path(&mut r)?,
            },
            kind::MKDIR => Request::Mkdir {
                id: r.u32()?,
                path: path(&mut r)?,
                attrs: r.attrs()?,
            },
            kind::RMDIR => Request::Rmdir {
                id: r.u32()?,
                path: path(&mut r)?,
            },
            kind::REALPATH => Request::Realpath {
                id: r.u32()?,
                path: path(&mut r)?,
            },
            kind::STAT => Request::Stat {
                id: r.u32()?,
                path: path(&mut r)?,
            },
            kind::RENAME => Request::Rename {
                id: r.u32()?,
                from: path(&mut r)?,
                to: path(&mut r)?,
            },
            kind::EXTENDED => {
                let id = r.u32()?;
                if path(&mut r)? != POSIX_RENAME {
                    return Err(DecodeError("Unknown extension"));
                }
                Request::PosixRename {
                    id,
                    from: path(&mut r)?,
                    to: path(&mut r)?,
                }
            }
            _ => return Err(DecodeError("Unknown request type")),
        };
        Ok(req)
    }
}

/// One entry of a NAME response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct NameEntry {
    pub filename: String,
    pub longname: String,
    pub attrs: FileAttrs,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Response {
    /// `extensions` are (name, data) pairs, e.g. ([`POSIX_RENAME`], "1").
    Version {
        version: u32,
        extensions: Vec<(String, String)>,
    },
    Status {
        id: u32,
        code: u32,
        message: String,
    },
    Handle {
        id: u32,
        handle: Vec<u8>,
    },
    Data {
        id: u32,
        data: Vec<u8>,
    },
    Name {
        id: u32,
        entries: Vec<NameEntry>,
    },
    Attrs {
        id: u32,
        attrs: FileAttrs,
    },
}

impl Response {
    pub(crate) fn id(&self) -> Option<u32> {
        match self {
            Response::Version { .. } => None,
            Response::Status { id, .. }
            | Response::Handle { id, .. }
            | Response::Data { id, .. }
            | Response::Name { id, .. }
            | Response::Attrs { id, .. } => Some(*id),
        }
    }

    /// Decodes the payload (everything after the length field).
    pub(crate) fn decode(payload: &[u8]) -> DResult<Self> {
        let mut r = Reader::new(payload);
        let resp = match r.u8()? {
            kind::VERSION => {
                let version = r.u32()?;
                let mut extensions = Vec::new();
                // A broken tail only costs the extensions in it.
                while r.remaining() > 0 {
                    let Ok(name) = r.lossy() else { break };
                    let Ok(data) = r.lossy() else { break };
                    extensions.push((name, data));
                }
                Response::Version {
                    version,
                    extensions,
                }
            }
            kind::STATUS => {
                let id = r.u32()?;
                let code = r.u32()?;
                // Very old servers leave out the message and language.
                let message = if r.remaining() > 0 {
                    r.lossy()?
                } else {
                    String::new()
                };
                Response::Status { id, code, message }
            }
            kind::HANDLE => Response::Handle {
                id: r.u32()?,
                handle: r.bytes()?.to_vec(),
            },
            kind::DATA => Response::Data {
                id: r.u32()?,
                data: r.bytes()?.to_vec(),
            },
            kind::NAME => {
                let id = r.u32()?;
                let count = r.u32()? as usize;
                // Each entry needs at least 12 bytes, so we never reserve
                // more than the packet can hold.
                let mut entries = Vec::with_capacity(count.min(r.remaining() / 12));
                for _ in 0..count {
                    entries.push(NameEntry {
                        filename: r.lossy()?,
                        longname: r.lossy()?,
                        attrs: r.attrs()?,
                    });
                }
                Response::Name { id, entries }
            }
            kind::ATTRS => Response::Attrs {
                id: r.u32()?,
                attrs: r.attrs()?,
            },
            _ => return Err(DecodeError("Unknown response type")),
        };
        Ok(resp)
    }
}

#[cfg(test)]
impl Response {
    /// Finished packet with length field. Only for the test server.
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut w;
        match self {
            Response::Version {
                version,
                extensions,
            } => {
                w = Writer::packet(kind::VERSION);
                w.u32(*version);
                for (name, data) in extensions {
                    w.str(name).str(data);
                }
            }
            Response::Status { id, code, message } => {
                w = Writer::packet(kind::STATUS);
                w.u32(*id).u32(*code).str(message).str("en");
            }
            Response::Handle { id, handle } => {
                w = Writer::packet(kind::HANDLE);
                w.u32(*id).bytes(handle);
            }
            Response::Data { id, data } => {
                w = Writer::packet(kind::DATA);
                w.u32(*id).bytes(data);
            }
            Response::Name { id, entries } => {
                w = Writer::packet(kind::NAME);
                w.u32(*id).u32(entries.len() as u32);
                for e in entries {
                    w.str(&e.filename).str(&e.longname).attrs(&e.attrs);
                }
            }
            Response::Attrs { id, attrs } => {
                w = Writer::packet(kind::ATTRS);
                w.u32(*id).attrs(attrs);
            }
        }
        w.finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sftp::tests::Rng;

    fn full_attrs() -> FileAttrs {
        FileAttrs {
            size: Some(1 << 40),
            uid: Some(1000),
            gid: Some(100),
            permissions: Some(0o100644),
            atime: Some(1_700_000_000),
            mtime: Some(1_700_000_001),
        }
    }

    fn requests() -> Vec<Request<'static>> {
        vec![
            Request::Init { version: 3 },
            Request::Open {
                id: 1,
                path: "/a/é",
                pflags: pflags::READ,
                attrs: full_attrs(),
            },
            Request::Close {
                id: 2,
                handle: b"h1",
            },
            Request::Read {
                id: 3,
                handle: b"h",
                offset: u64::MAX,
                len: 32768,
            },
            Request::Write {
                id: 4,
                handle: b"h",
                offset: 7,
                data: b"content",
            },
            Request::Lstat { id: 5, path: "/l" },
            Request::Setstat {
                id: 6,
                path: "/s",
                attrs: FileAttrs {
                    permissions: Some(0o755),
                    ..Default::default()
                },
            },
            Request::Opendir { id: 7, path: "/" },
            Request::Readdir { id: 8, handle: b"" },
            Request::Remove { id: 9, path: "/r" },
            Request::Mkdir {
                id: 10,
                path: "/m",
                attrs: FileAttrs::default(),
            },
            Request::Rmdir { id: 11, path: "/m" },
            Request::Realpath { id: 12, path: "." },
            Request::Stat { id: 13, path: "/x" },
            Request::Rename {
                id: u32::MAX,
                from: "/a",
                to: "/b",
            },
            Request::PosixRename {
                id: 14,
                from: "/a.part",
                to: "/a",
            },
        ]
    }

    fn responses() -> Vec<Response> {
        vec![
            Response::Version {
                version: 3,
                extensions: vec![],
            },
            Response::Version {
                version: 3,
                extensions: vec![
                    (POSIX_RENAME.into(), "1".into()),
                    ("statvfs@openssh.com".into(), "2".into()),
                ],
            },
            Response::Status {
                id: 1,
                code: 2,
                message: "missing".into(),
            },
            Response::Handle {
                id: 2,
                handle: vec![0, 1, 2],
            },
            Response::Data {
                id: 3,
                data: vec![9; 1000],
            },
            Response::Name {
                id: 4,
                entries: vec![
                    NameEntry {
                        filename: "a".into(),
                        longname: "-rw-r--r-- a".into(),
                        attrs: full_attrs(),
                    },
                    NameEntry {
                        filename: "b".into(),
                        longname: String::new(),
                        attrs: FileAttrs::default(),
                    },
                ],
            },
            Response::Name {
                id: 5,
                entries: vec![],
            },
            Response::Attrs {
                id: 6,
                attrs: full_attrs(),
            },
        ]
    }

    fn payload(packet: &[u8]) -> &[u8] {
        let len = u32::from_be_bytes([packet[0], packet[1], packet[2], packet[3]]) as usize;
        assert_eq!(len, packet.len() - 4, "length field is wrong");
        &packet[4..]
    }

    #[test]
    fn requests_roundtrip() {
        for req in requests() {
            let packet = req.encode();
            assert_eq!(Request::decode(payload(&packet)).unwrap(), req);
        }
    }

    #[test]
    fn responses_roundtrip() {
        for resp in responses() {
            let packet = resp.encode();
            assert_eq!(Response::decode(payload(&packet)).unwrap(), resp);
        }
    }

    #[test]
    fn posix_rename_has_the_openssh_layout() {
        let packet = Request::PosixRename {
            id: 7,
            from: "/f.part",
            to: "/f",
        }
        .encode();
        let mut w = Writer::packet(kind::EXTENDED);
        w.u32(7)
            .str("posix-rename@openssh.com")
            .str("/f.part")
            .str("/f");
        assert_eq!(packet, w.finish());
    }

    #[test]
    fn version_extensions_are_read_and_a_broken_tail_is_ignored() {
        let mut w = Writer::packet(kind::VERSION);
        w.u32(3)
            .str(POSIX_RENAME)
            .str("1")
            .str("hardlink@openssh.com");
        w.u32(1000);
        let p = w.finish();
        assert_eq!(
            Response::decode(&p[4..]).unwrap(),
            Response::Version {
                version: 3,
                extensions: vec![(POSIX_RENAME.into(), "1".into())],
            }
        );
    }

    #[test]
    fn status_without_message_is_accepted() {
        let mut w = Writer::packet(kind::STATUS);
        w.u32(5).u32(0);
        let p = w.finish();
        assert_eq!(
            Response::decode(&p[4..]).unwrap(),
            Response::Status {
                id: 5,
                code: 0,
                message: String::new()
            }
        );
    }

    #[test]
    fn extended_attributes_are_skipped() {
        let mut w = Writer::packet(kind::ATTRS);
        w.u32(1)
            .u32(aflags::EXTENDED | aflags::PERMISSIONS)
            .u32(0o644);
        w.u32(2).str("a").str("b").str("c").str("d");
        let p = w.finish();
        let Response::Attrs { attrs, .. } = Response::decode(&p[4..]).unwrap() else {
            panic!("wrong variant");
        };
        assert_eq!(attrs.permissions, Some(0o644));
    }

    #[test]
    fn huge_count_without_data_fails_cleanly() {
        let mut w = Writer::packet(kind::NAME);
        w.u32(1).u32(u32::MAX);
        let p = w.finish();
        assert!(Response::decode(&p[4..]).is_err());
        let mut w = Writer::packet(kind::ATTRS);
        w.u32(1).u32(aflags::EXTENDED).u32(u32::MAX);
        let p = w.finish();
        assert!(Response::decode(&p[4..]).is_err());
    }

    #[test]
    fn string_longer_than_packet() {
        let mut w = Writer::packet(kind::DATA);
        w.u32(1).u32(1000);
        let p = w.finish();
        assert_eq!(
            Response::decode(&p[4..]),
            Err(DecodeError("String longer than the packet"))
        );
    }

    #[test]
    fn truncated_responses_fail_without_panic() {
        for resp in responses() {
            let packet = resp.encode();
            let body = &packet[4..];
            for cut in 0..body.len() {
                // May fail, but must never panic.
                let _ = Response::decode(&body[..cut]);
            }
            assert!(Response::decode(&body[..0]).is_err());
        }
    }

    #[test]
    fn random_and_corrupted_packets_without_panic() {
        let mut rng = Rng::new(0x5eed);
        for _ in 0..20_000 {
            let len = (rng.next() % 64) as usize;
            let mut data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            if let Some(first) = data.first_mut() {
                // Often set a valid type so the branches get reached.
                let types = [2u8, 101, 102, 103, 104, 105];
                *first = types[(rng.next() % 6) as usize];
            }
            let _ = Response::decode(&data);
        }
        for resp in responses() {
            let packet = resp.encode();
            for _ in 0..2_000 {
                let mut body = packet[4..].to_vec();
                let i = (rng.next() as usize) % body.len();
                body[i] = rng.next() as u8;
                let _ = Response::decode(&body);
            }
        }
    }
}
