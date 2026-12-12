use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::json;
use zenpie_api::{
    LogFileInfo, ModelPolicyDto, NetworkZone, PeerHealth, PeerInfo, ProviderModelFetchStatus,
    ProviderModelItem, ProviderModelLimit, ProviderModelsEntry, ProviderModelsResponse, StatusItem,
    StatusTone, StatusView,
};
use zenpie_x::logging::LogFileEntry;
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use super::models::synthesize_detailed_models;
use super::plugin_sync::format_safe_plugin_update_notice;
use super::plugin_ui::{
    maybe_download_plugin_action_zip, resolve_browser_extension_download_dir,
    spawn_invoke_plugin_action_with_home,
};
use super::remote::{
    RemoteHealthEntry, build_workspace_summaries, resolve_reachable_inference_url,
};
use super::views::{
    build_plugin_action_call, live_agent_rows, manual_ota_check_feedback, merge_log_files,
    open_directory_in_explorer, parse_status_view, session_autostart_config,
};
use super::worker::{
    SseAction, StartupBackoffOutcome, classify_sse_event, startup_retry_delay_secs,
    wait_startup_retry_backoff, wait_startup_retry_backoff_with_opener,
};
use super::{Command, ConnectRemoteRequest, Update, WorkspaceTarget};
use crate::federation::DesktopNodeRecord;

#[test]
fn workspace_target_scope_keys_roundtrip_and_migrate_legacy_federation_all() {
    assert_eq!(WorkspaceTarget::from_scope_key(""), WorkspaceTarget::Local);
    assert_eq!(
        WorkspaceTarget::from_scope_key("local"),
        WorkspaceTarget::Local
    );
    assert_eq!(
        WorkspaceTarget::from_scope_key("federation_all"),
        WorkspaceTarget::Local
    );
    assert_eq!(
        WorkspaceTarget::from_scope_key("node:local"),
        WorkspaceTarget::Local
    );
    assert_eq!(
        WorkspaceTarget::from_scope_key("node:home-nas"),
        WorkspaceTarget::Remote("home-nas".into())
    );
    assert_eq!(
        WorkspaceTarget::Remote("cloud-hk".into()).to_scope_key(),
        "node:cloud-hk"
    );
    assert_eq!(WorkspaceTarget::Local.to_scope_key(), "local");
}

#[test]
fn resolve_reachable_inference_url_replaces_wildcard_docker_bind_and_redacts_secrets() {
    assert_eq!(
        resolve_reachable_inference_url("http://192.168.1.50:3626", "0.0.0.0:3625"),
        "http://192.168.1.50:3625"
    );
    assert_eq!(
        resolve_reachable_inference_url("http://192.168.1.50:4626", "http://0.0.0.0:4625"),
        "http://192.168.1.50:4625"
    );
    assert_eq!(
        resolve_reachable_inference_url("https://zenpie.example.com", "0.0.0.0:3625"),
        "https://zenpie.example.com"
    );
    assert_eq!(
        resolve_reachable_inference_url("http://[fd00::5]:3626", "[::]:3625"),
        "http://[fd00::5]:3625"
    );

    let req = ConnectRemoteRequest {
        id: Some("home-nas".into()),
        name: "Home NAS".into(),
        zone: NetworkZone::Intranet,
        inference_url: "http://192.168.1.50:3625".into(),
        admin_url: "http://192.168.1.50:3626".into(),
        admin_key: "zp_adm_super_secret_do_not_log".into(),
        api_key: Some("zp_sk_super_secret_do_not_log".into()),
        allow_local_forwarding: true,
        allow_insecure_http: true,
        switch_immediately: true,
    };
    let dbg = format!("{req:?}");
    assert!(!dbg.contains("zp_adm_super_secret_do_not_log"));
    assert!(!dbg.contains("zp_sk_super_secret_do_not_log"));
    assert!(dbg.contains("<redacted>"));
}

#[test]
fn build_workspace_summaries_merges_managed_and_inference_only_peers() {
    let managed = vec![DesktopNodeRecord {
        id: "home-nas".into(),
        name: "家里 NAS".into(),
        zone: NetworkZone::Intranet,
        env: None,
        inference_url: "http://192.168.1.50:3625".into(),
        admin_url: Some("http://192.168.1.50:3626".into()),
        admin_key: Some("zp_adm_123".into()),
    }];
    let peers = vec![
        PeerInfo {
            id: "home-nas".into(),
            name: "家里 NAS".into(),
            instance_id: Some("inst_nas".into()),
            zone: NetworkZone::Intranet,
            env: None,
            inference_url: "http://192.168.1.50:3625".into(),
            admin_url: Some("http://192.168.1.50:3626".into()),
            enabled: true,
            health: PeerHealth::Online,
            latency_ms: Some(12),
            last_error: None,
            model_count: 0,
            mcp_tool_count: 0,
            revision: 1,
            proxy: None,
            allow_insecure_http: true,
        },
        PeerInfo {
            id: "ro-cloud".into(),
            name: "只读云端".into(),
            instance_id: None,
            zone: NetworkZone::External,
            env: None,
            inference_url: "https://ro.example.com".into(),
            admin_url: None,
            enabled: true,
            health: PeerHealth::Online,
            latency_ms: Some(45),
            last_error: None,
            model_count: 0,
            mcp_tool_count: 0,
            revision: 1,
            proxy: None,
            allow_insecure_http: false,
        },
    ];
    let mut cache = BTreeMap::new();
    cache.insert(
        "home-nas".into(),
        RemoteHealthEntry {
            online: true,
            latency_ms: Some(8),
            version: Some("0.0.1".into()),
            last_error: None,
        },
    );

    let list = build_workspace_summaries(&managed, &peers, &cache);
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].id, "home-nas");
    assert!(list[0].manageable);
    assert_eq!(list[0].online, Some(true));
    assert_eq!(list[0].latency_ms, Some(8));

    assert_eq!(list[1].id, "ro-cloud");
    assert!(!list[1].manageable);
    assert_eq!(list[1].online, Some(true));
    assert_eq!(list[1].latency_ms, Some(45));
}

