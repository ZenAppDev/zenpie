use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use serde_json::json;
use zenpie_api::{McpServerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_x::dirs::Dirs;

use super::snapshot::build_mcp_items;
use super::worker::{SyncCommand, SyncWorker};
use super::*;

fn sample_server(id: &str, label: &str, url: &str) -> McpServerInfo {
    McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: id.into(),
        label: label.into(),
        url: url.into(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        auth_pool: None,
        auth_headers: Vec::new(),
        source: None,
        canonical_slug: None,
        oauth: None,
    }
}

fn sample_tool(plugin_id: &str, plugin_name: &str, name: &str) -> ReflectedToolInfo {
    ReflectedToolInfo {
        tool_id: format!("tool:{plugin_id}::{name}"),
        plugin_id: plugin_id.into(),
        plugin_name: plugin_name.into(),
        name: name.into(),
        title: Some(name.into()),
        description: format!("{name} tool"),
        category: Some(if plugin_id.contains("search") {
            "search".into()
        } else {
            "media".into()
        }),
        annotations: None,
        input_schema: Some(json!({"type": "object"})),
        ..ReflectedToolInfo::default()
    }
}

#[test]
fn tray_menu_from_snapshot_omits_abstract_entries_and_tracks_busy_state() {
    let mut snap = TraySnapshot::default();
    snap.summary.gateway_running = true;
    snap.summary.update_version = Some("0.5.0".into());

    let menu = TrayMenuModel::from_snapshot(&snap);
    let labels: Vec<&str> = menu
        .items
        .iter()
        .filter_map(|item| match item {
            TrayMenuItem::Action { label, .. } => Some(label.as_str()),
            TrayMenuItem::Separator => None,
        })
        .collect();
    assert!(!labels.iter().any(|l| l.contains("状态浮窗")));
    assert!(!labels.iter().any(|l| l.contains("快捷操作浮层")));
    assert!(labels.contains(&"打开 ZenPie 主窗口"));
    assert!(labels.contains(&"复制服务地址"));
    assert!(labels.contains(&"仅退出界面（保持本地服务运行）"));
    assert!(labels.contains(&"全部退出（含本地服务）"));
    assert!(labels.contains(&"立即更新 v0.5.0"));

    snap.gateway_busy = true;
    snap.update_phase = TrayUpdatePhase::Downloading {
        version: "0.5.0".into(),
    };
    let busy_menu = TrayMenuModel::from_snapshot(&snap);
    assert_eq!(
        busy_menu.items[1],
        TrayMenuItem::Action {
            id: MENU_ID_GATEWAY,
            label: "正在暂停服务…".into(),
            enabled: false,
        }
    );
    assert_eq!(
        busy_menu.items[3],
        TrayMenuItem::Action {
            id: MENU_ID_UPDATE,
            label: "正在下载 v0.5.0…".into(),
            enabled: false,
        }
    );
}

#[test]
fn build_mcp_items_unifies_plugin_tools_external_servers_and_filters_disabled_and_detached() {
    let servers = vec![
        sample_server("github", "GitHub", "https://api.githubcopilot.com/mcp/"),
        sample_server("context7", "Context7", "https://mcp.context7.com/mcp"),
        sample_server(
            "disabled-srv",
            "Disabled MCP",
            "https://disabled.example/mcp",
        ),
        sample_server("other-agent-srv", "Zed Only", "https://zed.example/mcp"),
    ];
    let reflected = vec![
        sample_tool("tools-web-search", "联网搜索", "web_search"),
        sample_tool("tools-web-search", "联网搜索", "fetch"),
        sample_tool("tools-media-gen", "生图与生视频工具", "generate_image"),
        sample_tool("tools-media-gen", "生图与生视频工具", "generate_video"),
        sample_tool("tools-off", "停用的工具", "noop"),
    ];
    let assignments = vec![
        // External server explicitly disabled -> must NOT appear
        Assignment {
            id: "disabled-srv".into(),
            label: "Disabled MCP".into(),
            enabled: false,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
        // External server assigned only to an undetected agent -> must NOT appear when known_agents = [claude, codex]
        Assignment {
            id: "other-agent-srv".into(),
            label: "Zed Only".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["zed".into()],
            },
            load_mode: LoadMode::Static,
        },
        // Legacy per-tool assignment for tools-web-search -> grouped as 1 enabled plugin capability
        Assignment {
            id: "tool:tools-web-search::web_search".into(),
            label: "web_search".into(),
            enabled: true,
            targets: Targets::Specific {
                agents: vec!["claude".into()],
            },
            load_mode: LoadMode::Static,
        },
        // Unified plugin assignment for tools-media-gen (2 tools) -> grouped as 1 enabled plugin capability
        Assignment {
            id: "tool:tools-media-gen".into(),
            label: "生图与生视频工具".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
        // Disabled tool plugin -> must NOT appear
        Assignment {
            id: "tool:tools-off".into(),
            label: "停用的工具".into(),
            enabled: false,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
        // Detached/uninstalled tool plugin (not in reflected_tools) -> must NOT appear
        Assignment {
            id: "tool:tools-uninstalled".into(),
            label: "已卸载插件".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
        // Active flattened federated MCP service -> appears
        Assignment {
            id: "peer:gpu-box/remote-docs".into(),
            label: "Remote Docs".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
        // Removed peer service (not in peers list) -> must NOT appear
        Assignment {
            id: "peer:removed-box/old-svc".into(),
            label: "已删远端服务".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
    ];
    let settings = json!({
        "servers": [
            { "id": "github", "label": "GitHub" },
            { "id": "context7", "label": "Context7" },
            { "id": "disabled-srv", "label": "Disabled MCP" },
            { "id": "other-agent-srv", "label": "Zed Only" }
        ],
        "assignments": serde_json::to_value(&assignments).expect("serialize assignments")
    });
    let peers = vec![zenpie_api::PeerInfo {
        id: "gpu-box".into(),
        name: "GPU 节点".into(),
        enabled: true,
        health: zenpie_api::PeerHealth::Online,
        mcp_tool_count: 2,
        mcp_services: vec![zenpie_api::FederationMcpService {
            id: "remote-docs".into(),
            label: "Remote Docs".into(),
            endpoint: Some("https://docs.remote.example/mcp".into()),
            tool_count: 2,
            tools: Vec::new(),
        }],
        ..zenpie_api::PeerInfo::default()
    }];
    let known_agents = vec!["claude".to_string(), "codex".to_string()];

    let items = build_mcp_items(
        "mcp-hub",
        &settings,
        &servers,
        &peers,
        &reflected,
        &known_agents,
        "127.0.0.1:3625",
    );

    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![
            "github",
            "context7",
            "tool:tools-web-search",
            "tool:tools-media-gen",
            "peer:gpu-box/remote-docs",
        ],
        "items = {items:?}"
    );
    assert_eq!(items[2].label, "联网搜索");
    assert_eq!(items[2].display_tag(), "扩展工具");
    assert_eq!(items[2].url, "http://127.0.0.1:3625/mcp");
    assert_eq!(items[3].label, "生图与生视频工具");
    assert_eq!(items[3].display_tag(), "扩展工具");
    assert_eq!(items[4].label, "Remote Docs");
    assert_eq!(items[4].display_tag(), "远程服务");
    assert_eq!(items[0].display_tag(), "github");
}

#[test]
fn runtime_default_and_empty_mcp_never_leak_demo_entries() {
    let default_snap = TraySnapshot::default();
    assert!(!default_snap.demo_mode);
    assert!(default_snap.mcp_servers.is_empty());
    assert!(default_snap.agents.is_empty());
    assert!(default_snap.recent_requests.is_empty());

    let items = build_mcp_items("mcp-hub", &json!({}), &[], &[], &[], &[], "127.0.0.1:3625");
    assert!(
        items.is_empty(),
        "live snapshot with zero enabled MCP capabilities must never inject demo entries"
    );
}

#[test]
fn quota_cache_policy_respects_60s_ttl_and_force_refresh() {
    assert_eq!(TRAY_QUOTA_CACHE_TTL, Duration::from_secs(60));
    assert!(should_refresh_tray_quotas(None, false));
    assert!(!should_refresh_tray_quotas(Some(Duration::ZERO), false));
    assert!(!should_refresh_tray_quotas(
        Some(Duration::from_secs(59)),
        false
    ));
    assert!(should_refresh_tray_quotas(
        Some(Duration::from_secs(60)),
        false
    ));
    assert!(should_refresh_tray_quotas(Some(Duration::ZERO), true));
}

#[tokio::test]
async fn tray_worker_cached_quota_read_skips_fetch_within_60s_ttl() {
    let tmp = tempfile::tempdir().expect("tmp");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("dirs");
    let store = TrayStore::new(TraySnapshot::default());
    let changed = Arc::new(AtomicU64::new(0));
    let changed_c = Arc::clone(&changed);
    let mut worker = SyncWorker::new(
        store.clone(),
        dirs,
        true,
        false,
        Arc::new(move || {
            changed_c.fetch_add(1, Ordering::SeqCst);
        }),
        None,
    );
    worker.quotas_fetched_at = Some(Instant::now());

    let should_exit = worker
        .handle_command(SyncCommand::RefreshQuotas { force: false })
        .await;
    assert!(!should_exit);
    assert_eq!(
        changed.load(Ordering::SeqCst),
        0,
        "passive EnsureQuotasCached inside 60s TTL must be a cache hit without mutating store"
    );
    assert!(!store.snapshot().quotas_loading);
}

#[test]
fn tray_inflight_phase_event_upserts_live_phases_and_removes_terminal() {
    use zenpie_api::{InFlightRequest, RequestPhase};

    let store = TrayStore::new(TraySnapshot::default());
    let mut req = InFlightRequest {
        request_id: "req-tray-1".into(),
        kind: "inference".into(),
        agent: Some("demo-alpha".into()),
        provider: Some("demo-prov".into()),
        model: Some("vendor/demo-model".into()),
        phase: RequestPhase::Thinking,
        ..InFlightRequest::default()
    };

    assert!(super::snapshot::apply_inflight_phase_event(
        &store,
        req.clone()
    ));
    let snap = store.snapshot();
    assert_eq!(snap.in_flight.len(), 1);
    assert_eq!(snap.in_flight[0].target, "demo-model");
    assert_eq!(snap.in_flight[0].phase_label, "思考中");

    req.phase = RequestPhase::ToolCalling;
    req.active_tool = Some("read_file".into());
    assert!(super::snapshot::apply_inflight_phase_event(
        &store,
        req.clone()
    ));
    let snap = store.snapshot();
    assert_eq!(snap.in_flight[0].phase_label, "工具 · read_file");

    req.phase = RequestPhase::Completed;
    assert!(super::snapshot::apply_inflight_phase_event(&store, req));
    assert!(store.snapshot().in_flight.is_empty());
}

#[test]
fn tray_cancelled_phase_499_recent_and_compact_token_carry_match_contract() {
    use zenpie_api::{InFlightRequest, RequestPhase, RequestTrace};

    // Unified formatter carry boundaries match ui::usage::format_token_count.
    assert_eq!(super::format_compact_tokens(1_500), "1.5K");
    assert_eq!(super::format_compact_tokens(999_950), "1M");
    assert_eq!(super::format_compact_tokens(999_995_000), "1B");
    assert_eq!(super::format_compact_tokens(1_250_000_000), "1.25B");

    // In-flight RequestPhase::Cancelled labels as "已取消" and evicts active entry immediately.
    let store = TrayStore::new(TraySnapshot::default());
    let mut req = InFlightRequest {
        request_id: "req-tray-cancel".into(),
        kind: "inference".into(),
        agent: Some("claude".into()),
        provider: Some("zenmux".into()),
        model: Some("deepseek-v4.1-flash".into()),
        phase: RequestPhase::Routing,
        ..InFlightRequest::default()
    };
    assert!(super::snapshot::apply_inflight_phase_event(
        &store,
        req.clone()
    ));
    assert_eq!(store.snapshot().in_flight.len(), 1);

    req.phase = RequestPhase::Cancelled;
    assert_eq!(
        super::snapshot::inflight_to_tray_item(&req).phase_label,
        "已取消"
    );
    assert!(super::snapshot::apply_inflight_phase_event(&store, req));
    assert!(store.snapshot().in_flight.is_empty());

    // Recent 499 trace is treated as non-error cancelled (status 499, is_error == false).
    let traces = vec![RequestTrace {
        request_id: "req-499".into(),
        started_at_ms: 1_700_000_000_000,
        kind: "inference".into(),
        agent: Some("claude".into()),
        model: Some("deepseek-v4.1-flash".into()),
        status: 499,
        total_ms: 420,
        error_summary: Some("client_canceled".into()),
        ..RequestTrace::default()
    }];
    let recent = super::snapshot::build_recent_requests(&traces, 10);
    assert_eq!(recent.len(), 1);
    assert_eq!(recent[0].status, 499);
    assert!(!recent[0].is_error);
}
