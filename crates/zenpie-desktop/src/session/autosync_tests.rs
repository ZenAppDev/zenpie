use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use zenpie_agent::{LocalPlugin, LocalState};
use zenpie_api::{
    ModelPolicyDto, ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::agent_autosync::{AutoResyncScope, select_auto_resync_candidates};
use super::commands::{
    PostInstallActivationPlan, hub_model_refresh_target, plan_post_install_activation,
    plugin_model_refresh_target,
};
use super::models::synthesize_detailed_models;
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};

#[test]
fn plugin_model_refresh_target_scopes_provider_and_tools_slots_and_skips_inactive() {
    let make_row = |id: &str, slots: &[&str], active: bool, enabled: bool| InstalledPluginRow {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        kind: "wasm".into(),
        slots: slots.iter().map(|s| (*s).into()).collect(),
        host: PluginHost::Gateway,
        source: "official".into(),
        enabled,
        active,
        state_label: if active { "运行中" } else { "已停用" }.into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: serde_json::Value::Null,
    };
    let local = LocalPluginsSnapshot {
        installed: vec![
            make_row("provider-disabled", &["provider"], false, false),
            make_row("provider-glm", &["provider"], true, true),
            make_row("provider-openai", &["provider"], true, true),
            make_row("tools-catalog", &["tools"], true, true),
            make_row("tools-disabled", &["tools"], false, false),
            make_row("agent-pi", &["agent"], true, true),
            make_row("observer-usage", &["observer"], true, true),
        ],
        exclusive_slots: Vec::new(),
        update_count: 0,
        diagnostics: BTreeMap::new(),
        descriptions: BTreeMap::new(),
        icons: BTreeMap::new(),
    };

    // Single active provider plugin -> scoped to that plugin_id.
    assert_eq!(
        plugin_model_refresh_target(&local, &["provider-glm"]),
        Some((Some("provider-glm".into()), None))
    );
    // Duplicate IDs or mixed with non-provider/non-tools plugins stay tightly scoped.
    assert_eq!(
        plugin_model_refresh_target(&local, &["provider-glm", "provider-glm", "observer-usage"]),
        Some((Some("provider-glm".into()), None))
    );
    // Inactive / disabled provider or tools plugins never trigger a refresh.
    assert_eq!(
        plugin_model_refresh_target(&local, &["provider-disabled"]),
        None
    );
    assert_eq!(
        plugin_model_refresh_target(&local, &["tools-disabled"]),
        None
    );
    assert_eq!(
        plugin_model_refresh_target(&local, &["agent-pi", "observer-usage"]),
        None
    );
    // Active tools plugin (alone or combined with a provider plugin) refreshes all configured providers.
    assert_eq!(
        plugin_model_refresh_target(&local, &["tools-catalog"]),
        Some((None, None))
    );
    assert_eq!(
        plugin_model_refresh_target(&local, &["provider-glm", "tools-catalog"]),
        Some((None, None))
    );
    // Multiple distinct active provider plugins refresh all configured providers in one call.
    assert_eq!(
        plugin_model_refresh_target(&local, &["provider-glm", "provider-openai"]),
        Some((None, None))
    );

    // Custom-std endpoint save triggers model refresh without forcing mode="all".
    let std_req = crate::hub::Request::SaveProviderStdInstance {
        plugin_id: "provider-std".into(),
        id: "ollama-lan".into(),
        label: "Ollama".into(),
        protocol: "openai".into(),
        base_url: "http://192.168.1.50:11434".into(),
    };
    assert_eq!(
        hub_model_refresh_target(&std_req),
        Some((Some("provider-std".into()), Some("ollama-lan".into())))
    );

    // Local import & host-grant login requests also trigger model refresh and models auto-resync.
    let finish_req = zenpie_api::ProviderFinishRequest {
        auth_id: "auth-local".into(),
        input: String::new(),
        label: String::new(),
    };
    let local_import_req = crate::hub::Request::ProviderFinishLocalImport {
        plugin: "provider-demo".into(),
        provider: "demo-oauth".into(),
        req: finish_req.clone(),
        source: crate::local_import::ProbedLocalSource {
            id: "cli".into(),
            label: "CLI".into(),
            description: None,
            kind: crate::local_import::LocalSourceKind::JsonFile {
                companion_from_field: None,
            },
            declared_path: "$HOME/.demo/creds.json".into(),
            allowed_paths: vec!["$HOME/.demo/creds.json".into()],
            detected_path: None,
            fallback_display_path: None,
        },
    };
    assert_eq!(
        hub_model_refresh_target(&local_import_req),
        Some((Some("provider-demo".into()), Some("demo-oauth".into())))
    );
    assert_eq!(
        AutoResyncScope::for_hub_request(&local_import_req),
        Some(AutoResyncScope::models())
    );

    let grant_finish_req = crate::hub::Request::GrantProviderHostAndFinish {
        plugin: "provider-demo".into(),
        provider: "demo-sso".into(),
        req: finish_req,
        host: "idp.example.com".into(),
    };
    assert_eq!(
        hub_model_refresh_target(&grant_finish_req),
        Some((Some("provider-demo".into()), Some("demo-sso".into())))
    );
    assert_eq!(
        AutoResyncScope::for_hub_request(&grant_finish_req),
        Some(AutoResyncScope::models())
    );
}

