//! Portius: local SSH client.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod anim;
mod app;
mod icons;
mod local_pty;
mod logo;
mod logo_raster;
mod os_logos;
mod platform;
mod serial;
mod suggest;
mod terminal;
mod theme;
mod themes;
mod titlebar;
mod widgets;
#[cfg(test)]
mod winres;

use portius_core::crypto::KdfParams;
use portius_core::store::{InstanceLock, StoreError, VaultStore, data_dir};
use std::path::Path;

/// Start position of the window as "x,y" (e.g. for a specific monitor).
const WINDOW_POS_ENV: &str = "PORTIUS_WINDOW_POS";

/// Reads "x,y" as integers; anything else is ignored.
fn parse_pos(s: &str) -> Option<[f32; 2]> {
    let (x, y) = s.trim().split_once(',')?;
    let x: i32 = x.trim().parse().ok()?;
    let y: i32 = y.trim().parse().ok()?;
    let ok = |v: i32| (-20_000..=20_000).contains(&v);
    (ok(x) && ok(y)).then_some([x as f32, y as f32])
}

/// Tests and recordings only: faster but valid Argon2 parameters.
const FAST_KDF_ENV: &str = "PORTIUS_TEST_FAST_KDF";

/// Whether this start may use the data folder.
enum Start {
    /// Held for the life of the process
    Run(InstanceLock),
    AlreadyRunning,
    Failed(String),
}

fn claim(dir: &Path) -> Start {
    match InstanceLock::acquire(dir) {
        Ok(lock) => Start::Run(lock),
        Err(StoreError::AlreadyRunning) => Start::AlreadyRunning,
        Err(e) => Start::Failed(format!("Portius cannot use its data folder.\n\n{e}")),
    }
}

fn main() -> eframe::Result {
    let dir = match data_dir() {
        Ok(d) => d,
        Err(e) => {
            platform::message_box(
                &format!("Portius cannot find its data folder.\n\n{e}"),
                true,
            );
            std::process::exit(2);
        }
    };
    let _instance = match claim(&dir) {
        Start::Run(lock) => lock,
        Start::AlreadyRunning => {
            if !platform::show_running_window() {
                platform::message_box("Portius is already running.", false);
            }
            return Ok(());
        }
        Start::Failed(text) => {
            platform::message_box(&text, true);
            std::process::exit(2);
        }
    };
    let store = VaultStore::in_dir(&dir);
    let kdf = if std::env::var_os(FAST_KDF_ENV).is_some() {
        KdfParams::MINIMUM
    } else {
        KdfParams::DEFAULT
    };

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_name("portius-net")
        .build()
        .expect("tokio runtime");
    let handle = rt.handle().clone();
    std::thread::Builder::new()
        .name("portius-net".into())
        .spawn(move || rt.block_on(std::future::pending::<()>()))
        .expect("network thread");

    let mut viewport = eframe::egui::ViewportBuilder::default();
    if let Some(pos) = std::env::var(WINDOW_POS_ENV)
        .ok()
        .as_deref()
        .and_then(parse_pos)
    {
        viewport = viewport.with_position(pos);
    }
    // macOS keeps its own window buttons, above our tab bar
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_title_shown(false)
        .with_titlebar_shown(false);
    // Custom title bar: the tab bar handles dragging and the window buttons
    #[cfg(not(target_os = "macos"))]
    let viewport = viewport.with_decorations(false);
    let options = eframe::NativeOptions {
        viewport: viewport
            .with_title(portius_core::APP_NAME)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size(titlebar::MIN_WINDOW)
            .with_icon(std::sync::Arc::new(logo::window_icon()))
            // Has to match the name of the .desktop file on Linux
            .with_app_id("portius"),
        ..Default::default()
    };
    eframe::run_native(
        portius_core::APP_NAME,
        options,
        Box::new(move |cc| {
            if let Err(e) = theme::install_fonts(&cc.egui_ctx) {
                return Err(e.into());
            }
            // First the app: it picks the design
            let app = app::App::new(handle, store, kdf);
            theme::apply(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_portius_per_data_folder() {
        let dir = std::env::temp_dir().join(format!("portius-claim-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let first = claim(&dir);
        assert!(matches!(first, Start::Run(_)));
        assert!(matches!(claim(&dir), Start::AlreadyRunning));
        drop(first);
        assert!(matches!(claim(&dir), Start::Run(_)), "free again");
        // A file where the folder should be: a clear message, no panic
        let file = dir.join("not-a-folder");
        std::fs::write(&file, "x").unwrap();
        match claim(&file) {
            Start::Failed(text) => assert!(text.contains("data folder"), "{text}"),
            _ => panic!("should fail"),
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn window_position_is_parsed_strictly() {
        assert_eq!(parse_pos("320,140"), Some([320.0, 140.0]));
        assert_eq!(parse_pos(" -1600 , 100 "), Some([-1600.0, 100.0]));
        for bad in ["", "320", "a,b", "1,2,3", "99999,0", "1.5,2"] {
            assert_eq!(parse_pos(bad), None, "{bad:?}");
        }
    }
}
