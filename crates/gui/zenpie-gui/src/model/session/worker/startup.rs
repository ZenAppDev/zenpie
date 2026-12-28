use std::path::Path;

use tokio::sync::mpsc::UnboundedReceiver;
use zenpie_x::autostart::{self, AutostartConfig};

use crate::model::session::Command;

pub fn gui_autostart_config() -> Result<AutostartConfig, String> {
    let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
    Ok(AutostartConfig::gui(exe))
}

pub fn init_gui_autostart_state() -> bool {
    let Ok(cfg) = gui_autostart_config() else {
        return false;
    };
    let _ = autostart::migrate_legacy_gui_autostart(&cfg);
    autostart::is_enabled(&cfg).unwrap_or(false)
}

pub fn set_gui_autostart_state(enabled: bool) -> Result<bool, String> {
    let cfg = gui_autostart_config()?;
    if enabled {
        autostart::enable(&cfg).map_err(|e| format!("开启登录自启失败：{e}"))?;
    } else {
        autostart::disable(&cfg).map_err(|e| format!("关闭登录自启失败：{e}"))?;
    }
    Ok(autostart::is_enabled(&cfg).unwrap_or(enabled))
}

pub fn drain_pending_shutdown_commands(
    config_dir: &Path,
    commands: &mut UnboundedReceiver<Command>,
) {
    while let Ok(cmd) = commands.try_recv() {
        if let Command::SaveDesktopPrefs(prefs) = cmd {
            let _ = prefs.save(config_dir);
        }
    }
}
