//! UI tests without a window: buttons come from the AccessKit tree and are
//! clicked in place with made-up input. Windows is faked, and everything
//! lands in a trial-run folder.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{
    self, Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Role, ViewportCommand, ViewportId,
    pos2, vec2,
};
use portius_core::update::{Manifest, fake_setup};

use crate::flow::{self, Mode, Os, Payload, Request};
use crate::setup_app::{self, SetupApp};
use crate::system::{APP_EXE, Places, UNINSTALL_EXE, UPDATER_EXE};
use crate::uninstall_app::{self, UninstallApp};
use crate::updater_app::{self, UpdaterApp};
use crate::{theme, ui};

const DT: f64 = 1.0 / 60.0;

#[derive(Default)]
struct FakeOs {
    running: Mutex<Vec<u32>>,
    closed: Mutex<Vec<u32>>,
    launched: Mutex<Vec<(PathBuf, Vec<String>)>>,
    /// Programs that fail to start
    broken: Mutex<Vec<PathBuf>>,
}

impl Os for FakeOs {
    fn running(&self, _: &Path) -> Vec<u32> {
        self.running.lock().unwrap().clone()
    }
    fn shortcut(&self, lnk: &Path, _: &Path, _: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(lnk.parent().unwrap())?;
        std::fs::write(lnk, "lnk")
    }
    fn close(&self, pid: u32) {
        self.closed.lock().unwrap().push(pid);
        self.running.lock().unwrap().clear();
    }
    fn launch(&self, exe: &Path, args: &[&str]) -> std::io::Result<()> {
        if self.broken.lock().unwrap().iter().any(|b| b == exe) {
            return Err(std::io::Error::other("not a valid program"));
        }
        self.launched.lock().unwrap().push((
            exe.to_path_buf(),
            args.iter().map(|a| a.to_string()).collect(),
        ));
        Ok(())
    }
}

const PAYLOAD: Payload = Payload {
    app: b"MZ app new",
    uninstall: b"MZ uninstall",
    updater: b"MZ updater",
    version: "0.3.0",
};

#[derive(Clone, Debug)]
struct Node {
    role: Role,
    label: String,
    value: String,
    rect: Rect,
}

trait Screen {
    fn draw(&mut self, ui: &mut egui::Ui);
}
impl Screen for SetupApp {
    fn draw(&mut self, ui: &mut egui::Ui) {
        self.ui(ui)
    }
}
impl Screen for UninstallApp {
    fn draw(&mut self, ui: &mut egui::Ui) {
        self.ui(ui)
    }
}
impl Screen for ui::BusyApp {
    fn draw(&mut self, ui: &mut egui::Ui) {
        self.ui(ui)
    }
}
impl Screen for UpdaterApp {
    fn draw(&mut self, ui: &mut egui::Ui) {
        self.ui(ui)
    }
}

struct Harness<A: Screen> {
    ctx: egui::Context,
    app: A,
    time: f64,
    events: Vec<Event>,
    nodes: Vec<Node>,
    commands: Vec<ViewportCommand>,
}

impl<A: Screen> Harness<A> {
    fn new(app: A) -> Self {
        let ctx = egui::Context::default();
        ui::setup_context(&ctx).expect("fonts");
        ctx.enable_accesskit();
        let mut h = Self {
            ctx,
            app,
            time: 0.0,
            events: Vec::new(),
            nodes: Vec::new(),
            commands: Vec::new(),
        };
        h.settle();
        h
    }

