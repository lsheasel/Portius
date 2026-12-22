//! SSH connections for Portius. Each session is a tokio task that the UI talks to
//! only through `SessionCommand` and `SessionEvent`. The user decides about unknown
//! host keys; a changed key aborts without asking.

mod connect;
pub mod forward;
mod hostkey;
pub mod keys;
mod proxy;
mod session;
pub mod sftp;
pub mod sftp_session;
mod socks;
pub mod telnet;

pub use connect::{AskHostKey, Auth, Endpoint, KeyAuth, SessionOptions, Stage};
pub use hostkey::{HostKeyInfo, fingerprint_of_known};
pub use session::{
    CONNECTION_LOST, ConnectParams, SessionCommand, SessionEvent, SessionHandle, spawn_session,
};
pub use telnet::{TelnetParams, spawn_telnet};

/// English text for common I/O errors. Windows words its own messages in the
/// system language, so those would show up in German on a German Windows.
pub fn io_text(e: &std::io::Error) -> String {
    use std::io::ErrorKind as K;
    let text = match (e.kind(), e.raw_os_error()) {
        (_, Some(11001)) => "host name not found",
        (_, Some(11004)) => "host name has no address",
        // Linux and macOS have no code for it
        (_, None) if e.to_string().starts_with("failed to lookup address") => "host name not found",
        (K::ConnectionRefused, _) => "connection refused",
        (K::ConnectionReset, _) => "connection reset by the other side",
        (K::ConnectionAborted, _) => "connection aborted",
        (K::TimedOut, _) => "timed out",
        (K::HostUnreachable, _) => "host unreachable",
        (K::NetworkUnreachable, _) => "network unreachable",
        (K::AddrInUse, _) => "address already in use",
        (K::AddrNotAvailable, _) => "address not available",
        (K::NotFound, _) => "file or folder not found",
        (K::PermissionDenied, _) => "permission denied",
        (K::AlreadyExists, _) => "already exists",
        (K::StorageFull, _) => "disk is full",
        _ => return e.to_string(),
    };
    match e.raw_os_error() {
        Some(code) => format!("{text} (os error {code})"),
        None => text.to_owned(),
    }
}

/// Time limit for connecting and logging in.
pub const CONNECT_TIMEOUT_SECS: u64 = 15;
/// Default interval between keepalive packets (see [`SessionOptions::keepalive_secs`]).
pub const KEEPALIVE_SECS: u64 = 30;

#[cfg(test)]
mod tests {
    use super::io_text;
    use std::io::{Error, ErrorKind};

    #[test]
    fn io_errors_read_in_english_whatever_the_system_language() {
        #[cfg(windows)]
        assert_eq!(
            io_text(&Error::from_raw_os_error(10061)),
            "connection refused (os error 10061)"
        );
        assert_eq!(
            io_text(&Error::from_raw_os_error(11001)),
            "host name not found (os error 11001)"
        );
        assert_eq!(
            io_text(&Error::from(ErrorKind::NotFound)),
            "file or folder not found"
        );
        let other = Error::other("something else");
        assert_eq!(io_text(&other), "something else");
    }
}
