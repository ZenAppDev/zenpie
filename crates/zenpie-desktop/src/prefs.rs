//! 桌面端偏好持久化（`~/.zenpie/config/desktop.json`）。
//!
//! 仅保留与具体界面结构解耦的基础偏好（主题、窗口几何、节点作用域）；
//! 其余界面状态字段待新版 UI/UX 系统确立后再定义。
//! 文件损坏时自动留证备份 `desktop.json.corrupt.<unix_ts>` 并安全回退默认值，绝不卡死启动。

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::tokens::{ThemeMode, size};

/// 配置文件名（位于 `<config>/desktop.json`）。
pub const DESKTOP_PREFS_FILE: &str = "desktop.json";

/// 全局界面字号缩放下限（百分比）。
pub const UI_SCALE_MIN_PERCENT: u16 = 90;
/// 全局界面字号缩放上限（百分比）。
pub const UI_SCALE_MAX_PERCENT: u16 = 125;
/// 全局界面字号单次缩放步进（百分比）。
pub const UI_SCALE_STEP_PERCENT: u16 = 5;
/// 全局界面字号默认缩放比例（百分比）。
pub const UI_SCALE_DEFAULT_PERCENT: u16 = 100;

/// 将原始字号缩放百分比钳制在 `90..=125` 并对齐至 `5%` 步进（`0` 回退默认值 `100%`）。
#[inline]
pub fn normalize_ui_scale_percent(raw: u16) -> u16 {
    if raw == 0 {
        return UI_SCALE_DEFAULT_PERCENT;
    }
    let clamped = raw.clamp(UI_SCALE_MIN_PERCENT, UI_SCALE_MAX_PERCENT);
    let offset = clamped - UI_SCALE_MIN_PERCENT;
    let rounded = ((offset + UI_SCALE_STEP_PERCENT / 2) / UI_SCALE_STEP_PERCENT)
        * UI_SCALE_STEP_PERCENT
        + UI_SCALE_MIN_PERCENT;
    rounded.clamp(UI_SCALE_MIN_PERCENT, UI_SCALE_MAX_PERCENT)
}

fn default_ui_scale_percent() -> u16 {
    UI_SCALE_DEFAULT_PERCENT
}

/// 工作台能力列表的三档展示视图模式（类 Finder 视图切换，持久化于 `desktop.json`）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkbenchToolsViewMode {
    /// 双列勾选网格（默认，适合 10–30 项快速开关）。
    #[default]
    Grid,
    /// 单列详情列表（完整展示名称、命令/路径摘要、常驻/按需与延迟）。
    List,
    /// 紧凑三列平铺（高密度一屏纵览大量能力）。
    Tiles,
}

impl WorkbenchToolsViewMode {
    /// 全部视图模式（按工具栏从左到右固定顺序）。
    pub const ALL: [Self; 3] = [Self::Grid, Self::List, Self::Tiles];

    /// 稳定字符串标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Grid => "grid",
            Self::List => "list",
            Self::Tiles => "tiles",
        }
    }

    /// 规范中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Grid => "双列网格",
            Self::List => "单列列表",
            Self::Tiles => "紧凑平铺",
        }
    }

    /// 从字符串标识解析。
    pub fn from_id(id: &str) -> Self {
        match id.trim().to_ascii_lowercase().as_str() {
            "list" => Self::List,
            "tiles" => Self::Tiles,
            _ => Self::Grid,
        }
    }
}

/// 窗口几何持久化信息。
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

    /// 按当前可用显示器可视边界 `[(x, y, w, h)]` 钳制窗口尺寸与位置，防止外接屏拔掉后窗口飞出可视区或超出小屏工作区。
    pub fn clamp_to_displays(&mut self, displays: &[(f32, f32, f32, f32)]) {
        self.width = self.width.max(size::MIN_WINDOW.0);
        self.height = self.height.max(size::MIN_WINDOW.1);
        if displays.is_empty() {
            return;
        }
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

/// 桌面端持久化偏好（`config/desktop.json`，`schema_version = 1`）。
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
    /// 历史多节点作用域字段（保持 `federation_all` / `node:<id>` 序列化兼容）。
    #[serde(default = "default_scope")]
    pub last_scope: String,
    /// 是否已由用户显式触发过本机 Agent 目录探测（首次安装默认为 `false`，严禁静默扫描 `~/.claude` 等目录）。
    #[serde(default)]
    pub agents_probed: bool,
    /// 用户在工作台侧栏自定义的 Harness（Agent）排序（规范化 `agent_id` 列表；为空表示默认顺序）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_order: Vec<String>,
    /// 工作台能力区的视图展示模式（双列网格 / 单列列表 / 紧凑平铺）。
    #[serde(default)]
    pub workbench_tools_view: WorkbenchToolsViewMode,
    /// 全局界面字号缩放百分比（90% – 125%，步进 5%，默认 100%）。
    #[serde(default = "default_ui_scale_percent")]
    pub ui_scale_percent: u16,
    /// 配置变更时自动重同步已接入的本机 Agent（按 `PRODUCT.md` 最小侵入原则默认为 `false`，开启后仍绝不覆盖手动漂移）。
    #[serde(default)]
    pub auto_sync_agents: bool,
    /// 向前/向后兼容的扩展字段。
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

fn prefs_schema() -> u32 {
    1
}

fn default_theme() -> String {
    "light".into()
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
            last_scope: default_scope(),
            agents_probed: false,
            agent_order: Vec::new(),
            workbench_tools_view: WorkbenchToolsViewMode::Grid,
            ui_scale_percent: UI_SCALE_DEFAULT_PERCENT,
            auto_sync_agents: false,
            extra: BTreeMap::new(),
        }
    }
}