    fn frame(&mut self) {
        self.time += DT;
        let input = RawInput {
            screen_rect: Some(Rect::from_min_size(
                Pos2::ZERO,
                vec2(ui::WINDOW[0], ui::WINDOW[1]),
            )),
            time: Some(self.time),
            predicted_dt: DT as f32,
            focused: true,
            events: std::mem::take(&mut self.events),
            ..Default::default()
        };
        let app = &mut self.app;
        let mut out = self.ctx.run_ui(input, |ui| app.draw(ui));
        if let Some(vp) = out.viewport_output.get(&ViewportId::ROOT) {
            self.commands.extend(vp.commands.iter().cloned());
        }
        self.nodes = out
            .platform_output
            .accesskit_update
            .take()
            .map(|u| {
                u.nodes
                    .into_iter()
                    .filter_map(|(_, n)| {
                        let b = n.bounds()?;
                        Some(Node {
                            role: n.role(),
                            label: n.label().unwrap_or_default().to_owned(),
                            value: n.value().unwrap_or_default().to_owned(),
                            rect: Rect::from_min_max(
                                pos2(b.x0 as f32, b.y0 as f32),
                                pos2(b.x1 as f32, b.y1 as f32),
                            ),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        out.textures_delta.clear();
    }

    /// About two seconds: all entrances are done.
    fn settle(&mut self) {
        for _ in 0..120 {
            self.frame();
        }
    }

    fn wait(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..1500 {
            self.frame();
            if done(self) {
                self.settle();
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("Timed out: {what}");
    }

    fn button(&self, label: &str) -> Node {
        self.nodes
            .iter()
            .find(|n| n.role == Role::Button && n.label == label)
            .cloned()
            .unwrap_or_else(|| {
                let all: Vec<String> = self
                    .nodes
                    .iter()
                    .map(|n| format!("{:?} {}", n.role, n.label))
                    .collect();
                panic!("Button {label:?} missing. Present: {all:#?}")
            })
    }

    fn has_button(&self, label: &str) -> bool {
        self.nodes
            .iter()
            .any(|n| n.role == Role::Button && n.label == label)
    }

    fn shows(&self, text: &str) -> bool {
        self.nodes
            .iter()
            .any(|n| n.label.contains(text) || n.value.contains(text))
    }

    fn click_at(&mut self, pos: Pos2) {
        self.events.push(Event::PointerMoved(pos));
        self.frame();
        for pressed in [true, false] {
            self.events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
            self.frame();
        }
        self.settle();
    }

    fn click(&mut self, label: &str) {
        let n = self.button(label);
        self.click_at(n.rect.center());
    }

    fn click_switch(&mut self, label: &str) {
        let n = self
            .nodes
            .iter()
            .find(|n| n.role == Role::CheckBox && n.label == label)
            .cloned()
            .unwrap_or_else(|| panic!("Switch {label:?} missing"));
        self.click_at(n.rect.center());
    }

    fn closed(&self) -> bool {
        self.commands
            .iter()
            .any(|c| matches!(c, ViewportCommand::Close))
    }

    /// Every button lies fully inside the window, is big enough and overlaps no other.
    fn check_layout(&self, screen: &str) {
        let window = Rect::from_min_size(Pos2::ZERO, vec2(ui::WINDOW[0], ui::WINDOW[1]));
        let buttons: Vec<&Node> = self
            .nodes
            .iter()
            .filter(|n| n.role == Role::Button)
            .collect();
        assert!(!buttons.is_empty(), "{screen}: no buttons");
        for b in &buttons {
            assert!(
                window.expand(0.5).contains_rect(b.rect),
                "{screen}: {:?} sticks out: {:?}",
                b.label,
                b.rect
            );
            assert!(
                b.rect.width().min(b.rect.height()) >= 16.0,
                "{screen}: {:?} too small",
                b.label
            );
        }
        for (i, a) in buttons.iter().enumerate() {
            for b in &buttons[i + 1..] {
                let o = a.rect.intersect(b.rect);
                assert!(
                    o.width() <= 0.5 || o.height() <= 0.5,
                    "{screen}: {:?} and {:?} overlap",
                    a.label,
                    b.label
                );
            }
        }
    }
}

fn root(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "portius-setup-ui-{name}-{}",
        portius_core::model::Id::new().as_str()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn installed(places: &Places, version: &'static str, source: Option<PathBuf>) {
    let p = Payload {
        version,
        app: b"MZ app old",
        ..PAYLOAD
    };
    let req = Request {
        dir: places.default_dir.clone(),
        desktop: true,
        source,
        mode: Mode::Install,
    };
    flow::install(&FakeOs::default(), places, &p, &req, &mut |_| {}).unwrap();
}

#[test]
fn a_fresh_install_runs_all_steps_and_opens_the_app() {
    let r = root("fresh");
    let places = Places::under(&r);
    let os = Arc::new(FakeOs::default());
    let app = SetupApp::new(
        PAYLOAD,
        places.clone(),
        os.clone(),
        false,
        Some(r.join("source")),
    );
    let mut h = Harness::new(app);
    assert_eq!(h.app.mode, Mode::Install);
    assert!(h.shows("Welcome to Portius"));
    h.check_layout("Welcome");
    h.click_switch("Desktop shortcut");
    assert!(!h.app.desktop);
    h.click("Install");
    h.wait("done", |h| h.app.screen == setup_app::Screen::Done);
    assert!(h.shows("Portius is ready."));
    h.check_layout("Done");
    let dir = &places.default_dir;
    for f in [APP_EXE, UNINSTALL_EXE, UPDATER_EXE] {
        assert!(dir.join(f).is_file(), "{f}");
    }
    assert!(
        !places
            .desktop
            .as_ref()
            .unwrap()
            .join(crate::system::SHORTCUT)
            .exists(),
        "no desktop shortcut"
    );
    assert_eq!(Manifest::read(dir).unwrap().source, Some(r.join("source")));
    h.click("Done");
    assert_eq!(
        os.launched.lock().unwrap()[0].0,
        dir.join(APP_EXE),
        "app opened"
    );
    assert!(h.closed());
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn an_installed_older_version_is_offered_as_update_and_the_updater_runs_it_unattended() {
    let r = root("update");
    let places = Places::under(&r);
    installed(&places, "0.2.0", None);
    let os = Arc::new(FakeOs::default());
    let h = Harness::new(SetupApp::new(
        PAYLOAD,
        places.clone(),
        os.clone(),
        false,
        None,
    ));
    assert_eq!(h.app.mode, Mode::Update);
    assert!(h.has_button("Update to 0.3.0"));
    assert!(h.shows("Version 0.2.0 is installed"));

    // Started by the updater: runs to the end without a click, then the app opens
    let mut h = Harness::new(SetupApp::new(
        PAYLOAD,
        places.clone(),
        os.clone(),
        true,
        None,
    ));
    h.wait("done", |h| h.app.screen == setup_app::Screen::Done);
    h.wait("app opened", |h| h.closed());
    assert_eq!(
        std::fs::read(places.default_dir.join(APP_EXE)).unwrap(),
        b"MZ app new"
    );
    assert_eq!(os.launched.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_running_app_is_asked_to_close_first() {
    let r = root("open");
    let places = Places::under(&r);
    installed(&places, "0.2.0", None);
    let os = Arc::new(FakeOs::default());
    os.running.lock().unwrap().push(4242);
    let mut h = Harness::new(SetupApp::new(
        PAYLOAD,
        places.clone(),
        os.clone(),
        false,
        None,
    ));
    h.click("Update to 0.3.0");
    assert_eq!(h.app.screen, setup_app::Screen::AppOpen);
    assert!(h.shows("Portius is open"));
    h.check_layout("App open");
    h.click("Close app and continue");
    assert_eq!(*os.closed.lock().unwrap(), vec![4242]);
    h.wait("done", |h| h.app.screen == setup_app::Screen::Done);
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn an_empty_setup_cannot_install_and_bad_folders_are_refused() {
    let r = root("empty");
    let places = Places::under(&r);
    let empty = Payload {
        app: b"",
        ..PAYLOAD
    };
    let os = Arc::new(FakeOs::default());
    let mut h = Harness::new(SetupApp::new(
        empty,
        places.clone(),
        os.clone(),
        false,
        None,
    ));
    assert!(h.shows("does not contain the app"));
    h.click("Install");
    assert_eq!(
        h.app.screen,
        setup_app::Screen::Welcome,
        "button is disabled"
    );

    let mut h = Harness::new(SetupApp::new(PAYLOAD, places, os, false, None));
    h.app.dir = "C:\\Windows\\Shease".into();
    h.frame();
    h.click("Install");
    assert!(h.app.error.as_deref().unwrap().contains("Windows folder"));
    assert!(h.shows("Windows folder"));
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn uninstall_asks_removes_and_keeps_data_unless_chosen() {
    let r = root("uninstall");
    let places = Places::under(&r);
    installed(&places, "0.3.0", None);
    let data = places.data_dir.clone().unwrap();
    std::fs::create_dir_all(&data).unwrap();
    std::fs::write(data.join("vault.stv"), "x").unwrap();
    let os = Arc::new(FakeOs::default());
    let mut h = Harness::new(UninstallApp::new(
        places.clone(),
        os.clone(),
        places.default_dir.clone(),
    ));
    assert!(h.shows("Uninstall Portius?"));
    h.check_layout("Uninstall?");
    h.click_switch("Also delete vault, logs and settings");
    assert!(h.shows("can't be undone"));
    h.click_switch("Also delete vault, logs and settings");
    h.click("Uninstall");
    h.wait("done", |h| h.app.screen == uninstall_app::Screen::Done);
    assert!(h.shows("Portius is uninstalled."));
    h.check_layout("Uninstalled");
    assert!(!places.default_dir.exists());
    assert!(places.read_entry().is_none());
    assert!(data.join("vault.stv").is_file(), "data stays");
    h.click("Close");
    assert!(h.closed());
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn updater_finds_a_newer_setup_and_starts_it() {
    let r = root("updater");
    let places = Places::under(&r);
    let source = r.join("builds");
    std::fs::create_dir_all(&source).unwrap();
    installed(&places, "0.2.0", Some(source.clone()));
    std::fs::write(source.join("Portius Setup 0.2.0.exe"), fake_setup("0.2.0")).unwrap();
    let new = source.join("Portius Setup 0.3.0.exe");
    std::fs::write(&new, fake_setup("0.3.0")).unwrap();
    let os = Arc::new(FakeOs::default());
    let mut h = Harness::new(UpdaterApp::new(os.clone(), places.default_dir.clone()));
    h.wait("found", |h| {
        matches!(h.app.screen, updater_app::Screen::Found(_))
    });
    assert!(h.shows("Version 0.3.0 is here"));
    h.check_layout("Update found");
    h.click("Update now");
    let l = os.launched.lock().unwrap().clone();
    assert_eq!(l[0].0, new);
    assert_eq!(l[0].1, vec!["--update".to_string()]);
    assert_eq!(h.app.screen, updater_app::Screen::Starting);
    h.wait("closes", |h| h.closed());
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn updater_says_when_everything_is_current_and_lets_the_folder_be_changed() {
    let r = root("up to date");
    let places = Places::under(&r);
    let source = r.join("builds");
    std::fs::create_dir_all(&source).unwrap();
    installed(&places, "0.3.0", Some(source.clone()));
    let os = Arc::new(FakeOs::default());
    let mut h = Harness::new(UpdaterApp::new(os.clone(), places.default_dir.clone()));
    h.wait("up to date", |h| {
        h.app.screen == updater_app::Screen::UpToDate
    });
    assert!(h.shows("You're up to date"));
    h.check_layout("Up to date");
    // Another folder with a newer setup
    let other = r.join("other");
    std::fs::create_dir_all(&other).unwrap();
    std::fs::write(other.join("Portius Setup 0.4.0.exe"), fake_setup("0.4.0")).unwrap();
    h.click("Change folder");
    h.app.source_input = other.display().to_string();
    h.frame();
    h.click("Apply");
    h.wait("found", |h| {
        matches!(h.app.screen, updater_app::Screen::Found(_))
    });
    assert_eq!(
        Manifest::read(&places.default_dir).unwrap().source,
        Some(other)
    );
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_setup_that_fails_to_start_is_reported_and_the_next_one_is_offered() {
    let r = root("updater-broken");
    let places = Places::under(&r);
    let source = r.join("builds");
    std::fs::create_dir_all(&source).unwrap();
    installed(&places, "0.2.0", Some(source.clone()));
    let broken = source.join("Portius Setup 0.4.0.exe");
    std::fs::write(&broken, fake_setup("0.4.0")).unwrap();
    let good = source.join("Portius Setup 0.3.0.exe");
    std::fs::write(&good, fake_setup("0.3.0")).unwrap();
    // Half copied: never offered
    let half = fake_setup("0.5.0");
    std::fs::write(
        source.join("Portius Setup 0.5.0.exe"),
        &half[..half.len() - 3],
    )
    .unwrap();
    let os = Arc::new(FakeOs::default());
    os.broken.lock().unwrap().push(broken.clone());
    let mut h = Harness::new(UpdaterApp::new(os.clone(), places.default_dir.clone()));
    h.wait("found", |h| {
        matches!(h.app.screen, updater_app::Screen::Found(_))
    });
    assert!(h.shows("Version 0.4.0 is here"), "0.5.0 is incomplete");
    h.click("Update now");
    assert!(matches!(h.app.screen, updater_app::Screen::StartFailed(_)));
    assert!(h.shows("Could not start the update"));
    assert!(h.shows("not a valid program"));
    assert!(!h.shows("up to date"), "no contradicting message");
    assert!(!h.closed());
    h.check_layout("Start failed");
    h.click("Try 0.3.0");
    assert!(h.shows("Version 0.3.0 is here"));
    h.click("Update now");
    assert_eq!(os.launched.lock().unwrap()[0].0, good);
    assert!(h.closed(), "closes at once so the setup can replace it");

    // Nothing left to try: search again or close
    let os = Arc::new(FakeOs::default());
    os.broken.lock().unwrap().extend([broken, good]);
    let mut h = Harness::new(UpdaterApp::new(os, places.default_dir.clone()));
    h.wait("found", |h| {
        matches!(h.app.screen, updater_app::Screen::Found(_))
    });
    h.click("Update now");
    h.click("Try 0.3.0");
    h.click("Update now");
    assert!(h.shows("Could not start the update"));
    assert!(h.has_button("Search again") && h.has_button("Close"));
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn an_older_setup_warns_that_it_may_not_open_a_newer_vault() {
    let r = root("downgrade");
    let places = Places::under(&r);
    installed(&places, "0.4.0", None);
    let h = Harness::new(SetupApp::new(
        PAYLOAD,
        places.clone(),
        Arc::new(FakeOs::default()),
        false,
        None,
    ));
    assert_eq!(h.app.mode, Mode::Downgrade);
    assert!(h.has_button("Install 0.3.0 anyway"));
    assert!(h.shows("0.3.0 will refuse to open it"));
    h.check_layout("Downgrade");
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn an_interrupted_update_is_offered_as_a_repair() {
    let r = root("repair");
    let places = Places::under(&r);
    installed(&places, "0.3.0", None);
    let app = places.default_dir.join(APP_EXE);
    // Power loss between the two renames: no portius.exe at all
    std::fs::rename(&app, app.with_extension("exe.alt")).unwrap();
    let os = Arc::new(FakeOs::default());
    let mut h = Harness::new(SetupApp::new(PAYLOAD, places.clone(), os, false, None));
    assert!(h.app.repair);
    assert_eq!(h.app.mode, Mode::Reinstall, "still counts as installed");
    assert!(h.shows("Let's repair Portius"));
    h.check_layout("Repair");
    h.click("Repair");
    h.wait("done", |h| h.app.screen == setup_app::Screen::Done);
    assert_eq!(std::fs::read(&app).unwrap(), b"MZ app new");
    assert!(!flow::interrupted(&places.default_dir));
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn a_second_setup_says_another_one_is_running_and_closes() {
    let r = root("busy");
    let places = Places::under(&r);
    let _first = ui::guard(&places, Duration::ZERO)
        .ok()
        .flatten()
        .expect("the first one gets the lock");
    // The second one would now show the busy screen instead of its own
    assert!(
        crate::system::SetupLock::acquire(&places.lock_file, Duration::ZERO)
            .unwrap()
            .is_none()
    );
    let mut h = Harness::new(ui::BusyApp::default());
    assert!(h.shows("Already running"));
    assert!(h.shows("Another Portius setup or uninstaller is already running"));
    h.check_layout("Busy");
    h.click("Close");
    assert!(h.closed());
    let _ = std::fs::remove_dir_all(&r);
}

#[test]
fn updater_without_installation_says_so() {
    let r = root("none");
    let os = Arc::new(FakeOs::default());
    let h = Harness::new(UpdaterApp::new(os, r.join("nothing")));
    assert_eq!(h.app.screen, updater_app::Screen::NotInstalled);
    assert!(h.shows("Not installed"));
    let _ = std::fs::remove_dir_all(&r);
    let _ = theme::bg();
}
