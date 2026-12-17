use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::json;
use zenpie_api::{
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit, ProviderModelsEntry,
};
use zenpie_core::config::{GatewayConfig, ModelSelectionMode, ProviderModelSelection};

use zenpie_x::SingleFlight;

use super::reasoning::{clamp_effort, sanitize_item_schema};
use super::routes_sync::{
    apply_initial_catalog_policy, normalize_provider_models, prune_inactive_plugin_routes,
    prune_unconfigured_pool_routes, store_router_config, sync_routes_with_config,
    sync_routes_with_router_for_plugins, sync_routes_with_router_id,
};
use super::store::{CACHE_FILENAME, ProviderMeta, ProviderModelsStore};

pub(super) fn item(id: &str, protocols: &[&str]) -> ProviderModelItem {
    ProviderModelItem {
        id: id.to_string(),
        name: id.to_string(),
        protocols: protocols.iter().map(|s| (*s).to_string()).collect(),
        ..ProviderModelItem::default()
    }
}

#[test]
fn normalize_handles_all_plugin_formats_and_deduplicates() {
    let raw = json!([
        {
            "id": "MiniMax-M4",
            "name": "MiniMax M4",
            "protocols": ["openai", "anthropic"],
            "limit": {"context": 1048536, "output": 262144},
            "preferred_api": "messages",
            "supported_apis": ["chat.completions", "messages"]
        },
        {"id": "MiniMax-M4", "name": "duplicate"},
        {"id": "claude-sonnet-4-6", "display_name": "Claude Sonnet 4.6"},
        "plain-model-id",
        {"id": ""}
    ]);
    let list = normalize_provider_models(&raw, &["openai".into()]);
    assert_eq!(list.len(), 3);
    assert_eq!(list[0].id, "MiniMax-M4");
    assert_eq!(list[0].protocols, vec!["openai", "anthropic"]);
    assert_eq!(
        list[0].limit,
        Some(ProviderModelLimit {
            context: Some(1_048_536),
            output: Some(262_144),
        })
    );
    assert_eq!(list[1].name, "Claude Sonnet 4.6");
    assert_eq!(list[1].protocols, vec!["openai"]);
    assert_eq!(list[2].id, "plain-model-id");
}

#[test]
fn swr_cache_persists_recovers_corrupt_and_preserves_models_on_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join(CACHE_FILENAME), b"{broken").expect("corrupt");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    assert!(store.snapshot(1000).providers.is_empty());
    assert!(store.is_stale("provider-minimax", "minimax-cn", 1000));

    let protocols = vec!["openai".to_string(), "anthropic".to_string()];
    let meta = ProviderMeta {
        plugin_id: "provider-minimax",
        provider_id: "minimax-cn",
        label: "MiniMax CN",
        pool: "minimax-cn",
        protocols: &protocols,
    };

    let (entry, changed) = store.record_result(
        meta,
        Ok(vec![item("MiniMax-M4", &["openai", "anthropic"])]),
        120,
        1000,
    );
    assert!(changed);
    assert_eq!(entry.added, vec!["MiniMax-M4"]);
    assert!(!store.is_stale("provider-minimax", "minimax-cn", 1500));
    assert!(store.is_stale("provider-minimax", "minimax-cn", 2800));

    let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let snap = reopened.snapshot(1500);
    assert_eq!(snap.providers.len(), 1);
    assert!(!snap.providers[0].stale);
    assert_eq!(snap.providers[0].models[0].id, "MiniMax-M4");

    let (err_entry, err_changed) = reopened.record_result(
        meta,
        Err((ProviderModelFetchStatus::Error, "上游超时".into())),
        500,
        3000,
    );
    assert!(!err_changed);
    assert!(err_entry.stale);
    assert_eq!(err_entry.status, ProviderModelFetchStatus::Error);
    assert_eq!(err_entry.models.len(), 1);
    assert_eq!(err_entry.models[0].id, "MiniMax-M4");
    assert_eq!(err_entry.fetched_at, 1000);

    let (next, next_changed) = reopened.record_result(
        meta,
        Ok(vec![item("MiniMax-M5", &["openai", "anthropic"])]),
        95,
        3100,
    );
    assert!(next_changed);
    assert_eq!(next.added, vec!["MiniMax-M5"]);
    assert_eq!(next.removed, vec!["MiniMax-M4"]);
}

