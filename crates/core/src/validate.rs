//! Validation of input at the boundary (form, import, file).

use thiserror::Error;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error("{field} must not be empty.")]
    Empty { field: &'static str },
    #[error("{field} is too long (at most {max} characters).")]
    TooLong { field: &'static str, max: usize },
    #[error("{field} contains invalid characters.")]
    InvalidChars { field: &'static str },
    #[error("The port must be between 1 and 65535.")]
    InvalidPort,
}

pub const MAX_LABEL: usize = 128;
pub const MAX_HOSTNAME: usize = 253;
pub const MAX_USERNAME: usize = 64;
pub const MAX_TAG: usize = 32;

/// Removes control characters (including terminal escape sequences) and puts
/// text on one line. For everything that is displayed and comes from outside.
pub fn sanitize_display(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if c == '\n' || c == '\r' || c == '\t' {
                ' '
            } else {
                c
            }
        })
        .filter(|c| !c.is_control() && !is_bidi_override(*c))
        .collect::<String>()
        .trim()
        .to_string()
}

/// Unicode characters that flip the reading direction ("Trojan Source").
fn is_bidi_override(c: char) -> bool {
    matches!(c, '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

pub fn label(input: &str) -> Result<String, ValidationError> {
    let s = sanitize_display(input);
    if s.is_empty() {
        return Err(ValidationError::Empty { field: "Name" });
    }
    if s.chars().count() > MAX_LABEL {
        return Err(ValidationError::TooLong {
            field: "Name",
            max: MAX_LABEL,
        });
    }
    Ok(s)
}

/// Host name, IPv4 or IPv6 (also in square brackets). No spaces, no control
/// characters, nothing that could be read as a program option (leading
/// minus).
pub fn hostname(input: &str) -> Result<String, ValidationError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(ValidationError::Empty { field: "Address" });
    }
    if s.len() > MAX_HOSTNAME {
        return Err(ValidationError::TooLong {
            field: "Address",
            max: MAX_HOSTNAME,
        });
    }
    let inner = s
        .strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .unwrap_or(s);
    let allowed = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':' | '_' | '%');
    if inner.is_empty() || inner.starts_with('-') || !inner.chars().all(allowed) {
        return Err(ValidationError::InvalidChars { field: "Address" });
    }
    Ok(inner.to_ascii_lowercase())
}

pub fn port(value: u32) -> Result<u16, ValidationError> {
    match u16::try_from(value) {
        Ok(p) if p != 0 => Ok(p),
        _ => Err(ValidationError::InvalidPort),
    }
}

pub fn username(input: &str) -> Result<String, ValidationError> {
    let s = input.trim();
    if s.is_empty() {
        return Err(ValidationError::Empty { field: "Username" });
    }
    if s.chars().count() > MAX_USERNAME {
        return Err(ValidationError::TooLong {
            field: "Username",
            max: MAX_USERNAME,
        });
    }
    if s.starts_with('-')
        || s.chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '@')
    {
        return Err(ValidationError::InvalidChars { field: "Username" });
    }
    Ok(s.to_string())
}

pub fn tag(input: &str) -> Result<String, ValidationError> {
    let s = sanitize_display(input).to_lowercase();
    if s.is_empty() {
        return Err(ValidationError::Empty { field: "Tag" });
    }
    if s.chars().count() > MAX_TAG {
        return Err(ValidationError::TooLong {
            field: "Tag",
            max: MAX_TAG,
        });
    }
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_strips_escape_sequences_and_newlines() {
        assert_eq!(
            sanitize_display("web\x1b[31m01\nprod\x07"),
            "web[31m01 prod"
        );
        assert_eq!(sanitize_display("a\u{202E}gpj.exe"), "agpj.exe");
    }

    #[test]
    fn hostname_accepts_names_and_ips() {
        assert_eq!(
            hostname(" Server.Example.COM ").unwrap(),
            "server.example.com"
        );
        assert_eq!(hostname("10.0.0.1").unwrap(), "10.0.0.1");
        assert_eq!(hostname("[fe80::1%eth0]").unwrap(), "fe80::1%eth0");
        assert_eq!(hostname("::1").unwrap(), "::1");
    }

    #[test]
    fn hostname_rejects_injection_and_garbage() {
        for bad in [
            "",
            " ",
            "-oProxyCommand=calc",
            "a b",
            "host;rm -rf /",
            "x\ny",
            "[]",
            "café.example",
        ] {
            assert!(hostname(bad).is_err(), "{bad:?} should be rejected");
        }
        // A line break at the edge (from the clipboard) is removed, not stored
        assert_eq!(hostname("srv01\r\n").unwrap(), "srv01");
        assert!(hostname(&"a".repeat(254)).is_err());
        assert!(hostname(&"a".repeat(253)).is_ok());
    }

    #[test]
    fn port_bounds() {
        assert_eq!(port(22).unwrap(), 22);
        assert_eq!(port(1).unwrap(), 1);
        assert_eq!(port(65535).unwrap(), 65535);
        assert_eq!(port(0).unwrap_err(), ValidationError::InvalidPort);
        assert_eq!(port(65536).unwrap_err(), ValidationError::InvalidPort);
    }

    #[test]
    fn username_rules() {
        assert_eq!(username(" root ").unwrap(), "root");
        assert_eq!(username("deploy.bot").unwrap(), "deploy.bot");
        for bad in ["", "-l", "a b", "user@host", "x\ty"] {
            assert!(username(bad).is_err(), "{bad:?}");
        }
        assert!(username(&"u".repeat(65)).is_err());
    }

    #[test]
    fn label_and_tag() {
        assert_eq!(label("  Web 01 ").unwrap(), "Web 01");
        assert!(label("\x1b\x07").is_err());
        assert!(label(&"x".repeat(129)).is_err());
        assert_eq!(tag(" Prod ").unwrap(), "prod");
    }
}
