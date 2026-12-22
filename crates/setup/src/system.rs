//! Folders, the entry under "Apps & Features", shortcuts and running programs.
//! Trial run: if `PORTIUS_SETUP_ROOT` is set, everything lands in that folder and the
//! entry goes to a file instead of the registry, so the system stays untouched.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub const PRODUCT: &str = "Portius";
pub const APP_EXE: &str = "portius.exe";
pub const UNINSTALL_EXE: &str = "uninstall.exe";
pub const UPDATER_EXE: &str = "updater.exe";
pub const SHORTCUT: &str = "Portius.lnk";
pub const PUBLISHER: &str = "Shease";
/// Entry under "Apps & Features" (this user only, no admin rights)
pub const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\Portius";
pub const ROOT_ENV: &str = "PORTIUS_SETUP_ROOT";

/// What the entry under "Apps & Features" contains.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Entry {
    pub version: String,
    pub dir: PathBuf,
    /// Size in KiB
    pub size_kb: u32,
    /// YYYYMMDD
    pub date: String,
}

#[derive(Debug, Clone)]
pub struct Places {
    pub default_dir: PathBuf,
    pub start_menu: Option<PathBuf>,
    pub desktop: Option<PathBuf>,
    /// The app's data (vault, session logs). Never `PORTIUS_DATA_DIR`:
    /// the uninstaller must not delete whatever that points to.
    pub data_dir: Option<PathBuf>,
    /// Data of the predecessor "Shease Termius" (its copy of the vault)
    pub old_data_dir: Option<PathBuf>,
    /// Trial run: entry as a file instead of the registry
    pub entry_file: Option<PathBuf>,
    /// Held by the setup, uninstaller or updater that is running (see [`SetupLock`])
    pub lock_file: PathBuf,
}

impl Places {
    /// Real locations, or everything under `PORTIUS_SETUP_ROOT` in a trial run.
    pub fn detect() -> Places {
        match std::env::var_os(ROOT_ENV).filter(|r| !r.is_empty()) {
            Some(root) => Places::under(Path::new(&root)),
            None => Places {
                default_dir: local_appdata().join("Programs").join(PRODUCT),
                start_menu: win::known_folder(win::Folder::Programs),
                desktop: win::known_folder(win::Folder::Desktop),
                data_dir: portius_core::store::default_data_dir(),
                old_data_dir: portius_core::store::old_data_dir(),
                entry_file: None,
                lock_file: std::env::temp_dir().join("portius-setup.lock"),
            },
        }
    }

    /// Trial run inside one folder.
    pub fn under(root: &Path) -> Places {
        Places {
            default_dir: root.join("Programs").join(PRODUCT),
            start_menu: Some(root.join("Startmenue")),
            desktop: Some(root.join("Desktop")),
            data_dir: Some(root.join("Daten")),
            old_data_dir: Some(root.join("Daten alt")),
            entry_file: Some(root.join("eintrag.json")),
            lock_file: root.join("setup.lock"),
        }
    }

    pub fn trial(&self) -> bool {
        self.entry_file.is_some()
    }

    pub fn read_entry(&self) -> Option<Entry> {
        match &self.entry_file {
            Some(f) => serde_json::from_str(&std::fs::read_to_string(f).ok()?).ok(),
            None => win::read_entry(),
        }
    }

    pub fn write_entry(&self, e: &Entry) -> std::io::Result<()> {
        match &self.entry_file {
            Some(f) => {
                if let Some(p) = f.parent() {
                    std::fs::create_dir_all(p)?;
                }
                std::fs::write(
                    f,
                    serde_json::to_string_pretty(e).map_err(std::io::Error::other)?,
                )
            }
            None => win::write_entry(e),
        }
    }

    pub fn remove_entry(&self) -> std::io::Result<()> {
        match &self.entry_file {
            Some(f) => match std::fs::remove_file(f) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
                _ => Ok(()),
            },
            None => win::remove_entry(),
        }
    }
}

/// Only one setup, uninstaller or updater changes the install at a time.
/// Held for the life of the value; Windows releases it when the process
/// ends, even after a crash.
#[derive(Debug)]
pub struct SetupLock {
    _file: std::fs::File,
}

