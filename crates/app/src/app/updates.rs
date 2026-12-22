//! Updates from the app's side. Portius looks on GitHub (see `release`) and, if
//! installed by the setup, also in the update folder. If a newer version is
//! there, a button at the top right installs it.

use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, channel};

use super::Workspace;
use super::release::Install;
use eframe::egui;
use portius_core::update::{Found, Manifest, compare_versions, find_newer, read_setup};

/// Looks at the files again this often, so a setup that was removed or
/// replaced in the meantime does not stay on offer.
const RECHECK_SECS: f64 = 300.0;
/// How often GitHub is asked, and how soon again after an error.
const GITHUB_SECS: f64 = 6.0 * 3600.0;
const GITHUB_RETRY_SECS: f64 = 3600.0;

const VERSION: &str = env!("CARGO_PKG_VERSION");

/// Result of one look.
#[derive(Default)]
pub(super) struct Checked {
    found: Option<Found>,
    /// GitHub was asked and this went wrong
    error: Option<String>,
}

pub(super) struct Updates {
    /// Program folder of the installed app (None in development and tests)
    pub install_dir: Option<PathBuf>,
    pub install: Option<Install>,
    pub found: Option<Found>,
    rx: Option<Receiver<Checked>>,
    /// Next look at the files and at GitHub (UI time)
    next: f64,
    github_next: f64,
    /// Asked for by the user: tell the result
    manual: bool,
    /// Install this once Portius has quit
    pub on_exit: Option<Found>,
}

impl Updates {
    pub(super) fn new() -> Self {
        Self {
            install_dir: install_dir(),
            install: Install::detect(),
            found: None,
            rx: None,
            next: 0.0,
            github_next: 0.0,
            manual: false,
            on_exit: None,
        }
    }

    /// "Check now"
    pub(super) fn check(&mut self) {
        self.manual = true;
        self.next = 0.0;
        self.github_next = 0.0;
    }

    pub(super) fn checking(&self) -> bool {
        self.manual
    }
}

/// Program folder of the installed app (None in development and tests).
fn install_dir() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    Manifest::read(&dir).map(|_| dir)
}

/// The updater next to the app, if there is one.
pub(super) fn updater_exe(dir: &Path) -> Option<PathBuf> {
    let p = dir.join("updater.exe");
    p.is_file().then_some(p)
}

/// Looks in the update folder, on GitHub if `github`, and at what was
/// downloaded earlier.
fn look(
    program: Option<&Path>,
    install: Option<&Install>,
    downloads: &Path,
    github: bool,
) -> Checked {
    let mut out = Checked::default();
    if let Some(m) = program.and_then(Manifest::read)
        && let Some(source) = m.source.filter(|s| s.is_dir())
    {
        out.found = find_newer(&source, &m.version);
    }
    if let Some(install) = install {
        if github {
            out.error = install.fetch(downloads, VERSION).err();
        }
        let ready = install.downloaded(downloads, VERSION);
        if ready.is_none() && downloads.is_dir() && !github {
            // Installed in the meantime
            let _ = std::fs::remove_dir_all(downloads);
        }
        out.found = [out.found, ready]
            .into_iter()
            .flatten()
            .max_by(|a, b| compare_versions(&a.version, &b.version));
    }
    out
}

/// The found file is still there. A setup also has to pass the check again.
fn still_valid(found: &Found) -> bool {
    if found.path.extension().is_some_and(|e| e == "exe") {
        return read_setup(&found.path).as_deref() == Some(found.version.as_str());
    }
    found.path.is_file()
}