#[test]
fn route_sync_prunes_legacy_auto_discovered_routes_and_migrates_default_and_aliases() {
    let mut cfg = GatewayConfig::default();
    let initial_router = json!({
        "default_route": "MiniMax-M5",
        "aliases": { "fast": "MiniMax-M5", "custom-alias": "MiniMax-M4" },
        "routes": [
            {
                "name": "MiniMax-M4",
                "strategy": "round_robin",
                "auto_discovered": false,
                "candidates": [{"plugin": "provider-custom", "provider": "custom", "model": "MiniMax-M4"}]
            },
            {
                "name": "MiniMax-M5",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [{"plugin": "provider-minimax", "provider": "minimax-cn", "pool": "minimax-cn", "model": "MiniMax-M5"}]
            }
        ]
    });
    cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);

    let (added, pruned) = sync_routes_with_config(&mut cfg, &[]);
    assert!(added.is_empty());
    assert_eq!(pruned, 1);
    assert_eq!(cfg.router.routes.len(), 1);
    assert_eq!(cfg.router.routes[0].name, "MiniMax-M4");
    assert_eq!(cfg.router.routes[0].strategy, "round_robin");
    assert_eq!(
        cfg.router.default_route.as_deref(),
        Some("minimax-cn/MiniMax-M5")
    );
    assert_eq!(
        cfg.router.aliases.get("fast").map(String::as_str),
        Some("minimax-cn/MiniMax-M5")
    );
    assert_eq!(
        cfg.router.aliases.get("custom-alias").map(String::as_str),
        Some("MiniMax-M4")
    );
    let (added2, pruned2) = sync_routes_with_config(&mut cfg, &[]);
    assert!(added2.is_empty());
    assert_eq!(pruned2, 0);
}

#[tokio::test]
async fn single_flight_deduplicates_concurrent_refreshes() {
    let flight = Arc::new(SingleFlight::<u32>::default());
    let calls = Arc::new(AtomicUsize::new(0));
    let f1 = Arc::clone(&flight);
    let f2 = Arc::clone(&flight);
    let c1 = Arc::clone(&calls);
    let c2 = Arc::clone(&calls);
    let (r1, r2) = tokio::join!(
        f1.run_str("provider-std/openai", async move {
            c1.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(40)).await;
            Ok(42)
        }),
        f2.run_str("provider-std/openai", async move {
            c2.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(Duration::from_millis(40)).await;
            Ok(42)
        }),
    );
    assert_eq!(r1, Ok(42));
    assert_eq!(r2, Ok(42));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}

