use std::fs;
use std::path::{Path, PathBuf};

use zenpie_api::CliInstallInfoDto;
use zenpie_x::dirs::Dirs;
use zenpie_x::ota::{AssetFamily, OtaConfig, SemVer, UpdateChannel};

use crate::i18n::{HostKey, host_f, host_t};

pub const GATEWAY_BIN_ENV: &str = "ZENPIE_GATEWAY_BIN";
pub const DAEMON_BIN_ENV_FALLBACK: &str = "ZENPIE_DAEMON_BIN";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalGatewaySource {
    Explicit,
    BundledSeeded,
    Sibling,
    HomeBin,
    Path,
    Attached,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalGatewayLocation {
    pub path: PathBuf,
    pub source: LocalGatewaySource,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum LocalGatewayAvailability {
    #[default]
    NotInstalled,
    Available(LocalGatewayLocation),
    Installing,
    InstallFailed(String),
}

impl LocalGatewayAvailability {
    pub fn location(&self) -> Option<&LocalGatewayLocation> {
        match self {
            Self::Available(loc) => Some(loc),
            _ => None,
        }
    }

    pub fn path(&self) -> Option<&Path> {
        self.location().map(|l| l.path.as_path())
    }

    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available(_))
    }

    pub fn is_installing(&self) -> bool {
        matches!(self, Self::Installing)
    }
}

pub fn gateway_binary_name() -> &'static str {
    if cfg!(windows) {
        "zenpie.exe"
    } else {
        "zenpie"
    }
}

fn is_usable_gateway_bin(path: &Path) -> bool {
    path.is_file() && !zenpie_x::daemon::is_same_exe_as_current(path)
}

fn probe_semver(bin: &Path) -> Option<SemVer> {
    crate::daemonctl::probe_binary_version_blocking(bin).and_then(|v| SemVer::parse(&v))
}

#[cfg(target_os = "macos")]
fn seed_bundled_gateway_if_newer(bundled: &Path, dirs: &Dirs) -> PathBuf {
    let target = dirs.bin_dir().join(gateway_binary_name());
    let should_seed = if !target.is_file() {
        true
    } else {
        match (probe_semver(bundled), probe_semver(&target)) {
            (Some(b), Some(t)) => b > t,
            _ => false,
        }
    };
    if !should_seed {
        return target;
    }
    if fs::create_dir_all(dirs.bin_dir()).is_err() {
        return bundled.to_path_buf();
    }
    let tmp = zenpie_x::suffixed(&target, ".zenpie-seed");
    if fs::copy(bundled, &tmp).is_err() {
        let _ = fs::remove_file(&tmp);
        return bundled.to_path_buf();
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o755));
    }
    if fs::rename(&tmp, &target).is_ok() {
        target
    } else {
        let _ = fs::remove_file(&tmp);
        bundled.to_path_buf()
    }
}

#[cfg(not(target_os = "macos"))]
fn seed_bundled_gateway_if_newer(bundled: &Path, _dirs: &Dirs) -> PathBuf {
    let _ = probe_semver;
    bundled.to_path_buf()
}

pub struct LocalGatewayLocator;

impl LocalGatewayLocator {
    pub fn locate(dirs: &Dirs, explicit: Option<&Path>) -> Option<LocalGatewayLocation> {
        let env_explicit = std::env::var_os(GATEWAY_BIN_ENV)
            .filter(|v| !v.is_empty())
            .or_else(|| std::env::var_os(DAEMON_BIN_ENV_FALLBACK).filter(|v| !v.is_empty()))
            .map(PathBuf::from);
        let override_path = explicit.or(env_explicit.as_deref());
        if let Some(path) = override_path {
            let clean = zenpie_x::strip_verbatim_prefix(path);
            if is_usable_gateway_bin(&clean) {
                return Some(LocalGatewayLocation {
                    path: clean,
                    source: LocalGatewaySource::Explicit,
                });
            }
            return None;
        }

        let bin_name = gateway_binary_name();
        if let Ok(cur_exe) = std::env::current_exe() {
            let main_exe = zenpie_x::ota::resolve_main_app_exe(&cur_exe);
            if let Some(bundle) = zenpie_x::ota::macos_app_bundle_root(&main_exe) {
                let bundled = bundle.join("Contents").join("Helpers").join(bin_name);
                if is_usable_gateway_bin(&bundled) {
                    let resolved = seed_bundled_gateway_if_newer(&bundled, dirs);
                    return Some(LocalGatewayLocation {
                        path: resolved,
                        source: LocalGatewaySource::BundledSeeded,
                    });
                }
            }
            if let Some(parent) = main_exe.parent() {
                let sibling = parent.join(bin_name);
                if is_usable_gateway_bin(&sibling) {
                    return Some(LocalGatewayLocation {
                        path: sibling,
                        source: LocalGatewaySource::Sibling,
                    });
                }
            }
        }

        let home_bin = dirs.bin_dir().join(bin_name);
        if is_usable_gateway_bin(&home_bin) {
            return Some(LocalGatewayLocation {
                path: home_bin,
                source: LocalGatewaySource::HomeBin,
            });
        }

        if let Some(path_env) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&path_env) {
                let candidate = dir.join(bin_name);
                if is_usable_gateway_bin(&candidate) {
                    return Some(LocalGatewayLocation {
                        path: candidate,
                        source: LocalGatewaySource::Path,
                    });
                }
            }
        }

        None
    }
}

