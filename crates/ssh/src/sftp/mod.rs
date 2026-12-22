//! SFTP client (version 3, draft-ietf-secsh-filexfer-02) over any stream, without SSH.
//! Transfers are pipelined (up to 16 requests of 32 KiB each). Against malicious servers:
//! packets at most 256 KiB plus header, 100,000 entries per folder, errors instead of panics.

mod attrs;
mod client;
mod codec;
mod error;
mod paths;

#[cfg(test)]
mod tests;

pub use attrs::{DirEntry, FileAttrs, format_permissions};
pub use client::{PART_SUFFIX, SftpClient};
pub use error::SftpError;
pub use paths::{join_remote, parent_remote, safe_local_name};
