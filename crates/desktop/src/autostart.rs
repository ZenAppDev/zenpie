//! 桌面端登录自启编排（macOS 优先使用原生 `SMAppService.mainApp`，自动迁移/清理旧版 LaunchAgent）。
//!
//! 架构分层：
//! - `crates/desktop/src/lib.rs` 开启 `#![forbid(unsafe_code)]`；
//! - 本模块保持纯安全 Rust，所有 macOS Objective-C / `ServiceManagement.framework` 交互由
//!   `crates/desktop/src/main.rs` 经 [`register_macos_login_item_hooks`] 注入；
//! - 在 macOS 13+ 已打包的 `ZenPie.app` 中，登录自启注册到系统「登录时打开」（Open at Login），
//!   直接展示应用图标与名称 `ZenPie.app`，同时清理旧版 `~/Library/LaunchAgents/*.plist`；
//! - 在 macOS < 13、非 `.app` 开发态运行或无原生钩子的环境中，自动回退到带
//!   `AssociatedBundleIdentifiers` 的 LaunchAgent plist（以及 Windows Registry / Linux systemd）。

use std::path::Path;
use std::sync::RwLock;

use zenpie_x::autostart::{self, AutostartConfig};

/// `SMAppService.mainApp` 状态映射（macOS 13+）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacOsLoginItemStatus {
    /// 系统不支持 `SMAppService`（macOS < 13）、当前非 `.app` 包运行或未注入平台钩子。
    Unavailable,
    /// 未注册。
    NotRegistered,
    /// 已注册且生效（出现在系统设置「登录时打开」列表）。
    Enabled,
    /// 已注册，但需用户在系统设置「登录项与扩展」中批准（或被用户在系统设置中关闭）。
    RequiresApproval,
    /// 未找到对应服务。
    NotFound,
}

/// `SMAppService.mainApp.register()` 调用结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacOsLoginItemRegisterResult {
    /// 已在「登录时打开」中生效。
    Enabled,
    /// 已向系统提交，但需用户在系统设置「登录项与扩展」中手动允许。
    RequiresApproval,
    /// 当前环境不可使用原生 `SMAppService`（如 macOS < 13、非 `.app` 或签名不满足），
    /// 调用方可回退到 `~/Library/LaunchAgents/*.plist`。
    FallbackToLaunchAgent(String),
    /// 注册失败。
    Failed(String),
}

/// 由 `crates/desktop/src/main.rs` 在启动时注入的 macOS 原生登录项平台钩子。
#[derive(Debug, Clone, Copy)]
pub struct MacOsLoginItemHooks {
    /// 查询 `SMAppService.mainApp.status`。
    pub status: fn() -> MacOsLoginItemStatus,
    /// 注册 `SMAppService.mainApp`。
    pub register: fn() -> MacOsLoginItemRegisterResult,
    /// 取消注册 `SMAppService.mainApp`。
    pub unregister: fn() -> Result<(), String>,
    /// 打开系统设置「登录项与扩展」面板（用于 `RequiresApproval` 引导）。
    pub open_system_settings: fn(),
}

/// 桌面端开启开机自启的结果。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnableOutcome {
    /// 登录自启已立即生效。
    Enabled,
    /// 登录项已提交，但 macOS 要求用户在系统设置「登录项与扩展」中批准。
    RequiresApproval,
}

static MACOS_LOGIN_ITEM_HOOKS: RwLock<Option<MacOsLoginItemHooks>> = RwLock::new(None);

/// 注册 macOS 原生 `SMAppService.mainApp` 平台钩子（由 `main.rs` 启动时调用一次）。
pub fn register_macos_login_item_hooks(hooks: MacOsLoginItemHooks) {
    if let Ok(mut guard) = MACOS_LOGIN_ITEM_HOOKS.write() {
        *guard = Some(hooks);
    }
}

#[cfg(target_os = "macos")]
fn current_macos_hooks() -> Option<MacOsLoginItemHooks> {
    MACOS_LOGIN_ITEM_HOOKS.read().ok().and_then(|g| *g)
}