impl SetupLock {
    /// `None` if another one still holds it after `wait` (the setup started by
    /// the updater waits for the updater to close).
    pub fn acquire(path: &Path, wait: Duration) -> std::io::Result<Option<SetupLock>> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)?;
        let until = Instant::now() + wait;
        loop {
            match file.try_lock() {
                Ok(()) => return Ok(Some(SetupLock { _file: file })),
                Err(std::fs::TryLockError::WouldBlock) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(std::fs::TryLockError::WouldBlock) => return Ok(None),
                Err(std::fs::TryLockError::Error(e)) => return Err(e),
            }
        }
    }
}

fn local_appdata() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home().join("AppData").join("Local"))
}

pub fn home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .map(PathBuf::from)
        .unwrap_or_default()
}

/// Path for display: the user folder as "~".
pub fn display_path(p: &Path) -> String {
    // Always backslashes, the way Windows shows paths
    let normal = PathBuf::from(p.to_string_lossy().replace('/', "\\"));
    let p = normal.as_path();
    let h = home();
    match p.strip_prefix(&h) {
        Ok(rest) if !h.as_os_str().is_empty() => {
            if rest.as_os_str().is_empty() {
                "~".into()
            } else {
                format!("~\\{}", rest.display())
            }
        }
        _ => p.display().to_string(),
    }
}

/// Size of a folder in KiB (for "Apps & Features").
pub fn dir_size_kb(dir: &Path) -> u32 {
    fn walk(p: &Path) -> u64 {
        std::fs::read_dir(p)
            .map(|it| {
                it.flatten()
                    .map(|e| match e.metadata() {
                        Ok(m) if m.is_dir() => walk(&e.path()),
                        Ok(m) => m.len(),
                        Err(_) => 0,
                    })
                    .sum()
            })
            .unwrap_or(0)
    }
    (walk(dir) / 1024).min(u32::MAX as u64) as u32
}

/// Today's date as YYYYMMDD (UTC is good enough for "installed on").
pub fn today() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (y, m, d) = civil_from_days((secs / 86_400) as i64);
    format!("{y:04}{m:02}{d:02}")
}

/// Days since 1970 to a date (Howard Hinnant's algorithm).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Processes whose program is exactly this file.
pub fn running(exe: &Path) -> Vec<u32> {
    let want = normalise(exe);
    win::processes()
        .into_iter()
        .filter(|(_, p)| normalise(Path::new(p)) == want)
        .map(|(pid, _)| pid)
        .collect()
}

fn normalise(p: &Path) -> String {
    p.to_string_lossy()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_lowercase()
}

/// Asks a program to close (like the X on its window).
pub fn ask_to_close(pid: u32) {
    let _ = hidden("taskkill.exe")
        .args(["/PID", &pid.to_string()])
        .status();
}

/// A command without a console window flashing up.
pub fn hidden(program: &str) -> std::process::Command {
    let mut c = std::process::Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// Creates a shortcut (through Windows' own WScript.Shell interface).
/// Paths go in as environment variables, never as text in the command,
/// so no character in a path can run anything.
pub fn make_shortcut(lnk: &Path, target: &Path, workdir: &Path) -> std::io::Result<()> {
    if let Some(p) = lnk.parent() {
        std::fs::create_dir_all(p)?;
    }
    let script = "$s=(New-Object -ComObject WScript.Shell).CreateShortcut($env:PORTIUS_LNK);\
                  $s.TargetPath=$env:PORTIUS_TARGET;\
                  $s.WorkingDirectory=$env:PORTIUS_WORKDIR;\
                  $s.IconLocation=$env:PORTIUS_TARGET+',0';\
                  $s.Description='Portius: local SSH client';\
                  $s.Save()";
    let status = hidden("powershell.exe")
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-ExecutionPolicy",
            "Bypass",
            "-Command",
            script,
        ])
        .env("PORTIUS_LNK", lnk)
        .env("PORTIUS_TARGET", target)
        .env("PORTIUS_WORKDIR", workdir)
        .status()?;
    if status.success() && lnk.is_file() {
        Ok(())
    } else {
        Err(std::io::Error::other("Couldn't create the shortcut."))
    }
}

