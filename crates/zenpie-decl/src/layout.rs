//! 4 套标准页面模板（02-layout.md §3）。
//!
//! 插件只声明用哪套模板，像素、间距、抽屉宽度全部由 `desktop::ui` 决定，
//! 这是「第三方插件界面与宿主原生界面视觉零割裂」的前提。

use serde::{Deserialize, Serialize};

/// 标准页面模板。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PageLayout {
    /// 模板 A：左列表 + 右详情。适用于 MCP（含 WebSearch 工具）/ Skills / 供应商管理。
    #[default]
    MasterDetail,
    /// 模板 B：响应式卡片网格 + 右侧抽屉。适用于 Agent 接入 / 插件中心。
    GridCards,
    /// 模板 C：居中单栏分组表单。适用于路由策略 / 中间件 / 系统设置。
    FormSettings,
    /// 模板 D：指标条 + 图表 + 明细表。适用于总览 / 用量与日志。
    Dashboard,
    /// 未知模板：旧版桌面端遇到新版插件时降级，整页显示升级提示。
    #[serde(other)]
    Unknown,
}