#[test]
fn classify_sse_event_covers_all_gateway_events() {
    assert_eq!(classify_sse_event("monitor.updated"), SseAction::Monitor);
    assert_eq!(classify_sse_event("storage.changed"), SseAction::Storage);
    assert_eq!(
        classify_sse_event("observer.health_changed"),
        SseAction::Pipeline
    );
    assert_eq!(
        classify_sse_event("hello"),
        SseAction::Full {
            refresh_traces: true
        }
    );
    assert_eq!(
        classify_sse_event("resync"),
        SseAction::Full {
            refresh_traces: true
        }
    );
    for ev in [
        "config.changed",
        "keypool.changed",
        "provider.models_updated",
        "models.policy_updated",
        "network.updated",
        "router.changed",
        "mcp.changed",
        "skills.changed",
        "plugin.settings_changed",
        "plugin.state_changed",
        "plugin.reloaded",
        "plugin.catalog_updated",
        "plugin.index_refreshed",
        "plugin.updates_checked",
        "plugin.updated",
        "plugin.rolled_back",
        "plugin.removed",
        "plugin.sources_changed",
        "plugin.exclusive_switched",
        "peer.state_changed",
        "peer.catalog_changed",
        "pipeline.updated",
        "protocol.updated",
        "sync.status_changed",
    ] {
        assert_eq!(
            classify_sse_event(ev),
            SseAction::Full {
                refresh_traces: false
            },
            "event {ev} must map to Full local refresh"
        );
    }
    assert_eq!(classify_sse_event("heartbeat"), SseAction::Ignore);
}

#[test]
fn synthesize_detailed_models_applies_policy_disambiguation_and_efforts() {
    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-std".into(),
                provider_id: "anthropic".into(),
                label: "Anthropic".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        limit: Some(ProviderModelLimit {
                            context: Some(1_000_000),
                            output: Some(64_000),
                        }),
                        reasoning_efforts: vec!["high".into(), "low".into()],
                        default_reasoning_effort: Some("medium".into()),
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "disabled-model".into(),
                        enabled: false,
                        ..ProviderModelItem::default()
                    },
                ],
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-copilot".into(),
                provider_id: "copilot".into(),
                label: "GitHub Copilot".into(),
                status: ProviderModelFetchStatus::Ok,
                models: vec![
                    ProviderModelItem {
                        id: "claude-sonnet-4".into(),
                        enabled: true,
                        limit: Some(ProviderModelLimit {
                            context: Some(200_000),
                            output: Some(16_000),
                        }),
                        reasoning_efforts: vec!["medium".into()],
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "gpt-4o-mini".into(),
                        enabled: true,
                        limit: Some(ProviderModelLimit {
                            context: Some(128_000),
                            output: Some(16_384),
                        }),
                        ..ProviderModelItem::default()
                    },
                ],
                ..ProviderModelsEntry::default()
            },
        ],
        ..ProviderModelsResponse::default()
    };
    let router = json!({
        "default_route": "claude-sonnet-4",
        "routes": [
            {
                "name": "claude-sonnet-4",
                "candidates": [
                    {"plugin": "provider-std", "provider": "anthropic", "model": "claude-sonnet-4"},
                    {"plugin": "provider-copilot", "provider": "copilot", "model": "claude-sonnet-4"}
                ]
            }
        ]
    });
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(524_288),
        ..ModelPolicyDto::default()
    };

    let items = synthesize_detailed_models(&pm, &router, &policy);
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert!(!ids.contains(&"disabled-model"));
    assert_eq!(ids[0], "claude-sonnet-4");
    assert!(ids.contains(&"anthropic/claude-sonnet-4"));
    assert!(ids.contains(&"copilot/claude-sonnet-4"));
    assert!(ids.contains(&"gpt-4o-mini"));

    let bare = items
        .iter()
        .find(|i| i.id == "claude-sonnet-4")
        .expect("bare");
    assert_eq!(bare.providers.len(), 2);
    assert_eq!(
        bare.reasoning_efforts,
        vec!["low".to_string(), "medium".to_string(), "high".to_string()]
    );
    assert_eq!(bare.limit.as_ref().and_then(|l| l.context), Some(524_288));

    let mini = items.iter().find(|i| i.id == "gpt-4o-mini").expect("mini");
    assert_eq!(mini.limit.as_ref().and_then(|l| l.context), Some(128_000));
    assert!(mini.reasoning_efforts.is_empty());
}

#[test]
fn merge_log_files_deduplicates_and_combines_gateway_and_desktop_logs() {
    let remote = vec![
        LogFileInfo {
            name: "zenpied-runtime.2026-12-09.log".into(),
            path: "/logs/zenpied-runtime.2026-12-09.log".into(),
            size_bytes: 1200,
            modified_at: 200,
        },
        LogFileInfo {
            name: "zenpie-desktop.2026-12-09.log".into(),
            path: "/logs/zenpie-desktop.2026-12-09.log".into(),
            size_bytes: 300,
            modified_at: 190,
        },
    ];
    let local = vec![
        LogFileEntry {
            name: "zenpie-desktop.2026-12-09.log".into(),
            path: PathBuf::from("/logs/zenpie-desktop.2026-12-09.log"),
            size_bytes: 950,
            modified_at: 210,
        },
        LogFileEntry {
            name: "zenpie-desktop.2026-12-08.log".into(),
            path: PathBuf::from("/logs/zenpie-desktop.2026-12-08.log"),
            size_bytes: 500,
            modified_at: 100,
        },
    ];

    let merged = merge_log_files(remote, local);
    assert_eq!(merged.len(), 3);
    assert_eq!(merged[0].name, "zenpie-desktop.2026-12-09.log");
    assert_eq!(merged[0].size_bytes, 950);
    assert_eq!(merged[1].name, "zenpied-runtime.2026-12-09.log");
    assert_eq!(merged[2].name, "zenpie-desktop.2026-12-08.log");
}

