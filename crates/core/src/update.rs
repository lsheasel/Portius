//! Updates without a server: every setup carries its version as a marker.
//! We look in the folder the app was last installed from. `install.json`
//! next to the app records that folder and the version.

use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::path::{Path, PathBuf};

/// Marker in the setup, followed by the version and `;`.
/// Split in two so that this text itself is not a valid marker.
pub const MARKER_HEAD: &str = "PORTIUS-SETUP";
pub const MARKER_TAIL: &str = "-VERSION:";
/// Setups are named like this (case does not matter), e.g. "Portius Setup 0.3.0.exe".
pub const SETUP_PREFIX: &str = "portius setup";
/// Largest setup that is looked at.
pub const MAX_SETUP_BYTES: u64 = 256 * 1024 * 1024;
/// File next to the installed app.
pub const MANIFEST: &str = "install.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub version: String,
    /// Folder that is searched for newer setups
    #[serde(default)]
    pub source: Option<PathBuf>,
    /// Chosen during installation (kept on updates)
    #[serde(default)]
    pub desktop_shortcut: bool,
}

impl Manifest {
    pub fn read(dir: &Path) -> Option<Manifest> {
        let text = std::fs::read_to_string(dir.join(MANIFEST)).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(dir.join(MANIFEST), text)
    }
}

/// The full marker for a version (as it appears in the setup).
pub fn marker(version: &str) -> String {
    format!("{MARKER_HEAD}{MARKER_TAIL}{version};")
}

/// Compares versions like "0.2.0" and "0.10.1" (a pre-release "-beta" sorts
/// below its final version). A leading "v" does not count.
pub fn compare_versions(a: &str, b: &str) -> Ordering {
    let split = |v: &str| {
        let v = v.trim().trim_start_matches(['v', 'V']);
        let (core, pre) = match v.split_once('-') {
            Some((c, p)) => (c, Some(p.to_string())),
            None => (v, None),
        };
        let nums: Vec<u64> = core
            .split('.')
            .map(|n| n.trim().parse().unwrap_or(0))
            .collect();
        (nums, pre)
    };
    let (x, xp) = split(a);
    let (y, yp) = split(b);
    for i in 0..x.len().max(y.len()) {
        let p = x.get(i).copied().unwrap_or(0);
        let q = y.get(i).copied().unwrap_or(0);
        if p != q {
            return p.cmp(&q);
        }
    }
    match (xp, yp) {
        (None, None) => Ordering::Equal,
        (None, Some(_)) => Ordering::Greater,
        (Some(_), None) => Ordering::Less,
        (Some(a), Some(b)) => a.cmp(&b),
    }
}

/// Is this a version like "1.2.3" or "1.2.3-beta.1"?
pub fn valid_version(v: &str) -> bool {
    let (core, pre) = match v.split_once('-') {
        Some((c, p)) => (c, Some(p)),
        None => (v, None),
    };
    let parts: Vec<&str> = core.split('.').collect();
    (1..=4).contains(&parts.len())
        && parts
            .iter()
            .all(|p| !p.is_empty() && p.len() <= 6 && p.chars().all(|c| c.is_ascii_digit()))
        && pre.is_none_or(|p| {
            !p.is_empty()
                && p.len() <= 32
                && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
        })
}

/// Reads the version from the bytes of a setup (the first valid marker).
pub fn setup_version(bytes: &[u8]) -> Option<String> {
    let needle = format!("{MARKER_HEAD}{MARKER_TAIL}");
    let needle = needle.as_bytes();
    let mut from = 0;
    while let Some(pos) = find(&bytes[from..], needle) {
        let start = from + pos + needle.len();
        let rest = &bytes[start..bytes.len().min(start + 48)];
        if let Some(end) = rest.iter().position(|b| *b == b';')
            && let Ok(v) = std::str::from_utf8(&rest[..end])
            && valid_version(v)
        {
            return Some(v.to_string());
        }
        from = start;
    }
    None
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub version: String,
    pub path: PathBuf,
}