#[test]
fn generic_reasoning_effort_normalization_fallback_and_clamping_work_without_catalog_plugin() {
    let raw = json!([
        {
            "id": "model-a",
            "reasoning_efforts": ["max", "low", "high", "low"],
            "default_reasoning_effort": "high",
            "capabilities": {"reasoning": true}
        },
        {
            "id": "custom-think",
            "capabilities": {"reasoning": true, "reasoning_efforts": ["xhigh", "medium"]}
        },
        {
            "id": "generic-think",
            "capabilities": {"reasoning": true}
        },
        {"id": "plain-chat-off", "capabilities": {"reasoning": false}},
        {
            "id": "contradictory-chat",
            "capabilities": {"reasoning": false},
            "reasoning_efforts": ["low", "high"],
            "default_reasoning_effort": "high"
        },
        {"id": "plain-chat"}
    ]);

    let list = normalize_provider_models(&raw, &["openai".into()]);
    let by_id: BTreeMap<&str, &ProviderModelItem> =
        list.iter().map(|m| (m.id.as_str(), m)).collect();

    assert_eq!(
        by_id["model-a"].reasoning_efforts,
        vec!["low", "high", "max"]
    );
    assert_eq!(
        by_id["model-a"].default_reasoning_effort.as_deref(),
        Some("high")
    );
    assert_eq!(
        by_id["custom-think"].reasoning_efforts,
        vec!["medium", "xhigh"]
    );
    assert_eq!(
        by_id["generic-think"].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    assert!(by_id["plain-chat-off"].reasoning_efforts.is_empty());
    assert!(by_id["contradictory-chat"].reasoning_efforts.is_empty());
    assert_eq!(by_id["contradictory-chat"].default_reasoning_effort, None);
    assert!(by_id["plain-chat"].reasoning_efforts.is_empty());

    let mut stale_item = ProviderModelItem {
        id: "stale-chat".into(),
        capabilities: Some(json!({"reasoning": false})),
        reasoning_efforts: vec!["high".into()],
        default_reasoning_effort: Some("high".into()),
        ..ProviderModelItem::default()
    };
    sanitize_item_schema(&mut stale_item, &["openai".into()]);
    assert!(stale_item.reasoning_efforts.is_empty());
    assert_eq!(stale_item.default_reasoning_effort, None);

    let custom = &by_id["model-a"].reasoning_efforts;
    assert_eq!(clamp_effort("medium", custom).as_deref(), Some("high"));
    assert_eq!(clamp_effort("xhigh", custom).as_deref(), Some("max"));
    assert_eq!(clamp_effort("max", custom).as_deref(), Some("max"));
    assert_eq!(
        clamp_effort("off", &["none".into(), "high".into()]).as_deref(),
        Some("none")
    );
    assert_eq!(clamp_effort("high", &[]), None);
}

#[test]
fn route_sync_prunes_disabled_auto_discovered_routes_but_preserves_user_routes() {
    let mut cfg = GatewayConfig::default();
    let initial_router = json!({
        "routes": [
            {
                "name": "user-custom-model",
                "strategy": "failover",
                "auto_discovered": false,
                "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "user-custom-model"}]
            },
            {
                "name": "gpt-4o-mini",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [{"plugin": "provider-std", "provider": "openai", "model": "gpt-4o-mini"}]
            }
        ]
    });
    cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);

    let entries = vec![ProviderModelsEntry {
        plugin_id: "provider-std".into(),
        provider_id: "openai".into(),
        label: "OpenAI".into(),
        pool: "openai".into(),
        protocols: vec!["openai".into()],
        status: ProviderModelFetchStatus::Ok,
        models: vec![
            item("user-custom-model", &["openai"]),
            item("gpt-4o-mini", &["openai"]),
            item("gpt-5", &["openai"]),
        ],
        ..ProviderModelsEntry::default()
    }];

    cfg.set_model_selection(
        "provider-std",
        "openai",
        ProviderModelSelection {
            mode: ModelSelectionMode::Allowlist,
            enabled: vec!["gpt-5".into()],
            disabled: vec![],
        },
    );
    let (added, pruned) = sync_routes_with_config(&mut cfg, &entries);
    assert!(added.is_empty());
    assert_eq!(pruned, 1);

    let names: Vec<&str> = cfg.router.routes.iter().map(|r| r.name.as_str()).collect();
    assert!(names.contains(&"user-custom-model"));
    assert!(!names.contains(&"gpt-4o-mini"));
    assert!(!names.contains(&"gpt-5"));
}

#[test]
fn route_sync_preserves_decision_and_candidate_id_description_across_mirror() {
    let mut cfg = GatewayConfig::default();
    let decision_cfg = json!({
        "enabled": true,
        "kind": "systemone",
        "base_url": "https://decision.example.com/v1",
        "model": "jev-latest",
        "pool": "jev-main",
        "timeout_ms": 800,
        "min_confidence": 0.6
    });
    let initial_router = json!({
        "routes": [
            {
                "name": "smart-coding",
                "strategy": "failover",
                "auto_discovered": false,
                "decision": decision_cfg,
                "candidates": [
                    {
                        "id": "sonnet-default",
                        "description": "Routine feature work",
                        "supports_images": false,
                        "plugin": "provider-std",
                        "provider": "openai",
                        "model": "gpt-4o",
                        "protocol": "openai"
                    }
                ]
            }
        ]
    });
    cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);

    let entries = vec![ProviderModelsEntry {
        plugin_id: "provider-std".into(),
        provider_id: "openai".into(),
        label: "OpenAI".into(),
        pool: "openai".into(),
        protocols: vec!["openai".into()],
        status: ProviderModelFetchStatus::Ok,
        models: vec![item("gpt-4o", &["openai"]), item("gpt-5", &["openai"])],
        ..ProviderModelsEntry::default()
    }];

    let (added, pruned) = sync_routes_with_config(&mut cfg, &entries);
    assert!(added.is_empty());
    assert_eq!(pruned, 0);

    let smart = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "smart-coding")
        .expect("smart-coding preserved");
    assert_eq!(smart.decision.as_ref(), Some(&decision_cfg));
    assert_eq!(smart.candidates[0].id.as_deref(), Some("sonnet-default"));
    assert_eq!(
        smart.candidates[0].description.as_deref(),
        Some("Routine feature work")
    );
    assert_eq!(smart.candidates[0].supports_images, Some(false));

    assert!(cfg.plugin_settings.is_empty());
    let legacy = cfg.router.to_legacy_value();
    let legacy_routes = legacy["routes"].as_array().expect("routes array");
    let legacy_smart = legacy_routes
        .iter()
        .find(|r| r["name"] == "smart-coding")
        .expect("legacy smart-coding");
    assert_eq!(legacy_smart["decision"], decision_cfg);
    assert_eq!(legacy_smart["candidates"][0]["id"], "sonnet-default");
    assert_eq!(
        legacy_smart["candidates"][0]["description"],
        "Routine feature work"
    );
    assert_eq!(legacy_smart["candidates"][0]["supports_images"], false);
    assert_eq!(legacy_routes.len(), 1);
}