#[test]
fn parse_status_view_and_build_plugin_action_call_handle_v1_1_payloads() {
    let direct = json!({
        "summary": "Connected",
        "tone": "ok",
        "items": [{"label": "Endpoint", "value": "https://api.example.com", "mono": true}]
    });
    let parsed = parse_status_view(&direct, None).expect("direct status view");
    assert_eq!(parsed.summary.as_deref(), Some("Connected"));
    assert_eq!(parsed.tone, StatusTone::Ok);
    assert_eq!(parsed.items.len(), 1);

    let wrapped = json!({
        "status": {
            "summary": "Degraded",
            "tone": "warn",
            "notices": ["Rate limited"]
        }
    });
    let parsed_wrapped = parse_status_view(&wrapped, None).expect("wrapped status view");
    assert_eq!(parsed_wrapped.summary.as_deref(), Some("Degraded"));
    assert_eq!(parsed_wrapped.notices, vec!["Rate limited".to_string()]);

    let fallback = StatusView {
        summary: Some("From describe".into()),
        tone: StatusTone::Neutral,
        items: vec![StatusItem {
            label: "Mode".into(),
            value: "auto".into(),
            tone: StatusTone::Neutral,
            mono: false,
        }],
        notices: vec![],
    };
    let used_fallback =
        parse_status_view(&json!({"nodes": []}), Some(&fallback)).expect("fallback status view");
    assert_eq!(used_fallback, fallback);

    assert_eq!(
        build_plugin_action_call("test_conn", json!({"timeout_ms": 3000})),
        json!({"action": "test_conn", "timeout_ms": 3000})
    );
    assert_eq!(
        build_plugin_action_call("reset", serde_json::Value::Null),
        json!({"action": "reset"})
    );
}

#[test]
fn session_autostart_config_includes_gui_and_minimized_flags() {
    let exe = Path::new(r"\\?\C:\Users\Alice\.zenpie\bin\zenpie.exe");
    let cfg = session_autostart_config(exe);
    assert_eq!(
        cfg.program,
        Path::new(r"C:\Users\Alice\.zenpie\bin\zenpie.exe")
    );
    assert_eq!(
        cfg.args,
        vec![
            crate::win_install::GUI_ARG.to_string(),
            crate::win_install::MINIMIZED_ARG.to_string()
        ]
    );
    assert!(
        zenpie_x::autostart::render_windows_command(&cfg).ends_with(" --gui --minimized"),
        "Windows Run 注册表命令必须包含 --gui --minimized"
    );
}

#[test]
fn manual_ota_check_feedback_emits_conclusive_notice_or_error() {
    let up_to_date = manual_ota_check_feedback(&UpdateState::UpToDate, false);
    assert!(matches!(up_to_date, Some(Update::Notice(msg)) if msg.contains("已是最新版本")));

    let offer = ReleaseOffer {
        version: "0.0.2".into(),
        tag: "v0.0.2".into(),
        asset_name: "zenpie-v0.0.2-x86_64-pc-windows-msvc.zip".into(),
        download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.2/zenpie-v0.0.2-x86_64-pc-windows-msvc.zip".into(),
        checksum_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.2/zenpie-v0.0.2-x86_64-pc-windows-msvc.zip.sha256".into(),
        notes_url: None,
        is_zip: true,
        is_prerelease: false,
    };
    let available = manual_ota_check_feedback(&UpdateState::Available(offer.clone()), false);
    assert!(matches!(available, Some(Update::Notice(msg)) if msg.contains("v0.0.2")));

    let auto_dl = manual_ota_check_feedback(&UpdateState::Available(offer), true);
    assert!(matches!(auto_dl, Some(Update::Notice(msg)) if msg.contains("自动下载")));

    let failed = manual_ota_check_feedback(&UpdateState::Failed("timeout".into()), false);
    assert!(matches!(failed, Some(Update::Error(msg)) if msg.contains("timeout")));

    assert!(manual_ota_check_feedback(&UpdateState::Checking, false).is_none());
}

#[test]
fn synthesize_detailed_models_excludes_disabled_legacy_routes_and_unconfigured_providers() {
    let pm = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel-coding".into(),
                label: "Zhipu GLM Coding Plan (CN · BigModel)".into(),
                status: ProviderModelFetchStatus::Ok,
                selection_mode: "allowlist".into(),
                models: vec![
                    ProviderModelItem {
                        id: "glm-5.4".into(),
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "glm-4.5".into(),
                        enabled: false,
                        ..ProviderModelItem::default()
                    },
                ],
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel".into(),
                label: "Zhipu GLM Pay As You Go (CN · BigModel)".into(),
                status: ProviderModelFetchStatus::Unconfigured,
                models: vec![ProviderModelItem {
                    id: "glm-5.4".into(),
                    enabled: true,
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                label: "ZenMux Builder Plan".into(),
                status: ProviderModelFetchStatus::Ok,
                selection_mode: "allowlist".into(),
                models: vec![
                    ProviderModelItem {
                        id: "anthropic/claude-sonnet-4".into(),
                        enabled: true,
                        ..ProviderModelItem::default()
                    },
                    ProviderModelItem {
                        id: "baidu/ernie-x1".into(),
                        enabled: false,
                        ..ProviderModelItem::default()
                    },
                ],
                ..ProviderModelsEntry::default()
            },
        ],
        ..ProviderModelsResponse::default()
    };
    let router = json!({
        "routes": [
            {
                "name": "glm-5.4",
                "candidates": [
                    {"plugin": "provider-glm", "provider": "glm-bigmodel", "model": "glm-5.4"},
                    {"plugin": "provider-glm", "provider": "glm-bigmodel-coding", "model": "glm-5.4"}
                ]
            },
            {
                "name": "baidu/ernie-x1",
                "candidates": [
                    {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "baidu/ernie-x1"}
                ]
            }
        ]
    });

    let items = synthesize_detailed_models(&pm, &router, &ModelPolicyDto::default());
    let ids: Vec<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(ids, vec!["glm-5.4", "anthropic/claude-sonnet-4"]);
    assert!(
        !ids.contains(&"glm-bigmodel-coding/glm-5.4"),
        "single configured GLM provider must not duplicate into bare + qualified"
    );
    let glm = items.iter().find(|i| i.id == "glm-5.4").expect("glm-5.4");
    assert_eq!(glm.providers.len(), 1);
    assert_eq!(glm.providers[0].provider, "glm-bigmodel-coding");
}