/// Where the sections of a PE file (and its signature, if any) end.
/// `None` if the header is not that of a Windows program.
fn pe_end(head: &[u8]) -> Option<u64> {
    let u16_at = |o: usize| Some(u16::from_le_bytes(head.get(o..o + 2)?.try_into().ok()?));
    let u32_at = |o: usize| Some(u32::from_le_bytes(head.get(o..o + 4)?.try_into().ok()?));
    if head.get(..2)? != b"MZ" {
        return None;
    }
    let pe = u32_at(0x3c)? as usize;
    if head.get(pe..pe + 4)? != b"PE\0\0" {
        return None;
    }
    let sections = u16_at(pe + 6)? as usize;
    let opt_size = u16_at(pe + 20)? as usize;
    let opt = pe + 24;
    // Data directories: index 4 is the signature, given as a file offset
    let dirs = match u16_at(opt)? {
        0x10b => opt + 96,
        0x20b => opt + 112,
        _ => return None,
    };
    let dir_count = u32_at(dirs - 4)? as usize;
    let mut end = 0u64;
    if dir_count > 4 && dirs + 5 * 8 <= opt + opt_size {
        end = u64::from(u32_at(dirs + 32)?) + u64::from(u32_at(dirs + 36)?);
    }
    if sections == 0 {
        return None;
    }
    let table = opt + opt_size;
    for i in 0..sections {
        let s = table + i * 40;
        end = end.max(u64::from(u32_at(s + 20)?) + u64::from(u32_at(s + 16)?));
    }
    Some(end)
}

/// The version of a setup file, if it is a complete Windows program with
/// a marker. A half-copied file is shorter than its sections say and is
/// skipped. Reads in pieces and stops at the first valid marker.
pub fn read_setup(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    if len > MAX_SETUP_BYTES {
        return None;
    }
    const CHUNK: usize = 1 << 20;
    let mut buf = vec![0u8; CHUNK];
    let mut got = 0;
    while got < buf.len() {
        match file.read(&mut buf[got..]).ok()? {
            0 => break,
            n => got += n,
        }
    }
    if pe_end(&buf[..got.min(4096)]).is_none_or(|end| end > len) {
        return None;
    }
    // Keep the tail of each piece so that a marker across two pieces is found
    let keep = MARKER_HEAD.len() + MARKER_TAIL.len() + 48;
    let mut window = buf[..got].to_vec();
    loop {
        if let Some(v) = setup_version(&window) {
            return Some(v);
        }
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            return None;
        }
        window.drain(..window.len().saturating_sub(keep));
        window.extend_from_slice(&buf[..n]);
    }
}

/// All complete setups in the folder with their version (not recursive).
pub fn setups_in(dir: &Path) -> Vec<Found> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for e in entries.flatten() {
        // GitHub does not keep spaces in the names of downloads
        let name = e.file_name().to_string_lossy().to_lowercase();
        let name = name.replace("portius-setup", SETUP_PREFIX);
        if !name.starts_with(SETUP_PREFIX) || !name.ends_with(".exe") {
            continue;
        }
        let path = e.path();
        if path.is_file()
            && let Some(version) = read_setup(&path)
        {
            out.push(Found { version, path });
        }
    }
    out
}

/// Every setup in the folder newer than `current`, the newest first.
pub fn newer_setups(dir: &Path, current: &str) -> Vec<Found> {
    let mut found: Vec<Found> = setups_in(dir)
        .into_iter()
        .filter(|f| compare_versions(&f.version, current) == Ordering::Greater)
        .collect();
    found.sort_by(|a, b| compare_versions(&b.version, &a.version));
    found
}

/// The newest setup in the folder, if it is newer than `current`.
pub fn find_newer(dir: &Path, current: &str) -> Option<Found> {
    newer_setups(dir, current).into_iter().next()
}