#[test]
fn provider_qualified_store_lookup_disambiguates_colliding_models_and_respects_visibility() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open(dir.path());
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-zenmux",
            provider_id: "zenmux-builder",
            label: "ZenMux Builder",
            pool: "zenmux-builder",
            protocols: &["anthropic".into()],
        },
        Ok(vec![item("anthropic/claude-sonnet-4", &["anthropic"])]),
        10,
        1000,
    );
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-copilot",
            provider_id: "copilot",
            label: "GitHub Copilot",
            pool: "copilot",
            protocols: &["openai".into()],
        },
        Ok(vec![item("claude-sonnet-4", &["openai"])]),
        10,
        1000,
    );

    let mut cfg = GatewayConfig::default();
    let (entry, m) = store
        .find_by_provider_qualified(&cfg, "zenmux-builder/anthropic/claude-sonnet-4")
        .expect("zenmux qualified");
    assert_eq!(entry.provider_id, "zenmux-builder");
    assert_eq!(m.id, "anthropic/claude-sonnet-4");

    let (entry2, m2) = store
        .find_by_provider_qualified(&cfg, "copilot/claude-sonnet-4")
        .expect("copilot qualified");
    assert_eq!(entry2.provider_id, "copilot");
    assert_eq!(m2.id, "claude-sonnet-4");

    cfg.set_model_selection(
        "provider-copilot",
        "copilot",
        ProviderModelSelection {
            mode: ModelSelectionMode::All,
            enabled: vec![],
            disabled: vec!["claude-sonnet-4".into()],
        },
    );
    assert!(
        store
            .find_by_provider_qualified(&cfg, "copilot/claude-sonnet-4")
            .is_none()
    );
}

