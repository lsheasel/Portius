//! Install and uninstall without a window, step by step, with progress for the UI.
//! Files are written next to the target, read back and compared, then swapped.
//! If anything goes wrong along the way, the old state comes back.

use std::cmp::Ordering;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use portius_core::update::{Manifest, compare_versions};

use crate::system::{self, APP_EXE, Entry, Places, SHORTCUT, UNINSTALL_EXE, UPDATER_EXE};

/// What the setup will do, depending on the installed version.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Install,
    Update,
    Reinstall,
    Downgrade,
}

pub fn mode_for(version: &str, installed: Option<&Entry>) -> Mode {
    match installed {
        None => Mode::Install,
        Some(e) => match compare_versions(version, &e.version) {
            Ordering::Greater => Mode::Update,
            Ordering::Equal => Mode::Reinstall,
            Ordering::Less => Mode::Downgrade,
        },
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Phase {
    Prepare,
    Copy,
    Shortcuts,
    Register,
    Remove,
    Data,
    Done,
}

pub const INSTALL_PHASES: [Phase; 5] = [
    Phase::Prepare,
    Phase::Copy,
    Phase::Shortcuts,
    Phase::Register,
    Phase::Done,
];

pub const UNINSTALL_PHASES: [Phase; 6] = [
    Phase::Prepare,
    Phase::Shortcuts,
    Phase::Remove,
    Phase::Register,
    Phase::Data,
    Phase::Done,
];

impl Phase {
    pub fn title(self, uninstall: bool) -> &'static str {
        match (self, uninstall) {
            (Phase::Prepare, false) => "Prepare",
            (Phase::Prepare, true) => "Close app",
            (Phase::Copy, _) => "Copy files",
            (Phase::Shortcuts, false) => "Shortcuts",
            (Phase::Shortcuts, true) => "Remove shortcuts",
            (Phase::Register, false) => "Register with Windows",
            (Phase::Register, true) => "Remove entry",
            (Phase::Remove, _) => "Remove files",
            (Phase::Data, _) => "Your data",
            (Phase::Done, _) => "Done",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Pending,
    Running,
    Done,
    Failed,
}

/// A step has a new state (with a short explanation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub phase: Phase,
    pub state: State,
    pub detail: String,
}

/// What the operating system should do (faked in tests).
pub trait Os: Send + Sync {
    fn running(&self, exe: &Path) -> Vec<u32>;
    fn shortcut(&self, lnk: &Path, target: &Path, workdir: &Path) -> std::io::Result<()>;
    /// Asks a program to close
    fn close(&self, pid: u32);
    /// Starts a program independently of this one
    fn launch(&self, exe: &Path, args: &[&str]) -> std::io::Result<()>;
}

pub struct RealOs;

impl Os for RealOs {
    fn running(&self, exe: &Path) -> Vec<u32> {
        system::running(exe)
    }
    fn shortcut(&self, lnk: &Path, target: &Path, workdir: &Path) -> std::io::Result<()> {
        system::make_shortcut(lnk, target, workdir)
    }
    fn close(&self, pid: u32) {
        system::ask_to_close(pid);
    }
    fn launch(&self, exe: &Path, args: &[&str]) -> std::io::Result<()> {
        system::launch(exe, args)
    }
}

/// The three programs the setup carries.
#[derive(Clone, Copy)]
pub struct Payload {
    pub app: &'static [u8],
    pub uninstall: &'static [u8],
    pub updater: &'static [u8],
    pub version: &'static str,
}

impl Payload {
    pub fn complete(&self) -> bool {
        !self.app.is_empty() && !self.uninstall.is_empty() && !self.updater.is_empty()
    }

    fn files(&self) -> [(&'static str, &'static [u8]); 3] {
        [
            (APP_EXE, self.app),
            (UNINSTALL_EXE, self.uninstall),
            (UPDATER_EXE, self.updater),
        ]
    }
}

#[derive(Debug, Clone)]
pub struct Request {
    pub dir: PathBuf,
    pub desktop: bool,
    /// Folder the setup came from (the updater looks there later)
    pub source: Option<PathBuf>,
    pub mode: Mode,
}

/// Checks a target folder: a full path, not the root of a drive, not inside
/// Windows or the shared program folders (those need admin rights).
pub fn check_dir(dir: &Path) -> Result<(), String> {
    let s = dir.to_string_lossy();
    if !dir.is_absolute() || s.starts_with("\\\\") && !s.starts_with("\\\\?\\") {
        return Err("Please enter a full path such as C:\\Tools\\Portius.".into());
    }
    if dir.parent().is_none() || dir.components().count() < 2 {
        return Err("Don't install directly into the root of a drive.".into());
    }
    if s.chars().any(|c| "<>\"|?*".contains(c) || c.is_control()) {
        return Err("The path contains a character that Windows does not allow.".into());
    }
    let lower = s.to_lowercase();
    let windir = std::env::var("WINDIR")
        .unwrap_or_else(|_| "C:\\Windows".into())
        .to_lowercase();
    let pf = std::env::var("ProgramFiles")
        .unwrap_or_else(|_| "C:\\Program Files".into())
        .to_lowercase();
    let pf86 = std::env::var("ProgramFiles(x86)")
        .unwrap_or_else(|_| "C:\\Program Files (x86)".into())
        .to_lowercase();
    for (base, why) in [
        (windir, "The Windows folder is off limits."),
        (
            pf,
            "The setup would need admin rights for that. Please choose a folder in your own user profile.",
        ),
        (
            pf86,
            "The setup would need admin rights for that. Please choose a folder in your own user profile.",
        ),
    ] {
        if lower == base || lower.starts_with(&format!("{base}\\")) {
            return Err(why.into());
        }
    }
    Ok(())
}

/// How long the setup waits for the updater that started it to close.
const UPDATER_WAIT: Duration = Duration::from_secs(10);

/// The programs the setup puts into the folder.
const PROGRAMS: [&str; 3] = [APP_EXE, UNINSTALL_EXE, UPDATER_EXE];

/// Leftovers of an update that did not finish (power loss, crash).
pub fn interrupted(dir: &Path) -> bool {
    PROGRAMS.iter().any(|name| {
        let dest = dir.join(name);
        dest.with_extension("exe.alt").exists() || dest.with_extension("exe.neu").exists()
    })
}

/// Undoes an interrupted update: an unfinished `.neu` goes, a program that
/// is missing gets its `.alt` back, and an `.alt` next to its program goes.
/// The install that follows then writes every file again.
fn repair(dir: &Path) {
    for name in PROGRAMS {
        let dest = dir.join(name);
        let old = dest.with_extension("exe.alt");
        let _ = std::fs::remove_file(dest.with_extension("exe.neu"));
        if old.exists() {
            if dest.exists() {
                let _ = std::fs::remove_file(&old);
            } else {
                let _ = std::fs::rename(&old, &dest);
            }
        }
    }
}

/// Writes `.neu` first and syncs it to the disk, reads it back and compares,
/// then swaps. The old file stays as `.alt` until everything has worked
/// (see `settle`). The program never goes missing: `.alt` is a hard link (or
/// a copy) of it, and the new file replaces it in one rename. Only if the
/// program is in use, it moves aside first; then this returns `true`.
/// `after` sees every step (for tests).
fn place(dest: &Path, bytes: &[u8], after: &mut dyn FnMut(&str)) -> Result<bool, String> {
    let new = dest.with_extension("exe.neu");
    let old = dest.with_extension("exe.alt");
    let fail = |what: &str, e: std::io::Error| format!("{what} {}: {e}", dest.display());
    std::fs::File::create(&new)
        .and_then(|mut f| {
            f.write_all(bytes)?;
            f.sync_all()
        })
        .map_err(|e| fail("Write failed:", e))?;
    let back = std::fs::read(&new).map_err(|e| fail("Read failed:", e))?;
    if back != bytes {
        let _ = std::fs::remove_file(&new);
        return Err(format!(
            "{} was not written correctly (content differs).",
            dest.display()
        ));
    }
    after("written");
    if !dest.exists() {
        std::fs::rename(&new, dest).map_err(|e| fail("Can't put the new file in place:", e))?;
        after("renamed");
        return Ok(false);
    }
    let _ = std::fs::remove_file(&old);
    std::fs::hard_link(dest, &old)
        .or_else(|_| std::fs::copy(dest, &old).map(|_| ()))
        .map_err(|e| fail("Can't keep the old file:", e))?;
    after("kept");
    if std::fs::rename(&new, dest).is_ok() {
        after("replaced");
        return Ok(false);
    }
    // In use (a running program can be renamed but not replaced)
    let _ = std::fs::remove_file(&old);
    std::fs::rename(dest, &old).map_err(|e| fail("Can't replace the old file:", e))?;
    after("moved aside");
    if let Err(e) = std::fs::rename(&new, dest) {
        let _ = std::fs::rename(&old, dest);
        return Err(fail("Can't put the new file in place:", e));
    }
    after("renamed");
    Ok(true)
}

/// Restores the `.alt` files (after an error) or clears them away.
fn settle(dir: &Path, undo: bool) {
    for name in PROGRAMS {
        let dest = dir.join(name);
        let old = dest.with_extension("exe.alt");
        let new = dest.with_extension("exe.neu");
        let _ = std::fs::remove_file(&new);
        if old.exists() {
            if undo {
                // One step where possible, so the program is never missing
                if std::fs::rename(&old, &dest).is_err() {
                    let _ = std::fs::remove_file(&dest);
                    let _ = std::fs::rename(&old, &dest);
                }
            } else {
                let _ = std::fs::remove_file(&old);
            }
        }
    }
}

/// Installs or updates. `emit` receives every step.
pub fn install(
    os: &dyn Os,
    places: &Places,
    payload: &Payload,
    req: &Request,
    emit: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let mut step = |phase: Phase, state: State, detail: String| {
        emit(Event {
            phase,
            state,
            detail,
        });
    };
    let dir = &req.dir;

    step(
        Phase::Prepare,
        State::Running,
        "Checking the package and target folder".into(),
    );
    let prepared = (|| {
        if !payload.complete() {
            return Err(
                "This setup does not contain the app. Please build it with tools\\build-setup.ps1."
                    .to_string(),
            );
        }
        check_dir(dir)?;
        std::fs::create_dir_all(dir).map_err(|e| format!("Can't create the folder: {e}"))?;
        if !os.running(&dir.join(APP_EXE)).is_empty() {
            return Err("Portius is still open. Please close it first.".into());
        }
        // The updater closes right after starting us; it must be gone before
        // its file is replaced, or its old copy stays behind
        let updater = dir.join(UPDATER_EXE);
        let until = Instant::now() + UPDATER_WAIT;
        while !os.running(&updater).is_empty() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(100));
        }
        repair(dir);
        Ok(())
    })();
    if let Err(e) = prepared {
        step(Phase::Prepare, State::Failed, e.clone());
        return Err(e);
    }
    step(Phase::Prepare, State::Done, "Package complete".into());

    step(
        Phase::Copy,
        State::Running,
        format!("To {}", system::display_path(dir)),
    );
    let mut in_use = Vec::new();
    for (name, bytes) in payload.files() {
        match place(&dir.join(name), bytes, &mut |_| {}) {
            Ok(true) => in_use.push(name),
            Ok(false) => {}
            Err(e) => {
                settle(dir, true);
                step(Phase::Copy, State::Failed, e.clone());
                return Err(e);
            }
        }
    }
    let previous = Manifest::read(dir);
    let desktop_wanted = match req.mode {
        Mode::Install => req.desktop,
        // On updates, the choice from the first install stays
        _ => previous
            .as_ref()
            .map_or(req.desktop, |m| m.desktop_shortcut || req.desktop),
    };
    let manifest = Manifest {
        version: payload.version.to_string(),
        source: req
            .source
            .clone()
            .or_else(|| previous.and_then(|m| m.source)),
        desktop_shortcut: desktop_wanted,
    };
    if let Err(e) = manifest.write(dir) {
        settle(dir, true);
        let e = format!("Can't write install.json: {e}");
        step(Phase::Copy, State::Failed, e.clone());
        return Err(e);
    }
    settle(dir, false);
    let detail = if in_use.is_empty() {
        "All three programs in place".to_string()
    } else {
        format!(
            "All three programs in place ({} was in use and swapped in two steps)",
            in_use.join(", ")
        )
    };
    step(Phase::Copy, State::Done, detail);

    step(Phase::Shortcuts, State::Running, "Start menu".into());
    let target = dir.join(APP_EXE);
    let mut made = Vec::new();
    if let Some(menu) = &places.start_menu {
        if let Err(e) = os.shortcut(&menu.join(SHORTCUT), &target, dir) {
            let e = format!("Start menu: {e}");
            step(Phase::Shortcuts, State::Failed, e.clone());
            return Err(e);
        }
        made.push("Start menu");
    }
    if desktop_wanted && let Some(desk) = &places.desktop {
        if let Err(e) = os.shortcut(&desk.join(SHORTCUT), &target, dir) {
            let e = format!("Desktop: {e}");
            step(Phase::Shortcuts, State::Failed, e.clone());
            return Err(e);
        }
        made.push("Desktop");
    }
    step(Phase::Shortcuts, State::Done, made.join(" and "));

    step(Phase::Register, State::Running, "Apps & Features".into());
    let entry = Entry {
        version: payload.version.to_string(),
        dir: dir.clone(),
        size_kb: system::dir_size_kb(dir),
        date: system::today(),
    };
    let registered = places
        .write_entry(&entry)
        .map_err(|e| format!("Can't write the entry: {e}"))
        .and_then(|()| match places.read_entry() {
            Some(e) if e.version == payload.version => Ok(()),
            _ => Err("Windows doesn't report the new version back.".to_string()),
        });
    if let Err(e) = registered {
        step(Phase::Register, State::Failed, e.clone());
        return Err(e);
    }
    step(
        Phase::Register,
        State::Done,
        "Listed under Apps & Features".into(),
    );

    step(
        Phase::Done,
        State::Done,
        format!("Version {} is installed", payload.version),
    );
    Ok(())
}