#[test]
fn post_install_activation_plan_respects_install_only_and_install_and_enable() {
    let make_row = |id: &str, slot: &str, active: bool, enabled: bool| InstalledPluginRow {
        id: id.into(),
        name: id.into(),
        version: "1.0.0".into(),
        kind: "wasm".into(),
        slots: vec![slot.into()],
        host: PluginHost::Gateway,
        source: "official".into(),
        enabled,
        active,
        state_label: if active { "运行中" } else { "已停用" }.into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: serde_json::Value::Null,
    };
    let local = LocalPluginsSnapshot {
        installed: vec![
            make_row("provider-openai", "provider", true, true),
            make_row("tools-doctor", "tools", true, true),
            make_row("mcp-hub", "mcp", false, false),
            make_row("middleware-redact", "middleware", false, false),
        ],
        exclusive_slots: Vec::new(),
        update_count: 0,
        diagnostics: BTreeMap::new(),
        descriptions: BTreeMap::new(),
        icons: BTreeMap::new(),
    };

    // 「仅安装」：后端默认自动启用的 provider / tools 需要显式停用，其余保持未启用
    assert_eq!(
        plan_post_install_activation(&local, "provider-openai", false),
        PostInstallActivationPlan::Disable
    );
    assert_eq!(
        plan_post_install_activation(&local, "tools-doctor", false),
        PostInstallActivationPlan::Disable
    );
    assert_eq!(
        plan_post_install_activation(&local, "mcp-hub", false),
        PostInstallActivationPlan::Noop { is_provider: false }
    );
    assert_eq!(
        plan_post_install_activation(&local, "middleware-redact", false),
        PostInstallActivationPlan::Noop { is_provider: false }
    );

    // 「安装并启用」：独占核心组件走 switch_exclusive，普通插件走 Enable，已自动启用的 provider 保留 is_provider
    assert_eq!(
        plan_post_install_activation(&local, "provider-openai", true),
        PostInstallActivationPlan::Noop { is_provider: true }
    );
    assert_eq!(
        plan_post_install_activation(&local, "mcp-hub", true),
        PostInstallActivationPlan::SwitchExclusive { slot: "mcp".into() }
    );
    assert_eq!(
        plan_post_install_activation(&local, "middleware-redact", true),
        PostInstallActivationPlan::Enable { is_provider: false }
    );
}