#[test]
fn active_plugin_snapshot_and_pool_removal_exclude_unconfigured_providers() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open(dir.path());
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-glm",
            provider_id: "glm-bigmodel",
            label: "Zhipu GLM Pay As You Go (CN · BigModel)",
            pool: "glm-bigmodel",
            protocols: &["openai".into()],
        },
        Ok(vec![item("glm-5.4", &["openai"])]),
        15,
        1000,
    );
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-glm",
            provider_id: "glm-bigmodel-coding",
            label: "Zhipu GLM Coding Plan (CN · BigModel)",
            pool: "glm-bigmodel-coding",
            protocols: &["openai".into()],
        },
        Ok(vec![
            item("glm-5.4", &["openai"]),
            item("glm-4.5", &["openai"]),
        ]),
        15,
        1000,
    );

    let mut cfg = GatewayConfig::default();
    let master = zenpie_core::crypto::MasterKey::generate().expect("master key");
    cfg.add_pool_key(
        &master,
        "provider-glm",
        "glm-bigmodel-coding",
        zenpie_core::config::NewPoolKey {
            label: "coding",
            secret: "sk-coding-test",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add coding key");
    cfg.set_model_selection(
        "provider-glm",
        "glm-bigmodel-coding",
        ProviderModelSelection {
            mode: ModelSelectionMode::Allowlist,
            enabled: vec!["glm-5.4".into()],
            disabled: vec![],
        },
    );
    let active_plugins = BTreeSet::from(["provider-glm".to_string()]);

    let snap = store.snapshot_for_active_plugins(1000, &cfg, &active_plugins);
    assert_eq!(snap.providers.len(), 1);
    assert_eq!(snap.providers[0].provider_id, "glm-bigmodel-coding");
    assert_eq!(snap.providers[0].enabled_count, 1);
    assert!(
        store
            .find_by_provider_qualified_for_active_plugins(
                &cfg,
                &active_plugins,
                "glm-bigmodel/glm-5.4"
            )
            .is_none()
    );
    assert!(
        store
            .find_by_provider_qualified_for_active_plugins(
                &cfg,
                &active_plugins,
                "glm-bigmodel-coding/glm-5.4"
            )
            .is_some()
    );

    let (added, _) =
        sync_routes_with_router_for_plugins(&mut cfg, None, &snap.providers, &active_plugins);
    assert!(added.is_empty());
    assert!(cfg.router.routes.is_empty());

    let removed_routes =
        prune_unconfigured_pool_routes(&mut cfg, None, "provider-glm", "glm-bigmodel-coding");
    assert_eq!(removed_routes, 0);
    assert!(cfg.router.routes.is_empty());
    assert_eq!(store.remove_pool("provider-glm", "glm-bigmodel-coding"), 1);
    assert!(
        store
            .snapshot_for_active_plugins(1000, &cfg, &active_plugins)
            .providers
            .is_empty()
    );
}

#[test]
fn supported_apis_responses_promotes_openai_responses_for_tier1_native_routing() {
    let raw = json!([
        {
            "id": "glm-5.3",
            "protocols": ["openai", "anthropic"],
            "supported_apis": ["chat.completions", "Responses"]
        },
        {
            "id": "MiniMax-M2.7",
            "supported_apis": ["chat.completions", "responses"]
        },
        {
            "id": "gpt-5.2",
            "protocols": ["openai", "openai_responses"],
            "supported_apis": ["chat.completions", "responses"]
        },
        {
            "id": "gpt-5.1",
            "protocols": ["openai", "responses"],
            "supported_apis": ["responses"]
        },
        {
            "id": "chat-only",
            "protocols": ["openai"],
            "supported_apis": ["chat.completions"]
        }
    ]);
    let list = normalize_provider_models(&raw, &["openai".into()]);
    assert_eq!(
        list[0].protocols,
        vec!["openai", "anthropic", "openai_responses"]
    );
    assert_eq!(list[1].protocols, vec!["openai", "openai_responses"]);
    assert_eq!(list[2].protocols, vec!["openai", "openai_responses"]);
    assert_eq!(list[3].protocols, vec!["openai", "responses"]);
    assert_eq!(list[4].protocols, vec!["openai"]);

    let legacy_item = ProviderModelItem {
        id: "zenmux-gpt-5".into(),
        name: "ZenMux GPT-5".into(),
        protocols: vec!["openai".into()],
        supported_apis: vec!["chat.completions".into(), "RESPONSES".into()],
        enabled: true,
        ..ProviderModelItem::default()
    };

    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open(dir.path());
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-zenmux",
            provider_id: "zenmux",
            label: "ZenMux",
            pool: "zenmux",
            protocols: &["openai".into()],
        },
        Ok(vec![legacy_item]),
        10,
        1000,
    );
    let (_, found) = store
        .find_model("provider-zenmux", "zenmux", "zenmux-gpt-5")
        .expect("found model");
    assert_eq!(found.protocols, vec!["openai", "openai_responses"]);
}

#[test]
fn plugin_declared_web_search_and_media_only_models_drive_catalog_without_hardcoding() {
    let raw = json!([
        {
            "id": "deepseek-v4.1-flash",
            "protocols": ["openai", "anthropic", "openai_responses"],
            "limit": {"context": 262144, "output": 328000},
            "web_search": {
                "protocols": ["anthropic", "openai_responses"],
                "with_function_tools": true,
                "quirks": ["deepseek_native_web_tools"]
            }
        },
        {
            "id": "plain-chat-model",
            "protocols": ["openai"]
        },
        {
            "id": "gpt-image-1",
            "protocols": ["images"],
            "supported_apis": ["images"],
            "capabilities": {
                "output_modalities": ["image"],
                "output": {"text": false, "image": true, "video": false}
            },
            "web_search": {"protocols": [], "with_function_tools": false, "quirks": []}
        }
    ]);
    let normalized = normalize_provider_models(&raw, &["openai".into()]);
    assert_eq!(normalized.len(), 3);

    let ds = &normalized[0];
    let ds_ws = ds.web_search.as_ref().expect("plugin-declared web_search");
    assert_eq!(ds_ws.protocols, vec!["anthropic", "openai_responses"]);
    assert!(ds_ws.with_function_tools);
    assert_eq!(ds_ws.quirks, vec!["deepseek_native_web_tools"]);
    assert_eq!(ds.limit.as_ref().and_then(|l| l.context), Some(262_144));
    assert_eq!(
        ds.limit.as_ref().and_then(|l| l.output),
        Some(262_144),
        "inflated output > context must clamp to context"
    );

    let plain = &normalized[1];
    assert!(
        plain.web_search.is_none(),
        "Core must not fabricate hardcoded vendor web_search metadata"
    );

    let img = &normalized[2];
    assert!(img.is_media_only_model());

    let mut m = ProviderModelItem {
        id: "meta/muse-ember-1.1".into(),
        name: "Muse Ember 1.1".into(),
        protocols: vec!["openai".into()],
        limit: Some(ProviderModelLimit {
            context: Some(262_144),
            output: Some(524_288),
        }),
        ..ProviderModelItem::default()
    };
    sanitize_item_schema(&mut m, &["openai".into()]);
    assert_eq!(m.limit.as_ref().and_then(|l| l.context), Some(262_144));
    assert_eq!(m.limit.as_ref().and_then(|l| l.output), Some(262_144));
}

