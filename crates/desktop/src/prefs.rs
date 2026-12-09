//! 桌面端 UI 状态持久化（`~/.zenpie/config/desktop.json`，11-persistence-and-caching.md §3.1 / §6.2）。
//!
//! 关掉再开桌面端时无缝衔接上次工作状态：主题、窗口尺寸/位置（按多屏显示器边界钳制）、
//! 侧栏折叠偏好、上次页面、插件中心页签、联邦作用域与选中/筛选态。
//! 文件损坏时自动留证备份 `desktop.json.corrupt.<unix_ts>` 并安全回退默认值，绝不卡死启动。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::shell::{CapabilityPlugin, PageId};
use crate::tokens::{ThemeMode, size};

/// 配置文件名（位于 `<config>/desktop.json`）。
pub const DESKTOP_PREFS_FILE: &str = "desktop.json";

/// 窗口几何持久化信息（§3.1）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct WindowPrefs {
    /// 左上角 X 坐标（可选；为空时居中打开）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub x: Option<f32>,
    /// 左上角 Y 坐标（可选；为空时居中打开）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub y: Option<f32>,
    /// 窗口宽度（px）。
    #[serde(default = "default_width")]
    pub width: f32,
    /// 窗口高度（px）。
    #[serde(default = "default_height")]
    pub height: f32,
    /// 是否最大化。
    #[serde(default)]
    pub maximized: bool,
}

fn default_width() -> f32 {
    size::DEFAULT_WINDOW.0
}

fn default_height() -> f32 {
    size::DEFAULT_WINDOW.1
}

impl Default for WindowPrefs {
    fn default() -> Self {
        Self {
            x: None,
            y: None,
            width: size::DEFAULT_WINDOW.0,
            height: size::DEFAULT_WINDOW.1,
            maximized: false,
        }
    }
}

impl WindowPrefs {
    /// 若仍是旧版未手动调整过的默认尺寸（1240×800 且无自定义位置/最大化），平滑升级到新版默认窗口尺寸。
    pub fn upgrade_legacy_default(&mut self) {
        if self.x.is_none()
            && self.y.is_none()
            && !self.maximized
            && (self.width - size::LEGACY_DEFAULT_WINDOW.0).abs() < 1.0
            && (self.height - size::LEGACY_DEFAULT_WINDOW.1).abs() < 1.0
        {
            self.width = size::DEFAULT_WINDOW.0;
            self.height = size::DEFAULT_WINDOW.1;
        }
    }

    /// 按当前可用显示器可视边界 `[(x, y, w, h)]` 钳制窗口尺寸与位置，防止外接屏拔掉后窗口飞出可视区或超出小屏工作区（§3.1）。
    pub fn clamp_to_displays(&mut self, displays: &[(f32, f32, f32, f32)]) {
        self.width = self.width.max(size::MIN_WINDOW.0);
        self.height = self.height.max(size::MIN_WINDOW.1);
        if displays.is_empty() {
            return;
        }
        // 未记录位置（首次居中打开）时，按主屏可视区留白 40px 钳制，避免 1080p@125% 屏被任务栏裁切
        let (Some(x), Some(y)) = (self.x, self.y) else {
            let (_, _, dw, dh) = displays[0];
            let max_w = (dw - 40.0).max(size::MIN_WINDOW.0);
            let max_h = (dh - 40.0).max(size::MIN_WINDOW.1);
            self.width = self.width.min(max_w);
            self.height = self.height.min(max_h);
            return;
        };
        let visible = displays.iter().any(|&(dx, dy, dw, dh)| {
            let right = x + self.width;
            let bottom = y + self.height;
            right > dx + 60.0 && x < dx + dw - 60.0 && bottom > dy + 40.0 && y < dy + dh - 40.0
        });
        if !visible {
            let (dx, dy, dw, dh) = displays[0];
            self.width = self.width.min((dw - 40.0).max(size::MIN_WINDOW.0));
            self.height = self.height.min((dh - 40.0).max(size::MIN_WINDOW.1));
            self.x = Some(dx + ((dw - self.width) * 0.5).max(0.0));
            self.y = Some(dy + ((dh - self.height) * 0.5).max(0.0));
        }
    }
}

