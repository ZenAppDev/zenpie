use std::path::{Path, PathBuf};

use serde_json::json;
use zenpie_api::{
    LogFileInfo, ModelPolicyDto, ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse, StatusItem, StatusTone, StatusView,
};
use zenpie_x::logging::LogFileEntry;
use zenpie_x::ota::{ReleaseOffer, UpdateState};

use super::models::{effective_skills_enabled, synthesize_detailed_models};
use super::types::{SseAction, Update, classify_sse_event};
use super::views::{
    build_plugin_action_call, manual_ota_check_feedback, merge_log_files, parse_status_view,
    session_autostart_config,
};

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

    // Smaller native model must NOT be inflated by the 524_288 global cap.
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
fn session_autostart_config_includes_minimized_flag() {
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
            crate::win_install::MINIMIZED_ARG.to_string(),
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
        version: "0.4.1".into(),
        tag: "v0.4.1".into(),
        asset_name: "zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip".into(),
        download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.4.1/zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip".into(),
        checksum_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.4.1/zenpie-desktop-v0.4.1-x86_64-pc-windows-msvc.zip.sha256".into(),
        notes_url: None,
        is_zip: true,
        is_prerelease: false,
    };
    let available = manual_ota_check_feedback(&UpdateState::Available(offer.clone()), false);
    assert!(
        matches!(available, Some(Update::Notice(msg)) if msg.contains("v0.4.1") && msg.contains("系统抽屉的「更新」"))
    );

    let auto_dl = manual_ota_check_feedback(&UpdateState::Available(offer), true);
    assert!(matches!(auto_dl, Some(Update::Notice(msg)) if msg.contains("自动下载")));

    let ready = manual_ota_check_feedback(
        &UpdateState::Ready(zenpie_x::ota::PreparedUpdate {
            version: "0.4.2".into(),
            manifest_path: PathBuf::from("/tmp/zenpie-ota/manifest.json"),
            manifest: zenpie_x::ota::PendingManifest {
                version: "0.4.2".into(),
                family: zenpie_x::ota::AssetFamily::Zenpie,
                entries: Vec::new(),
                relaunch_target: None,
                relaunch_args: Vec::new(),
            },
        }),
        false,
    );
    assert!(
        matches!(ready, Some(Update::Notice(msg)) if msg.contains("v0.4.2") && msg.contains("重启并应用更新"))
    );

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
fn effective_skills_enabled_tracks_gateway_fallback_when_no_local_plugin() {
    let dir = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(dir.path());
    dirs.ensure().expect("ensure dirs");
    let host = zenpie_agent::LocalHost::open_for_current_user_dirs(dirs).expect("open host");

    assert!(!host.skills_enabled());
    assert!(!effective_skills_enabled(false, &host));
    assert!(effective_skills_enabled(true, &host));
}
