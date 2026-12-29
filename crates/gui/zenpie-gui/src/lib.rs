//! ZenPie desktop UI (`--gui`) and lightweight native menu bar (`--tray`).

pub mod add;
mod app_actor;
mod changes;
mod gui;
pub mod live;
mod secrets;
pub mod snapshot;
pub mod tray;

/// Open the on-demand Tauri 2 main window and exit cleanly when closed.
pub fn run() {
    gui::run_window();
}

/// Start the lightweight platform-native menu bar preview (no WebView).
pub fn run_tray() {
    tray::run_tray();
}

pub(crate) fn theme_override_from_env() -> Option<&'static str> {
    let raw = std::env::var("ZENPIE_THEME").ok()?;
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("dark") {
        Some("dark")
    } else if lower.contains("light") {
        Some("light")
    } else {
        None
    }
}
