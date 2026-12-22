//! Errors of the SFTP client. The texts are meant for people and never contain
//! file contents, at most the sanitized message from the server.

use portius_core::validate::sanitize_display;

use super::codec::status;

/// Maximum length of the server message we keep (in characters).
const MAX_MESSAGE_CHARS: usize = 200;

#[derive(Debug, thiserror::Error)]
pub enum SftpError {
    /// Reading or writing on the SFTP channel failed.
    #[error("Connection error: {}", crate::io_text(.0))]
    Io(#[from] std::io::Error),
    #[error("Local file error: {}", crate::io_text(.0))]
    Local(std::io::Error),
    #[error("{}", status_text(*code, message))]
    Status { code: u32, message: String },
    #[error("Protocol error: {0}")]
    Protocol(String),
    #[error("Transfer canceled")]
    Cancelled,
    #[error("Server packet too large, disconnected")]
    TooLarge,
    #[error("Folder has too many entries (more than {0})")]
    TooManyEntries(usize),
    /// After a serious error the channel is out of sync.
    #[error("The SFTP connection can no longer be used, please reconnect")]
    Unusable,
}

impl SftpError {
    /// The server message is sanitized and shortened.
    pub(crate) fn status(code: u32, raw_message: &str) -> Self {
        let clean = sanitize_display(raw_message);
        let message = clean.chars().take(MAX_MESSAGE_CHARS).collect();
        SftpError::Status { code, message }
    }

    /// After these errors it is unclear where we are in the data stream.
    pub(crate) fn breaks_connection(&self) -> bool {
        matches!(
            self,
            SftpError::Io(_) | SftpError::Protocol(_) | SftpError::TooLarge | SftpError::Unusable
        )
    }

    pub(crate) fn protocol(text: &str) -> Self {
        SftpError::Protocol(text.to_string())
    }
}

fn status_text(code: u32, message: &str) -> String {
    match code {
        status::NO_SUCH_FILE => "File or folder not found".to_string(),
        status::PERMISSION_DENIED => "Permission denied".to_string(),
        status::OP_UNSUPPORTED => "Not supported by the server".to_string(),
        _ if !message.is_empty() => format!("Server says: {message}"),
        status::EOF => "End of file reached".to_string(),
        status::FAILURE => "Operation failed on the server".to_string(),
        status::BAD_MESSAGE => "The server did not understand the request".to_string(),
        status::NO_CONNECTION | status::CONNECTION_LOST => {
            "Connection to the server lost".to_string()
        }
        _ => format!("Server error (code {code})"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_texts_are_friendly() {
        assert_eq!(
            SftpError::status(2, "No such file").to_string(),
            "File or folder not found"
        );
        assert_eq!(SftpError::status(3, "").to_string(), "Permission denied");
        assert_eq!(
            SftpError::status(4, "").to_string(),
            "Operation failed on the server"
        );
        assert_eq!(
            SftpError::status(99, "").to_string(),
            "Server error (code 99)"
        );
    }

    #[test]
    fn server_message_is_sanitized_and_shortened() {
        let e = SftpError::status(4, "Disk\x1b[31m full\u{202E}\n");
        assert_eq!(e.to_string(), "Server says: Disk[31m full");
        let long = "x".repeat(1000);
        let SftpError::Status { message, .. } = SftpError::status(4, &long) else {
            panic!("wrong variant");
        };
        assert_eq!(message.chars().count(), MAX_MESSAGE_CHARS);
    }
}