impl Workspace {
    /// Quietly looks for a newer version after unlocking and now and then.
    pub(super) fn pump_updates(&mut self, ctx: &egui::Context) {
        let Some(data_dir) = &self.log_dir else {
            return; // set on the first frame
        };
        let now = ctx.input(|i| i.time);
        let u = &mut self.updates;
        if u.install_dir.is_none() && u.install.is_none() {
            return;
        }
        if u.rx.is_none() && now >= u.next {
            let github = now >= u.github_next && (self.data.settings.auto_update || u.manual);
            if github {
                u.github_next = now + GITHUB_SECS;
            }
            u.next = now + RECHECK_SECS;
            let downloads = data_dir.join(portius_core::store::UPDATE_DIR);
            let (program, install) = (u.install_dir.clone(), u.install.clone());
            let ctx = ctx.clone();
            let (tx, rx) = channel();
            std::thread::spawn(move || {
                let _ = tx.send(look(
                    program.as_deref(),
                    install.as_ref(),
                    &downloads,
                    github,
                ));
                ctx.request_repaint();
            });
            u.rx = Some(rx);
        }
        let mut tell = None;
        if let Some(rx) = &u.rx
            && let Ok(result) = rx.try_recv()
        {
            u.rx = None;
            if result.error.is_some() {
                u.github_next = now + GITHUB_RETRY_SECS;
            }
            // A look that was already running when the user asked does not count
            if u.manual && u.github_next > now {
                u.manual = false;
                tell = Some(match (&result.found, result.error) {
                    (Some(f), _) => (format!("Portius {} is ready to install.", f.version), true),
                    (None, Some(e)) => (format!("Could not look for updates: {e}"), false),
                    (None, None) => ("Portius is up to date.".to_owned(), true),
                });
            }
            u.found = result.found;
        }
        let wait = (u.next - now).max(1.0);
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(wait));
        if let Some((text, good)) = tell {
            self.toast(ctx, text, good);
        }
    }

    /// "Update to x": quits (asking first if something is open), installs and
    /// opens Portius again. Only for a file that is still there and intact.
    pub(super) fn start_update(&mut self, ctx: &egui::Context) {
        let Some(found) = self.updates.found.clone() else {
            return;
        };
        if !still_valid(&found) {
            self.updates.found = None;
            self.updates.next = 0.0;
            self.updates.github_next = 0.0;
            self.toast(
                ctx,
                format!(
                    "The setup for {} is gone or damaged. Looking again.",
                    found.version
                ),
                false,
            );
            return;
        }
        let install = self.updates.install.clone().unwrap_or(Install::Setup);
        if let Err(e) = install.ready(&found.path) {
            self.toast(ctx, e, false);
            return;
        }
        self.updates.on_exit = Some(found);
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    /// The very last thing before the process ends.
    pub(super) fn install_on_exit(&mut self) {
        if let Some(found) = self.updates.on_exit.take() {
            let install = self.updates.install.clone().unwrap_or(Install::Setup);
            if let Err(e) = install.start(&found.path) {
                let e = portius_ssh::io_text(&e);
                crate::platform::message_box(
                    &format!("The update could not be started.\n\n{e}"),
                    true,
                );
            }
        }
    }
}

/// Starts the updater (its own window) for another update folder.
pub(super) fn start_updater(dir: &Path) -> Result<(), String> {
    let exe = updater_exe(dir).ok_or("The updater is missing from the program folder.")?;
    std::process::Command::new(&exe)
        .current_dir(dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not start the updater: {}", portius_ssh::io_text(&e)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_newer_setup_in_the_source_folder_is_reported() {
        let base = std::env::temp_dir().join(format!(
            "portius-app-update-{}",
            portius_core::model::Id::new().as_str()
        ));
        let dir = base.join("app");
        let src = base.join("builds");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::create_dir_all(&src).unwrap();
        Manifest {
            version: "0.2.0".into(),
            source: Some(src.clone()),
            desktop_shortcut: false,
        }
        .write(&dir)
        .unwrap();
        std::fs::write(
            src.join("Portius Setup 0.3.0.exe"),
            portius_core::update::fake_setup("0.3.0"),
        )
        .unwrap();
        let downloads = base.join("updates");
        let found = look(Some(&dir), None, &downloads, false).found.unwrap();
        assert_eq!(found.version, "0.3.0");
        // A newer download wins, an outdated one is cleared away
        std::fs::create_dir_all(&downloads).unwrap();
        std::fs::write(
            downloads.join("Portius-Setup-9.0.0.exe"),
            portius_core::update::fake_setup("9.0.0"),
        )
        .unwrap();
        let both = || look(Some(&dir), Some(&Install::Setup), &downloads, false).found;
        assert_eq!(both().unwrap().version, "9.0.0");
        std::fs::rename(
            downloads.join("Portius-Setup-9.0.0.exe"),
            downloads.join("Portius-Setup-0.0.1.exe"),
        )
        .unwrap();
        assert_eq!(both().unwrap().version, "0.3.0");
        assert!(!downloads.exists());
        assert!(updater_exe(&dir).is_none());
        assert!(start_updater(&dir).is_err());
        assert!(install_dir().is_none(), "never installed in tests");
        let _ = std::fs::remove_dir_all(&base);
    }
}