/// 桌面端持久化状态（`config/desktop.json`，`schema_version = 1`）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DesktopPrefs {
    /// 格式版本。
    #[serde(default = "prefs_schema")]
    pub schema_version: u32,
    /// 外观主题：`light` | `dark` | `system`。
    #[serde(default = "default_theme")]
    pub theme: String,
    /// 窗口尺寸与位置。
    #[serde(default)]
    pub window: WindowPrefs,
    /// 宽屏手动折叠侧栏偏好。
    #[serde(default)]
    pub sidebar_collapsed: bool,
    /// 上次停留的一级页面（如 `overview` / `plugins` / `capability:mcp-hub`）。
    #[serde(default = "default_page")]
    pub last_page: String,
    /// 插件中心上次停留页签（首次默认 `1` =「全部已安装」，绝不默认进远端空白拉取页，§3.1）。
    #[serde(default = "default_plugin_tab")]
    pub plugin_center_tab: usize,
    /// 多实例联邦视图下的上次作用域（`federation_all` 或 `node:<id>`）。
    #[serde(default = "default_scope")]
    pub last_scope: String,
    /// 各 `MasterDetail` 页面上次选中的条目 ID。
    #[serde(default)]
    pub selections: BTreeMap<String, String>,
    /// 各页面的筛选分段索引。
    #[serde(default)]
    pub filters: BTreeMap<String, usize>,
}

fn prefs_schema() -> u32 {
    1
}

fn default_theme() -> String {
    "light".into()
}

fn default_page() -> String {
    "overview".into()
}

fn default_plugin_tab() -> usize {
    1
}

fn default_scope() -> String {
    "federation_all".into()
}

impl Default for DesktopPrefs {
    fn default() -> Self {
        Self {
            schema_version: 1,
            theme: default_theme(),
            window: WindowPrefs::default(),
            sidebar_collapsed: false,
            last_page: default_page(),
            plugin_center_tab: default_plugin_tab(),
            last_scope: default_scope(),
            selections: BTreeMap::new(),
            filters: BTreeMap::new(),
        }
    }
}

impl DesktopPrefs {
    /// 从 `<config_dir>/desktop.json` 加载；若文件损坏则原子备份为 `desktop.json.corrupt.<ts>` 并返回默认值。
    pub fn load(config_dir: &Path) -> (Self, Option<PathBuf>) {
        let path = config_dir.join(DESKTOP_PREFS_FILE);
        let (mut prefs, quarantined) = zenpie_x::load_json_or_quarantine::<Self>(&path);
        if prefs.plugin_center_tab > 2 {
            prefs.plugin_center_tab = default_plugin_tab();
        }
        prefs.window.upgrade_legacy_default();
        (prefs, quarantined)
    }

    /// 原子保存至 `<config_dir>/desktop.json`。
    pub fn save(&self, config_dir: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::other(format!("序列化 desktop.json 失败：{e}")))?;
        zenpie_x::atomic_write(&config_dir.join(DESKTOP_PREFS_FILE), &bytes)
    }

    /// 解析为渲染主题。
    pub fn theme_mode(&self) -> ThemeMode {
        match self.theme.as_str() {
            "dark" => ThemeMode::Dark,
            _ => ThemeMode::Light,
        }
    }

    /// 更新主题字段。
    pub fn set_theme_mode(&mut self, mode: ThemeMode) {
        self.theme = match mode {
            ThemeMode::Light => "light".into(),
            ThemeMode::Dark => "dark".into(),
        };
    }

    /// 格式化并记录上次停留的页面。
    pub fn set_last_page(&mut self, page: &PageId) {
        self.last_page = format_page_id(page);
    }

    /// 还原上次停留的一级页面；若指向未激活的能力插件则优雅回退到 `Overview`（§3.1）。
    pub fn resolve_page(&self, active_capabilities: &[CapabilityPlugin]) -> PageId {
        match PageId::parse(&self.last_page) {
            Some(PageId::Capability(id)) => {
                if active_capabilities.iter().any(|c| c.plugin_id == id) {
                    PageId::Capability(id)
                } else {
                    PageId::Overview
                }
            }
            Some(other) => other,
            None => PageId::Overview,
        }
    }
}

