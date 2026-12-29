//! Desktop process host utilities: single-instance IPC, tray<->gui process link,
//! allocator memory hooks, macOS login-item detection, and Windows shell/tray integration.

pub(crate) mod process_link;
pub(crate) mod single_instance;

#[cfg(target_os = "macos")]
pub(crate) mod macos_login_item;
#[cfg(target_os = "macos")]
mod macos_objc;

#[cfg(windows)]
pub(crate) mod win_shell;
#[cfg(windows)]
pub(crate) mod win_tray;

pub(crate) mod allocator {
    use mimalloc::sys::{
        mi_option_arena_purge_mult, mi_option_purge_decommits, mi_option_purge_delay,
    };

    pub(crate) fn configure_allocator() {
        mimalloc::option_set(mi_option_purge_decommits, 1);
        mimalloc::option_set(mi_option_purge_delay, 50);
        mimalloc::option_set(mi_option_arena_purge_mult, 2);
    }

    pub(crate) fn collect_allocator_force(force: bool) {
        mimalloc::collect(force);
    }

    pub(crate) fn register_memory_hooks() {
        fn collect() {
            collect_allocator_force(!cfg!(windows));
        }
        zenpie_gui_model::tray_memory::register_memory_hooks(
            zenpie_gui_model::tray_memory::MemoryHooks {
                collect_allocator: collect,
            },
        );
    }
}

pub(crate) fn is_verify_or_screenshot_mode() -> bool {
    let non_empty = |k: &str| std::env::var_os(k).is_some_and(|v| !v.is_empty());
    non_empty("ZENPIE_VERIFY_DIR") || non_empty("ZENPIE_TRAY_SCREENSHOT")
}