#[test]
fn skills_visibility_is_purely_slot_based_without_builtin_fallback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");
    let host = zenpie_agent::LocalHost::open_for_current_user_dirs(dirs).expect("open host");

    assert!(host.active_skills_plugin().is_none());
}

#[test]
fn safe_plugin_update_notice_summarizes_applied_and_high_risk_held_back() {
    use crate::plugins::{ApprovalDialogModel, BatchUpdateOutcome, PluginHost};
    use zenpie_api::{ApplyUpdateResult, CapabilityDiff, PluginUpdateDiff};

    let high_risk = ApprovalDialogModel::from_diff(
        PluginUpdateDiff {
            id: "skills-hub".into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
            from_version: Some("1.0.0".into()),
            to_version: "1.1.0".into(),
            old_combined_sha256: Some("old".into()),
            new_combined_sha256: "new".into(),
            package_sha256: "pkg".into(),
            capabilities: serde_json::Value::Null,
            kind: "wasm".into(),
            kind_escalated: false,
            added: CapabilityDiff {
                agent_paths: vec!["$HOME/.claude".into()],
                ..CapabilityDiff::default()
            },
            requires_individual_confirmation: true,
        },
        PluginHost::Local,
    );

    let mixed = BatchUpdateOutcome {
        applied: vec![ApplyUpdateResult {
            applied: true,
            id: Some("provider-zenmux".into()),
            version: Some("1.0.2".into()),
            rolled_back: None,
            reason: None,
        }],
        needs_individual_review: vec![high_risk.clone()],
        failed: Vec::new(),
    };
    let auto_msg = format_safe_plugin_update_notice(&mixed, false).expect("auto notice");
    assert!(auto_msg.contains("已自动更新 1 个常规插件"));
    assert!(auto_msg.contains("provider-zenmux v1.0.2"));
    assert!(auto_msg.contains("高风险权限变更需手动确认"));

    let manual_msg = format_safe_plugin_update_notice(&mixed, true).expect("manual notice");
    assert!(manual_msg.contains("已更新 1 个常规插件"));
    assert!(manual_msg.contains("高风险权限变更需手动确认"));

    let only_high_risk = BatchUpdateOutcome {
        applied: Vec::new(),
        needs_individual_review: vec![high_risk],
        failed: Vec::new(),
    };
    let held_msg =
        format_safe_plugin_update_notice(&only_high_risk, false).expect("held back notice");
    assert!(held_msg.contains("1 个插件涉及高风险权限变更需手动确认"));

    let empty = BatchUpdateOutcome {
        applied: Vec::new(),
        needs_individual_review: Vec::new(),
        failed: Vec::new(),
    };
    assert!(format_safe_plugin_update_notice(&empty, false).is_none());
    assert!(
        format_safe_plugin_update_notice(&empty, true)
            .expect("manual empty notice")
            .contains("没有可一键更新的常规插件")
    );
}

#[tokio::test]
async fn startup_retry_backoff_caps_delay_and_responds_to_restart_and_close() {
    assert_eq!(startup_retry_delay_secs(0), 1);
    assert_eq!(startup_retry_delay_secs(1), 1);
    assert_eq!(startup_retry_delay_secs(2), 2);
    assert_eq!(startup_retry_delay_secs(3), 3);
    assert_eq!(startup_retry_delay_secs(9), 3);

    let autostart_cfg = session_autostart_config(Path::new("zenpie.exe"));

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (upd_tx, mut upd_rx) = tokio::sync::mpsc::unbounded_channel();
    cmd_tx.send(Command::RestartDaemon).expect("send restart");
    let outcome = wait_startup_retry_backoff(
        std::time::Duration::from_secs(60),
        &mut cmd_rx,
        &upd_tx,
        &autostart_cfg,
        None,
    )
    .await;
    assert_eq!(outcome, StartupBackoffOutcome::RetryNow);
    assert!(matches!(
        upd_rx.try_recv(),
        Ok(Update::Notice(msg)) if msg.contains("重试启动")
    ));

    cmd_tx.send(Command::CloseForTray).expect("send close");
    let outcome = wait_startup_retry_backoff(
        std::time::Duration::from_secs(60),
        &mut cmd_rx,
        &upd_tx,
        &autostart_cfg,
        None,
    )
    .await;
    assert_eq!(outcome, StartupBackoffOutcome::Exit);

    drop(upd_rx);
    let outcome = wait_startup_retry_backoff(
        std::time::Duration::from_secs(60),
        &mut cmd_rx,
        &upd_tx,
        &autostart_cfg,
        None,
    )
    .await;
    assert_eq!(outcome, StartupBackoffOutcome::Exit);
}

#[test]
fn classify_sse_event_maps_web_search_policy_changed_to_full_refresh() {
    assert_eq!(
        classify_sse_event("web_search.policy_changed"),
        SseAction::Full {
            refresh_traces: false
        }
    );
    assert_eq!(classify_sse_event("monitor.updated"), SseAction::Monitor);
    assert_eq!(classify_sse_event("heartbeat"), SseAction::Ignore);
}

