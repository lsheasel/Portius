//! Setup, uninstaller and updater for Portius, with the app's UI
//! (its files are shared through `#[path]`, not copied).
//! Installs for the current user only, without admin rights.

#[path = "../../app/src/anim.rs"]
pub mod anim;
#[cfg(feature = "dev-tools")]
pub mod autopilot;
pub mod flow;
#[path = "../../app/src/logo.rs"]
pub mod logo;
#[path = "../../app/src/logo_raster.rs"]
pub mod logo_raster;
pub mod setup_app;
pub mod system;
#[path = "../../app/src/theme.rs"]
pub mod theme;
pub mod ui;
pub mod uninstall_app;
pub mod updater_app;

#[cfg(test)]
mod ui_tests;