#[test]
fn auto_resync_scope_and_candidate_selection_cover_pi_and_skip_private_or_unsynced() {
    assert_eq!(
        AutoResyncScope::for_sse_event("provider.models_updated"),
        Some(AutoResyncScope::models())
    );
    assert_eq!(
        AutoResyncScope::for_sse_event("keypool.changed"),
        Some(AutoResyncScope::models())
    );
    assert_eq!(
        AutoResyncScope::for_sse_event("models.policy_updated"),
        Some(AutoResyncScope::models())
    );
    assert_eq!(
        AutoResyncScope::for_sse_event("router.changed"),
        Some(AutoResyncScope::models())
    );
    assert_eq!(
        AutoResyncScope::for_sse_event("mcp.changed"),
        Some(AutoResyncScope::mcp())
    );
    assert_eq!(AutoResyncScope::for_sse_event("monitor.updated"), None);

    let make_agent = |id: &str, active: bool| LocalPlugin {
        id: id.into(),
        name: id.into(),
        description: String::new(),
        version: "1.0.0".into(),
        kind: "wasm".into(),
        slots: vec!["agent".into()],
        sha256: None,
        source: String::new(),
        enabled: active,
        pinned: false,
        can_rollback: false,
        capabilities: serde_json::Value::Null,
        icon_svg: None,
        ui_label: None,
        agent_paths: Vec::new(),
        state: if active {
            LocalState::Active
        } else {
            LocalState::Inactive
        },
    };
    let plugins = vec![
        make_agent("agent-pi", true),
        make_agent("agent-zed", true),
        make_agent("agent-codex", true),
        make_agent("agent-claude", true),
        make_agent("agent-disabled", false),
    ];
    let mut detections = BTreeMap::new();
    for id in [
        "agent-pi",
        "agent-zed",
        "agent-codex",
        "agent-claude",
        "agent-disabled",
    ] {
        detections.insert(id.to_string(), (true, Some(format!("/bin/{id}"))));
    }
    // `agent-claude` was never synced -> must NOT be auto-hijacked.
    let synced_ids: BTreeSet<String> = ["agent-pi", "agent-zed", "agent-codex", "agent-disabled"]
        .into_iter()
        .map(str::to_string)
        .collect();
    let mut policies = BTreeMap::new();
    policies.insert("agent-pi".into(), AgentSyncPolicy::default());
    policies.insert(
        "agent-zed".into(),
        AgentSyncPolicy {
            mode: AgentOwnershipMode::Private,
            ..AgentSyncPolicy::default()
        },
    );
    policies.insert(
        "agent-codex".into(),
        AgentSyncPolicy {
            sync_models: false,
            sync_mcp: true,
            ..AgentSyncPolicy::default()
        },
    );

    let model_cands = select_auto_resync_candidates(
        &plugins,
        &detections,
        &synced_ids,
        &policies,
        AutoResyncScope::models(),
        None,
        None,
    );
    let model_ids: Vec<&str> = model_cands.iter().map(|c| c.plugin_id.as_str()).collect();
    assert_eq!(model_ids, vec!["agent-pi"]);

    let mcp_cands = select_auto_resync_candidates(
        &plugins,
        &detections,
        &synced_ids,
        &policies,
        AutoResyncScope::mcp(),
        None,
        None,
    );
    let mcp_ids: Vec<&str> = mcp_cands.iter().map(|c| c.plugin_id.as_str()).collect();
    assert_eq!(mcp_ids, vec!["agent-pi", "agent-codex"]);
}

#[test]
fn synthesize_detailed_models_clamps_output_to_effective_context_and_keeps_real_efforts() {
    let pm = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            label: "ZenMux Builder".into(),
            pool: "zenmux-builder".into(),
            status: ProviderModelFetchStatus::Ok,
            models: vec![
                ProviderModelItem {
                    id: "meta/muse-ember-1.1".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(1_048_576),
                        output: Some(524_288),
                    }),
                    reasoning_efforts: vec![
                        "minimal".into(),
                        "low".into(),
                        "medium".into(),
                        "high".into(),
                        "xhigh".into(),
                        "max".into(),
                    ],
                    ..ProviderModelItem::default()
                },
                ProviderModelItem {
                    id: "small-model".into(),
                    enabled: true,
                    limit: Some(ProviderModelLimit {
                        context: Some(128_000),
                        output: Some(64_000),
                    }),
                    ..ProviderModelItem::default()
                },
            ],
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };
    let policy = ModelPolicyDto {
        global_max_context_tokens: Some(262_144),
        ..ModelPolicyDto::default()
    };
    let out = synthesize_detailed_models(&pm, &json!({}), &policy);
    let muse = out
        .iter()
        .find(|m| m.id == "zenmux-builder/meta/muse-ember-1.1")
        .expect("muse model");
    assert_eq!(
        muse.limit,
        Some(ProviderModelLimit {
            context: Some(262_144),
            output: Some(262_144),
        })
    );
    assert_eq!(
        muse.reasoning_efforts,
        vec!["minimal", "low", "medium", "high", "xhigh", "max"]
    );
    let small = out
        .iter()
        .find(|m| m.id == "zenmux-builder/small-model")
        .expect("small model");
    assert_eq!(
        small.limit,
        Some(ProviderModelLimit {
            context: Some(128_000),
            output: Some(64_000),
        })
    );
}