impl DesktopPrefs {
    /// 从 `<config_dir>/desktop.json` 加载；若文件损坏则原子备份为 `desktop.json.corrupt.<ts>` 并返回默认值。
    pub fn load(config_dir: &Path) -> (Self, Option<PathBuf>) {
        let path = config_dir.join(DESKTOP_PREFS_FILE);
        let (mut prefs, quarantined) = zenpie_x::load_json_or_quarantine::<Self>(&path);
        prefs.window.upgrade_legacy_default();
        prefs.ui_scale_percent = normalize_ui_scale_percent(prefs.ui_scale_percent);
        (prefs, quarantined)
    }

    /// 原子保存至 `<config_dir>/desktop.json`。
    pub fn save(&self, config_dir: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|e| std::io::Error::other(format!("序列化 desktop.json 失败：{e}")))?;
        zenpie_x::atomic_write(&config_dir.join(DESKTOP_PREFS_FILE), &bytes)
    }

    /// 返回规范化后的全局界面字号缩放对应的基准 `rem` 像素大小。
    #[inline]
    pub fn ui_scale_rem_px(&self) -> f32 {
        crate::tokens::BASE_REM_PX
            * (f32::from(normalize_ui_scale_percent(self.ui_scale_percent)) / 100.0)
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_corrupt_recovery() {
        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();
        assert!(!prefs.agents_probed, "全新安装默认不应静默探测本机 Agent");
        prefs.set_theme_mode(ThemeMode::Dark);
        prefs.last_scope = "node:cloud-hk".into();
        prefs.agents_probed = true;
        prefs.agent_order = vec!["zed".into(), "claude".into(), "opencode".into()];
        prefs.workbench_tools_view = WorkbenchToolsViewMode::List;
        prefs.save(tmp.path()).expect("save");

        let (loaded, quarantined) = DesktopPrefs::load(tmp.path());
        assert!(quarantined.is_none());
        assert_eq!(loaded.theme_mode(), ThemeMode::Dark);
        assert_eq!(loaded.last_scope, "node:cloud-hk");
        assert!(loaded.agents_probed);
        assert_eq!(
            loaded.agent_order,
            vec![
                "zed".to_string(),
                "claude".to_string(),
                "opencode".to_string()
            ]
        );
        assert_eq!(loaded.workbench_tools_view, WorkbenchToolsViewMode::List);

        // 旧版配置缺失新字段时应安全反序列化为默认值
        std::fs::write(
            tmp.path().join(DESKTOP_PREFS_FILE),
            br#"{"schema_version":1,"theme":"dark","last_scope":"federation_all"}"#,
        )
        .expect("legacy");
        let (legacy_loaded, legacy_q) = DesktopPrefs::load(tmp.path());
        assert!(legacy_q.is_none());
        assert!(!legacy_loaded.agents_probed);
        assert!(legacy_loaded.agent_order.is_empty());
        assert_eq!(
            legacy_loaded.workbench_tools_view,
            WorkbenchToolsViewMode::Grid
        );
        assert_eq!(legacy_loaded.last_scope, "federation_all");

        // 破坏文件 → 自动备份 .corrupt.<ts> 并回退默认值
        std::fs::write(tmp.path().join(DESKTOP_PREFS_FILE), b"{broken").expect("corrupt");
        let (fallback, backup) = DesktopPrefs::load(tmp.path());
        assert!(backup.expect("backup").is_file());
        assert_eq!(fallback.theme_mode(), ThemeMode::Light);
        assert_eq!(fallback.last_scope, "federation_all");
        assert!(!fallback.agents_probed);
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
        legacy.clamp_to_displays(&[(0.0, 0.0, 1536.0, 824.0)]);
        assert!(legacy.width <= 1496.0);
        assert!(legacy.height <= 784.0);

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

    #[test]
    fn ui_scale_percent_normalizes_and_roundtrips() {
        assert_eq!(normalize_ui_scale_percent(0), 100);
        assert_eq!(normalize_ui_scale_percent(60), 90);
        assert_eq!(normalize_ui_scale_percent(103), 105);
        assert_eq!(normalize_ui_scale_percent(180), 125);

        let tmp = tempfile::tempdir().expect("tmp");
        let mut prefs = DesktopPrefs::default();
        assert_eq!(prefs.ui_scale_percent, 100);
        prefs.ui_scale_percent = 115;
        prefs.save(tmp.path()).expect("save");

        let (loaded, q) = DesktopPrefs::load(tmp.path());
        assert!(q.is_none());
        assert_eq!(loaded.ui_scale_percent, 115);
        assert!((loaded.ui_scale_rem_px() - 18.4).abs() < 0.01);

        // 越界文件值应在加载时安全钳制
        std::fs::write(
            tmp.path().join(DESKTOP_PREFS_FILE),
            br#"{"schema_version":1,"ui_scale_percent":170}"#,
        )
        .expect("out-of-range");
        let (clamped, _) = DesktopPrefs::load(tmp.path());
        assert_eq!(clamped.ui_scale_percent, 125);
    }
}
