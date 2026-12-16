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
use super::plugin_sync::{batch_update_model_refresh_target, format_safe_plugin_update_notice};
use super::remote::{
    RemoteHealthEntry, apply_desktop_node_update, build_workspace_summaries,
    resolve_reachable_inference_url,
};
use super::views::{
    build_plugin_action_call, derive_remote_agent_ids, live_agent_rows, manual_ota_check_feedback,
    merge_log_files, open_directory_in_explorer, parse_status_view, session_autostart_config,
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
            models: Vec::new(),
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
            models: Vec::new(),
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
fn apply_desktop_node_update_preserves_admin_key_and_upgrades_peer_when_key_added() {
    use super::UpdateRemoteServerRequest;
    use crate::federation::DesktopNodeStore;

    let tmp = std::env::temp_dir().join(format!(
        "zenpie-desktop-update-node-test-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).expect("temp dir");
    let store = DesktopNodeStore::in_data_dir(&tmp);
    store
        .upsert(DesktopNodeRecord {
            id: "home-nas".into(),
            name: "旧名称".into(),
            zone: NetworkZone::Intranet,
            env: None,
            inference_url: "http://192.168.1.50:3625".into(),
            admin_url: Some("http://192.168.1.50:3626".into()),
            admin_key: Some("zpa_existing_secret".into()),
        })
        .expect("seed node");

    // 1. Editing without a new admin_key preserves the existing admin_key while updating metadata.
    let (touched, list, saved) = apply_desktop_node_update(
        &store,
        &UpdateRemoteServerRequest {
            id: "home-nas".into(),
            name: "家里 NAS 新名".into(),
            zone: Some(NetworkZone::External),
            env: Some("家庭机房".into()),
            inference_url: "https://nas.example.com/".into(),
            admin_url: Some("https://admin.nas.example.com/".into()),
            admin_key: None,
            api_key: None,
            proxy: None,
            enabled: true,
            allow_insecure_http: false,
        },
    )
    .expect("update existing node");
    assert!(touched);
    assert_eq!(list.len(), 1);
    let saved = saved.expect("saved record");
    assert_eq!(saved.name, "家里 NAS 新名");
    assert_eq!(saved.zone, NetworkZone::External);
    assert_eq!(saved.env.as_deref(), Some("家庭机房"));
    assert_eq!(saved.inference_url, "https://nas.example.com");
    assert_eq!(
        saved.admin_url.as_deref(),
        Some("https://admin.nas.example.com")
    );
    assert_eq!(saved.admin_key.as_deref(), Some("zpa_existing_secret"));

    // 2. Peer-only node without admin_key leaves DesktopNodeStore untouched.
    let (touched_peer, list_peer, saved_peer) = apply_desktop_node_update(
        &store,
        &UpdateRemoteServerRequest {
            id: "cloud-hk".into(),
            name: "香港节点".into(),
            zone: Some(NetworkZone::External),
            env: None,
            inference_url: "https://hk.example.com".into(),
            admin_url: None,
            admin_key: None,
            api_key: None,
            proxy: None,
            enabled: true,
            allow_insecure_http: false,
        },
    )
    .expect("peer-only update");
    assert!(!touched_peer);
    assert_eq!(list_peer.len(), 1);
    assert!(saved_peer.is_none());

    // 3. Supplying an admin_key upgrades the peer-only node into DesktopNodeStore.
    let (touched_upgrade, list_upgrade, saved_upgrade) = apply_desktop_node_update(
        &store,
        &UpdateRemoteServerRequest {
            id: "cloud-hk".into(),
            name: "香港节点".into(),
            zone: Some(NetworkZone::External),
            env: Some("云端".into()),
            inference_url: "https://hk.example.com".into(),
            admin_url: Some("https://hk.example.com".into()),
            admin_key: Some("zpa_hk_admin".into()),
            api_key: None,
            proxy: None,
            enabled: true,
            allow_insecure_http: false,
        },
    )
    .expect("upgrade peer node");
    assert!(touched_upgrade);
    assert_eq!(list_upgrade.len(), 2);
    let saved_upgrade = saved_upgrade.expect("upgraded record");
    assert_eq!(saved_upgrade.id, "cloud-hk");
    assert_eq!(saved_upgrade.admin_key.as_deref(), Some("zpa_hk_admin"));

    let _ = std::fs::remove_dir_all(&tmp);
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
        release_notes: None,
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
    assert!(matches!(
        upd_rx.try_recv(),
        Ok(Update::LocalServiceState {
            state: crate::session::InstanceConnectionState::Connecting,
            version: None,
        })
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

    let rows = live_agent_rows(&host, &dirs.config, &dirs.data).await;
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

#[test]
fn derive_remote_agent_ids_collects_from_matrix_policies_and_plugins_without_hardcoding() {
    use crate::matrix::{Capability, MatrixRow};
    use zenpie_api::{AgentPoliciesDto, AgentSyncPolicyDto, PluginInfo, PluginState, SlotInfo};
    use zenpie_decl::{Assignment, LoadMode, Targets};

    // Empty remote state produces an empty list (never injects a hardcoded default tool list).
    assert!(derive_remote_agent_ids(&[], None, None, &[]).is_empty());

    let rows = vec![
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "ctx7".into(),
                label: "Context7".into(),
                enabled: true,
                targets: Targets::Specific {
                    agents: vec!["agent-alpha".into(), "beta".into()],
                },
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".into(),
            assignment: Assignment {
                id: "rust".into(),
                label: "Rust".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Dynamic,
            },
        },
    ];
    let mut policies = BTreeMap::new();
    policies.insert("agent-gamma".into(), AgentSyncPolicyDto::default());
    let agent_policies = AgentPoliciesDto {
        policies,
        ..AgentPoliciesDto::default()
    };

    let mut per_agent_ctx = BTreeMap::new();
    per_agent_ctx.insert("delta".into(), 200_000);
    let mut per_agent_effort = BTreeMap::new();
    per_agent_effort.insert("agent-beta".into(), "high".into());
    let model_policy = ModelPolicyDto {
        global_max_context_tokens: None,
        per_agent_max_context_tokens: per_agent_ctx,
        per_agent_reasoning_effort: per_agent_effort,
    };

    let plugins = vec![PluginInfo {
        id: "agent-epsilon".into(),
        name: "Epsilon Adapter".into(),
        version: "1.0.0".into(),
        slots: vec![SlotInfo {
            slot: "agent".into(),
            cardinality: "multi".into(),
        }],
        state: PluginState::Active { instantiated: true },
        enabled: true,
        ..PluginInfo::default()
    }];

    let derived =
        derive_remote_agent_ids(&rows, Some(&agent_policies), Some(&model_policy), &plugins);
    assert_eq!(derived, vec!["alpha", "beta", "delta", "epsilon", "gamma"]);
}

#[test]
fn batch_update_model_refresh_target_ignores_rolled_back_and_scopes_by_slot() {
    use crate::plugins::{
        BatchUpdateOutcome, InstalledPluginRow, LocalPluginsSnapshot, PluginHost,
    };
    use zenpie_api::ApplyUpdateResult;

    let make_row = |id: &str, slot: &str, active: bool, enabled: bool| InstalledPluginRow {
        id: id.into(),
        name: id.into(),
        version: "1.1.0".into(),
        kind: "wasm".into(),
        slots: vec![slot.into()],
        host: PluginHost::Gateway,
        source: "official".into(),
        enabled,
        active,
        state_label: if active { "已激活" } else { "未启用" }.into(),
        sha256: None,
        update: None,
        can_rollback: true,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: serde_json::Value::Null,
    };
    let local = LocalPluginsSnapshot {
        installed: vec![
            make_row("provider-zenmux", "provider", true, true),
            make_row("tools-catalog", "tools", true, true),
            make_row("tools-disabled", "tools", false, false),
            make_row("observer-usage", "observer", true, true),
        ],
        ..LocalPluginsSnapshot::default()
    };

    let only_observer = BatchUpdateOutcome {
        applied: vec![ApplyUpdateResult {
            applied: true,
            id: Some("observer-usage".into()),
            version: Some("1.1.0".into()),
            rolled_back: None,
            reason: None,
        }],
        needs_individual_review: Vec::new(),
        failed: Vec::new(),
    };
    assert_eq!(
        batch_update_model_refresh_target(&local, &only_observer),
        None
    );

    // Rolled-back tools plugin must be ignored, leaving the single applied provider tightly scoped.
    let provider_plus_rolled_back_tools = BatchUpdateOutcome {
        applied: vec![
            ApplyUpdateResult {
                applied: true,
                id: Some("provider-zenmux".into()),
                version: Some("1.1.0".into()),
                rolled_back: None,
                reason: None,
            },
            ApplyUpdateResult {
                applied: false,
                id: Some("tools-catalog".into()),
                version: None,
                rolled_back: Some("1.0.0".into()),
                reason: Some("health check failed".into()),
            },
        ],
        needs_individual_review: Vec::new(),
        failed: Vec::new(),
    };
    assert_eq!(
        batch_update_model_refresh_target(&local, &provider_plus_rolled_back_tools),
        Some((Some("provider-zenmux".into()), None))
    );

    // Applied active tools plugin refreshes all configured providers.
    let provider_plus_tools = BatchUpdateOutcome {
        applied: vec![
            ApplyUpdateResult {
                applied: true,
                id: Some("provider-zenmux".into()),
                version: Some("1.1.0".into()),
                rolled_back: None,
                reason: None,
            },
            ApplyUpdateResult {
                applied: true,
                id: Some("tools-catalog".into()),
                version: Some("1.1.0".into()),
                rolled_back: None,
                reason: None,
            },
        ],
        needs_individual_review: Vec::new(),
        failed: Vec::new(),
    };
    assert_eq!(
        batch_update_model_refresh_target(&local, &provider_plus_tools),
        Some((None, None))
    );

    // Disabled tools plugin does not trigger a refresh.
    let disabled_tools = BatchUpdateOutcome {
        applied: vec![ApplyUpdateResult {
            applied: true,
            id: Some("tools-disabled".into()),
            version: Some("1.1.0".into()),
            rolled_back: None,
            reason: None,
        }],
        needs_individual_review: Vec::new(),
        failed: Vec::new(),
    };
    assert_eq!(
        batch_update_model_refresh_target(&local, &disabled_tools),
        None
    );
}