#[tokio::test]
async fn startup_retry_backoff_serves_local_logs_and_surfaces_open_dir_errors() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let logs_dir = tmp.path().join("logs");
    std::fs::create_dir_all(&logs_dir).expect("mkdir logs");
    std::fs::write(
        logs_dir.join("zenpie-boot.log"),
        "[boot 1700000000] starting gateway\n[boot 1700000002] failed to bind port 3625\n",
    )
    .expect("write boot log");
    std::fs::write(
        logs_dir.join("zenpie-2026-12-10.jsonl"),
        "{\"ts\":1700000010,\"plugin\":\"gateway\",\"level\":\"error\",\"target\":\"server\",\"message\":\"bind failed\"}\n",
    )
    .expect("write jsonl log");

    let blocker_file = tmp.path().join("not_a_dir");
    std::fs::write(&blocker_file, "file").expect("write blocker");
    let impossible_dir = blocker_file.join("logs");
    let open_err = open_directory_in_explorer(&impossible_dir)
        .expect_err("create_dir_all under regular file must fail");
    assert!(
        open_err.contains("无法创建目录"),
        "expected create_dir_all error message, got: {open_err}"
    );

    let autostart_cfg = session_autostart_config(Path::new("zenpie.exe"));
    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel();
    let (upd_tx, mut upd_rx) = tokio::sync::mpsc::unbounded_channel();

    cmd_tx.send(Command::LoadLogFiles).expect("send load files");
    cmd_tx
        .send(Command::LoadLogTail {
            file: "zenpie-boot.log".into(),
            lines: 50,
        })
        .expect("send load tail");
    cmd_tx.send(Command::OpenLogsDir).expect("send open dir");
    cmd_tx.send(Command::CloseForTray).expect("send close");

    let opened = std::sync::Mutex::new(Vec::<PathBuf>::new());
    let outcome = wait_startup_retry_backoff_with_opener(
        std::time::Duration::from_secs(60),
        &mut cmd_rx,
        &upd_tx,
        &autostart_cfg,
        Some(&logs_dir),
        |dir| {
            opened.lock().expect("lock").push(dir.to_path_buf());
            Ok(())
        },
    )
    .await;
    assert_eq!(outcome, StartupBackoffOutcome::Exit);
    assert_eq!(
        opened.lock().expect("lock").as_slice(),
        std::slice::from_ref(&logs_dir)
    );

    let mut updates = Vec::new();
    while let Ok(u) = upd_rx.try_recv() {
        updates.push(u);
    }
    assert!(
        updates.iter().any(|u| matches!(
            u,
            Update::LogFiles(files)
                if files.iter().any(|f| f.name == "zenpie-boot.log")
                    && files.iter().any(|f| f.name == "zenpie-2026-12-10.jsonl")
        )),
        "expected Update::LogFiles during startup backoff, got: {updates:?}"
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            Update::LogTail { file, content }
                if file == "zenpie-boot.log" && content.contains("failed to bind port 3625")
        )),
        "expected Update::LogTail during startup backoff, got: {updates:?}"
    );
    assert!(
        updates.iter().any(|u| matches!(
            u,
            Update::Notice(msg) if msg.contains("已打开日志目录")
        )),
        "expected Update::Notice for OpenLogsDir, got: {updates:?}"
    );

    let (cmd_tx2, mut cmd_rx2) = tokio::sync::mpsc::unbounded_channel();
    let (upd_tx2, mut upd_rx2) = tokio::sync::mpsc::unbounded_channel();
    cmd_tx2.send(Command::OpenLogsDir).expect("send open dir");
    cmd_tx2.send(Command::CloseForTray).expect("send close");
    let outcome2 = wait_startup_retry_backoff_with_opener(
        std::time::Duration::from_secs(60),
        &mut cmd_rx2,
        &upd_tx2,
        &autostart_cfg,
        Some(&impossible_dir),
        open_directory_in_explorer,
    )
    .await;
    assert_eq!(outcome2, StartupBackoffOutcome::Exit);
    assert!(matches!(
        upd_rx2.try_recv(),
        Ok(Update::Error(msg)) if msg.contains("无法创建目录")
    ));
}

#[tokio::test]
async fn live_agent_rows_populates_real_binary_detection_status() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");

    let present_bin = if cfg!(windows) { "cmd" } else { "sh" };
    let manifest = |id: &str, name: &str, module: &str, binary: &str| {
        format!(
            r#"
schema_version = 1
id = "{id}"
name = "{name}"
version = "1.0.0"
abi_version = "1.0"
kind = "declarative"
activation = "lazy"
repository = "https://github.com/example/{id}"
description = "test agent"

[[modules]]
slot = "agent"
name = "{module}"
cardinality = "multi"

[capabilities]
probe_binaries = ["{binary}"]
"#
        )
    };

    for (id, name, module, binary) in [
        ("agent-present", "Present CLI", "present", present_bin),
        (
            "agent-missing",
            "Missing CLI",
            "missing",
            "zenpie-definitely-missing-cli-9999",
        ),
    ] {
        let pdir = dirs.plugins().join(id);
        std::fs::create_dir_all(&pdir).expect("mkdir plugin");
        std::fs::write(pdir.join("plugin.toml"), manifest(id, name, module, binary))
            .expect("write manifest");
    }

    let host =
        zenpie_agent::LocalHost::open_for_current_user_dirs(dirs.clone()).expect("open host");
    host.refresh().await.expect("refresh");
    for id in ["agent-present", "agent-missing"] {
        let sha = host
            .plugins()
            .into_iter()
            .find(|p| p.id == id)
            .and_then(|p| p.sha256)
            .expect("sha");
        host.confirm(id, &sha).await.expect("confirm");
        host.set_enabled(id, true).await.expect("enable");
    }

    let rows = live_agent_rows(&host, &dirs.config, &dirs.data);
    let present = rows
        .iter()
        .find(|r| r.plugin_id == "agent-present")
        .expect("present row");
    assert!(present.active);
    assert!(present.detected);
    assert!(present.binary_path.is_some());

    let missing = rows
        .iter()
        .find(|r| r.plugin_id == "agent-missing")
        .expect("missing row");
    assert!(missing.active);
    assert!(!missing.detected);
    assert!(missing.binary_path.is_none());

    assert_eq!(host.detected_agent_ids(), vec!["present"]);
}

