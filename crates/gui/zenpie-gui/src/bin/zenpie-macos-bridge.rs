use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn is_tray_helper_dir(macos_dir: &Path) -> bool {
    macos_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::file_name)
        .and_then(|n| n.to_str())
        == Some("ZenPieTray.app")
}

fn should_route_to_gui(args: &[OsString], is_tray_helper: bool) -> bool {
    if is_tray_helper {
        return true;
    }
    let mut idx = 0usize;
    let mut has_non_home_args = false;
    while let Some(arg) = args.get(idx) {
        idx += 1;
        let Some(s) = arg.to_str() else {
            return false;
        };
        if s == "--gui" || s == "--tray" {
            return true;
        }
        if s == "--home" {
            idx += 1;
            continue;
        }
        if s.starts_with("--home=") {
            continue;
        }
        has_non_home_args = true;
    }
    !has_non_home_args
}

fn resolve_target(macos_dir: &Path, route_gui: bool) -> PathBuf {
    let gui_bin = macos_dir.join("zenpie-gui");
    if route_gui {
        return gui_bin;
    }
    if let Some(contents_dir) = macos_dir.parent() {
        let gw_bin = contents_dir.join("Helpers").join("zenpie");
        if gw_bin.is_file() {
            return gw_bin;
        }
    }
    gui_bin
}

fn exec_target(target: &Path, args: &[OsString]) -> ExitCode {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let err = Command::new(target).args(args).exec();
        eprintln!("zenpie: 无法启动 {}：{err}", target.display());
        ExitCode::FAILURE
    }
    #[cfg(not(unix))]
    {
        match Command::new(target).args(args).status() {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(err) => {
                eprintln!("zenpie: 无法启动 {}：{err}", target.display());
                ExitCode::FAILURE
            }
        }
    }
}

fn main() -> ExitCode {
    let Ok(exe) = std::env::current_exe() else {
        eprintln!("zenpie: 无法确定当前可执行文件路径");
        return ExitCode::FAILURE;
    };
    let Some(macos_dir) = exe.parent() else {
        eprintln!("zenpie: 无法确定应用目录");
        return ExitCode::FAILURE;
    };
    let filtered: Vec<OsString> = std::env::args_os()
        .skip(1)
        .filter(|a| !a.to_str().is_some_and(|s| s.starts_with("-psn_")))
        .collect();
    let route_gui = should_route_to_gui(&filtered, is_tray_helper_dir(macos_dir));
    let target = resolve_target(macos_dir, route_gui);
    let forward: Vec<OsString> = if route_gui {
        filtered
            .into_iter()
            .filter(|a| a.to_str() != Some("--gui"))
            .collect()
    } else {
        filtered
    };
    exec_target(&target, &forward)
}
