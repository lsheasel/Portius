//! Core logic of Portius: data model, encrypted vault, known host keys
//! and validation. No UI and no networking.

pub mod commands;
pub mod crypto;
pub mod export;
pub mod import;
pub mod known_hosts;
pub mod logs;
pub mod model;
pub mod secret;
pub mod stats;
pub mod store;
pub mod update;
pub mod validate;

pub const APP_NAME: &str = "Portius";