async fn read_mock_http_request(
    sock: &mut tokio::net::TcpStream,
) -> Option<(String, String, BTreeMap<String, String>)> {
    use tokio::io::AsyncReadExt;

    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    let header_end = loop {
        let n = sock.read(&mut buf).await.ok()?;
        if n == 0 {
            return None;
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos;
        }
        if raw.len() > 64 * 1024 {
            return None;
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end]);
    let mut lines = head.split("\r\n");
    let first = lines.next()?;
    let mut parts = first.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = BTreeMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }
    let content_len = headers
        .get("content-length")
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while raw.len().saturating_sub(body_start) < content_len {
        let n = sock.read(&mut buf).await.ok()?;
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    Some((method, path, headers))
}

fn build_mock_http_response(status_line: &str, content_type: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.1 {status_line}\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

async fn spawn_plugin_zip_test_server<F>(
    handler: F,
) -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
    tokio::task::JoinHandle<()>,
)
where
    F: Fn(&str, &str, &BTreeMap<String, String>) -> Vec<u8> + Send + Sync + 'static,
{
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncWriteExt;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind test server");
    let addr = listener.local_addr().expect("local addr");
    let hits = Arc::new(AtomicUsize::new(0));
    let handler = Arc::new(handler);
    let hits_bg = Arc::clone(&hits);

    let task = tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let hits_c = Arc::clone(&hits_bg);
            let handler_c = Arc::clone(&handler);
            tokio::spawn(async move {
                let Some((method, path, headers)) = read_mock_http_request(&mut sock).await else {
                    return;
                };
                hits_c.fetch_add(1, Ordering::SeqCst);
                let resp = handler_c(&method, &path, &headers);
                let _ = sock.write_all(&resp).await;
                let _ = sock.shutdown().await;
            });
        }
    });

    (addr, hits, task)
}

#[tokio::test]
async fn plugin_action_zip_download_saves_to_home_downloads_and_falls_back_to_data_dir() {
    use std::sync::atomic::Ordering;

    let admin_key = "zp_adm_zip_save_key";
    let zip_bytes = b"PK\x03\x04zenpie-extension-zip-contents".to_vec();
    let zip_for_srv = zip_bytes.clone();

    let (addr, hits, server) = spawn_plugin_zip_test_server(move |method, path, headers| {
        if method == "GET"
            && path == zenpie_api::paths::BROWSER_EXTENSION_ZIP
            && headers.get(zenpie_api::ADMIN_HEADER).map(String::as_str) == Some(admin_key)
        {
            build_mock_http_response("200 OK", "application/zip", &zip_for_srv)
        } else {
            let err = serde_json::to_vec(&json!({
                "code": "unauthorized",
                "message": "bad admin key",
            }))
            .expect("json");
            build_mock_http_response("401 Unauthorized", "application/json", &err)
        }
    })
    .await;

    let admin = crate::client::AdminClient::new(format!("http://{addr}"), admin_key)
        .expect("build AdminClient");

    // 1. home_dir/Downloads 存在时，落盘到 <home>/Downloads/<filename>
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    let action_res = json!({
        "ok": true,
        "plugin_id": "tools-browser",
        "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
        "filename": "zenpie-browser-extension.zip",
        "version": "0.1.0",
        "message": "浏览器扩展压缩包已就绪，可通过 /api/v1/browser/extension.zip 下载",
    });

    let out =
        maybe_download_plugin_action_zip(&admin, Some(&home), &data_dir, action_res.clone()).await;
    let expected_home_file = home_downloads.join("zenpie-browser-extension.zip");
    assert_eq!(out["ok"], json!(true));
    assert_eq!(out["plugin_id"], json!("tools-browser"));
    assert_eq!(out["version"], json!("0.1.0"));
    assert_eq!(
        out["saved_path"],
        json!(expected_home_file.display().to_string())
    );
    assert!(
        out["message"]
            .as_str()
            .is_some_and(|m| m.contains(&expected_home_file.display().to_string())),
        "message should mention saved_path: {:?}",
        out["message"]
    );
    assert_eq!(
        std::fs::read(&expected_home_file).expect("read saved zip in Downloads"),
        zip_bytes
    );

    // 2. home_dir 存在但 Downloads 目录不存在时，回退到 <data_dir>/downloads/<filename>
    let home_without_downloads = tmp.path().join("home-no-dl");
    std::fs::create_dir_all(&home_without_downloads).expect("mkdir home");
    let fallback_data_1 = tmp.path().join("data-fallback-1");
    assert_eq!(
        resolve_browser_extension_download_dir(Some(&home_without_downloads), &fallback_data_1),
        fallback_data_1.join("downloads")
    );
    let out_fb1 = maybe_download_plugin_action_zip(
        &admin,
        Some(&home_without_downloads),
        &fallback_data_1,
        action_res.clone(),
    )
    .await;
    let expected_fb1 = fallback_data_1
        .join("downloads")
        .join("zenpie-browser-extension.zip");
    assert_eq!(out_fb1["ok"], json!(true));
    assert_eq!(
        out_fb1["saved_path"],
        json!(expected_fb1.display().to_string())
    );
    assert_eq!(
        std::fs::read(&expected_fb1).expect("read fallback zip 1"),
        zip_bytes
    );

    // 3. home_dir 为 None 时，回退到 <data_dir>/downloads/<filename>
    let fallback_data_2 = tmp.path().join("data-fallback-2");
    let out_fb2 =
        maybe_download_plugin_action_zip(&admin, None, &fallback_data_2, action_res).await;
    let expected_fb2 = fallback_data_2
        .join("downloads")
        .join("zenpie-browser-extension.zip");
    assert_eq!(out_fb2["ok"], json!(true));
    assert_eq!(
        out_fb2["saved_path"],
        json!(expected_fb2.display().to_string())
    );
    assert_eq!(
        std::fs::read(&expected_fb2).expect("read fallback zip 2"),
        zip_bytes
    );
    assert_eq!(hits.load(Ordering::SeqCst), 3);

    server.abort();
}