#[test]
fn initial_discovery_uses_allowlist_for_all_new_providers_and_picks_only_latest_recommended() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let protocols = vec!["openai".to_string()];

    let mut rec_latest = item("claude-sonnet-4-6", &["openai"]);
    rec_latest.capabilities = Some(json!({"recommended": true}));
    let mut rec_dated = item("claude-sonnet-4-6-20260301", &["openai"]);
    rec_dated.capabilities = Some(json!({"recommended": true}));
    let plain = item("claude-haiku-3", &["openai"]);
    let small_models = vec![rec_latest, rec_dated, plain];

    let uncurated_models: Vec<ProviderModelItem> = (1..=5)
        .map(|i| item(&format!("custom-model-{i}"), &["openai"]))
        .collect();

    store.record_result(
        ProviderMeta {
            plugin_id: "provider-small",
            provider_id: "small",
            label: "Small Provider",
            pool: "small",
            protocols: &protocols,
        },
        Ok(small_models.clone()),
        50,
        1_000,
    );
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-uncurated",
            provider_id: "uncurated",
            label: "Uncurated Provider",
            pool: "uncurated",
            protocols: &protocols,
        },
        Ok(uncurated_models.clone()),
        50,
        1_000,
    );

    let mut cfg = GatewayConfig::default();
    let newly = vec![
        ("provider-small".into(), "small".into(), small_models),
        (
            "provider-uncurated".into(),
            "uncurated".into(),
            uncurated_models,
        ),
    ];
    let updated = apply_initial_catalog_policy(&mut cfg, None, &newly);
    assert_eq!(updated, 2);

    assert_eq!(
        cfg.model_selection("provider-small", "small"),
        ProviderModelSelection {
            mode: ModelSelectionMode::Allowlist,
            enabled: vec!["claude-sonnet-4-6".into()],
            disabled: Vec::new(),
        }
    );
    assert_eq!(
        cfg.model_selection("provider-uncurated", "uncurated"),
        ProviderModelSelection {
            mode: ModelSelectionMode::Allowlist,
            enabled: Vec::new(),
            disabled: Vec::new(),
        }
    );

    let active_plugins = BTreeSet::new();
    let snap = store.snapshot_for_active_plugins(1_000, &cfg, &active_plugins);
    let small_entry = snap
        .providers
        .iter()
        .find(|e| e.provider_id == "small")
        .expect("small entry");
    let uncurated_entry = snap
        .providers
        .iter()
        .find(|e| e.provider_id == "uncurated")
        .expect("uncurated entry");

    assert_eq!(small_entry.selection_mode, "allowlist");
    assert_eq!(small_entry.enabled_count, 1);
    assert_eq!(uncurated_entry.selection_mode, "allowlist");
    assert_eq!(uncurated_entry.enabled_count, 0);

    let (added, _) =
        sync_routes_with_router_for_plugins(&mut cfg, None, &snap.providers, &active_plugins);
    assert!(added.is_empty());

    let mut legacy_cfg = GatewayConfig {
        router: zenpie_core::router::RouterConfig::from_legacy_value(&json!({
            "routes": [{
                "name": "existing-model",
                "strategy": "failover",
                "candidates": [{
                    "target": "provider",
                    "plugin": "provider-legacy",
                    "provider": "legacy",
                    "pool": "legacy",
                    "model": "existing-model"
                }]
            }]
        })),
        ..GatewayConfig::default()
    };
    let updated_legacy = apply_initial_catalog_policy(
        &mut legacy_cfg,
        None,
        &[(
            "provider-legacy".into(),
            "legacy".into(),
            vec![item("existing-model", &["openai"])],
        )],
    );
    assert_eq!(updated_legacy, 0);
    assert!(!legacy_cfg.has_model_selection("provider-legacy", "legacy"));
}

