//! 无头 GPUI 集成测试驱动方法（供 `tests/plugin_inspector_render.rs` 与 `tests/plugin_inspector_actions.rs` 直接驱动真实 `ShellView`）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use gpui_kit::*;
use serde_json::Value;
use zenpie_api::{
    LogEntry, LogFileInfo, McpServerInfo, ModelPolicyDto, NetworkConfigDto, PipelineStatus,
    ProtocolCapabilities, ProtocolPair, ProtocolStatus, ProviderModelsResponse, RouterConfigDto,
    WebSearchPolicyDto,
};
use zenpie_decl::{Assignment, LoadMode, PluginUiDescribe, StatusView, Targets};
use zenpie_x::dirs::Dirs;

use super::inspector::DETAIL_ACTION_TIMEOUT;
use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy, GlobalRulesSnapshot,
};
use crate::federation::TraceRow;
use crate::matrix::{Capability, MatrixRow};
use crate::pages::Status;
use crate::plugins::{
    LocalPluginsSnapshot, PluginDispatchedEvent, PluginInspectorDebugSnapshot, PluginSessionTap,
    RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::session::{Command, LiveAgentRow, WorkspaceTarget};
use crate::shell::{CapabilityPlugin, PluginCategory, PluginSection};
use crate::ui::ShellView;
use crate::ui::models::{RoutingSection, select_routing_section};
use crate::ui::state::LiveMatrix;
use crate::win_install::windows_install_info;

impl ShellView {
    /// 插件详情加载与保存的超时时长（供集成测试推进虚拟时钟验证超时恢复）。
    pub const fn plugin_detail_action_timeout() -> Duration {
        DETAIL_ACTION_TIMEOUT
    }

    /// 绑定离线测试会话通道并返回 [`PluginSessionTap`]，使集成测试无需启动后台守护进程即可驱动完整插件管理界面。
    pub fn connect_plugin_test_tap(&mut self, cx: &mut Context<Self>) -> PluginSessionTap {
        let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
        let (tap_tx, tap_rx) = tokio::sync::mpsc::unbounded_channel::<PluginDispatchedEvent>();
        let fallback_dirs = Dirs::under(Path::new("."));
        let install_info = windows_install_info(&fallback_dirs);

        self.live = Some(LiveMatrix {
            tx: cmd_tx,
            active_workspace: WorkspaceTarget::Local,
            local_inference_url: "http://127.0.0.1:3625".into(),
            workspace_servers: Vec::new(),
            remote_probe_testing: false,
            remote_probe_result: None,
            remote_connect_busy: false,
            remote_connect_result: None,
            rows: Vec::new(),
            agents: Vec::new(),
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            skills_checked: BTreeSet::new(),
            overview: None,
            keypools: Vec::new(),
            providers: Vec::new(),
            provider_capabilities: Vec::new(),
            provider_models: ProviderModelsResponse::default(),
            model_policy: ModelPolicyDto::default(),
            web_search_policy: WebSearchPolicyDto::default(),
            detailed_models: Vec::new(),
            provider_models_refreshing: false,
            models_tab: 0,
            mcp_servers: Vec::new(),
            mcp_settings: Value::Null,
            mcp_test_results: BTreeMap::new(),
            pending_delete_mcp: None,
            router_settings: Value::Null,
            router_config: RouterConfigDto::default(),
            provider_std_settings: Value::Null,
            peers: Vec::new(),
            api_keys: Vec::new(),
            admin_keys: Vec::new(),
            zone_profiles: Vec::new(),
            issued_key: None,
            logs: Vec::new(),
            log_files: Vec::new(),
            selected_log_file: None,
            log_tail_content: String::new(),
            log_tail_loading: false,
            traces: Vec::new(),
            selected_trace_id: None,
            network_config: NetworkConfigDto::default(),
            network_config_seq: 0,
            network_test_result: None,
            network_testing: false,
            provider_quotas: None,
            provider_quotas_loading: false,
            sse_connected: true,
            usage_last_refreshed: None,
            pipeline: PipelineStatus::default(),
            protocol: ProtocolStatus::default(),
            log_filter: 0,
            autostart: false,
            ota: None,
            local_plugins: Some(LocalPluginsSnapshot::default()),
            remote_catalog: None,
            catalog_syncing: false,
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: DesktopPrefs::default(),
            plugin_section: PluginSection::Installed,
            installed_plugin_category: PluginCategory::All,
            marketplace_plugin_category: PluginCategory::All,
            snapshot_loaded: true,
            pending_focus_agent: None,
            pending_open_agents_md: false,
            mcp_enabled: true,
            skills_enabled: true,
            plugin_ui_cache: BTreeMap::new(),
            plugin_status_views: BTreeMap::new(),
            plugin_ui_loading: BTreeSet::new(),
            plugin_ui_errors: BTreeMap::new(),
            plugin_action_results: BTreeMap::new(),
            install_info,
            approval: None,
            pending_remove: None,
            agent_rows: Vec::new(),
            global_rules: GlobalRulesSnapshot::default(),
            agent_preview: None,
            status: Status::Ok,
            message: None,
        });
        self.rebuild_nav();
        cx.spawn(async move |_, _| {
            while let Some(cmd) = cmd_rx.recv().await {
                let mapped = match cmd {
                    Command::PluginAction { request, reply } => {
                        Some(PluginDispatchedEvent::DrawerAction {
                            request: *request,
                            reply,
                        })
                    }
                    Command::InvokePluginAction {
                        plugin_id,
                        action_id,
                        payload,
                    } => Some(PluginDispatchedEvent::InvokeAction {
                        plugin_id,
                        action_id,
                        payload,
                    }),
                    Command::LoadPluginUi(id) => Some(PluginDispatchedEvent::LoadUi(id)),
                    Command::SyncPlugins { force, mark_seen } => {
                        Some(PluginDispatchedEvent::SyncCatalog { force, mark_seen })
                    }
                    Command::PreviewInstall { id, source, host } => {
                        Some(PluginDispatchedEvent::PreviewInstall { id, source, host })
                    }
                    Command::PreviewUpdate { id, host } => {
                        Some(PluginDispatchedEvent::PreviewUpdate { id, host })
                    }
                    Command::ApplySafePluginUpdates => {
                        Some(PluginDispatchedEvent::ApplySafeUpdates)
                    }
                    _ => None,
                };
                if let Some(ev) = mapped
                    && tap_tx.send(ev).is_err()
                {
                    break;
                }
            }
        })
        .detach();
        cx.notify();
        PluginSessionTap::new(tap_rx)
    }

    /// 注入已安装插件与市场目录快照以驱动无头 UI 测试。
    pub fn seed_plugin_test_state(
        &mut self,
        local: LocalPluginsSnapshot,
        remote: Option<RemoteCatalogSnapshot>,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &mut self.live {
            live.local_plugins = Some(local);
            live.remote_catalog = remote;
        }
        cx.notify();
    }

    /// 设置能力导航可见性以验证抽屉内原生页面跳转按钮的按需显隐。
    pub fn set_plugin_test_capabilities(
        &mut self,
        capabilities: Vec<CapabilityPlugin>,
        mcp_enabled: bool,
        skills_enabled: bool,
        cx: &mut Context<Self>,
    ) {
        self.capabilities = capabilities;
        if let Some(live) = &mut self.live {
            live.mcp_enabled = mcp_enabled;
            live.skills_enabled = skills_enabled;
        }
        self.rebuild_nav();
        cx.notify();
    }

    /// 注入指定插件的 `zenpie-decl 1.1` UI 描述、状态视图或加载错误。
    pub fn set_plugin_test_ui(
        &mut self,
        plugin_id: impl Into<String>,
        describe: Option<PluginUiDescribe>,
        status_view: Option<StatusView>,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let id = plugin_id.into();
        if let Some(live) = &mut self.live {
            match describe {
                Some(d) => {
                    live.plugin_ui_cache.insert(id.clone(), d);
                }
                None => {
                    live.plugin_ui_cache.remove(&id);
                }
            }
            match status_view {
                Some(sv) => {
                    live.plugin_status_views.insert(id.clone(), sv);
                }
                None => {
                    live.plugin_status_views.remove(&id);
                }
            }
            match error {
                Some(e) => {
                    live.plugin_ui_errors.insert(id, e);
                }
                None => {
                    live.plugin_ui_errors.remove(&id);
                }
            }
        }
        cx.notify();
    }

    /// 注入指定插件快捷动作的返回值载荷（用于验证 `test_redact` 等对比预览界面）。
    pub fn set_plugin_action_result(
        &mut self,
        plugin_id: impl Into<String>,
        action_id: impl Into<String>,
        result: Value,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &mut self.live {
            live.plugin_action_results
                .insert((plugin_id.into(), action_id.into()), result);
        }
        cx.notify();
    }

    /// 当前正在查看详情抽屉的插件 ID。
    pub fn inspected_plugin_id(&self) -> Option<String> {
        self.inspected_plugin_id.borrow().clone()
    }

    /// 当前保留在 `ShellView` 上的 `PluginInspectorView` 实体 ID（用于断言重绘复用与关闭释放）。
    pub fn plugin_inspector_entity_id(&self) -> Option<EntityId> {
        self.plugin_inspector
            .borrow()
            .as_ref()
            .map(Entity::entity_id)
    }

    /// 当前最近一次用户提示消息（`live.message`）。
    pub fn live_status_message(&self) -> Option<String> {
        self.live.as_ref().and_then(|l| l.message.clone())
    }

    /// 读取当前插件详情抽屉的内部状态快照。
    pub fn plugin_inspector_snapshot(&self, cx: &App) -> Option<PluginInspectorDebugSnapshot> {
        let entity = self.plugin_inspector.borrow().clone()?;
        let view = entity.read(cx);
        let raw_json_text = view
            .settings_input
            .as_ref()
            .map(|inp| inp.read(cx).value().to_string())
            .unwrap_or_default();
        Some(PluginInspectorDebugSnapshot {
            loaded_plugin_id: view.loaded_plugin_id.clone(),
            busy: view.busy,
            detail_loaded: view.detail_loaded,
            error: view.error.clone(),
            notice: view.notice.clone(),
            raw_json_text,
            show_raw_json: view.show_raw_json,
        })
    }

    /// 展开或收起抽屉底部的原始设置（开发者选项）折叠区。
    pub fn set_plugin_inspector_raw_json_open(&self, open: bool, cx: &mut App) {
        if let Some(entity) = self.plugin_inspector.borrow().clone() {
            entity.update(cx, |v, cx| {
                v.show_raw_json = open;
                cx.notify();
            });
        }
    }

    /// 修改抽屉内原始设置文本框的值（用于验证空白防保存拦截）。
    pub fn set_plugin_inspector_raw_json_value(
        &self,
        value: impl Into<String>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let text_val = value.into();
        if let Some(entity) = self.plugin_inspector.borrow().clone() {
            entity.update(cx, |v, cx| {
                if let Some(inp) = &v.settings_input {
                    inp.update(cx, |s, cx| s.set_value(text_val, window, cx));
                }
                cx.notify();
            });
        }
    }

    /// 注入覆盖全页面对齐断言的离线测试数据（Skills/MCP 矩阵、别名、日志、请求、协议、AI 工具）。
    pub fn seed_visual_alignment_fixtures(&mut self, cx: &mut Context<Self>) {
        if let Some(live) = &mut self.live {
            live.mcp_enabled = true;
            live.skills_enabled = true;
            live.protocol = ProtocolStatus {
                active_plugin: Some("builtin".into()),
                capabilities: Some(ProtocolCapabilities {
                    schema_version: 1,
                    protocols: vec![
                        "openai_chat".into(),
                        "openai_responses".into(),
                        "anthropic".into(),
                        "gemini".into(),
                    ],
                    pairs: vec![ProtocolPair {
                        from: "openai_chat".into(),
                        to: "anthropic".into(),
                        streaming: true,
                    }],
                    supports_strict: true,
                }),
                ..ProtocolStatus::default()
            };
            live.agents = vec!["agent-pi".into(), "agent-zed".into(), "agent-claude".into()];
            live.mcp_servers = vec![McpServerInfo {
                id: "context7".into(),
                plugin_id: "mcp-hub".into(),
                label: "Context7".into(),
                url: "https://mcp.context7.com/mcp".into(),
                auth_pool: None,
                auth_headers: vec![],
                source: Some(serde_json::json!({ "registry": "curated" })),
            }];
            live.rows = vec![
                MatrixRow {
                    capability: Capability::Skills,
                    plugin_id: "skills-hub".into(),
                    assignment: Assignment {
                        id: "rust-best-practices".into(),
                        label: "Rust 最佳实践".into(),
                        enabled: true,
                        targets: Targets::Global,
                        load_mode: LoadMode::Dynamic,
                    },
                },
                MatrixRow {
                    capability: Capability::Skills,
                    plugin_id: "skills-hub".into(),
                    assignment: Assignment {
                        id: "diagram-design".into(),
                        label: "架构图设计".into(),
                        enabled: true,
                        targets: Targets::Specific {
                            agents: vec!["pi".into(), "zed".into()],
                        },
                        load_mode: LoadMode::Static,
                    },
                },
                MatrixRow {
                    capability: Capability::Mcp,
                    plugin_id: "mcp-hub".into(),
                    assignment: Assignment {
                        id: "web_search".into(),
                        label: "联网搜索".into(),
                        enabled: true,
                        targets: Targets::Global,
                        load_mode: LoadMode::Static,
                    },
                },
                MatrixRow {
                    capability: Capability::Mcp,
                    plugin_id: "mcp-hub".into(),
                    assignment: Assignment {
                        id: "context7".into(),
                        label: "Context7".into(),
                        enabled: true,
                        targets: Targets::Specific {
                            agents: vec!["pi".into(), "zed".into()],
                        },
                        load_mode: LoadMode::Dynamic,
                    },
                },
            ];
            live.router_settings = serde_json::json!({
                "default_route": "coding-main",
                "aliases": {
                    "fast": "coding-main",
                    "very-long-custom-alias-identifier-name": "coding-main"
                },
                "routes": [{
                    "name": "coding-main",
                    "strategy": "failover",
                    "candidates": [{
                        "plugin": "provider-openai",
                        "provider": "openai-main",
                        "model": "gpt-4.1"
                    }]
                }]
            });
            live.traces = vec![
                TraceRow {
                    request_id: "req-align-1".into(),
                    started_at_ms: 1_760_000_000_000,
                    kind: "inference".into(),
                    agent: "claude".into(),
                    target: "claude-sonnet-4".into(),
                    provider: "Anthropic".into(),
                    status: 200,
                    total_ms: 42,
                    ttft_ms: Some(12),
                    input_tokens: Some(1_200),
                    output_tokens: Some(340),
                    ..TraceRow::default()
                },
                TraceRow {
                    request_id: "req-align-2".into(),
                    started_at_ms: 1_760_000_010_000,
                    kind: "mcp".into(),
                    agent: "zed".into(),
                    target: "web_search".into(),
                    provider: "MCP".into(),
                    status: 502,
                    total_ms: 1_285,
                    ..TraceRow::default()
                },
            ];
            live.logs = vec![
                LogEntry {
                    ts: 1_760_000_001,
                    plugin: "gw".into(),
                    level: "info".into(),
                    target: "gw".into(),
                    message: "short source log message".into(),
                },
                LogEntry {
                    ts: 1_760_000_002,
                    plugin: "provider-anthropic".into(),
                    level: "error".into(),
                    target: "gateway::very_long_target_module_name".into(),
                    message: "long source error log message".into(),
                },
            ];
            live.log_files = vec![LogFileInfo {
                name: "zenpie-2026-12-11.log".into(),
                path: "/tmp/zenpie-2026-12-11.log".into(),
                size_bytes: 512,
                modified_at: 1_760_000_005,
            }];
            live.selected_log_file = Some("zenpie-2026-12-11.log".into());
            live.log_tail_loading = false;
            live.log_tail_content = concat!(
                "{\"ts\":\"2026-12-11T08:00:01.000+08:00\",\"level\":\"INFO\",\"plugin\":\"gw\",\"message\":\"first file log\"}\n",
                "{\"ts\":\"2026-12-11T08:00:02.000+08:00\",\"level\":\"ERROR\",\"plugin\":\"middleware-very-long-plugin-id\",\"target\":\"redact::engine\",\"message\":\"second file log\"}"
            )
            .to_string();
            live.agent_rows = vec![
                LiveAgentRow {
                    plugin_id: "agent-claude".into(),
                    name: "Claude Code".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/usr/local/bin/claude".into()),
                    last_snapshot: Some("snap-1".into()),
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("coding-main".into()),
                        ..AgentSyncPolicy::default()
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-codex".into(),
                    name: "Codex".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/usr/local/bin/codex".into()),
                    last_snapshot: None,
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Private,
                        ..AgentSyncPolicy::default()
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-zed".into(),
                    name: "Zed".into(),
                    version: "0.1.0".into(),
                    active: false,
                    detected: false,
                    binary_path: None,
                    last_snapshot: None,
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy::default(),
                },
                LiveAgentRow {
                    plugin_id: "agent-pi".into(),
                    name: "Pi".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: false,
                    binary_path: None,
                    last_snapshot: None,
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy::default(),
                },
            ];
        }
        cx.notify();
    }

    /// 切换 `路由与转发` 顶部标签页（用于视觉对齐测试直接遍历子页）。
    pub fn select_alignment_routing_tab(&mut self, key: &str, cx: &mut Context<Self>) {
        let sec = match key {
            "policy" => RoutingSection::ModelPolicy,
            "protocol" => RoutingSection::Protocol,
            "pipeline" => RoutingSection::Pipeline,
            _ => RoutingSection::Routes,
        };
        select_routing_section(sec, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::inspector::{
        INSPECTOR_SECTION_ORDER, InspectorSection, native_settings_page, plugin_inspector_root,
    };
    use super::*;
    use crate::shell::PageId;
    use crate::ui::models::RoutingSection;

    #[core::prelude::v1::test]
    fn inspector_section_order_and_bounded_height_chain_hold() {
        let pos = |section| {
            INSPECTOR_SECTION_ORDER
                .iter()
                .position(|&s| s == section)
                .expect("section present")
        };
        assert_eq!(pos(InspectorSection::Status), 0);
        assert_eq!(pos(InspectorSection::Guide), 1);
        assert_eq!(
            pos(InspectorSection::RawJson),
            INSPECTOR_SECTION_ORDER.len() - 1
        );
        assert!(pos(InspectorSection::DeclNodes) < pos(InspectorSection::RawJson));

        let mut root = plugin_inspector_root();
        let root_style = root.style();
        assert_eq!(root_style.flex_grow, Some(1.0));
        assert_eq!(root_style.flex_shrink, Some(1.0));
        assert_eq!(root_style.min_size.height, Some(px(0.).into()));
        assert_eq!(root_style.overflow.y, Some(Overflow::Hidden));
    }

    #[core::prelude::v1::test]
    fn native_settings_page_maps_all_slots_with_dedicated_pages() {
        let page = |slot: &str| native_settings_page(&[slot.to_string()]).map(|n| n.page);
        let section =
            |slot: &str| native_settings_page(&[slot.to_string()]).and_then(|n| n.routing_section);
        assert_eq!(page("router"), Some(PageId::Routing));
        assert_eq!(section("router"), Some(RoutingSection::Routes));
        assert_eq!(page("protocol"), Some(PageId::Routing));
        assert_eq!(section("protocol"), Some(RoutingSection::Protocol));
        assert_eq!(page("provider"), Some(PageId::Providers));
        assert_eq!(page("agent"), Some(PageId::Agents));
        assert_eq!(page("mcp"), Some(PageId::Mcp));
        assert_eq!(page("skills"), Some(PageId::Skills));
        assert_eq!(page("middleware"), Some(PageId::Routing));
        assert_eq!(section("middleware"), Some(RoutingSection::Pipeline));
        assert_eq!(page("observer"), Some(PageId::Usage));
        assert_eq!(page("tools"), None);
        assert_eq!(page("custom"), None);
    }
}
