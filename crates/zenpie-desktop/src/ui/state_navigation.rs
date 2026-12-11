//! 桌面端跨页导航总线、全画布运行控制台、全局暂存台与 Harness 排序状态扩展。
//!
//! 将四类跨模块核心能力与 `state.rs` 主体解耦：
//! 1. **Harness 自定义排序与全局同序联动**：支持侧栏拖拽 / 键盘微调 / 恢复默认，持久化至 `DesktopPrefs.agent_order`，
//!    自动同步驱动工作台侧栏、天体仪西侧子午弧行星顺序及模型页/能力页全部 `AgentStrip`；
//! 2. **全画布运行控制台（`RuntimeConsoleTab`）与跨页返回栈（`NavReturnContext`）**：支持从天体仪点击请求记录、
//!    顶栏运行状态胶囊及 `⌘K` 进入，按 `⌘[` 或左上角 `← 返回` 秒回离开前现场；
//! 3. **全局悬浮 `预览 Diff` 暂存台聚合与一键撤销暂存**：统一统计工具分配 + `AgentSyncPolicy` + `AGENTS.md` 变更，
//!    支持多脏 Agent 连续确认及一键回退至上次已落盘基线；
//! 4. **全局指令（`AGENTS.md`）能力化**：以稳定 ID `"global-rules"` 纳入能力分类 `规则`，按 Agent 开关直接双向映射 `policy.sync_rules`。

mod model;
mod store;
#[cfg(test)]
mod tests;

/// 全局指令（`~/.zenpie/config/AGENTS.md`）在「能力」页与「工作台」中的稳定条目 ID。
pub const GLOBAL_RULES_CAPABILITY_ID: &str = "global-rules";
