//! Portius updater: looks in the update folder for a newer setup and
//! starts it in update mode.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::sync::Arc;

use portius_core::update::Manifest;
use portius_setup::flow::RealOs;
use portius_setup::system::Places;
use portius_setup::ui;
use portius_setup::updater_app::UpdaterApp;

fn main() -> eframe::Result {
    let places = Places::detect();
    let _lock = match ui::guard(&places, std::time::Duration::ZERO) {
        Ok(lock) => lock,
        Err(shown) => return shown,
    };
    // Our own folder if Portius is installed there, else from the entry
    let dir = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(|d| d.to_path_buf()))
        .filter(|d| Manifest::read(d).is_some())
        .or_else(|| places.read_entry().map(|e| e.dir))
        .unwrap_or_else(|| places.default_dir.clone());
    eframe::run_native(
        "Portius Updater",
        ui::native_options("Portius Updater"),
        Box::new(move |cc| {
            ui::setup_context(&cc.egui_ctx)?;
            let app = UpdaterApp::new(Arc::new(RealOs), dir);
            #[cfg(feature = "dev-tools")]
            if let Some(out) = portius_setup::autopilot::out_dir() {
                use portius_setup::autopilot::{Action, Auto, Step};
                use portius_setup::updater_app::Screen;
                let always = |_: &UpdaterApp| true;
                let steps = vec![
                    Step {
                        after: 0.5,
                        ready: always,
                        action: Action::Shot("updater-1-checking"),
                    },
                    Step {
                        after: 0.0,
                        ready: |a| a.screen != Screen::Checking,
                        action: Action::Do(|_, _| {}),
                    },
                    Step {
                        after: 2.6,
                        ready: always,
                        action: Action::Shot("updater-2-result"),
                    },
                    Step {
                        after: 0.2,
                        ready: always,
                        action: Action::Close,
                    },
                ];
                return Ok(Box::new(Auto::new(app, |a, ui| a.ui(ui), steps, out)));
            }
            Ok(Box::new(app))
        }),
    )
}