/// What the uninstaller should do.
#[derive(Debug, Clone)]
pub struct Removal {
    pub dir: PathBuf,
    /// Also delete the vault, session logs and settings
    pub remove_data: bool,
}

/// Deletes only what Portius keeps in a data folder, then the folder if
/// it is empty. Anything else the user put there stays.
fn remove_own_data(dir: &Path) -> std::io::Result<()> {
    for e in std::fs::read_dir(dir)? {
        let e = e?;
        if !portius_core::store::is_own_data(&e.file_name().to_string_lossy()) {
            continue;
        }
        if e.file_type()?.is_dir() {
            std::fs::remove_dir_all(e.path())?;
        } else {
            std::fs::remove_file(e.path())?;
        }
    }
    let _ = std::fs::remove_dir(dir);
    // The real folder is `Shease\Portius\config`: its parent goes too if empty
    if dir.ends_with("config")
        && let Some(parent) = dir.parent()
    {
        let _ = std::fs::remove_dir(parent);
    }
    Ok(())
}

/// Removes the installed app. The running uninstaller itself is already in
/// a temp folder by then (see bin/uninstall.rs).
pub fn uninstall(
    os: &dyn Os,
    places: &Places,
    req: &Removal,
    emit: &mut dyn FnMut(Event),
) -> Result<(), String> {
    let mut step = |phase: Phase, state: State, detail: String| {
        emit(Event {
            phase,
            state,
            detail,
        });
    };
    let dir = &req.dir;

    step(
        Phase::Prepare,
        State::Running,
        "Checking whether the app is running".into(),
    );
    if !os.running(&dir.join(APP_EXE)).is_empty() {
        let e = "Portius is still open. Please close it first.".to_string();
        step(Phase::Prepare, State::Failed, e.clone());
        return Err(e);
    }
    step(Phase::Prepare, State::Done, "App is closed".into());

    step(
        Phase::Shortcuts,
        State::Running,
        "Start menu and desktop".into(),
    );
    for base in [&places.start_menu, &places.desktop].into_iter().flatten() {
        let lnk = base.join(SHORTCUT);
        if lnk.exists()
            && let Err(e) = std::fs::remove_file(&lnk)
        {
            let e = format!("Can't delete {}: {e}", lnk.display());
            step(Phase::Shortcuts, State::Failed, e.clone());
            return Err(e);
        }
    }
    step(Phase::Shortcuts, State::Done, "Shortcuts removed".into());

    step(
        Phase::Remove,
        State::Running,
        format!("From {}", system::display_path(dir)),
    );
    let leftovers = PROGRAMS
        .iter()
        .flat_map(|n| ["exe.alt", "exe.neu"].map(|ext| dir.join(n).with_extension(ext)));
    let files = PROGRAMS
        .iter()
        .map(|n| dir.join(n))
        .chain([dir.join(portius_core::update::MANIFEST)])
        .chain(leftovers);
    for p in files {
        match std::fs::remove_file(&p) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                let e = format!("Can't delete {}: {e}", p.display());
                step(Phase::Remove, State::Failed, e.clone());
                return Err(e);
            }
            _ => {}
        }
    }
    // Only remove the folder if it is empty: anything the user put there stays
    let _ = std::fs::remove_dir(dir);
    step(Phase::Remove, State::Done, "Programs removed".into());

    step(Phase::Register, State::Running, "Apps & Features".into());
    if let Err(e) = places.remove_entry() {
        let e = format!("Can't remove the entry: {e}");
        step(Phase::Register, State::Failed, e.clone());
        return Err(e);
    }
    step(Phase::Register, State::Done, "Entry removed".into());

    step(Phase::Data, State::Running, String::new());
    let found: Vec<&PathBuf> = [&places.data_dir, &places.old_data_dir]
        .into_iter()
        .flatten()
        .filter(|d| d.is_dir())
        .collect();
    match (&places.data_dir, req.remove_data) {
        (_, true) if !found.is_empty() => {
            if let Err(e) = found.into_iter().try_for_each(|d| remove_own_data(d)) {
                let e = format!("Can't delete the data: {e}");
                step(Phase::Data, State::Failed, e.clone());
                return Err(e);
            }
            step(
                Phase::Data,
                State::Done,
                "Vault and session logs deleted".into(),
            );
        }
        (Some(data), false) => {
            step(
                Phase::Data,
                State::Done,
                format!("Kept in {}", system::display_path(data)),
            );
        }
        _ => step(Phase::Data, State::Done, "No data found".into()),
    }
    step(Phase::Done, State::Done, "Portius is uninstalled".into());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU32, Ordering::SeqCst};

    struct FakeOs {
        running: Vec<u32>,
        shortcuts: Mutex<Vec<PathBuf>>,
        /// The updater is reported as running for this many more checks
        updater_checks: AtomicU32,
    }

    impl FakeOs {
        fn new() -> Self {
            Self {
                running: Vec::new(),
                shortcuts: Mutex::new(Vec::new()),
                updater_checks: AtomicU32::new(0),
            }
        }
    }

    impl Os for FakeOs {
        fn running(&self, exe: &Path) -> Vec<u32> {
            if exe.ends_with(UPDATER_EXE)
                && self
                    .updater_checks
                    .fetch_update(SeqCst, SeqCst, |n| n.checked_sub(1))
                    .is_ok()
            {
                return vec![9];
            }
            self.running.clone()
        }
        fn shortcut(&self, lnk: &Path, _: &Path, _: &Path) -> std::io::Result<()> {
            std::fs::create_dir_all(lnk.parent().unwrap())?;
            std::fs::write(lnk, "lnk")?;
            self.shortcuts.lock().unwrap().push(lnk.to_path_buf());
            Ok(())
        }
        fn close(&self, _: u32) {}
        fn launch(&self, _: &Path, _: &[&str]) -> std::io::Result<()> {
            Ok(())
        }
    }

    const PAYLOAD: Payload = Payload {
        app: b"MZ app",
        uninstall: b"MZ uninstall",
        updater: b"MZ updater",
        version: "0.3.0",
    };

    fn root(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "portius-flow-{name}-{}",
            portius_core::model::Id::new().as_str()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn req(places: &Places, mode: Mode, desktop: bool) -> Request {
        Request {
            dir: places.default_dir.clone(),
            desktop,
            source: Some(PathBuf::from(r"C:\Builds")),
            mode,
        }
    }

    fn run(
        os: &FakeOs,
        places: &Places,
        payload: &Payload,
        r: &Request,
    ) -> (Result<(), String>, Vec<Event>) {
        let mut events = Vec::new();
        let res = install(os, places, payload, r, &mut |e| events.push(e));
        (res, events)
    }

    #[test]
    fn modes_follow_the_installed_version() {
        let e = |v: &str| Entry {
            version: v.into(),
            dir: PathBuf::new(),
            size_kb: 0,
            date: String::new(),
        };
        assert_eq!(mode_for("0.3.0", None), Mode::Install);
        assert_eq!(mode_for("0.3.0", Some(&e("0.2.0"))), Mode::Update);
        assert_eq!(mode_for("0.3.0", Some(&e("0.3.0"))), Mode::Reinstall);
        assert_eq!(mode_for("0.3.0", Some(&e("0.10.0"))), Mode::Downgrade);
    }

    #[test]
    fn installs_all_files_shortcuts_and_the_entry_in_order() {
        let r = root("install");
        let places = Places::under(&r);
        let os = FakeOs::new();
        let (res, events) = run(&os, &places, &PAYLOAD, &req(&places, Mode::Install, true));
        res.unwrap();
        let dir = &places.default_dir;
        assert_eq!(std::fs::read(dir.join(APP_EXE)).unwrap(), b"MZ app");
        assert!(dir.join(UNINSTALL_EXE).is_file() && dir.join(UPDATER_EXE).is_file());
        assert!(
            !std::fs::read_dir(dir).unwrap().flatten().any(|f| {
                let n = f.file_name().to_string_lossy().to_string();
                n.ends_with(".neu") || n.ends_with(".alt")
            }),
            "no leftovers"
        );
        let m = Manifest::read(dir).unwrap();
        assert_eq!(m.version, "0.3.0");
        assert!(m.desktop_shortcut);
        assert_eq!(
            os.shortcuts.lock().unwrap().len(),
            2,
            "start menu and desktop"
        );
        assert_eq!(places.read_entry().unwrap().version, "0.3.0");
        let done: Vec<Phase> = events
            .iter()
            .filter(|e| e.state == State::Done)
            .map(|e| e.phase)
            .collect();
        assert_eq!(done, INSTALL_PHASES.to_vec());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn an_update_replaces_files_and_keeps_the_desktop_choice_and_source() {
        let r = root("update");
        let places = Places::under(&r);
        let os = FakeOs::new();
        let old = Payload {
            app: b"MZ old",
            version: "0.2.0",
            ..PAYLOAD
        };
        run(&os, &places, &old, &req(&places, Mode::Install, true))
            .0
            .unwrap();
        let mut upd = req(&places, Mode::Update, false);
        upd.source = None;
        run(&os, &places, &PAYLOAD, &upd).0.unwrap();
        let dir = &places.default_dir;
        assert_eq!(std::fs::read(dir.join(APP_EXE)).unwrap(), b"MZ app");
        let m = Manifest::read(dir).unwrap();
        assert!(m.desktop_shortcut, "desktop choice stays");
        assert_eq!(m.source, Some(PathBuf::from(r"C:\Builds")), "source stays");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_running_app_or_an_empty_setup_stops_before_anything_changes() {
        let r = root("stop");
        let places = Places::under(&r);
        let mut os = FakeOs::new();
        os.running = vec![42];
        let (res, events) = run(&os, &places, &PAYLOAD, &req(&places, Mode::Install, false));
        assert!(res.unwrap_err().contains("still open"));
        assert_eq!(events.last().unwrap().state, State::Failed);
        assert!(!places.default_dir.join(APP_EXE).exists());

        let empty = Payload {
            app: b"",
            ..PAYLOAD
        };
        let os = FakeOs::new();
        let (res, _) = run(&os, &places, &empty, &req(&places, Mode::Install, false));
        assert!(res.unwrap_err().contains("does not contain the app"));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_failed_copy_brings_the_old_version_back() {
        let r = root("rollback");
        let places = Places::under(&r);
        let os = FakeOs::new();
        let old = Payload {
            app: b"MZ old",
            updater: b"MZ updater old",
            version: "0.2.0",
            ..PAYLOAD
        };
        run(&os, &places, &old, &req(&places, Mode::Install, false))
            .0
            .unwrap();
        // Block the updater: a folder where its .neu file would go
        let dir = &places.default_dir;
        std::fs::create_dir_all(dir.join(UPDATER_EXE).with_extension("exe.neu")).unwrap();
        let (res, _) = run(&os, &places, &PAYLOAD, &req(&places, Mode::Update, false));
        assert!(res.is_err());
        assert_eq!(
            std::fs::read(dir.join(APP_EXE)).unwrap(),
            b"MZ old",
            "old app is back"
        );
        assert_eq!(
            std::fs::read(dir.join(UPDATER_EXE)).unwrap(),
            b"MZ updater old"
        );
        assert_eq!(
            places.read_entry().unwrap().version,
            "0.2.0",
            "entry unchanged"
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn an_update_cut_off_between_the_renames_is_repaired() {
        let r = root("repair");
        let places = Places::under(&r);
        let os = FakeOs::new();
        let old = Payload {
            app: b"MZ old",
            version: "0.2.0",
            ..PAYLOAD
        };
        run(&os, &places, &old, &req(&places, Mode::Install, false))
            .0
            .unwrap();
        let dir = &places.default_dir;
        assert!(!interrupted(dir));
        // Power loss: the app is already .alt, the new file only half there
        let app = dir.join(APP_EXE);
        std::fs::rename(&app, app.with_extension("exe.alt")).unwrap();
        std::fs::write(app.with_extension("exe.neu"), b"MZ ha").unwrap();
        // The updater was swapped but not cleaned up yet
        let upd = dir.join(UPDATER_EXE);
        std::fs::copy(&upd, upd.with_extension("exe.alt")).unwrap();
        assert!(interrupted(dir));

        repair(dir);
        assert_eq!(std::fs::read(&app).unwrap(), b"MZ old", "old app is back");
        assert!(!interrupted(dir), "{:?}", names_in(dir));

        std::fs::rename(&app, app.with_extension("exe.alt")).unwrap();
        run(&os, &places, &PAYLOAD, &req(&places, Mode::Update, false))
            .0
            .unwrap();
        assert_eq!(std::fs::read(&app).unwrap(), b"MZ app");
        assert_eq!(
            names_in(dir),
            ["install.json", APP_EXE, UNINSTALL_EXE, UPDATER_EXE]
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn the_program_exists_at_every_step_of_the_swap() {
        let r = root("swap");
        let dest = r.join(APP_EXE);
        let mut steps = Vec::new();
        let mut check = |s: &str| {
            assert!(dest.is_file(), "missing after {s}");
            steps.push(s.to_string());
        };
        std::fs::write(&dest, b"MZ old").unwrap();
        assert!(!place(&dest, b"MZ new", &mut check).unwrap());
        assert_eq!(steps, ["written", "kept", "replaced"]);
        assert_eq!(std::fs::read(&dest).unwrap(), b"MZ new");
        let old = dest.with_extension("exe.alt");
        assert_eq!(std::fs::read(&old).unwrap(), b"MZ old", "old version kept");

        // Rolling back puts the old file over the new one in one step too
        settle(&r, true);
        assert_eq!(std::fs::read(&dest).unwrap(), b"MZ old");
        assert!(!old.exists());
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn a_program_that_cannot_be_replaced_falls_back_and_says_so() {
        let r = root("swap-locked");
        let dest = r.join(APP_EXE);
        std::fs::write(&dest, b"MZ old").unwrap();
        // Read-only: like a running program, it can be renamed but not replaced
        let set_readonly = |p: &Path, on: bool| {
            let mut perm = std::fs::metadata(p).unwrap().permissions();
            perm.set_readonly(on);
            std::fs::set_permissions(p, perm).unwrap();
        };
        set_readonly(&dest, true);
        let mut steps = Vec::new();
        assert!(place(&dest, b"MZ new", &mut |s| steps.push(s.to_string())).unwrap());
        assert_eq!(steps, ["written", "kept", "moved aside", "renamed"]);
        assert_eq!(std::fs::read(&dest).unwrap(), b"MZ new");
        let old = dest.with_extension("exe.alt");
        assert_eq!(std::fs::read(&old).unwrap(), b"MZ old");
        set_readonly(&old, false);
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn the_setup_waits_for_the_updater_to_close_before_replacing_it() {
        let r = root("updater-wait");
        let places = Places::under(&r);
        let os = FakeOs::new();
        run(&os, &places, &PAYLOAD, &req(&places, Mode::Install, false))
            .0
            .unwrap();
        os.updater_checks.store(3, SeqCst);
        let started = Instant::now();
        run(
            &os,
            &places,
            &PAYLOAD,
            &req(&places, Mode::Reinstall, false),
        )
        .0
        .unwrap();
        assert_eq!(os.updater_checks.load(SeqCst), 0, "asked until it was gone");
        assert!(started.elapsed() >= Duration::from_millis(200));
        assert!(!interrupted(&places.default_dir));
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn deleting_data_removes_only_portius_files_also_from_the_old_folder() {
        let r = root("data");
        let places = Places::under(&r);
        let os = FakeOs::new();
        run(&os, &places, &PAYLOAD, &req(&places, Mode::Install, false))
            .0
            .unwrap();
        let data = places.data_dir.clone().unwrap();
        let old = places.old_data_dir.clone().unwrap();
        std::fs::create_dir_all(data.join("logs")).unwrap();
        std::fs::create_dir_all(&old).unwrap();
        for f in [
            "vault.stv",
            "vault.stv.bak",
            "vault.stv.bak.old-1",
            "bewegung-reduziert",
            "portius.lock",
            "draft-host.json",
            "logs\\a.stl",
            "own note.txt",
        ] {
            std::fs::write(data.join(f), "x").unwrap();
        }
        std::fs::write(old.join("vault.stv"), "old").unwrap();
        // Leftover of an update: must not keep the program folder alive
        let dir = places.default_dir.clone();
        std::fs::write(dir.join(UPDATER_EXE).with_extension("exe.alt"), "MZ").unwrap();
        uninstall(
            &os,
            &places,
            &Removal {
                dir: dir.clone(),
                remove_data: true,
            },
            &mut |_| {},
        )
        .unwrap();
        assert_eq!(
            names_in(&data),
            ["own note.txt"],
            "only the user's file stays"
        );
        assert!(!old.exists(), "old folder had only Portius files");
        assert!(!dir.exists(), "program folder is gone");
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn bad_target_folders_are_refused() {
        assert!(check_dir(Path::new("relative\\folder")).is_err());
        assert!(check_dir(Path::new("C:\\")).is_err());
        assert!(check_dir(Path::new("C:\\Windows\\Shease")).is_err());
        assert!(
            check_dir(Path::new("C:\\Program Files\\Portius"))
                .unwrap_err()
                .contains("admin rights")
        );
        assert!(check_dir(Path::new("C:\\Tools\\a|b")).is_err());
        assert!(check_dir(Path::new("D:\\Tools\\Portius")).is_ok());
    }

    #[test]
    fn uninstall_removes_everything_but_keeps_data_unless_asked() {
        let r = root("remove");
        let places = Places::under(&r);
        let os = FakeOs::new();
        run(&os, &places, &PAYLOAD, &req(&places, Mode::Install, true))
            .0
            .unwrap();
        let data = places.data_dir.clone().unwrap();
        std::fs::create_dir_all(&data).unwrap();
        std::fs::write(data.join("vault.stv"), "secret").unwrap();
        let dir = places.default_dir.clone();
        let mut events = Vec::new();
        uninstall(
            &os,
            &places,
            &Removal {
                dir: dir.clone(),
                remove_data: false,
            },
            &mut |e| events.push(e),
        )
        .unwrap();
        assert!(!dir.exists(), "empty folder is gone");
        assert!(!places.start_menu.as_ref().unwrap().join(SHORTCUT).exists());
        assert!(!places.desktop.as_ref().unwrap().join(SHORTCUT).exists());
        assert!(places.read_entry().is_none());
        assert!(data.join("vault.stv").is_file(), "data stays");
        let done: Vec<Phase> = events
            .iter()
            .filter(|e| e.state == State::Done)
            .map(|e| e.phase)
            .collect();
        assert_eq!(done, UNINSTALL_PHASES.to_vec());

        // Install again and this time remove the data too
        run(&os, &places, &PAYLOAD, &req(&places, Mode::Install, false))
            .0
            .unwrap();
        std::fs::write(dir.join("own note.txt"), "stays").unwrap();
        uninstall(
            &os,
            &places,
            &Removal {
                dir: dir.clone(),
                remove_data: true,
            },
            &mut |_| {},
        )
        .unwrap();
        assert!(!data.exists(), "data deleted");
        assert!(
            dir.join("own note.txt").is_file(),
            "other files stay, and so does the folder"
        );
        let _ = std::fs::remove_dir_all(&r);
    }

    #[test]
    fn uninstall_refuses_while_the_app_runs() {
        let r = root("busy");
        let places = Places::under(&r);
        let mut os = FakeOs::new();
        run(&os, &places, &PAYLOAD, &req(&places, Mode::Install, false))
            .0
            .unwrap();
        os.running = vec![7];
        let res = uninstall(
            &os,
            &places,
            &Removal {
                dir: places.default_dir.clone(),
                remove_data: false,
            },
            &mut |_| {},
        );
        assert!(res.is_err());
        assert!(
            places.default_dir.join(APP_EXE).is_file(),
            "nothing deleted"
        );
        let _ = std::fs::remove_dir_all(&r);
    }
}
