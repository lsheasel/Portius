//! Portius uninstaller. First copies itself to a temp folder and runs from
//! there so the program folder can be emptied completely; at the end the
//! copy deletes itself.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::sync::Arc;

use portius_setup::flow::RealOs;
use portius_setup::system::{self, Places};
use portius_setup::ui;
use portius_setup::uninstall_app::UninstallApp;

#[cfg(feature = "dev-tools")]
fn autopilot(app: UninstallApp, out: PathBuf) -> portius_setup::autopilot::Auto<UninstallApp> {
    use portius_setup::autopilot::{Action, Auto, Step};
    use portius_setup::uninstall_app::Screen;
    let always = |_: &UninstallApp| true;
    let steps = vec![
        Step {
            after: 2.6,
            ready: always,
            action: Action::Shot("uninstall-1-confirm"),
        },
        Step {
            after: 0.0,
            ready: always,
            action: Action::Do(|a, ui| {
                a.pace = std::time::Duration::from_millis(420);
                a.start(ui);
            }),
        },
        Step {
            after: 1.6,
            ready: always,
            action: Action::Shot("uninstall-2-running"),
        },
        Step {
            after: 0.0,
            ready: |a| a.screen == Screen::Done,
            action: Action::Do(|_, _| {}),
        },
        Step {
            after: 2.4,
            ready: always,
            action: Action::Shot("uninstall-3-done"),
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
    let args: Vec<String> = std::env::args().collect();
    let places = Places::detect();
    let me = std::env::current_exe().ok();
    let from = args
        .iter()
        .position(|a| a == "--from")
        .and_then(|i| args.get(i + 1))
        .map(PathBuf::from);
    let relocated = args.iter().any(|a| a == "--relocated");
    // Program folder: as passed, else our own, else from the entry
    let dir = from
        .or_else(|| {
            me.as_ref()
                .and_then(|p| p.parent())
                .filter(|d| d.join(system::APP_EXE).is_file())
                .map(|d| d.to_path_buf())
        })
        .or_else(|| places.read_entry().map(|e| e.dir))
        .unwrap_or_else(|| places.default_dir.clone());

    if !relocated && let Some(me) = &me {
        let copy =
            std::env::temp_dir().join(format!("portius-deinstallation-{}.exe", std::process::id()));
        if std::fs::copy(me, &copy).is_ok() {
            let d = dir.display().to_string();
            if system::launch(&copy, &["--relocated", "--from", &d]).is_ok() {
                return Ok(());
            }
        }
    }

    let _lock = match ui::guard(&places, std::time::Duration::ZERO) {
        Ok(lock) => lock,
        Err(shown) => return shown,
    };
    let result = eframe::run_native(
        "Uninstall Portius",
        ui::native_options("Uninstall Portius"),
        Box::new(move |cc| {
            ui::setup_context(&cc.egui_ctx)?;
            let app = UninstallApp::new(places, Arc::new(RealOs), dir);
            #[cfg(feature = "dev-tools")]
            if let Some(out) = portius_setup::autopilot::out_dir() {
                return Ok(Box::new(autopilot(app, out)));
            }
            Ok(Box::new(app))
        }),
    );
    if relocated && let Some(me) = &me {
        system::delete_after_exit(me);
    }
    result
}
