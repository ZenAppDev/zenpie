use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Duration;

use zenpie_x::dirs::Dirs;
use zenpie_x::ota::replace::ensure_target_writable;
use zenpie_x::ota::{
    AssetFamily, OtaConfig, OtaLock, PendingHealth, SemVer, UpdateChannel, UpdatePreferences,
    check_latest, download_and_install_binary, http_client_with_network_config,
};
use zenpie_x::proxy::{NetworkConfig, load_network_config};

use super::{cli_runtime, dirs, fail};

const BRIDGE_LOCK_TIMEOUT: Duration = Duration::from_secs(120);

struct LegacyGuiLaunch {
    home: Option<PathBuf>,
    forward_args: Vec<OsString>,
}

fn is_gui_value_flag(flag: &str) -> bool {
    matches!(
        flag,
        "--home"
            | "--gateway-bin"
            | "--url"
            | "--key"
            | "--pairing"
            | "--page"
            | "--agent"
            | "--trace"
            | "--theme"
            | "--size"
            | "--exit-after-ms"
    )
}

fn parse_legacy_gui_launch(raw_args: &[OsString]) -> Option<LegacyGuiLaunch> {
    let mut is_gui_or_tray = false;
    let mut home = std::env::var_os("ZENPIE_HOME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let mut forward_args = Vec::new();
    let mut idx = 1usize;

    while let Some(arg) = raw_args.get(idx) {
        idx += 1;
        let s = arg.to_str()?;
        if !s.starts_with('-') {
            return None;
        }
        let (flag, inline) = match s.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k, Some(v)),
            _ => (s, None),
        };
        match flag {
            "--gui" => {
                is_gui_or_tray = true;
            }
            "--tray" => {
                is_gui_or_tray = true;
                forward_args.push(arg.clone());
            }
            "--demo" | "--drawer" | "--no-local-gateway" => {
                forward_args.push(arg.clone());
            }
            f if is_gui_value_flag(f) => {
                forward_args.push(arg.clone());
                if let Some(val) = inline {
                    if f == "--home" {
                        home = Some(PathBuf::from(val));
                    }
                } else {
                    let val = raw_args.get(idx)?.clone();
                    idx += 1;
                    if f == "--home" {
                        home = Some(PathBuf::from(&val));
                    }
                    forward_args.push(val);
                }
            }
            _ => return None,
        }
    }

    is_gui_or_tray.then_some(LegacyGuiLaunch { home, forward_args })
}

fn gui_binary_name() -> String {
    AssetFamily::Gui.binary_name(std::env::consts::OS)
}

fn locate_gui_binary(current_exe: &Path, dirs: &Dirs) -> Option<PathBuf> {
    let bin_name = gui_binary_name();
    if let Some(parent) = current_exe.parent() {
        let sibling = parent.join(&bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
    }
    let home_bin = dirs.bin_dir().join(&bin_name);
    home_bin.is_file().then_some(home_bin)
}

fn choose_install_dir(current_exe: &Path, dirs: &Dirs) -> Result<PathBuf, String> {
    if let Some(parent) = current_exe.parent()
        && ensure_target_writable(parent).is_ok()
    {
        return Ok(parent.to_path_buf());
    }
    let bin_dir = dirs.bin_dir();
    std::fs::create_dir_all(&bin_dir)
        .map_err(|e| format!("创建 {} 失败：{e}", bin_dir.display()))?;
    ensure_target_writable(&bin_dir).map_err(|e| e.to_string())?;
    Ok(bin_dir)
}

fn resolve_bridge_channel(dirs: &Dirs) -> UpdateChannel {
    if SemVer::parse(env!("CARGO_PKG_VERSION")).is_some_and(|v| v.is_prerelease()) {
        return UpdateChannel::Prerelease;
    }
    UpdatePreferences::load_from_dirs(dirs).channel
}

fn install_gui_binary(dirs: &Dirs, current_exe: &Path) -> Result<PathBuf, String> {
    let update_dir = AssetFamily::Gui.update_dir(&dirs.data);
    let _lock =
        OtaLock::acquire_blocking(&update_dir, BRIDGE_LOCK_TIMEOUT).map_err(|e| e.to_string())?;
    if let Some(existing) = locate_gui_binary(current_exe, dirs) {
        return Ok(existing);
    }
    let install_dir = choose_install_dir(current_exe, dirs)?;
    let net_cfg = load_network_config(dirs).unwrap_or_default();
    let client = http_client_with_network_config(&[], &net_cfg)
        .or_else(|_| http_client_with_network_config(&[], &NetworkConfig::default()))
        .map_err(|e| e.to_string())?;
    let cfg =
        OtaConfig::official(AssetFamily::Gui, "0.0.0").with_channel(resolve_bridge_channel(dirs));
    let offer = cli_runtime()
        .block_on(check_latest(&client, &cfg))
        .map_err(|e| e.to_string())?
        .ok_or_else(|| "未找到适用于当前平台的 ZenPie 桌面客户端安装包".to_string())?;
    cli_runtime()
        .block_on(download_and_install_binary(
            &client,
            &cfg,
            &offer,
            &install_dir,
        ))
        .map_err(|e| e.to_string())
}

fn launch_gui_binary(gui_bin: &Path, forward_args: &[OsString]) -> Result<ExitCode, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = std::process::Command::new(gui_bin)
            .args(forward_args)
            .exec();
        Err(format!("无法启动 {}：{err}", gui_bin.display()))
    }
    #[cfg(not(unix))]
    {
        zenpie_x::process::spawn_detached_and_reap(gui_bin, |cmd| {
            cmd.args(forward_args);
        })
        .map_err(|e| format!("无法启动 {}：{e}", gui_bin.display()))?;
        Ok(ExitCode::SUCCESS)
    }
}

pub(crate) fn try_run(raw_args: &[OsString]) -> Option<ExitCode> {
    let launch = parse_legacy_gui_launch(raw_args)?;
    let res = (|| -> Result<ExitCode, String> {
        let d = dirs(launch.home.as_ref())?;
        let exe =
            std::env::current_exe().map_err(|e| format!("无法确定当前可执行文件路径：{e}"))?;
        let _ = PendingHealth::confirm_legacy_healthy(
            &d.data,
            AssetFamily::Gui,
            env!("CARGO_PKG_VERSION"),
        );
        let gui_bin = match locate_gui_binary(&exe, &d) {
            Some(found) => found,
            None => install_gui_binary(&d, &exe)?,
        };
        launch_gui_binary(&gui_bin, &launch.forward_args)
    })();
    Some(match res {
        Ok(code) => code,
        Err(err) => {
            if let Ok(d) = dirs(launch.home.as_ref()) {
                let diag = AssetFamily::Gui
                    .update_dir(&d.data)
                    .join("last-apply-error.txt");
                let _ = zenpie_x::atomic_write(&diag, format!("{err}\n").as_bytes());
            }
            fail(err)
        }
    })
}
