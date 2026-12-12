//! 桌面端 Agent 同步编排（`agent.plan-sync` / `agent.plan-unsync` 输入构造、凭据复用与全局规则读取）。
//!
//! 对齐全部官方 `agent-*` 插件共用的 `zenpie_plugins_kit::agent::plan` 契约：
//! - 嵌套结构：`{"scope": "global", "gateway": {"base_url", "api_key"?, "models": [...]}, "rules"?, "skills"?}`；
//! - 每个 Agent 独立签发并复用 1 把绑定 `agent` 的网关 API Key（优先存系统安全存储，不可用时回退
//!   `<data-dir>/desktop-agent-keys.json` `0600` 文件，遵循 ADR-0005），反复点击「预览 Diff」绝不重复签发；
//! - 模型列表优先读取运行中网关的 `GET /v1/models`（自动覆盖任意路由插件、Key 作用域与远程节点模型），
//!   并结合活跃 `router` 插件的 `default_route` 置顶排序及离线回退；
//! - 自动读取 `<config-dir>/AGENTS.md`（即 `~/.zenpie/config/AGENTS.md`）作为全局受管规则 `rules`；
//! - 静态技能统一以 `id`（合法目录名）作为 `skills[].name` 交给 Agent 插件落盘，避免展示名含空格被执行器拒收。

mod credentials;
mod models;
mod planner;
mod policy;
mod protocols;

pub use credentials::{
    AgentKeyStore, AgentKeyring, GlobalRulesSnapshot, ZedCredentialSync,
    default_agent_secret_backend, ensure_agent_api_key, existing_agent_api_key, global_rules_path,
    load_global_rules_snapshot, read_global_rules, save_global_rules,
    zed_credential_sync_for_preview,
};
#[cfg(test)]
pub(crate) use models::merge_live_or_fallback_models;
pub use models::{
    MANAGED_AGENT_ROUTE_PREFIX, annotate_managed_route_detail, apply_agent_default_model,
    available_agent_models, build_agent_model_details, cap_model_limits, extract_static_skills,
    managed_agent_route_name, merge_gateway_models, resolve_agent_sync_models,
};
pub use planner::{
    PlanSyncError, build_agent_sync_input, build_agent_sync_input_with_details,
    build_agent_sync_input_with_policy, build_agent_unsync_input, plan_agent_sync,
    plan_agent_sync_with_options, plan_agent_sync_with_policy,
    plan_agent_sync_with_policy_and_drift_outcome, plan_agent_sync_with_policy_outcome,
    plan_agent_sync_with_store, plan_agent_sync_with_store_options,
    plan_agent_sync_with_store_policy, plan_agent_unsync,
};
pub use policy::{
    AgentModelDetail, AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncOptions,
    AgentSyncPolicy, collect_private_skill_prune_files, inspect_agent_private_state,
    inspect_agent_private_state_in_dirs, load_agent_sync_policies, rules_support_from_manifest,
    save_agent_sync_policy,
};
pub use protocols::{
    CHAT_PROTOCOLS, PASSTHROUGH_PROTOCOLS, is_chat_protocol, is_inference_model_pure_passthrough,
    is_passthrough_only_protocol, is_pure_passthrough_protocols, normalize_protocol,
};

#[cfg(test)]
mod tests;
