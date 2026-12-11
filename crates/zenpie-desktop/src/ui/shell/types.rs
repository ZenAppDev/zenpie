//! `AppShell` 公共导航与配置类型（`NavTab` / `NavBadges` / `AppShellOptions` / CLI 解析）。

use crate::demo::DemoMode;
use crate::orrery::CameraPose;
use crate::ui::components::StatusTone;

/// 从 CLI `--orrery` 参数解析天体仪初始镜头姿态。
pub fn parse_orrery_pose(raw: &str) -> Option<CameraPose> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "expanded" => Some(CameraPose::Expanded),
        "operational" => Some(CameraPose::Operational),
        _ => None,
    }
}

/// 顶栏四个核心导航页签（`工作台 / 模型 / 能力 / 插件`；运行态观测由右侧状态胶囊全画布控制台承载）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NavTab {
    /// 工作台（以 Agent 为核心实体）。
    #[default]
    Workbench,
    /// 模型（密钥池与路由资源库）。
    Models,
    /// 能力（MCP / 联网搜索 / Skills / 规则资源库）。
    Capabilities,
    /// 插件（内置中枢、独占能力槽位、双宿主已装插件与远端目录）。
    Plugins,
}

impl NavTab {
    /// 全部顶层页签（按固定顺序排列）。
    pub const ALL: [Self; 4] = [
        Self::Workbench,
        Self::Models,
        Self::Capabilities,
        Self::Plugins,
    ];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Workbench => "workbench",
            Self::Models => "models",
            Self::Capabilities => "capabilities",
            Self::Plugins => "plugins",
        }
    }

    /// 中文界面标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Workbench => "工作台",
            Self::Models => "模型",
            Self::Capabilities => "能力",
            Self::Plugins => "插件",
        }
    }

    /// 从 CLI `--page` 参数解析。
    pub fn from_cli_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "workbench" => Some(Self::Workbench),
            "models" => Some(Self::Models),
            "capabilities" => Some(Self::Capabilities),
            "plugins" => Some(Self::Plugins),
            _ => None,
        }
    }
}

/// 各顶层页签右上角待处理提示点状态。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct NavBadges {
    /// 工作台提示点（如待同步 Diff）。
    pub workbench: Option<StatusTone>,
    /// 模型页提示点（如限流 429 或低配额）。
    pub models: Option<StatusTone>,
    /// 能力页提示点（如待写入变更）。
    pub capabilities: Option<StatusTone>,
    /// 插件页提示点（如待权限审批、异常或可更新插件）。
    pub plugins: Option<StatusTone>,
}

impl NavBadges {
    /// 读取指定页签的提示点色调。
    pub const fn for_tab(&self, tab: NavTab) -> Option<StatusTone> {
        match tab {
            NavTab::Workbench => self.workbench,
            NavTab::Models => self.models,
            NavTab::Capabilities => self.capabilities,
            NavTab::Plugins => self.plugins,
        }
    }
}

/// `AppShell` 初始化配置。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct AppShellOptions {
    /// 初始页签。
    pub initial_tab: NavTab,
    /// 是否处于离线演示模式（`--demo`）。
    pub demo_mode: bool,
    /// 是否启用极端数据压测模式（`--worst-case`）。
    pub worst_case: bool,
    /// 天体仪 Hero 初始镜头姿态（`--orrery expanded|operational`）。
    pub initial_orrery_pose: CameraPose,
}

impl Default for AppShellOptions {
    fn default() -> Self {
        Self {
            initial_tab: NavTab::Workbench,
            demo_mode: false,
            worst_case: false,
            initial_orrery_pose: CameraPose::Expanded,
        }
    }
}

impl AppShellOptions {
    /// 创建默认配置。
    pub fn new() -> Self {
        Self::default()
    }

    /// 设置初始页签。
    pub fn with_initial_tab(mut self, tab: NavTab) -> Self {
        self.initial_tab = tab;
        self
    }

    /// 设置是否开启离线演示模式。
    pub fn demo_mode(mut self, enabled: bool) -> Self {
        self.demo_mode = enabled;
        self
    }

    /// 设置是否开启极端数据压测模式。
    pub fn worst_case(mut self, enabled: bool) -> Self {
        self.worst_case = enabled;
        self
    }

    /// 设置天体仪 Hero 初始镜头姿态。
    pub fn with_orrery_pose(mut self, pose: CameraPose) -> Self {
        self.initial_orrery_pose = pose;
        self
    }

    /// 返回生效的离线演示数据集模式；`None` 表示连接实时本机双宿主。
    pub const fn effective_demo_mode(&self) -> Option<DemoMode> {
        if self.worst_case {
            Some(DemoMode::WorstCase)
        } else if self.demo_mode {
            Some(DemoMode::Normal)
        } else {
            None
        }
    }
}