#[test]
fn preferred_protocol_prioritizes_synced_route_protocols_and_populates_snapshot() {
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open(dir.path());
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "openai",
            label: "OpenAI",
            pool: "openai",
            protocols: &["openai".into(), "openai_responses".into()],
        },
        Ok(vec![item("gpt-5", &["openai", "openai_responses"])]),
        12,
        1000,
    );

    let key = zenpie_core::crypto::MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    cfg.add_pool_key(
        &key,
        "provider-std",
        "openai",
        zenpie_core::config::NewPoolKey {
            label: "k",
            secret: "sk-test",
            weight: 1,
            priority: 0,
        },
    )
    .expect("add key");
    cfg.set_provider_preferred_protocol("provider-std", "openai", Some("openai_responses"));

    let active = BTreeSet::from(["provider-std".to_string()]);
    let snap = store.snapshot_for_active_plugins(1001, &cfg, &active);
    let entry = snap
        .providers
        .iter()
        .find(|e| e.provider_id == "openai")
        .expect("openai entry");
    assert_eq!(
        entry.preferred_protocol.as_deref(),
        Some("openai_responses")
    );

    let (added, _) = sync_routes_with_router_for_plugins(&mut cfg, None, &snap.providers, &active);
    assert!(added.is_empty());
    assert!(cfg.router.routes.is_empty());
}

#[test]
fn route_sync_removes_legacy_routes_from_persisted_router_settings_not_only_cfg_router() {
    let mut cfg = GatewayConfig::default();
    cfg.plugin_settings.insert(
        "router-core".into(),
        BTreeMap::from([(
            "default".into(),
            json!({
                "aliases": {},
                "routes": [
                    {
                        "name": "k3.1-pro",
                        "auto_discovered": true,
                        "candidates": [{"plugin": "provider-std", "provider": "kimi-code-cn", "pool": "kimi-code-cn", "model": "k3.1-pro", "protocols": ["openai"]}]
                    },
                    {
                        "name": "glm-5.4",
                        "auto_discovered": true,
                        "candidates": [{"plugin": "provider-std", "provider": "zhipu-anthropic", "model": "glm-5.4", "protocols": ["anthropic"]}]
                    }
                ]
            }),
        )]),
    );

    let active = BTreeSet::from(["provider-kimi".to_string()]);
    let (added, pruned, healed) =
        sync_routes_with_router_id(&mut cfg, Some("router-core"), &[], Some(&active));
    assert!(added.is_empty());
    assert_eq!(pruned, 2);
    assert_eq!(healed, 0);
    assert!(cfg.router.is_empty(), "遗留路由是仅有的路由");

    // `cfg.router` 清空后宿主会原样下发路由插件的持久化设置：清理必须落到那里，
    // 否则遗留路由会在下一次选路时复活。
    let persisted = cfg.settings("router-core", "default");
    assert_eq!(persisted["routes"], json!([]));
    assert_eq!(persisted["aliases"], json!({}));
    let bus = zenpie_host::bus::SlotBus::default();
    let handed =
        crate::gateway::state::synthesize_router_settings(&cfg, &bus, "router-core", "default");
    assert_eq!(handed["routes"], json!([]));

    let (_, pruned_again, _) =
        sync_routes_with_router_id(&mut cfg, Some("router-core"), &[], Some(&active));
    assert_eq!(pruned_again, 0);
    assert_eq!(cfg.settings("router-core", "default")["routes"], json!([]));
}