/// A tiny but complete Windows program with a marker, for tests.
#[doc(hidden)]
pub fn fake_setup(version: &str) -> Vec<u8> {
    let mut f = vec![0u8; 0x200];
    f[..2].copy_from_slice(b"MZ");
    f[0x3c..0x40].copy_from_slice(&0x40u32.to_le_bytes());
    f[0x40..0x44].copy_from_slice(b"PE\0\0");
    f[0x46..0x48].copy_from_slice(&1u16.to_le_bytes());
    // Optional header without data directories
    f[0x54..0x56].copy_from_slice(&112u16.to_le_bytes());
    f[0x58..0x5a].copy_from_slice(&0x20bu16.to_le_bytes());
    let body = format!("code {} code", marker(version));
    let section = 0x58 + 112;
    f[section + 16..section + 20].copy_from_slice(&(body.len() as u32).to_le_bytes());
    f[section + 20..section + 24].copy_from_slice(&0x200u32.to_le_bytes());
    f.extend_from_slice(body.as_bytes());
    f
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Id;

    #[test]
    fn versions_compare_like_people_expect() {
        use Ordering::*;
        assert_eq!(compare_versions("0.10.0", "0.9.9"), Greater);
        assert_eq!(compare_versions("v1.2", "1.2.0"), Equal);
        assert_eq!(compare_versions("1.0.0-beta", "1.0.0"), Less);
        assert_eq!(compare_versions("1.0.0-beta.2", "1.0.0-beta.1"), Greater);
        assert!(valid_version("0.3.0") && valid_version("1.2.3-rc.1"));
        for bad in ["", "1..2", "a.b", "1.2.3-", "1.2.3-x y", "1234567.0"] {
            assert!(!valid_version(bad), "{bad}");
        }
    }

    #[test]
    fn the_version_is_read_from_the_setup_bytes() {
        let mut bytes = b"MZ...".to_vec();
        // A leftover like the one in the updater (no valid version) is skipped
        bytes.extend_from_slice(format!("{MARKER_HEAD}{MARKER_TAIL}").as_bytes());
        bytes.extend_from_slice(b"\0\0garbage");
        bytes.extend_from_slice(marker("0.3.1").as_bytes());
        bytes.extend_from_slice(b"rest");
        assert_eq!(setup_version(&bytes).as_deref(), Some("0.3.1"));
        assert!(setup_version(b"nothing here").is_none());
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("portius-{name}-{}", Id::new().as_str()));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn the_newest_setup_above_the_current_version_wins() {
        let dir = temp("update");
        let put = |name: &str, v: &str| {
            std::fs::write(dir.join(name), fake_setup(v)).unwrap();
        };
        put("Portius Setup 0.2.0.exe", "0.2.0");
        put("Portius Setup 0.3.0.exe", "0.3.0");
        put("portius-setup-new.exe", "0.4.0-beta");
        put("Other Setup 9.9.9.exe", "9.9.9");
        std::fs::write(dir.join("Portius Setup broken.exe"), "MZ without marker").unwrap();
        let f = find_newer(&dir, "0.2.0").unwrap();
        assert_eq!(f.version, "0.4.0-beta");
        assert!(find_newer(&dir, "0.4.0").is_none(), "nothing newer");
        assert_eq!(setups_in(&dir).len(), 3);
        let all: Vec<String> = newer_setups(&dir, "0.1.0")
            .into_iter()
            .map(|f| f.version)
            .collect();
        assert_eq!(all, ["0.4.0-beta", "0.3.0", "0.2.0"], "newest first");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn half_copied_or_fake_setups_are_skipped() {
        let dir = temp("update-broken");
        let full = fake_setup("0.5.0");
        assert_eq!(pe_end(&full), Some(full.len() as u64));
        std::fs::write(dir.join("Portius Setup 0.5.0.exe"), &full).unwrap();
        // Cut off, but the marker is still in it
        let marker_end = full.windows(4).position(|w| w == b"0.5.").unwrap() + 8;
        std::fs::write(dir.join("Portius Setup half.exe"), &full[..marker_end + 2]).unwrap();
        // Not a program at all, just the marker
        std::fs::write(
            dir.join("Portius Setup text.exe"),
            format!("MZ{}", marker("0.9.0")),
        )
        .unwrap();
        let mut no_pe = full.clone();
        no_pe[0x40] = b'X';
        std::fs::write(dir.join("Portius Setup nope.exe"), no_pe).unwrap();
        let found = setups_in(&dir);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].version, "0.5.0");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_marker_far_into_the_file_and_across_pieces_is_found() {
        let dir = temp("update-big");
        let mut big = fake_setup("0.0.1");
        // Replace the marker: one that straddles the first 1 MiB boundary
        let at = big.windows(4).position(|w| w == b"0.0.").unwrap();
        big[at..at + 5].copy_from_slice(b"x.x.x");
        let m = marker("2.0.0");
        let start = (1 << 20) - 10;
        big.resize(start, 0);
        big.extend_from_slice(m.as_bytes());
        big.resize(3 << 20, 0);
        // The single section now covers the whole file
        let section = 0x58 + 112;
        let raw = (big.len() - 0x200) as u32;
        big[section + 16..section + 20].copy_from_slice(&raw.to_le_bytes());
        let path = dir.join("Portius Setup big.exe");
        std::fs::write(&path, &big).unwrap();
        assert_eq!(read_setup(&path).as_deref(), Some("2.0.0"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn this_test_program_is_a_complete_pe_file() {
        let me = std::env::current_exe().unwrap();
        let bytes = std::fs::read(&me).unwrap();
        let end = pe_end(&bytes[..4096]).expect("a real program");
        assert_eq!(end, bytes.len() as u64);
    }

    #[test]
    fn manifest_round_trip() {
        let dir = std::env::temp_dir().join(format!("portius-manifest-{}", Id::new().as_str()));
        std::fs::create_dir_all(&dir).unwrap();
        let m = Manifest {
            version: "0.2.0".into(),
            source: Some(PathBuf::from(r"C:\Builds")),
            desktop_shortcut: true,
        };
        m.write(&dir).unwrap();
        assert_eq!(Manifest::read(&dir), Some(m));
        assert!(Manifest::read(&dir.join("missing")).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
