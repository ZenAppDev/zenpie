










use std::path::Path;
use std::sync::RwLock;

use zenpie_x::autostart::{self, AutostartConfig};


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MacOsLoginItemStatus {
    
    Unavailable,
    
    NotRegistered,
    
    Enabled,
    
    RequiresApproval,
    
    NotFound,
}


#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MacOsLoginItemRegisterResult {
    
    Enabled,
    
    RequiresApproval,
    
    
    FallbackToLaunchAgent(String),
    
    Failed(String),
}


#[derive(Debug, Clone, Copy)]
pub struct MacOsLoginItemHooks {
    
    pub status: fn() -> MacOsLoginItemStatus,
    
    pub register: fn() -> MacOsLoginItemRegisterResult,
    
    pub unregister: fn() -> Result<(), String>,
    
    pub open_system_settings: fn(),
}


#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnableOutcome {
    
    Enabled,
    
    RequiresApproval,
}

static MACOS_LOGIN_ITEM_HOOKS: RwLock<Option<MacOsLoginItemHooks>> = RwLock::new(None);


pub fn register_macos_login_item_hooks(hooks: MacOsLoginItemHooks) {
    if let Ok(mut guard) = MACOS_LOGIN_ITEM_HOOKS.write() {
        *guard = Some(hooks);
    }
}

#[cfg(target_os = "macos")]
fn current_macos_hooks() -> Option<MacOsLoginItemHooks> {
    MACOS_LOGIN_ITEM_HOOKS.read().ok().and_then(|g| *g)
}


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


pub fn is_enabled(cfg: &AutostartConfig) -> Result<bool, String> {
    #[cfg(target_os = "macos")]
    {
        if let Some(hooks) = current_macos_hooks() {
            return is_enabled_macos(cfg, hooks, |c| {
                autostart::is_enabled(c).map_err(|e| e.to_string())
            });
        }
    }
    autostart::is_enabled(cfg).map_err(|e| e.to_string())
}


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

#[cfg(any(target_os = "macos", test))]
fn is_enabled_macos<FIs>(
    cfg: &AutostartConfig,
    hooks: MacOsLoginItemHooks,
    fallback_is_enabled: FIs,
) -> Result<bool, String>
where
    FIs: Fn(&AutostartConfig) -> Result<bool, String>,
{
    match (hooks.status)() {
        MacOsLoginItemStatus::Enabled => Ok(true),
        MacOsLoginItemStatus::NotRegistered
        | MacOsLoginItemStatus::NotFound
        | MacOsLoginItemStatus::RequiresApproval => Ok(false),
        MacOsLoginItemStatus::Unavailable => fallback_is_enabled(cfg),
    }
}

#[cfg(any(target_os = "macos", test))]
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

#[cfg(any(target_os = "macos", test))]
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
            "/Applications/ZenPie.app/Contents/MacOS/zenpie",
        ))
    }

    #[test]
    fn detects_standard_macos_app_bundle_layout() {
        let dir = tempfile::tempdir().expect("tempdir");
        let app = dir.path().join("ZenPie.app");
        let macos = app.join("Contents/MacOS");
        std::fs::create_dir_all(&macos).expect("mkdir");
        let exe = macos.join("zenpie");
        std::fs::write(&exe, b"").expect("exe");

        
        assert!(!is_inside_macos_app_bundle(&exe));

        std::fs::write(app.join("Contents/Info.plist"), b"<plist/>").expect("plist");
        assert!(is_inside_macos_app_bundle(&exe));

        
        let bare = dir.path().join("zenpie");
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
    fn is_enabled_checks_native_status_and_falls_back_only_when_unavailable() {
        let cfg = test_cfg();
        let hooks_enabled = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::Enabled,
            register: || MacOsLoginItemRegisterResult::Enabled,
            unregister: || Ok(()),
            open_system_settings: || {},
        };
        assert!(is_enabled_macos(&cfg, hooks_enabled, |_| Ok(false)).expect("enabled"));

        let hooks_not_reg = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::NotRegistered,
            ..hooks_enabled
        };
        assert!(!is_enabled_macos(&cfg, hooks_not_reg, |_| Ok(true)).expect("not registered"));

        let hooks_unavail = MacOsLoginItemHooks {
            status: || MacOsLoginItemStatus::Unavailable,
            ..hooks_enabled
        };
        assert!(is_enabled_macos(&cfg, hooks_unavail, |_| Ok(true)).expect("fallback"));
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