/// Starts a program independently of this one.
pub fn launch(exe: &Path, args: &[&str]) -> std::io::Result<()> {
    let mut c = std::process::Command::new(exe);
    c.args(args);
    if let Some(dir) = exe.parent() {
        c.current_dir(dir);
    }
    c.spawn().map(|_| ())
}

/// Deletes a file shortly after this program exits (for the uninstaller,
/// which can't delete itself while it runs).
pub fn delete_after_exit(file: &Path) {
    let quoted = format!("\"{}\"", file.display());
    let _ = hidden("cmd.exe")
        .args([
            "/C",
            "ping",
            "127.0.0.1",
            "-n",
            "3",
            ">nul",
            "&",
            "del",
            "/f",
            "/q",
        ])
        .arg(quoted)
        .spawn();
}

#[cfg(windows)]
mod win {
    use super::Entry;
    use std::path::PathBuf;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::{CloseHandle, ERROR_FILE_NOT_FOUND, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Com::CoTaskMemFree;
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, PROCESSENTRY32W, Process32FirstW, Process32NextW,
        TH32CS_SNAPPROCESS,
    };
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_DWORD, REG_OPTION_NON_VOLATILE, REG_SZ,
        RRF_RT_REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegGetValueW, RegSetValueExW,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows_sys::Win32::UI::Shell::{
        FOLDERID_Desktop, FOLDERID_Programs, SHGetKnownFolderPath,
    };

    pub enum Folder {
        Desktop,
        Programs,
    }

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn from_wide(p: *const u16) -> String {
        // SAFETY: p points to a null-terminated string from Windows
        unsafe {
            let mut n = 0;
            while *p.add(n) != 0 {
                n += 1;
            }
            String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
        }
    }

    pub fn known_folder(f: Folder) -> Option<PathBuf> {
        let id = match f {
            Folder::Desktop => &FOLDERID_Desktop,
            Folder::Programs => &FOLDERID_Programs,
        };
        let mut out: *mut u16 = null_mut();
        // SAFETY: Windows writes a pointer that we free with CoTaskMemFree
        let hr = unsafe { SHGetKnownFolderPath(id, 0, null_mut(), &mut out) };
        if hr < 0 || out.is_null() {
            return None;
        }
        let s = from_wide(out);
        // SAFETY: allocated by SHGetKnownFolderPath
        unsafe { CoTaskMemFree(out as _) };
        Some(PathBuf::from(s))
    }

    struct Key(HKEY);
    impl Drop for Key {
        fn drop(&mut self) {
            // SAFETY: opened by RegCreateKeyExW and closed only here
            unsafe { RegCloseKey(self.0) };
        }
    }

