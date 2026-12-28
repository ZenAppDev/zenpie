use std::path::PathBuf;
#[cfg(windows)]
use std::sync::OnceLock;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShortcutSpec {
    pub link_path: PathBuf,
    pub target_path: PathBuf,
    pub working_dir: PathBuf,
    pub icon_path: PathBuf,
    pub icon_index: i32,
    pub description: String,
    pub arguments: String,
}

#[derive(Clone, Copy)]
pub struct ShortcutBackends {
    pub write_shortcut: fn(&ShortcutSpec) -> Result<(), String>,
    pub desktop_dir: fn() -> Option<PathBuf>,
    pub programs_dir: fn() -> Option<PathBuf>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WindowsShortcutsInfo {
    pub desktop_present: bool,
    pub start_menu_present: bool,
    pub desktop_path: Option<PathBuf>,
    pub start_menu_path: Option<PathBuf>,
}

#[cfg(windows)]
static BACKENDS: OnceLock<ShortcutBackends> = OnceLock::new();

#[cfg(windows)]
pub fn register_backends(backends: ShortcutBackends) {
    let _ = BACKENDS.set(backends);
}

#[cfg(not(windows))]
pub fn register_backends(_backends: ShortcutBackends) {}

#[cfg(windows)]
fn resolve_desktop_dir() -> Option<PathBuf> {
    BACKENDS
        .get()
        .and_then(|b| (b.desktop_dir)())
        .or_else(|| zenpie_x::dirs::home_dir().map(|h| h.join("Desktop")))
}

#[cfg(windows)]
fn resolve_programs_dir() -> Option<PathBuf> {
    BACKENDS.get().and_then(|b| (b.programs_dir)()).or_else(|| {
        std::env::var_os("APPDATA").map(|ad| {
            PathBuf::from(ad)
                .join("Microsoft")
                .join("Windows")
                .join("Start Menu")
                .join("Programs")
        })
    })
}

pub fn inspect() -> WindowsShortcutsInfo {
    #[cfg(windows)]
    {
        let desktop_path = resolve_desktop_dir().map(|d| d.join("ZenPie.lnk"));
        let programs_dir = resolve_programs_dir();
        let nested_sm = programs_dir
            .as_ref()
            .map(|d| d.join("ZenPie").join("ZenPie.lnk"));
        let legacy_sm = programs_dir.as_ref().map(|d| d.join("ZenPie.lnk"));
        let start_menu_path = match (&nested_sm, &legacy_sm) {
            (Some(n), _) if n.is_file() => Some(n.clone()),
            (_, Some(l)) if l.is_file() => Some(l.clone()),
            (Some(n), _) => Some(n.clone()),
            _ => None,
        };
        WindowsShortcutsInfo {
            desktop_present: desktop_path
                .as_deref()
                .is_some_and(std::path::Path::is_file),
            start_menu_present: start_menu_path
                .as_deref()
                .is_some_and(std::path::Path::is_file),
            desktop_path,
            start_menu_path,
        }
    }
    #[cfg(not(windows))]
    {
        WindowsShortcutsInfo::default()
    }
}

pub fn recreate_shortcuts() -> Result<WindowsShortcutsInfo, String> {
    #[cfg(windows)]
    {
        let backends = BACKENDS
            .get()
            .ok_or_else(|| "Windows 快捷方式后端未初始化".to_string())?;
        let exe = std::env::current_exe().map_err(|e| format!("无法获取当前程序路径：{e}"))?;
        let working_dir = exe
            .parent()
            .map(PathBuf::from)
            .ok_or_else(|| "无法确定当前程序所在目录".to_string())?;
        let make_spec = |link_path: PathBuf| ShortcutSpec {
            link_path,
            target_path: exe.clone(),
            working_dir: working_dir.clone(),
            icon_path: exe.clone(),
            icon_index: 0,
            description: "ZenPie".into(),
            arguments: "--gui".into(),
        };
        let mut created = 0usize;
        if let Some(desktop) = resolve_desktop_dir() {
            (backends.write_shortcut)(&make_spec(desktop.join("ZenPie.lnk")))?;
            created += 1;
        }
        if let Some(programs) = resolve_programs_dir() {
            let nested = programs.join("ZenPie").join("ZenPie.lnk");
            (backends.write_shortcut)(&make_spec(nested))?;
            created += 1;
            let legacy = programs.join("ZenPie.lnk");
            if legacy.is_file() {
                let _ = std::fs::remove_file(legacy);
            }
        }
        if created == 0 {
            return Err("未找到桌面或开始菜单目录".into());
        }
        Ok(inspect())
    }
    #[cfg(not(windows))]
    {
        Err("当前平台不支持创建 Windows 快捷方式".into())
    }
}