/// 将 [`PageId`] 格式化为稳定的持久化键（与 [`PageId::parse`] 互逆）。
pub fn format_page_id(page: &PageId) -> String {
    match page {
        PageId::Overview => "overview".into(),
        PageId::Models => "models".into(),
        PageId::Agents => "agents".into(),
        PageId::Capability(id) => format!("capability:{id}"),
        PageId::Plugins => "plugins".into(),
        PageId::Usage => "usage".into(),
        PageId::Settings => "settings".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_corrupt_recovery() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();
        assert_eq!(prefs.plugin_center_tab, 1);
        prefs.set_theme_mode(ThemeMode::Dark);
        prefs.set_last_page(&PageId::Plugins);
        prefs.plugin_center_tab = 0;
        prefs.save(tmp.path()).expect("save");

        let (loaded, quarantined) = DesktopPrefs::load(tmp.path());
        assert!(quarantined.is_none());
        assert_eq!(loaded.theme_mode(), ThemeMode::Dark);
        assert_eq!(loaded.resolve_page(&[]), PageId::Plugins);
        assert_eq!(loaded.plugin_center_tab, 0);

        // 破坏文件 → 自动备份 .corrupt.<ts> 并回退默认值
        std::fs::write(tmp.path().join(DESKTOP_PREFS_FILE), b"{broken").expect("corrupt");
        let (fallback, backup) = DesktopPrefs::load(tmp.path());
        assert!(backup.expect("backup").is_file());
        assert_eq!(fallback.theme_mode(), ThemeMode::Light);
        assert_eq!(fallback.plugin_center_tab, 1);
    }

    #[test]
    fn clamps_offscreen_window_to_primary_display() {
        let mut win = WindowPrefs {
            x: Some(4000.0),
            y: Some(2000.0),
            width: 1200.0,
            height: 800.0,
            maximized: false,
        };
        win.clamp_to_displays(&[(0.0, 0.0, 1440.0, 900.0)]);
        let x = win.x.expect("clamped x");
        let y = win.y.expect("clamped y");
        assert!((0.0..1440.0).contains(&x));
        assert!((0.0..900.0).contains(&y));
    }

    #[test]
    fn inactive_capability_page_falls_back_to_overview() {
        let prefs = DesktopPrefs {
            last_page: "capability:mcp-hub".into(),
            ..DesktopPrefs::default()
        };
        assert_eq!(prefs.resolve_page(&[]), PageId::Overview);
    }

    #[test]
    fn upgrades_untouched_legacy_window_default_and_clamps_to_small_display() {
        let mut legacy = WindowPrefs {
            x: None,
            y: None,
            width: size::LEGACY_DEFAULT_WINDOW.0,
            height: size::LEGACY_DEFAULT_WINDOW.1,
            maximized: false,
        };
        legacy.upgrade_legacy_default();
        assert_eq!(
            (legacy.width, legacy.height),
            size::DEFAULT_WINDOW,
            "未调整过的旧默认尺寸应平滑升级到新默认尺寸"
        );
        // 1080p@125% (1536x824 可视区) 居中钳制不超任务栏
        legacy.clamp_to_displays(&[(0.0, 0.0, 1536.0, 824.0)]);
        assert!(legacy.width <= 1496.0);
        assert!(legacy.height <= 784.0);

        // 用户手动拖动/缩放过的 1240x800 保留原值
        let mut custom = WindowPrefs {
            x: Some(120.0),
            y: Some(80.0),
            width: size::LEGACY_DEFAULT_WINDOW.0,
            height: size::LEGACY_DEFAULT_WINDOW.1,
            maximized: false,
        };
        custom.upgrade_legacy_default();
        assert_eq!(
            (custom.width, custom.height),
            size::LEGACY_DEFAULT_WINDOW,
            "已记录位置的用户窗口不应被强行改写"
        );
    }
}