/// 判断给定可执行文件路径是否位于标准的 macOS `<Name>.app/Contents/MacOS/<bin>` 包结构内。
pub fn is_inside_macos_app_bundle(exe: &Path) -> bool {
    let Some(macos_dir) = exe.parent() else {
        return false;
    };
    if macos_dir.file_name().and_then(|n| n.to_str()) != Some("MacOS") {
        return false;
    }
    let Some(contents_dir) = macos_dir.parent() else {
        return false;
    };
    if contents_dir.file_name().and_then(|n| n.to_str()) != Some("Contents") {
        return false;
    }
    let Some(app_dir) = contents_dir.parent() else {
        return false;
    };
    app_dir.extension().and_then(|e| e.to_str()) == Some("app")
        && contents_dir.join("Info.plist").is_file()
}

/// 查询当前桌面端开机自启是否已启用。
///
/// 在 macOS 13+ `.app` 环境下：
/// - 若原生 `SMAppService.mainApp` 已启用，同时清理可能遗留的旧版 `LaunchAgents` plist；
/// - 若旧版 `LaunchAgents` plist 存在而 `SMAppService.mainApp` 尚未注册，自动完成无缝迁移
///   并移除旧 plist，消除系统「后台 App 活动」中的旧项残留。
pub fn is_enabled(cfg: &AutostartConfig) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(hooks) = current_macos_hooks() {
            return is_enabled_macos(
                cfg,
                hooks,
                |c| autostart::is_enabled(c).map_err(|e| e.to_string()),
                |c| autostart::enable(c).map(|_| ()).map_err(|e| e.to_string()),
                |c| autostart::disable(c).map_err(|e| e.to_string()),
            );
        }
    }
    autostart::is_enabled(cfg).map_err(|e| e.to_string())
}

/// 开启桌面端开机自启。
pub fn enable(cfg: &AutostartConfig) -> Result<EnableOutcome, String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(hooks) = current_macos_hooks() {
            return enable_macos(
                cfg,
                hooks,
                |c| autostart::enable(c).map(|_| ()).map_err(|e| e.to_string()),
                |c| autostart::disable(c).map_err(|e| e.to_string()),
            );
        }
    }
    autostart::enable(cfg)
        .map(|_| EnableOutcome::Enabled)
        .map_err(|e| e.to_string())
}

