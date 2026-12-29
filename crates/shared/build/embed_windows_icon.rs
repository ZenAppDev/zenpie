use std::path::{Path, PathBuf};

const ICON_REL: &str = "../../../assets/brand/icons/zenpie-graphite-light.ico";

fn find_rc_exe() -> Option<PathBuf> {
    let arch = match std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() {
        Ok("aarch64") => "arm64",
        Ok("x86") => "x86",
        _ => "x64",
    };
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in std::env::split_paths(&path_env) {
            for tool in ["rc.exe", "llvm-rc.exe"] {
                let candidate = dir.join(tool);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if let Ok(sdk_dir) = std::env::var("WindowsSdkDir") {
        let bin = PathBuf::from(sdk_dir).join("bin");
        if let Some(found) = scan_windows_kits_bin(&bin, arch) {
            return Some(found);
        }
    }
    for root in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"C:\Program Files\Windows Kits\10\bin",
    ] {
        if let Some(found) = scan_windows_kits_bin(&PathBuf::from(root), arch) {
            return Some(found);
        }
    }
    None
}

fn scan_windows_kits_bin(bin_dir: &Path, arch: &str) -> Option<PathBuf> {
    let entries = std::fs::read_dir(bin_dir).ok()?;
    let mut versions: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    versions.reverse();
    for ver in versions {
        let candidate = ver.join(arch).join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let direct = bin_dir.join(arch).join("rc.exe");
    direct.is_file().then_some(direct)
}

fn embed_windows_icon(bin: &str) {
    let manifest_dir =
        PathBuf::from(std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR must be set"));
    let icon_path = manifest_dir.join(ICON_REL);
    let canonical = icon_path.canonicalize().unwrap_or_else(|e| {
        panic!(
            "missing ZenPie Windows icon asset at {}: {e}",
            icon_path.display()
        )
    });
    let raw = canonical.to_string_lossy();
    let clean = raw.strip_prefix(r"\\?\").unwrap_or(&raw);
    let rc_icon = clean.replace('\\', "/");
    let rc_content = format!("1 ICON \"{rc_icon}\"\n");

    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR must be set"));
    let rc_path = out_dir.join(format!("{bin}.rc"));
    let res_path = out_dir.join(format!("{bin}.res"));
    if std::fs::read_to_string(&rc_path).ok().as_deref() != Some(&rc_content) {
        std::fs::write(&rc_path, rc_content)
            .unwrap_or_else(|e| panic!("failed to write {}: {e}", rc_path.display()));
    }

    let rc = find_rc_exe().expect("failed to locate Windows rc.exe or llvm-rc.exe");
    let status = std::process::Command::new(&rc)
        .arg("/nologo")
        .arg("/fo")
        .arg(&res_path)
        .arg(&rc_path)
        .status()
        .unwrap_or_else(|e| panic!("failed to run {}: {e}", rc.display()));
    assert!(status.success(), "rc.exe failed with status {status}");
    println!("cargo:rustc-link-arg-bin={bin}={}", res_path.display());
}
