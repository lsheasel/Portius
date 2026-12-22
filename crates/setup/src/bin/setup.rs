//! Portius setup, carries the app, uninstaller and updater inside (see build.rs).
//! `--update`: started by the updater. `--after-app`: started by Portius while
//! it quits.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use portius_setup::flow::{Payload, RealOs};
use portius_setup::setup_app::SetupApp;
use portius_setup::system::Places;
use portius_setup::ui;

static APP: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/app.bin"));
static UNINSTALL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/uninstall.bin"));
static UPDATER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/updater.bin"));

/// Marker with the version: the updater uses it to spot newer setups.
#[used]
static VERSION_MARKER: &str = concat!("PORTIUS-SETUP", "-VERSION:", env!("CARGO_PKG_VERSION"), ";");

#[cfg(feature = "dev-tools")]
fn autopilot(app: SetupApp, out: std::path::PathBuf) -> portius_setup::autopilot::Auto<SetupApp> {
    use portius_setup::autopilot::{Action, Auto, Step};
    use portius_setup::setup_app::Screen;
    let always = |_: &SetupApp| true;
    let steps = vec![
        Step {
            after: 2.6,
            ready: always,
            action: Action::Shot("setup-1-welcome"),
        },
        Step {
            after: 0.0,
            ready: always,
            action: Action::Do(|a, ui| {
                a.pace = std::time::Duration::from_millis(420);
                a.open_after = false;
                a.start(ui);
            }),
        },
        Step {
            after: 1.4,
            ready: always,
            action: Action::Shot("setup-2-installing"),
        },
        Step {
            after: 0.0,
            ready: |a| a.screen == Screen::Done,
            action: Action::Do(|_, _| {}),
        },
        Step {
            after: 2.4,
            ready: always,
            action: Action::Shot("setup-3-done"),
        },
        Step {
            after: 0.2,
            ready: always,
            action: Action::Close,
        },
    ];
    Auto::new(app, |a, ui| a.ui(ui), steps, out)
}

fn main() -> eframe::Result {
    let payload = Payload {
        app: APP,
        uninstall: UNINSTALL,
        updater: UPDATER,
        version: env!("CARGO_PKG_VERSION"),
    };
    // The marker must stay in the binary
    std::hint::black_box(VERSION_MARKER);
    let auto = std::env::args().any(|a| a == "--update");
    // The updater later looks for new setups in the folder this setup came from
    let source = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        // Not the place where the app keeps its downloads
        .filter(|d| !d.ends_with(portius_core::store::UPDATE_DIR));
    let places = Places::detect();
    // Started by the updater: it closes right away, so wait for it
    let wait = std::time::Duration::from_secs(if auto { 10 } else { 0 });
    let _lock = match ui::guard(&places, wait) {
        Ok(lock) => lock,
        Err(shown) => return shown,
    };
    if std::env::args().any(|a| a == "--after-app")
        && let Some(e) = places.read_entry()
    {
        let app = e.dir.join(portius_setup::system::APP_EXE);
        for _ in 0..100 {
            if portius_setup::system::running(&app).is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
    eframe::run_native(
        "Portius Setup",
        ui::native_options("Portius Setup"),
        Box::new(move |cc| {
            ui::setup_context(&cc.egui_ctx)?;
            let app = SetupApp::new(payload, places, Arc::new(RealOs), auto, source);
            #[cfg(feature = "dev-tools")]
            if let Some(out) = portius_setup::autopilot::out_dir() {
                return Ok(Box::new(autopilot(app, out)));
            }
            Ok(Box::new(app))
        }),
    )
}