#[tokio::test]
async fn plugin_action_zip_download_rejects_arbitrary_paths_and_unsafe_filenames() {
    use std::sync::atomic::Ordering;

    let (addr, hits, server) = spawn_plugin_zip_test_server(|_, _, _| {
        build_mock_http_response("200 OK", "application/zip", b"PK\x03\x04should-not-hit")
    })
    .await;
    let admin = crate::client::AdminClient::new(format!("http://{addr}"), "zp_adm_test")
        .expect("build AdminClient");

    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    // 非白名单管理路径（不得诱导桌面访问其他管理接口或附加查询参数）
    for bad_path in [
        json!(zenpie_api::paths::ADMIN_KEYS),
        json!(zenpie_api::paths::SHUTDOWN),
        json!("/api/v1/browser/extension.zip?rotate_key=true"),
        json!("/api/v1/browser/extension.zip/../keys"),
        json!("https://evil.invalid/api/v1/browser/extension.zip"),
        json!(123),
    ] {
        let res = maybe_download_plugin_action_zip(
            &admin,
            Some(&home),
            &data_dir,
            json!({
                "ok": true,
                "download_path": bad_path,
                "filename": "zenpie-browser-extension.zip",
                "message": "ready",
            }),
        )
        .await;
        assert_eq!(res["ok"], json!(false), "bad path must fail: {res:?}");
        assert!(res.get("saved_path").is_none());
        assert!(
            res["message"]
                .as_str()
                .is_some_and(|m| m.contains("拒绝下载")),
            "expected explicit rejection message: {res:?}"
        );
    }

    // 非安全 basename 或非 .zip 扩展名（不得覆盖任意文件）
    for bad_name in [
        json!("../escape.zip"),
        json!("sub/zenpie.zip"),
        json!("sub\\zenpie.zip"),
        json!("/tmp/zenpie.zip"),
        json!("C:zenpie.zip"),
        json!("zenpie.exe"),
        json!("zenpie.tar.gz"),
        json!(".zip"),
        json!(".hidden.zip"),
        json!("foo..zip"),
        json!("CON.zip"),
        json!("com1.zip"),
        json!("bad name.zip"),
        json!(""),
        json!(42),
    ] {
        let res = maybe_download_plugin_action_zip(
            &admin,
            Some(&home),
            &data_dir,
            json!({
                "ok": true,
                "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
                "filename": bad_name,
                "message": "ready",
            }),
        )
        .await;
        assert_eq!(res["ok"], json!(false), "bad filename must fail: {res:?}");
        assert!(res.get("saved_path").is_none());
        assert!(
            res["message"]
                .as_str()
                .is_some_and(|m| m.contains("拒绝保存")),
            "expected explicit filename rejection message: {res:?}"
        );
    }

    assert_eq!(
        hits.load(Ordering::SeqCst),
        0,
        "invalid download_path or filename must never send HTTP requests"
    );
    assert!(
        std::fs::read_dir(&home_downloads)
            .expect("read Downloads")
            .next()
            .is_none(),
        "Downloads directory must remain empty"
    );
    assert!(!data_dir.exists(), "fallback data_dir must not be created");

    server.abort();
}

