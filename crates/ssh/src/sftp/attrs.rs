//! File attributes and how they are shown.

/// Mask for the file type in `permissions`.
const S_IFMT: u32 = 0o170000;
const S_IFSOCK: u32 = 0o140000;
const S_IFLNK: u32 = 0o120000;
const S_IFREG: u32 = 0o100000;
const S_IFBLK: u32 = 0o060000;
const S_IFDIR: u32 = 0o040000;
const S_IFCHR: u32 = 0o020000;
const S_IFIFO: u32 = 0o010000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DirEntry {
    /// Name as sent by the server (invalid UTF-8 replaced, not sanitized).
    pub name: String,
    pub attrs: FileAttrs,
}

/// Attributes of a file. A missing field means the server did not send it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FileAttrs {
    pub size: Option<u64>,
    pub uid: Option<u32>,
    pub gid: Option<u32>,
    /// Permissions including the file type, like `st_mode`.
    pub permissions: Option<u32>,
    pub atime: Option<u32>,
    pub mtime: Option<u32>,
}

impl FileAttrs {
    fn file_type(&self) -> Option<u32> {
        self.permissions.map(|p| p & S_IFMT)
    }

    pub fn is_dir(&self) -> bool {
        self.file_type() == Some(S_IFDIR)
    }

    pub fn is_symlink(&self) -> bool {
        self.file_type() == Some(S_IFLNK)
    }

    pub fn is_file(&self) -> bool {
        self.file_type() == Some(S_IFREG)
    }
}

/// Permissions as in `ls -l`, e.g. "drwxr-xr-x".
pub fn format_permissions(mode: u32) -> String {
    let kind = match mode & S_IFMT {
        S_IFDIR => 'd',
        S_IFLNK => 'l',
        S_IFREG => '-',
        S_IFCHR => 'c',
        S_IFBLK => 'b',
        S_IFIFO => 'p',
        S_IFSOCK => 's',
        // Without a type, show it like a regular file.
        0 => '-',
        _ => '?',
    };
    let bit = |mask: u32, c: char| if mode & mask != 0 { c } else { '-' };
    // Executable together with a special bit (setuid, setgid, sticky).
    let exec =
        |x: u32, special: u32, lower: char, upper: char| match (mode & x != 0, mode & special != 0)
        {
            (true, true) => lower,
            (false, true) => upper,
            (true, false) => 'x',
            (false, false) => '-',
        };
    [
        kind,
        bit(0o400, 'r'),
        bit(0o200, 'w'),
        exec(0o100, 0o4000, 's', 'S'),
        bit(0o040, 'r'),
        bit(0o020, 'w'),
        exec(0o010, 0o2000, 's', 'S'),
        bit(0o004, 'r'),
        bit(0o002, 'w'),
        exec(0o001, 0o1000, 't', 'T'),
    ]
    .iter()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn permissions_like_ls() {
        assert_eq!(format_permissions(0o040755), "drwxr-xr-x");
        assert_eq!(format_permissions(0o100644), "-rw-r--r--");
        assert_eq!(format_permissions(0o120777), "lrwxrwxrwx");
        assert_eq!(format_permissions(0o104755), "-rwsr-xr-x");
        assert_eq!(format_permissions(0o102644), "-rw-r-Sr--");
        assert_eq!(format_permissions(0o041777), "drwxrwxrwt");
        assert_eq!(format_permissions(0o041776), "drwxrwxrwT");
        assert_eq!(format_permissions(0o644), "-rw-r--r--");
        assert_eq!(format_permissions(0o020600), "crw-------");
        assert_eq!(format_permissions(0o170000), "?---------");
    }

    #[test]
    fn file_type() {
        let dir = FileAttrs {
            permissions: Some(0o040755),
            ..Default::default()
        };
        assert!(dir.is_dir() && !dir.is_file() && !dir.is_symlink());
        let file = FileAttrs {
            permissions: Some(0o100600),
            ..Default::default()
        };
        assert!(file.is_file() && !file.is_dir());
        let link = FileAttrs {
            permissions: Some(0o120777),
            ..Default::default()
        };
        assert!(link.is_symlink() && !link.is_file());
        let unknown = FileAttrs::default();
        assert!(!unknown.is_dir() && !unknown.is_file() && !unknown.is_symlink());
    }
}