#[test]
fn models_fresh_throttle_and_periodic_ota_check_gates_work() {
    use std::time::{Duration, Instant};

    use zenpie_x::ota::{AssetFamily, PendingManifest, PreparedUpdate, ReleaseOffer, UpdateState};

    use super::plugin_sync::{MODEL_FRESH_THROTTLE, should_ensure_models_fresh};
    use super::worker::{
        PERIODIC_OTA_CHECK_INTERVAL, PERIODIC_PLUGIN_SYNC_INTERVAL, should_run_periodic_ota_check,
    };

    assert_eq!(MODEL_FRESH_THROTTLE, Duration::from_secs(30));
    assert_eq!(PERIODIC_OTA_CHECK_INTERVAL, Duration::from_secs(3600));
    assert_eq!(PERIODIC_PLUGIN_SYNC_INTERVAL, Duration::from_secs(900));

    let t0 = Instant::now();
    assert!(should_ensure_models_fresh(None, t0, MODEL_FRESH_THROTTLE));
    assert!(!should_ensure_models_fresh(
        Some(t0),
        t0 + Duration::from_secs(10),
        MODEL_FRESH_THROTTLE
    ));
    assert!(!should_ensure_models_fresh(
        Some(t0),
        t0 + Duration::from_secs(29),
        MODEL_FRESH_THROTTLE
    ));
    assert!(should_ensure_models_fresh(
        Some(t0),
        t0 + Duration::from_secs(30),
        MODEL_FRESH_THROTTLE
    ));

    let offer = ReleaseOffer {
        version: "0.0.8".into(),
        tag: "v0.0.8".into(),
        asset_name: "zenpie-v0.0.8.zip".into(),
        download_url: "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.8/zenpie.zip"
            .into(),
        checksum_url:
            "https://github.com/ZenAppDev/zenpie/releases/download/v0.0.8/zenpie.zip.sha256".into(),
        notes_url: None,
        release_notes: None,
        is_zip: true,
        is_prerelease: false,
    };
    let prepared = PreparedUpdate {
        version: "0.0.8".into(),
        manifest_path: std::path::PathBuf::from("staged/manifest.json"),
        manifest: PendingManifest {
            version: "0.0.8".into(),
            family: AssetFamily::Zenpie,
            entries: Vec::new(),
            relaunch_target: None,
            relaunch_args: Vec::new(),
            release_notes: None,
            notes_url: None,
        },
    };

    // Allowed states when auto_check is enabled and not disabled or manually checking.
    assert!(should_run_periodic_ota_check(
        false,
        true,
        false,
        &UpdateState::Idle
    ));
    assert!(should_run_periodic_ota_check(
        false,
        true,
        false,
        &UpdateState::UpToDate
    ));
    assert!(should_run_periodic_ota_check(
        false,
        true,
        false,
        &UpdateState::Available(offer)
    ));
    assert!(should_run_periodic_ota_check(
        false,
        true,
        false,
        &UpdateState::Failed("network".into())
    ));

    // Blocked when disabled, auto_check off, manual check in flight, or active/staged update.
    assert!(!should_run_periodic_ota_check(
        true,
        true,
        false,
        &UpdateState::Idle
    ));
    assert!(!should_run_periodic_ota_check(
        false,
        false,
        false,
        &UpdateState::Idle
    ));
    assert!(!should_run_periodic_ota_check(
        false,
        true,
        true,
        &UpdateState::Idle
    ));
    assert!(!should_run_periodic_ota_check(
        false,
        true,
        false,
        &UpdateState::Checking
    ));
    assert!(!should_run_periodic_ota_check(
        false,
        true,
        false,
        &UpdateState::Downloading {
            version: "0.0.8".into(),
        }
    ));
    assert!(!should_run_periodic_ota_check(
        false,
        true,
        false,
        &UpdateState::Ready(prepared)
    ));
}