    fn get_string(name: &str) -> Option<String> {
        let key = wide(super::UNINSTALL_KEY);
        let value = wide(name);
        let mut buf = vec![0u16; 1024];
        let mut size = (buf.len() * 2) as u32;
        // SAFETY: buffer and size match
        let rc = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                key.as_ptr(),
                value.as_ptr(),
                RRF_RT_REG_SZ,
                null_mut(),
                buf.as_mut_ptr() as _,
                &mut size,
            )
        };
        if rc != 0 {
            return None;
        }
        let n = (size as usize / 2).saturating_sub(1).min(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }

    pub fn read_entry() -> Option<Entry> {
        let version = get_string("DisplayVersion")?;
        let dir = get_string("InstallLocation")?;
        Some(Entry {
            version,
            dir: PathBuf::from(dir),
            size_kb: 0,
            date: get_string("InstallDate").unwrap_or_default(),
        })
    }

    pub fn write_entry(e: &Entry) -> std::io::Result<()> {
        let path = wide(super::UNINSTALL_KEY);
        let mut raw: HKEY = null_mut();
        // SAFETY: creates or opens a key under HKCU
        let rc = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                path.as_ptr(),
                0,
                std::ptr::null(),
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                std::ptr::null(),
                &mut raw,
                null_mut(),
            )
        };
        if rc != 0 {
            return Err(std::io::Error::from_raw_os_error(rc as i32));
        }
        let key = Key(raw);
        let dir = e.dir.display().to_string();
        let exe = e.dir.join(super::APP_EXE).display().to_string();
        let uninstall = format!("\"{}\"", e.dir.join(super::UNINSTALL_EXE).display());
        let strings = [
            ("DisplayName", super::PRODUCT.to_string()),
            ("DisplayVersion", e.version.clone()),
            ("Publisher", super::PUBLISHER.to_string()),
            ("InstallLocation", dir),
            ("DisplayIcon", format!("{exe},0")),
            ("UninstallString", uninstall),
            ("InstallDate", e.date.clone()),
        ];
        for (name, value) in strings {
            let n = wide(name);
            let v = wide(&value);
            // SAFETY: data as UTF-16 with a null terminator, length in bytes
            let rc = unsafe {
                RegSetValueExW(
                    key.0,
                    n.as_ptr(),
                    0,
                    REG_SZ,
                    v.as_ptr() as _,
                    (v.len() * 2) as u32,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::from_raw_os_error(rc as i32));
            }
        }
        for (name, value) in [
            ("NoModify", 1u32),
            ("NoRepair", 1),
            ("EstimatedSize", e.size_kb),
        ] {
            let n = wide(name);
            let bytes = value.to_le_bytes();
            // SAFETY: four bytes for REG_DWORD
            let rc = unsafe { RegSetValueExW(key.0, n.as_ptr(), 0, REG_DWORD, bytes.as_ptr(), 4) };
            if rc != 0 {
                return Err(std::io::Error::from_raw_os_error(rc as i32));
            }
        }
        Ok(())
    }

    pub fn remove_entry() -> std::io::Result<()> {
        let path = wide(super::UNINSTALL_KEY);
        // SAFETY: deletes only our own key and its values
        let rc = unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, path.as_ptr()) };
        if rc == 0 || rc == ERROR_FILE_NOT_FOUND {
            Ok(())
        } else {
            Err(std::io::Error::from_raw_os_error(rc as i32))
        }
    }

    /// All processes with their full path (where Windows reveals it).
    pub fn processes() -> Vec<(u32, String)> {
        let mut out = Vec::new();
        // SAFETY: snapshot of the process list, closed at the end
        let snap = unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) };
        if snap == INVALID_HANDLE_VALUE || snap.is_null() {
            return out;
        }
        // SAFETY: zero-initialized, size set as required
        let mut e: PROCESSENTRY32W = unsafe { std::mem::zeroed() };
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        // SAFETY: valid snapshot and entry
        let mut ok = unsafe { Process32FirstW(snap, &mut e) } != 0;
        while ok {
            let pid = e.th32ProcessID;
            // SAFETY: query rights only; the handle is closed
            let h = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
            if !h.is_null() {
                let mut buf = vec![0u16; 1024];
                let mut len = buf.len() as u32;
                // SAFETY: buffer and length match
                let got = unsafe {
                    QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, buf.as_mut_ptr(), &mut len)
                };
                if got != 0 {
                    out.push((pid, String::from_utf16_lossy(&buf[..len as usize])));
                }
                // SAFETY: from OpenProcess
                unsafe { CloseHandle(h) };
            }
            // SAFETY: as above
            ok = unsafe { Process32NextW(snap, &mut e) } != 0;
        }
        // SAFETY: from CreateToolhelp32Snapshot
        unsafe { CloseHandle(snap) };
        out
    }
}

