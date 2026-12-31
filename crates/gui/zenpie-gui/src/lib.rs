//! ZenPie desktop UI (`zenpie-gui`) and lightweight native menu bar (`zenpie-gui --tray`).

pub mod add;
mod app_actor;
mod changes;
mod gui;
pub(crate) mod host;
pub(crate) mod json_bridge;
pub mod live;
pub mod locale;
#[cfg(target_os = "macos")]
mod native_menu;
mod secrets;
pub mod snapshot;
pub mod tray;

use std::path::PathBuf;

use zenpie_gui_model::session::SessionStartOptions;

#[derive(Debug, Clone, Default)]
pub struct GuiStartOptions {
    pub home: Option<PathBuf>,
    pub page: Option<String>,
    pub agent: Option<String>,
    pub trace: Option<String>,
    pub theme: Option<String>,
    pub lang: Option<String>,
    pub exit_after_ms: Option<u64>,
    pub session: SessionStartOptions,
}

/// Configure mimalloc aggressive decommit parameters for low idle memory.
pub fn configure_allocator() {
    host::allocator::configure_allocator();
}

/// Open the on-demand Tauri 2 main window with default options and exit cleanly when closed.
pub fn run() {
    run_with_options(GuiStartOptions::default());
}

/// Open the on-demand Tauri 2 main window with explicit CLI/session startup options.
pub fn run_with_options(options: GuiStartOptions) {
    locale::set_cli_lang_override(options.lang.as_deref());
    host::allocator::register_memory_hooks();
    gui::run_window(options);
}

/// Start the lightweight platform-native menu bar preview (no WebView).
pub fn run_tray() {
    run_tray_with_home(None);
}

/// Start the lightweight platform-native menu bar with an explicit `--home` directory.
pub fn run_tray_with_home(home: Option<PathBuf>) {
    host::allocator::register_memory_hooks();
    tray::run_tray_with_home(home);
}

#[cfg(target_os = "macos")]
pub fn launched_as_login_item() -> bool {
    host::macos_login_item::launched_as_login_item()
}

pub fn is_verify_or_screenshot_mode() -> bool {
    host::is_verify_or_screenshot_mode()
}

pub(crate) fn theme_override_from_env() -> Option<&'static str> {
    let raw = std::env::var("ZENPIE_THEME").ok()?;
    parse_theme_override(&raw)
}

pub(crate) fn parse_theme_override(raw: &str) -> Option<&'static str> {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.contains("dark") {
        Some("dark")
    } else if lower.contains("light") {
        Some("light")
    } else {
        None
    }
}