/// 关闭桌面端开机自启。
pub fn disable(cfg: &AutostartConfig) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(hooks) = current_macos_hooks() {
            return disable_macos(cfg, hooks, |c| {
                autostart::disable(c).map_err(|e| e.to_string())
            });
        }
    }
    autostart::disable(cfg).map_err(|e| e.to_string())
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_enabled_macos<FIs, FEn, FDis>(
    cfg: &AutostartConfig,
    hooks: MacOsLoginItemHooks,
    legacy_is_enabled: FIs,
    legacy_enable: FEn,
    legacy_disable: FDis,
) -> Result<bool, String>
where
    FIs: Fn(&AutostartConfig) -> Result<bool, String>,
    FEn: Fn(&AutostartConfig) -> Result<(), String>,
    FDis: Fn(&AutostartConfig) -> Result<(), String>,
{
    match (hooks.status)() {
        MacOsLoginItemStatus::Enabled => {
            // 原生登录项已生效，清理旧版 LaunchAgent plist 避免重复自启和「后台 App 活动」残留。
            if legacy_is_enabled(cfg).unwrap_or(false)
                && let Err(e) = legacy_disable(cfg)
            {
                tracing::warn!("清理旧版 macOS LaunchAgent 失败：{e}");
            }
            Ok(true)
        }
        MacOsLoginItemStatus::NotRegistered | MacOsLoginItemStatus::NotFound => {
            if legacy_is_enabled(cfg).unwrap_or(false) {
                // 自动迁移旧版 LaunchAgent -> 原生 SMAppService.mainApp（登录时打开）。
                match (hooks.register)() {
                    MacOsLoginItemRegisterResult::Enabled => {
                        if let Err(e) = legacy_disable(cfg) {
                            tracing::warn!("迁移至 macOS 登录项后清理旧 plist 失败：{e}");
                        } else {
                            tracing::info!(
                                "已将 macOS 开机自启从旧版 LaunchAgent 自动迁移至原生「登录时打开」"
                            );
                        }
                        Ok(true)
                    }
                    MacOsLoginItemRegisterResult::RequiresApproval => {
                        let _ = legacy_disable(cfg);
                        tracing::info!(
                            "已将 macOS 开机自启迁移至系统登录项，等待用户在系统设置中批准"
                        );
                        Ok(false)
                    }
                    MacOsLoginItemRegisterResult::FallbackToLaunchAgent(reason) => {
                        tracing::info!(
                            "macOS 原生登录项不可用（{reason}），刷新 LaunchAgent plist 关联信息"
                        );
                        let _ = legacy_enable(cfg);
                        Ok(true)
                    }
                    MacOsLoginItemRegisterResult::Failed(err) => {
                        tracing::warn!(
                            "迁移旧版 macOS LaunchAgent 至 SMAppService 失败（保留原项）：{err}"
                        );
                        Ok(true)
                    }
                }
            } else {
                Ok(false)
            }
        }
        MacOsLoginItemStatus::RequiresApproval => {
            if legacy_is_enabled(cfg).unwrap_or(false) {
                let _ = legacy_disable(cfg);
            }
            Ok(false)
        }
        MacOsLoginItemStatus::Unavailable => legacy_is_enabled(cfg),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn enable_macos<FEn, FDis>(
    cfg: &AutostartConfig,
    hooks: MacOsLoginItemHooks,
    legacy_enable: FEn,
    legacy_disable: FDis,
) -> Result<EnableOutcome, String>
where
    FEn: Fn(&AutostartConfig) -> Result<(), String>,
    FDis: Fn(&AutostartConfig) -> Result<(), String>,
{
    match (hooks.register)() {
        MacOsLoginItemRegisterResult::Enabled => {
            if let Err(e) = legacy_disable(cfg) {
                tracing::warn!("启用 macOS 登录项后清理旧 LaunchAgent 失败：{e}");
            }
            Ok(EnableOutcome::Enabled)
        }
        MacOsLoginItemRegisterResult::RequiresApproval => {
            let _ = legacy_disable(cfg);
            (hooks.open_system_settings)();
            Ok(EnableOutcome::RequiresApproval)
        }
        MacOsLoginItemRegisterResult::FallbackToLaunchAgent(reason) => {
            tracing::info!("macOS 原生登录项不可用（{reason}），回退写入 LaunchAgent plist");
            legacy_enable(cfg)?;
            Ok(EnableOutcome::Enabled)
        }
        MacOsLoginItemRegisterResult::Failed(err) => Err(err),
    }
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn disable_macos<FDis>(
    cfg: &AutostartConfig,
    hooks: MacOsLoginItemHooks,
    legacy_disable: FDis,
) -> Result<(), String>
where
    FDis: Fn(&AutostartConfig) -> Result<(), String>,
{
    let native_res = if (hooks.status)() != MacOsLoginItemStatus::Unavailable {
        (hooks.unregister)()
    } else {
        Ok(())
    };
    // 无论原生登录项状态如何，始终顺手清理可能残留的旧版 LaunchAgent plist。
    let legacy_res = legacy_disable(cfg);
    native_res.and(legacy_res)
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    use super::*;

    fn test_cfg() -> AutostartConfig {
        AutostartConfig::desktop(PathBuf::from(
            "/Applications/ZenPie.app/Contents/MacOS/zenpie-desktop",
        ))
    }

    #[test]
    fn detects_standard_macos_app_bundle_layout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app = dir.path().join("ZenPie.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).expect("mkdir");
        let exe = macos.join("zenpie-desktop");
        std::fs::write(&exe, b"").expect("exe");

        // 缺少 Info.plist 时不视作完整 .app 包
        assert!(!is_inside_macos_app_bundle(&exe));

        std::fs::write(app.join("Contents/Info.plist"), b"<plist/>").expect("plist");
        assert!(is_inside_macos_app_bundle(&exe));

        // 裸二进制不视作 .app 包
        let bare = dir.path().join("zenpie-desktop");
        std::fs::write(&bare, b"").expect("bare");
        assert!(!is_inside_macos_app_bundle(&bare));
    }

    #[test]
    fn enable_uses_native_login_item_and_removes_legacy_plist() {
        let cfg = test_cfg();
        let legacy_removed = AtomicBool::new(false);
        let legacy_written = AtomicBool::new(false);
        let hooks = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::NotRegistered,
            register: || MacOsLoginItemRegisterResult::Enabled,
            unregister: || Ok(()),
            open_system_settings: || {},
        };

        let outcome = enable_macos(
            &cfg,
            hooks,
            |_| {
                legacy_written.store(true, Ordering::SeqCst);
                Ok(())
            },
            |_| {
                legacy_removed.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .expect("enable ok");

        assert_eq!(outcome, EnableOutcome::Enabled);
        assert!(legacy_removed.load(Ordering::SeqCst));
        assert!(!legacy_written.load(Ordering::SeqCst));
    }

    #[test]
    fn enable_opens_system_settings_when_approval_required() {
        static OPENED: AtomicUsize = AtomicUsize::new(0);
        OPENED.store(0, Ordering::SeqCst);
        let cfg = test_cfg();
        let legacy_removed = AtomicBool::new(false);
        let hooks = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::RequiresApproval,
            register: || MacOsLoginItemRegisterResult::RequiresApproval,
            unregister: || Ok(()),
            open_system_settings: || {
                OPENED.fetch_add(1, Ordering::SeqCst);
            },
        };

        let outcome = enable_macos(
            &cfg,
            hooks,
            |_| Ok(()),
            |_| {
                legacy_removed.store(true, Ordering::SeqCst);
                Ok(())
            },
        )
        .expect("enable ok");

        assert_eq!(outcome, EnableOutcome::RequiresApproval);
        assert_eq!(OPENED.load(Ordering::SeqCst), 1);
        assert!(legacy_removed.load(Ordering::SeqCst));
    }

    #[test]
    fn enable_falls_back_to_launch_agent_when_native_unavailable() {
        let cfg = test_cfg();
        let legacy_written = AtomicBool::new(false);
        let hooks = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::Unavailable,
            register: || {
                MacOsLoginItemRegisterResult::FallbackToLaunchAgent("not in app bundle".into())
            },
            unregister: || Ok(()),
            open_system_settings: || {},
        };

        let outcome = enable_macos(
            &cfg,
            hooks,
            |_| {
                legacy_written.store(true, Ordering::SeqCst);
                Ok(())
            },
            |_| Ok(()),
        )
        .expect("fallback ok");

        assert_eq!(outcome, EnableOutcome::Enabled);
        assert!(legacy_written.load(Ordering::SeqCst));
    }

    #[test]
    fn is_enabled_migrates_legacy_launch_agent_to_native_login_item() {
        let cfg = test_cfg();
        let legacy_present = AtomicBool::new(true);
        let hooks = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::NotRegistered,
            register: || MacOsLoginItemRegisterResult::Enabled,
            unregister: || Ok(()),
            open_system_settings: || {},
        };

        let enabled = is_enabled_macos(
            &cfg,
            hooks,
            |_| Ok(legacy_present.load(Ordering::SeqCst)),
            |_| Ok(()),
            |_| {
                legacy_present.store(false, Ordering::SeqCst);
                Ok(())
            },
        )
        .expect("check ok");

        assert!(enabled);
        assert!(
            !legacy_present.load(Ordering::SeqCst),
            "legacy LaunchAgent plist should be cleaned up after migrating to SMAppService"
        );
    }

    #[test]
    fn disable_unregisters_native_and_cleans_legacy_plist() {
        static UNREGISTERED: AtomicUsize = AtomicUsize::new(0);
        UNREGISTERED.store(0, Ordering::SeqCst);
        let cfg = test_cfg();
        let legacy_removed = AtomicBool::new(false);
        let hooks = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::Enabled,
            register: || MacOsLoginItemRegisterResult::Enabled,
            unregister: || {
                UNREGISTERED.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            open_system_settings: || {},
        };

        disable_macos(&cfg, hooks, |_| {
            legacy_removed.store(true, Ordering::SeqCst);
            Ok(())
        })
        .expect("disable ok");

        assert_eq!(UNREGISTERED.load(Ordering::SeqCst), 1);
        assert!(legacy_removed.load(Ordering::SeqCst));
    }
}