#[cfg(not(windows))]
mod win {
    use super::Entry;
    use std::path::PathBuf;
    pub enum Folder {
        Desktop,
        Programs,
    }
    pub fn known_folder(_: Folder) -> Option<PathBuf> {
        None
    }
    pub fn read_entry() -> Option<Entry> {
        None
    }
    pub fn write_entry(_: &Entry) -> std::io::Result<()> {
        Err(std::io::Error::other("Windows only"))
    }
    pub fn remove_entry() -> std::io::Result<()> {
        Ok(())
    }
    pub fn processes() -> Vec<(u32, String)> {
        Vec::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "portius-setup-{name}-{}",
            portius_core::model::Id::new().as_str()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn trial_run_keeps_everything_in_its_folder() {
        let root = temp("trial");
        let p = Places::under(&root);
        assert!(p.trial());
        for d in [
            &p.default_dir,
            p.start_menu.as_ref().unwrap(),
            p.desktop.as_ref().unwrap(),
        ] {
            assert!(d.starts_with(&root), "{d:?}");
        }
        assert!(p.read_entry().is_none());
        let e = Entry {
            version: "0.2.0".into(),
            dir: p.default_dir.clone(),
            size_kb: 12,
            date: "20261222".into(),
        };
        p.write_entry(&e).unwrap();
        assert_eq!(p.read_entry(), Some(e));
        p.remove_entry().unwrap();
        p.remove_entry().unwrap();
        assert!(p.read_entry().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn the_real_data_folder_ignores_the_app_override() {
        if std::env::var_os(ROOT_ENV).is_some() {
            return;
        }
        let elsewhere = temp("override");
        // SAFETY: no other test in this program reads or writes this variable
        unsafe { std::env::set_var(portius_core::store::DATA_DIR_ENV, &elsewhere) };
        let p = Places::detect();
        unsafe { std::env::remove_var(portius_core::store::DATA_DIR_ENV) };
        // Paths only: nothing in the real folders is read or changed
        let data = p.data_dir.unwrap();
        assert_ne!(data, elsewhere);
        assert_eq!(Some(data), portius_core::store::default_data_dir());
        assert!(
            p.old_data_dir
                .unwrap()
                .to_string_lossy()
                .contains("Shease Termius")
        );
        let _ = std::fs::remove_dir_all(&elsewhere);
    }

    #[test]
    fn only_one_setup_holds_the_lock_and_trial_roots_are_separate() {
        let root = temp("lock");
        let p = Places::under(&root);
        assert!(p.lock_file.starts_with(&root));
        let first = SetupLock::acquire(&p.lock_file, Duration::ZERO)
            .unwrap()
            .unwrap();
        let started = Instant::now();
        let second = SetupLock::acquire(&p.lock_file, Duration::from_millis(300)).unwrap();
        assert!(second.is_none(), "a second one is refused");
        assert!(
            started.elapsed() >= Duration::from_millis(300),
            "after waiting"
        );
        let other = temp("lock-other");
        let elsewhere = SetupLock::acquire(&Places::under(&other).lock_file, Duration::ZERO);
        assert!(
            elsewhere.unwrap().is_some(),
            "another trial root is independent"
        );
        // The waiting one gets it as soon as the first one ends
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(first);
        });
        let waited = SetupLock::acquire(&p.lock_file, Duration::from_secs(5)).unwrap();
        assert!(waited.is_some());
        release.join().unwrap();
        drop(waited);
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&other);
    }

    #[test]
    fn dates_and_paths_look_right() {
        assert_eq!(civil_from_days(20_444), (2025, 12, 22));
        assert_eq!(today().len(), 8);
        let h = home();
        if !h.as_os_str().is_empty() {
            assert_eq!(display_path(&h.join("a").join("b")), "~\\a\\b");
        }
        assert_eq!(display_path(Path::new(r"D:\Tools")), r"D:\Tools");
    }

    #[test]
    fn folder_sizes_are_counted() {
        let d = temp("size");
        std::fs::write(d.join("a"), vec![0u8; 4096]).unwrap();
        std::fs::create_dir_all(d.join("sub")).unwrap();
        std::fs::write(d.join("sub").join("b"), vec![0u8; 2048]).unwrap();
        assert_eq!(dir_size_kb(&d), 6);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn this_test_program_is_found_among_running_processes() {
        let me = std::env::current_exe().unwrap();
        assert!(running(&me).contains(&std::process::id()));
        assert!(running(Path::new(r"C:\does\not\exist.exe")).is_empty());
    }

    #[test]
    fn shortcuts_are_created_with_the_target() {
        let d = temp("lnk");
        let lnk = d.join("folder with spaces & symbols").join("Test.lnk");
        let target = std::env::current_exe().unwrap();
        make_shortcut(&lnk, &target, &d).unwrap();
        assert!(lnk.is_file());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn known_folders_are_found() {
        assert!(win::known_folder(win::Folder::Programs).is_some_and(|p| p.is_dir()));
    }
}
