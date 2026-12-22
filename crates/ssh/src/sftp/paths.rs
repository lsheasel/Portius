//! Paths: remote paths (always with `/`) and safe local file names.

#[cfg(windows)]
/// Device names reserved on Windows, also forbidden with an extension.
const RESERVED: [&str; 4] = ["CON", "PRN", "AUX", "NUL"];

/// Checks the name of a remote entry before it is used as a local file name.
/// `None` if the name is dangerous or invalid.
#[cfg(not(windows))]
pub fn safe_local_name(remote_name: &str) -> Option<String> {
    let bad = matches!(remote_name, "" | "." | "..")
        || remote_name.len() > 255
        || remote_name.chars().any(|c| c == '/' || c.is_control());
    (!bad).then(|| remote_name.to_string())
}

/// Checks the name of a remote entry before it is used as a local file name
/// on Windows. `None` if the name is dangerous or invalid.
#[cfg(windows)]
pub fn safe_local_name(remote_name: &str) -> Option<String> {
    if remote_name.is_empty() || remote_name == "." || remote_name == ".." {
        return None;
    }
    if remote_name.encode_utf16().count() > 255 {
        return None;
    }
    let forbidden = |c: char| {
        c.is_control() || matches!(c, '/' | '\\' | ':' | '<' | '>' | '"' | '|' | '?' | '*')
    };
    if remote_name.chars().any(forbidden) {
        return None;
    }
    if remote_name.ends_with('.') || remote_name.ends_with(' ') {
        return None;
    }
    if is_reserved(remote_name) {
        return None;
    }
    Some(remote_name.to_string())
}

#[cfg(windows)]
/// Windows only checks the part before the first dot; trailing spaces do not count.
fn is_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    if RESERVED.contains(&upper.as_str()) {
        return true;
    }
    // COM1 to COM9 and LPT1 to LPT9, also with superscript digits.
    let mut chars = upper.chars();
    let prefix: String = chars.by_ref().take(3).collect();
    let rest: String = chars.collect();
    (prefix == "COM" || prefix == "LPT")
        && matches!(
            rest.as_str(),
            "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "\u{b9}" | "\u{b2}" | "\u{b3}"
        )
}

pub fn join_remote(dir: &str, name: &str) -> String {
    if dir.is_empty() {
        name.to_string()
    } else if dir.ends_with('/') {
        format!("{dir}{name}")
    } else {
        format!("{dir}/{name}")
    }
}

/// Parent folder of a remote path: "/a/b" becomes "/a", "/a" and "/" become "/".
/// A relative name without `/` gives ".".
pub fn parent_remote(path: &str) -> String {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return if path.starts_with('/') {
            "/".to_string()
        } else {
            ".".to_string()
        };
    }
    match trimmed.rfind('/') {
        Some(idx) => {
            let parent = trimmed[..idx].trim_end_matches('/');
            if parent.is_empty() {
                "/".to_string()
            } else {
                parent.to_string()
            }
        }
        None => ".".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(not(windows))]
    fn dangerous_names_are_rejected_on_unix() {
        for bad in ["", ".", "..", "../x", "a/b", "/etc/passwd", "a\0b", "a\nb"] {
            assert_eq!(safe_local_name(bad), None, "{bad:?}");
        }
        for good in ["a:b", "NUL", "a\\b", "what?.txt"] {
            assert_eq!(safe_local_name(good).as_deref(), Some(good));
        }
    }

    #[test]
    #[cfg(windows)]
    fn dangerous_names_are_rejected() {
        for bad in [
            "",
            ".",
            "..",
            "../../x",
            "..\\x",
            "C:x",
            "nul.txt",
            "NUL",
            "Nul.tar.gz",
            "con",
            "prn.",
            "aux .txt",
            "com1",
            "COM9.log",
            "lpt3",
            "com\u{b9}",
            "a/b",
            "a\\b",
            "a:b",
            "a<b",
            "a>b",
            "a\"b",
            "a|b",
            "a?b",
            "a*b",
            "a\nb",
            "a\x1bb",
            "a\u{7f}",
            "file.",
            "file ",
        ] {
            assert_eq!(
                safe_local_name(bad),
                None,
                "{bad:?} should have been rejected"
            );
        }
        assert_eq!(safe_local_name(&"a".repeat(256)), None);
    }

    #[test]
    fn normal_names_stay_the_same() {
        for good in [
            "file.txt",
            ".bashrc",
            "café résumé.md",
            "com10",
            "com0",
            "lpt",
            "console.log",
            "nul_x",
            "a b",
            "...x",
        ] {
            assert_eq!(safe_local_name(good).as_deref(), Some(good));
        }
        assert!(safe_local_name(&"a".repeat(255)).is_some());
    }

    #[test]
    fn joins_paths() {
        assert_eq!(join_remote("/a", "b"), "/a/b");
        assert_eq!(join_remote("/", "b"), "/b");
        assert_eq!(join_remote("/a/", "b"), "/a/b");
        assert_eq!(join_remote("", "b"), "b");
    }

    #[test]
    fn parent_folder() {
        assert_eq!(parent_remote("/a/b"), "/a");
        assert_eq!(parent_remote("/a"), "/");
        assert_eq!(parent_remote("/"), "/");
        assert_eq!(parent_remote("/a/b/"), "/a");
        assert_eq!(parent_remote("//a//b"), "//a");
        assert_eq!(parent_remote("a"), ".");
        assert_eq!(parent_remote("a/b"), "a");
        assert_eq!(parent_remote(""), ".");
    }
}