#[test]
fn store_router_config_mirrors_routes_into_persisted_router_settings() {
    let mut cfg = GatewayConfig::default();
    cfg.plugin_settings.insert(
        "router-core".into(),
        BTreeMap::from([(
            "default".into(),
            json!({
                "routes": [{"name": "stale", "candidates": [{"plugin": "provider-std", "provider": "p", "model": "m"}]}],
                "aliases": {"fast": "stale"},
                "default_route": "stale",
                "disabled_direct_models": ["p/m"],
                "tuning": {"breaker_threshold": 3}
            }),
        )]),
    );

    store_router_config(
        &mut cfg,
        Some("router-core"),
        zenpie_core::router::RouterConfig::default(),
    );

    assert!(cfg.router.is_empty());
    let persisted = cfg.settings("router-core", "default");
    assert_eq!(persisted["routes"], json!([]));
    assert_eq!(persisted["aliases"], json!({}));
    assert!(persisted.get("default_route").is_none());
    assert!(persisted.get("disabled_direct_models").is_none());
    assert_eq!(
        persisted["tuning"],
        json!({"breaker_threshold": 3}),
        "模块里不属于路由的键原样保留"
    );
}

#[test]
fn prune_inactive_plugin_routes_strips_uninstalled_provider_preserves_shared_and_peer_and_clears_default()
 {
    let mut cfg = GatewayConfig {
        router: zenpie_core::router::RouterConfig::from_legacy_value(&json!({
            "default_route": "mimo-v2.6-pro",
            "routes": [
                {
                    "name": "mimo-v2.6-pro",
                    "auto_discovered": false,
                    "candidates": [{"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro"}]
                },
                {
                    "name": "mimo-v2.6-pro-ultraspeed",
                    "auto_discovered": true,
                    "candidates": [{"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro-ultraspeed"}]
                },
                {
                    "name": "shared-chat",
                    "candidates": [
                        {"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro"},
                        {"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "claude-sonnet-4"}
                    ]
                },
                {
                    "name": "hybrid-peer",
                    "candidates": [
                        {"plugin": "provider-mimo", "provider": "mimo", "model": "mimo-v2.6-pro"},
                        {"target": "peer", "peer_id": "office-gpu", "model": "llama-4"}
                    ]
                },
                {
                    "name": "claude-sonnet-4",
                    "auto_discovered": true,
                    "candidates": [{"plugin": "provider-zenmux", "provider": "zenmux-builder", "model": "claude-sonnet-4"}]
                }
            ],
            "aliases": {
                "mimo-alias": "mimo-v2.6-pro",
                "remote-gpu": "office-gpu/llama-4"
            }
        })),
        ..Default::default()
    };

    let active = BTreeSet::from(["provider-zenmux".to_string()]);
    let removed = BTreeSet::from(["provider-mimo".to_string()]);
    let pruned = prune_inactive_plugin_routes(&mut cfg, None, &active, &removed, true);
    assert!(pruned >= 4);

    let names: Vec<&str> = cfg.router.routes.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(names, vec!["shared-chat", "hybrid-peer", "claude-sonnet-4"]);
    assert_eq!(cfg.router.default_route, None);
    assert!(!cfg.router.aliases.contains_key("mimo-alias"));
    assert_eq!(
        cfg.router.aliases.get("remote-gpu").map(String::as_str),
        Some("office-gpu/llama-4")
    );

    let shared = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "shared-chat")
        .expect("shared-chat");
    assert_eq!(shared.candidates.len(), 1);
    assert_eq!(
        shared.candidates[0].plugin.as_deref(),
        Some("provider-zenmux")
    );

    let hybrid = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "hybrid-peer")
        .expect("hybrid-peer");
    assert_eq!(hybrid.candidates.len(), 1);
    assert!(hybrid.candidates[0].is_peer());

    cfg.active_plugins.push("provider-synced".into());
    cfg.router
        .routes
        .push(zenpie_core::router::RouteGroupConfig {
            name: "stale-mimo".into(),
            candidates: vec![zenpie_core::router::RouteCandidateConfig {
                plugin: Some("provider-mimo".into()),
                provider: Some("mimo".into()),
                model: "stale-mimo".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
    cfg.router
        .routes
        .push(zenpie_core::router::RouteGroupConfig {
            name: "synced-route".into(),
            candidates: vec![zenpie_core::router::RouteCandidateConfig {
                plugin: Some("provider-synced".into()),
                provider: Some("synced".into()),
                model: "synced-model".into(),
                ..Default::default()
            }],
            ..Default::default()
        });
    let (_, sync_pruned) = sync_routes_with_router_for_plugins(&mut cfg, None, &[], &active);
    assert!(sync_pruned >= 1);
    assert!(cfg.router.routes.iter().all(|r| r.name != "stale-mimo"));
    assert!(cfg.router.routes.iter().any(|r| r.name == "synced-route"));
}
