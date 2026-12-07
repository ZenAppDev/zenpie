//! 宿主内置的高阶设置组件与加载模式（01-architecture.md §4 第 3 条）。

use serde::{Deserialize, Serialize};

/// 宿主内置的高阶设置控件类型。
///
/// 这三类控件的交互（Key 掩码表格、Agent 复选网格、静/动态分段）都由宿主实现，
/// 插件只声明「这里需要一个 KeyPool」，不描述它长什么样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SettingType {
    /// 多凭据池编辑器：策略选择 + 掩码 Key 表格 + 测活与冷却倒计时。
    #[default]
    KeyPool,
    /// Agent 目标选择器：全局/指定分段 + 已装 Agent 复选网格。
    AgentTargets,
    /// 加载模式开关：静态常驻 / 动态渐进。
    LoadMode,
    /// 未知设置类型：降级为只读占位，不阻断整页渲染。
    #[serde(other)]
    Unknown,
}

/// 能力的加载模式（01-architecture.md §1.2 第三维）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoadMode {
    /// 静态常驻：完整 Schema / 完整 `SKILL.md` 直接暴露。
    #[default]
    Static,
    /// 动态渐进：先只露检索入口，命中后再展开。
    Dynamic,
}

impl LoadMode {
    /// 线上形态的固定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            LoadMode::Static => "static",
            LoadMode::Dynamic => "dynamic",
        }
    }
}