#[tokio::test]
async fn plugin_action_zip_download_propagates_api_error_and_skips_failed_or_unrelated_actions() {
    use std::sync::atomic::Ordering;

    let (addr, hits, server) = spawn_plugin_zip_test_server(|_, _, _| {
        let err = serde_json::to_vec(&json!({
            "code": "capability_denied",
            "message": "缺少浏览器扩展导出权限",
        }))
        .expect("json");
        build_mock_http_response("403 Forbidden", "application/json", &err)
    })
    .await;
    let admin = crate::client::AdminClient::new(format!("http://{addr}"), "zp_adm_test")
        .expect("build AdminClient");

    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    // 1. 服务端非 2xx 错误响应 -> ok=false 且 message 明确、不写盘
    let failed = maybe_download_plugin_action_zip(
        &admin,
        Some(&home),
        &data_dir,
        json!({
            "ok": true,
            "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
            "filename": "zenpie-browser-extension.zip",
            "message": "ready",
        }),
    )
    .await;
    assert_eq!(failed["ok"], json!(false));
    assert!(failed.get("saved_path").is_none());
    let msg = failed["message"].as_str().expect("error message");
    assert!(msg.contains("403"), "message should include status: {msg}");
    assert!(
        msg.contains("capability_denied") && msg.contains("缺少浏览器扩展导出权限"),
        "message should surface ApiError details: {msg}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
    assert!(!home_downloads.join("zenpie-browser-extension.zip").exists());

    // 2. 插件动作本身失败（ok=false）-> 跳过下载，不发 HTTP 请求
    let skipped_failed = maybe_download_plugin_action_zip(
        &admin,
        Some(&home),
        &data_dir,
        json!({
            "ok": false,
            "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
            "filename": "zenpie-browser-extension.zip",
            "message": "动作执行失败",
        }),
    )
    .await;
    assert_eq!(skipped_failed["ok"], json!(false));
    assert_eq!(skipped_failed["message"], json!("动作执行失败"));
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 3. 普通动作不含 download_path/filename -> 原样透传，不发 HTTP 请求
    let unrelated = json!({ "ok": true, "message": "状态已刷新" });
    let passthrough =
        maybe_download_plugin_action_zip(&admin, Some(&home), &data_dir, unrelated.clone()).await;
    assert_eq!(passthrough, unrelated);
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    server.abort();
}

#[tokio::test]
async fn spawn_invoke_plugin_action_downloads_zip_and_preserves_ui_refresh_and_notifications() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let admin_key = "zp_adm_e2e_action";
    let zip_bytes = b"PK\x03\x04e2e-browser-extension".to_vec();
    let zip_for_srv = zip_bytes.clone();
    let zip_calls = Arc::new(AtomicUsize::new(0));
    let zip_calls_bg = Arc::clone(&zip_calls);

    let (addr, _hits, server) = spawn_plugin_zip_test_server(move |method, path, headers| {
        if headers.get(zenpie_api::ADMIN_HEADER).map(String::as_str) != Some(admin_key) {
            let err = serde_json::to_vec(&json!({
                "code": "unauthorized",
                "message": "missing admin header",
            }))
            .expect("json");
            return build_mock_http_response("401 Unauthorized", "application/json", &err);
        }
        if method == "POST" && path == "/api/v1/plugins/tools-browser/ui/invoke-action" {
            let body = serde_json::to_vec(&json!({
                "ok": true,
                "plugin_id": "tools-browser",
                "download_path": zenpie_api::paths::BROWSER_EXTENSION_ZIP,
                "filename": "zenpie-browser-extension.zip",
                "message": "浏览器扩展压缩包已就绪",
            }))
            .expect("json");
            return build_mock_http_response("200 OK", "application/json", &body);
        }
        if method == "GET" && path == zenpie_api::paths::BROWSER_EXTENSION_ZIP {
            let call = zip_calls_bg.fetch_add(1, Ordering::SeqCst);
            if call == 0 {
                return build_mock_http_response("200 OK", "application/zip", &zip_for_srv);
            }
            let err = serde_json::to_vec(&json!({
                "code": "device_unavailable",
                "message": "扩展未就绪",
            }))
            .expect("json");
            return build_mock_http_response("503 Service Unavailable", "application/json", &err);
        }
        let not_found = serde_json::to_vec(&json!({
            "code": "not_found",
            "message": "mock route",
        }))
        .expect("json");
        build_mock_http_response("404 Not Found", "application/json", &not_found)
    })
    .await;

    let admin = crate::client::AdminClient::new(format!("http://{addr}"), admin_key)
        .expect("build AdminClient");
    let tmp = tempfile::tempdir().expect("tempdir");
    let home = tmp.path().join("home");
    let home_downloads = home.join("Downloads");
    std::fs::create_dir_all(&home_downloads).expect("mkdir Downloads");
    let data_dir = tmp.path().join("data");

    // 场景 1：动作成功且 Zip 下载落盘成功 -> UI 刷新 + PluginActionResult(saved_path) + Notice
    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
    spawn_invoke_plugin_action_with_home(
        admin.clone(),
        None,
        Some(home.clone()),
        data_dir.clone(),
        tx,
        "tools-browser".into(),
        "download_zip".into(),
        json!({}),
    );
    let mut updates = Vec::new();
    while let Some(u) = rx.recv().await {
        let done = matches!(u, Update::Notice(_) | Update::Error(_));
        updates.push(u);
        if done {
            break;
        }
    }

    let expected_file = home_downloads.join("zenpie-browser-extension.zip");
    assert_eq!(std::fs::read(&expected_file).expect("saved zip"), zip_bytes);
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginActionRunning {
            plugin_id,
            action_id: Some(aid),
        } if plugin_id == "tools-browser" && aid == "download_zip"
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginUiLoaded { plugin_id, .. } if plugin_id == "tools-browser"
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginActionResult {
            plugin_id,
            action_id,
            result,
        } if plugin_id == "tools-browser"
            && action_id == "download_zip"
            && result["ok"] == json!(true)
            && result["saved_path"] == json!(expected_file.display().to_string())
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::PluginActionRunning {
            plugin_id,
            action_id: None,
        } if plugin_id == "tools-browser"
    )));
    assert!(updates.iter().any(|u| matches!(
        u,
        Update::Notice(msg) if msg.contains(&expected_file.display().to_string())
    )));

    // 场景 2：动作成功但 Zip 下载返回 503 -> UI 仍刷新 + PluginActionResult(ok=false) + Error 通知
    let (tx2, mut rx2) = tokio::sync::mpsc::unbounded_channel();
    spawn_invoke_plugin_action_with_home(
        admin,
        None,
        Some(home),
        data_dir,
        tx2,
        "tools-browser".into(),
        "download_zip".into(),
        json!({}),
    );
    let mut err_updates = Vec::new();
    while let Some(u) = rx2.recv().await {
        let done = matches!(u, Update::Notice(_) | Update::Error(_));
        err_updates.push(u);
        if done {
            break;
        }
    }
    assert!(err_updates.iter().any(|u| matches!(
        u,
        Update::PluginUiLoaded { plugin_id, .. } if plugin_id == "tools-browser"
    )));
    assert!(err_updates.iter().any(|u| matches!(
        u,
        Update::PluginActionResult { result, .. }
            if result["ok"] == json!(false)
                && result.get("saved_path").is_none()
                && result["message"].as_str().is_some_and(|m| m.contains("device_unavailable"))
    )));
    assert!(err_updates.iter().any(|u| matches!(
        u,
        Update::Error(msg) if msg.contains("device_unavailable")
    )));

    server.abort();
}