pub fn resolve_install_channel(
    prefs_channel: UpdateChannel,
    current_version: &str,
) -> UpdateChannel {
    if SemVer::parse(current_version).is_some_and(|v| v.is_prerelease()) {
        UpdateChannel::Prerelease
    } else {
        prefs_channel
    }
}

pub async fn install_local_gateway(
    dirs: &Dirs,
    channel: UpdateChannel,
) -> Result<LocalGatewayLocation, String> {
    let client = zenpie_x::ota::http_client().map_err(|e| e.to_string())?;
    let cfg = OtaConfig::official(AssetFamily::Gateway, "0.0.0").with_channel(channel);
    let offer = zenpie_x::ota::check_latest_cached(&client, &cfg, &dirs.ota_cache_path(), true)
        .await
        .map_err(|e| e.to_string())?
        .ok_or_else(|| host_t(HostKey::LocalGwNoPackage).to_string())?;
    let bin_dir = dirs.bin_dir();
    fs::create_dir_all(&bin_dir).map_err(|e| {
        let dir = bin_dir.display().to_string();
        let detail = e.to_string();
        host_f(
            HostKey::LocalGwCreateDirFailed,
            &[("dir", &dir), ("detail", &detail)],
        )
    })?;
    let path = zenpie_x::ota::download_and_install_binary(&client, &cfg, &offer, &bin_dir)
        .await
        .map_err(|e| e.to_string())?;
    Ok(LocalGatewayLocation {
        path,
        source: LocalGatewaySource::HomeBin,
    })
}

pub fn inspect_gateway_cli(dirs: &Dirs, explicit: Option<&Path>) -> CliInstallInfoDto {
    let target = LocalGatewayLocator::locate(dirs, explicit).map(|l| l.path);
    zenpie_x::cli_install::inspect(zenpie_x::cli_install::GATEWAY_CLI_NAME, target.as_deref())
}

pub fn install_gateway_cli(
    dirs: &Dirs,
    explicit: Option<&Path>,
) -> Result<CliInstallInfoDto, String> {
    let target = LocalGatewayLocator::locate(dirs, explicit)
        .ok_or_else(|| host_t(HostKey::LocalGwNotInstalled).to_string())?;
    zenpie_x::cli_install::install(zenpie_x::cli_install::GATEWAY_CLI_NAME, &target.path)
}

pub fn uninstall_gateway_cli(
    dirs: &Dirs,
    explicit: Option<&Path>,
) -> Result<CliInstallInfoDto, String> {
    let target = LocalGatewayLocator::locate(dirs, explicit).map(|l| l.path);
    zenpie_x::cli_install::uninstall(zenpie_x::cli_install::GATEWAY_CLI_NAME, target.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_install_channel_uses_prerelease_for_rc_builds() {
        assert_eq!(
            resolve_install_channel(UpdateChannel::Stable, "0.4.0-rc.1"),
            UpdateChannel::Prerelease
        );
        assert_eq!(
            resolve_install_channel(UpdateChannel::Prerelease, "0.4.0-rc.1"),
            UpdateChannel::Prerelease
        );
    }

    #[test]
    fn resolve_install_channel_respects_prefs_for_stable_builds() {
        assert_eq!(
            resolve_install_channel(UpdateChannel::Stable, "0.4.0"),
            UpdateChannel::Stable
        );
        assert_eq!(
            resolve_install_channel(UpdateChannel::Prerelease, "0.4.0"),
            UpdateChannel::Prerelease
        );
    }
}
