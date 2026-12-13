use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;
use zenpie_agent::{LocalPlugin, LocalState};
use zenpie_api::{
    ModelPolicyDto, ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::agent_autosync::{AutoResyncScope, select_auto_resync_candidates};
use super::commands::{
    PostInstallActivationPlan, ProviderInstallAction, classify_installed_provider,
    hub_model_refresh_target, hub_new_provider_target, plan_post_install_activation,
    providers_needing_default_models_enabled,
};
use super::models::synthesize_detailed_models;
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};

#[test]
fn provider_install_classification_and_new_provider_default_models_enable_work() {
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
            make_row("provider-mimo", "provider", false, false),
            make_row("provider-glm", "provider", true, true),
            make_row("agent-pi", "agent", false, false),
        ],
        exclusive_slots: Vec::new(),
        update_count: 0,
        diagnostics: BTreeMap::new(),
        descriptions: BTreeMap::new(),
        icons: BTreeMap::new(),
    };
    assert_eq!(
        classify_installed_provider(&local, "provider-mimo"),
        ProviderInstallAction::NeedsEnable
    );
    assert_eq!(
        classify_installed_provider(&local, "provider-glm"),
        ProviderInstallAction::AlreadyEnabled
    );
    assert_eq!(
        classify_installed_provider(&local, "agent-pi"),
        ProviderInstallAction::NotProvider
    );

    // Custom-std endpoint save triggers model refresh and default-model enable check.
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
    assert_eq!(
        hub_new_provider_target(&std_req),
        Some(("provider-std".into(), Some("ollama-lan".into())))
    );

    // Newly configured provider with 0 enabled models (e.g. stale allowlist: []) is selected for enabling.
    let resp = ProviderModelsResponse {
        providers: vec![
            ProviderModelsEntry {
                plugin_id: "provider-mimo".into(),
                provider_id: "mimo".into(),
                pool: "mimo".into(),
                status: ProviderModelFetchStatus::Ok,
                selection_mode: "allowlist".into(),
                enabled_count: 0,
                models: vec![ProviderModelItem {
                    id: "mimo-v2.6-pro".into(),
                    enabled: false,
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
            ProviderModelsEntry {
                plugin_id: "provider-glm".into(),
                provider_id: "glm-bigmodel-coding".into(),
                pool: "glm-bigmodel-coding".into(),
                status: ProviderModelFetchStatus::Ok,
                enabled_count: 1,
                models: vec![ProviderModelItem {
                    id: "glm-5.4".into(),
                    enabled: true,
                    ..ProviderModelItem::default()
                }],
                ..ProviderModelsEntry::default()
            },
        ],
        ..ProviderModelsResponse::default()
    };
    assert_eq!(
        providers_needing_default_models_enabled(&resp, "provider-mimo", Some("mimo")),
        vec![("provider-mimo".into(), "mimo".into())]
    );
    assert!(
        providers_needing_default_models_enabled(&resp, "provider-glm", None).is_empty(),
        "already-enabled provider must not be overridden"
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
        can_rollback: false,
        capabilities: serde_json::Value::Null,
        icon_svg: None,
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
        .find(|m| m.id == "meta/muse-ember-1.1")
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
        .find(|m| m.id == "small-model")
        .expect("small model");
    assert_eq!(
        small.limit,
        Some(ProviderModelLimit {
            context: Some(128_000),
            output: Some(64_000),
        })
    );
}
