//! 能力页视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责联网搜索引擎配置抽屉、智能接入（JSON / URL / GitHub / 本地 `SKILL.md` 审阅）、
//! MCP 官方注册表检索与批量导入、远程 MCP 服务编辑与加载方式持久化等扩展操作；
//! 与 `state.rs` 主体解耦。

mod intake_parse;
mod model;
mod store_mcp;
mod store_skills;
#[cfg(test)]
mod tests;

/// 远程节点能力条目统一使用的单色 Lucide 服务器图标资源路径（对应 `IconName::HardDrive`）。
pub const REMOTE_NODE_ICON_PATH: &str = "icons/hard-drive.svg";

pub use intake_parse::{
    DetectedIntake, classify_intake_input, expand_local_skill_path, parse_auth_header_lines,
    remote_peer_attribution,
};
pub(crate) use intake_parse::{
    SearchEngineRowDraft, build_five_engine_search_drafts, reorder_search_engine,
    validate_search_engine_drafts,
};
