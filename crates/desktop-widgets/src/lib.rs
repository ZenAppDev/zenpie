#![forbid(unsafe_code)]
#![expect(
    missing_debug_implementations,
    reason = "desktop-widgets exposes internal view types across crate boundaries"
)]

pub use desktop_model::{
    agent_labels, agent_sync, cli_install, context_presets, federation, hub, local_import, matrix,
    model_names, pages, plugins, prefs, protocol_meta, session, shell, tokens, win_install,
};

pub mod ui;
