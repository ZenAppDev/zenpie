//! 供应商模型目录归一化、SWR 缓存、SingleFlight 与增量路由同步测试。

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

use super::models_dev::{
    enrich_item_reasoning, enrich_item_web_search, ensure_item_reasoning_efforts,
};
use super::reasoning::clamp_effort;
use super::routes_sync::{
    merge_discovered_models_into_router_settings, normalize_provider_models,
    prune_unconfigured_pool_routes, sync_routes_with_config, sync_routes_with_config_for_plugins,
};
use super::store::{CACHE_FILENAME, ProviderMeta, ProviderModelsStore, ROUTER_CORE_ID};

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
    // 损坏文件自愈为空缓存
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

    // 首次拉取成功：落盘并处于 Fresh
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

    // 重新打开缓存可恢复上次目录
    let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let snap = reopened.snapshot(1500);
    assert_eq!(snap.providers.len(), 1);
    assert!(!snap.providers[0].stale);
    assert_eq!(snap.providers[0].models[0].id, "MiniMax-M4");

    // 上游报错：必须保留旧模型列表，只标 stale + error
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

    // 后续上游新增 MiniMax-M5 并下线 M4：精确 diff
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
fn additive_route_sync_appends_only_missing_models_without_touching_existing() {
    let mut settings = json!({
        "default_route": "MiniMax-M4",
        "aliases": { "fast": "MiniMax-M4" },
        "routes": [
            {
                "name": "MiniMax-M4",
                "strategy": "round_robin",
                "candidates": [{"plugin": "provider-custom", "provider": "custom", "model": "MiniMax-M4"}]
            }
        ]
    });
    let discovered = vec![
        item("MiniMax-M4", &["openai", "anthropic"]),
        item("fast", &["openai"]),
        item("MiniMax-M5", &["openai", "anthropic"]),
    ];
    let added = merge_discovered_models_into_router_settings(
        &mut settings,
        "provider-minimax",
        "minimax-cn",
        "minimax-cn",
        &["openai".into()],
        &discovered,
    );
    assert_eq!(added, vec!["MiniMax-M5"]);
    let routes = settings["routes"].as_array().expect("routes array");
    assert_eq!(routes.len(), 2);
    // 既有用户自定义路由纹丝不动
    assert_eq!(routes[0]["strategy"], "round_robin");
    assert_eq!(routes[0]["candidates"][0]["plugin"], "provider-custom");
    // 新模型以增量方式追加
    assert_eq!(routes[1]["name"], "MiniMax-M5");
    assert_eq!(routes[1]["auto_discovered"], true);
    assert_eq!(routes[1]["candidates"][0]["plugin"], "provider-minimax");
    assert_eq!(routes[1]["candidates"][0]["pool"], "minimax-cn");
    // 再次同步严格幂等
    let second = merge_discovered_models_into_router_settings(
        &mut settings,
        "provider-minimax",
        "minimax-cn",
        "minimax-cn",
        &["openai".into()],
        &discovered,
    );
    assert!(second.is_empty());
    assert_eq!(settings["routes"].as_array().expect("routes").len(), 2);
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
fn four_tier_reasoning_effort_tier1_plugin_truth_tier2_fallback_and_clamping() {
    let raw = json!([
        // Tier 1: plugin explicitly reports reasoning_efforts (unordered + default_effort)
        {
            "id": "glm-5.4",
            "reasoning_efforts": ["max", "low", "high", "low"],
            "default_reasoning_effort": "high",
            "capabilities": {"reasoning": true}
        },
        // Tier 1 fallback key: capabilities.reasoning_efforts
        {
            "id": "custom-think",
            "capabilities": {"reasoning": true, "reasoning_efforts": ["xhigh", "medium"]}
        },
        // Tier 2: Claude 3.7 / 4.0..4.5 -> ["high", "max"]
        {"id": "claude-3-7-sonnet-20250219", "capabilities": {"reasoning": true}},
        {"id": "claude-sonnet-4-20250514", "capabilities": {"reasoning": true}},
        {"id": "claude-opus-4-5", "capabilities": {"reasoning": true}},
        // Tier 2: Claude 4.6 -> ["low", "medium", "high", "max"]
        {"id": "anthropic/claude-sonnet-4-6", "capabilities": {"reasoning": true}},
        // Tier 2: Claude 4.7+ / 5+ -> ["low", "medium", "high", "xhigh", "max"]
        {"id": "claude-opus-4-7", "capabilities": {"reasoning": true}},
        {"id": "claude-5-sonnet", "capabilities": {"reasoning": true}},
        // Tier 2: OpenAI Responses gpt-5* / o* -> ["low", "medium", "high", "xhigh"]
        {
            "id": "gpt-5",
            "protocols": ["openai", "openai_responses"],
            "capabilities": {"reasoning": true}
        },
        {
            "id": "o3-mini",
            "supported_apis": ["responses"],
            "capabilities": {"reasoning": true}
        },
        // Tier 2: Generic reasoning model -> ["low", "medium", "high"]
        {"id": "deepseek-r1", "capabilities": {"reasoning": true}},
        // Non-reasoning model ALWAYS stays []
        {"id": "gpt-4o", "capabilities": {"reasoning": false}},
        {
            "id": "gpt-4o-contradictory",
            "capabilities": {"reasoning": false},
            "reasoning_efforts": ["low", "high"],
            "default_reasoning_effort": "high"
        },
        {"id": "claude-3-5-sonnet"},
        {"id": "plain-chat"}
    ]);

    let list = normalize_provider_models(&raw, &["openai".into()]);
    let by_id: BTreeMap<&str, &ProviderModelItem> =
        list.iter().map(|m| (m.id.as_str(), m)).collect();

    assert_eq!(
        by_id["glm-5.4"].reasoning_efforts,
        vec!["low", "high", "max"]
    );
    assert_eq!(
        by_id["glm-5.4"].default_reasoning_effort.as_deref(),
        Some("high")
    );
    assert_eq!(
        by_id["custom-think"].reasoning_efforts,
        vec!["medium", "xhigh"]
    );
    assert_eq!(
        by_id["claude-3-7-sonnet-20250219"].reasoning_efforts,
        vec!["low", "medium", "high", "max"]
    );
    assert_eq!(
        by_id["claude-sonnet-4-20250514"].reasoning_efforts,
        vec!["low", "medium", "high", "max"]
    );
    assert_eq!(
        by_id["claude-opus-4-5"].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    assert_eq!(
        by_id["anthropic/claude-sonnet-4-6"].reasoning_efforts,
        vec!["low", "medium", "high", "max"]
    );
    assert_eq!(
        by_id["claude-opus-4-7"].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        by_id["claude-5-sonnet"].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh", "max"]
    );
    assert_eq!(
        by_id["gpt-5"].reasoning_efforts,
        vec!["minimal", "low", "medium", "high"]
    );
    assert_eq!(
        by_id["o3-mini"].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
    // DeepSeek R1 is fixed always-on reasoning without discrete effort levels.
    assert!(by_id["deepseek-r1"].reasoning_efforts.is_empty());
    assert!(by_id["gpt-4o"].reasoning_efforts.is_empty());
    assert!(by_id["gpt-4o-contradictory"].reasoning_efforts.is_empty());
    assert_eq!(by_id["gpt-4o-contradictory"].default_reasoning_effort, None);
    assert!(by_id["claude-3-5-sonnet"].reasoning_efforts.is_empty());
    assert!(by_id["plain-chat"].reasoning_efforts.is_empty());

    // Cached legacy item with explicit `capabilities.reasoning = false` is also sanitized on read.
    let mut stale_item = ProviderModelItem {
        id: "stale-chat".into(),
        capabilities: Some(json!({"reasoning": false})),
        reasoning_efforts: vec!["high".into()],
        default_reasoning_effort: Some("high".into()),
        ..ProviderModelItem::default()
    };
    ensure_item_reasoning_efforts(&mut stale_item, &["openai".into()]);
    assert!(stale_item.reasoning_efforts.is_empty());
    assert_eq!(stale_item.default_reasoning_effort, None);

    // Clamping checks
    let glm = &by_id["glm-5.4"].reasoning_efforts;
    assert_eq!(clamp_effort("medium", glm).as_deref(), Some("low"));
    assert_eq!(clamp_effort("xhigh", glm).as_deref(), Some("high"));
    assert_eq!(clamp_effort("max", glm).as_deref(), Some("max"));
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
    cfg.sync_router_legacy_mirror();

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

    // Allowlist only gpt-5 (disables both user-custom-model and gpt-4o-mini).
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
    assert_eq!(added, vec!["gpt-5"]);
    assert_eq!(pruned, 1);

    let names: Vec<&str> = cfg.router.routes.iter().map(|r| r.name.as_str()).collect();
    // User-created route MUST NEVER be deleted, while auto_discovered gpt-4o-mini WAS pruned!
    assert!(names.contains(&"user-custom-model"));
    assert!(!names.contains(&"gpt-4o-mini"));
    assert!(names.contains(&"gpt-5"));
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
    cfg.sync_router_legacy_mirror();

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
    assert_eq!(added, vec!["gpt-4o", "gpt-5"]);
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

    let auto_gpt5 = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "gpt-5")
        .expect("gpt-5 auto-discovered");
    assert_eq!(auto_gpt5.decision, None);
    assert_eq!(auto_gpt5.candidates[0].id, None);
    assert_eq!(auto_gpt5.candidates[0].description, None);

    let legacy = cfg.settings(ROUTER_CORE_ID, "default");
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
    let legacy_auto = legacy_routes
        .iter()
        .find(|r| r["name"] == "gpt-5")
        .expect("legacy gpt-5");
    assert!(legacy_auto.get("decision").is_none());
    assert!(legacy_auto["candidates"][0].get("id").is_none());
    assert!(legacy_auto["candidates"][0].get("description").is_none());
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

    // Disabling model hides it from provider-qualified resolution.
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

    // Unconfigured sibling `glm-bigmodel` is stripped from snapshot AND rejected by qualified lookup.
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

    // Route sync only adds enabled models for configured providers, and pool removal prunes auto routes.
    let (added, _) =
        sync_routes_with_config_for_plugins(&mut cfg, &snap.providers, &active_plugins);
    assert_eq!(added, vec!["glm-5.4"]);
    assert_eq!(cfg.router.routes.len(), 1);
    assert_eq!(
        cfg.router.routes[0].candidates[0].provider.as_deref(),
        Some("glm-bigmodel-coding")
    );

    // Removing the last key from `glm-bigmodel-coding` evicts cache + auto routes cleanly.
    let removed_routes =
        prune_unconfigured_pool_routes(&mut cfg, "provider-glm", "glm-bigmodel-coding");
    assert_eq!(removed_routes, 1);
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
    // Already present (either canonical `openai_responses` or alias `responses`) -> no duplicate
    assert_eq!(list[2].protocols, vec!["openai", "openai_responses"]);
    assert_eq!(list[3].protocols, vec!["openai", "responses"]);
    // Model without `responses` in `supported_apis` is untouched
    assert_eq!(list[4].protocols, vec!["openai"]);

    // Also promotes legacy cached/constructed items during route sync & store snapshot hydration
    let legacy_item = ProviderModelItem {
        id: "zenmux-gpt-5".into(),
        name: "ZenMux GPT-5".into(),
        protocols: vec!["openai".into()],
        supported_apis: vec!["chat.completions".into(), "RESPONSES".into()],
        enabled: true,
        ..ProviderModelItem::default()
    };
    let mut settings = json!({});
    let added = merge_discovered_models_into_router_settings(
        &mut settings,
        "provider-zenmux",
        "zenmux",
        "zenmux",
        &["openai".into()],
        std::slice::from_ref(&legacy_item),
    );
    assert_eq!(added, vec!["zenmux-gpt-5"]);
    assert_eq!(
        settings["routes"][0]["candidates"][0]["protocols"],
        json!(["openai", "openai_responses"])
    );

    // Verify RouterEngine selects the promoted route as Tier-1 native passthrough on `/v1/responses`
    let router_cfg = zenpie_core::router::RouterConfig::from_legacy_value(&settings);
    let mut engine = zenpie_core::router::RouterEngine::default();
    let selected = engine.select_candidates(
        &router_cfg,
        "zenmux-gpt-5",
        "openai_responses",
        &["openai_chat".to_string()],
    );
    assert_eq!(selected.len(), 1);
    assert_eq!(
        selected[0].protocol.as_deref(),
        Some("openai_responses"),
        "must route natively via Tier-1 openai_responses without falling back to openai_chat translation"
    );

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
fn enrich_item_web_search_covers_native_providers_and_preserves_explicit() {
    let mut ds = item(
        "deepseek-v4.1-flash",
        &["openai", "anthropic", "openai_responses"],
    );
    enrich_item_web_search(&mut ds, "provider-deepseek", "deepseek", &[]);
    let ds_ws = ds.web_search.expect("deepseek web_search");
    assert_eq!(ds_ws.protocols, vec!["anthropic", "openai_responses"]);
    assert!(ds_ws.with_function_tools);
    assert_eq!(ds_ws.quirks, vec!["deepseek_native_web_tools"]);

    let mut or = item("anthropic/claude-sonnet-4-6", &["openai"]);
    enrich_item_web_search(&mut or, "provider-openrouter", "openrouter", &[]);
    let or_ws = or.web_search.expect("openrouter web_search");
    assert_eq!(or_ws.protocols, vec!["openai_chat"]);
    assert_eq!(or_ws.quirks, vec!["openrouter_web_plugin"]);

    let mut xai = item("grok-4", &["openai", "openai_responses"]);
    enrich_item_web_search(&mut xai, "provider-xai", "xai", &[]);
    let xai_ws = xai.web_search.expect("xai web_search");
    assert_eq!(xai_ws.protocols, vec!["openai_responses"]);
    assert_eq!(xai_ws.quirks, vec!["omit_include_sources"]);

    let mut ark = item("doubao-seed-2-0", &["openai", "openai_responses"]);
    enrich_item_web_search(&mut ark, "provider-volcengine", "volcengine-coding", &[]);
    let ark_ws = ark.web_search.expect("volcengine web_search");
    assert_eq!(ark_ws.protocols, vec!["openai_responses"]);
    assert_eq!(ark_ws.quirks, vec!["ark_minimal_tool"]);

    let mut glm = item("glm-5", &["openai", "openai_responses"]);
    enrich_item_web_search(&mut glm, "provider-glm", "zhipu-cn", &[]);
    assert_eq!(
        glm.web_search.as_ref().expect("glm").protocols,
        vec!["openai_responses"]
    );

    let mut glm_coding = item("glm-5", &["openai", "anthropic"]);
    enrich_item_web_search(&mut glm_coding, "provider-glm", "glm-coding", &[]);
    assert!(
        glm_coding
            .web_search
            .expect("glm-coding")
            .protocols
            .is_empty()
    );

    let mut mm = item("MiniMax-M4", &["openai", "anthropic"]);
    enrich_item_web_search(&mut mm, "provider-minimax", "minimax-cn", &[]);
    let mm_ws = mm.web_search.expect("minimax");
    assert!(mm_ws.protocols.is_empty());
    assert!(!mm_ws.with_function_tools);

    let mut anth = item("claude-sonnet-4-6", &["anthropic"]);
    enrich_item_web_search(&mut anth, "provider-std", "claude", &[]);
    assert_eq!(anth.web_search.expect("anth").protocols, vec!["anthropic"]);

    let mut oai = item("gpt-4o-search-preview", &["openai", "openai_responses"]);
    enrich_item_web_search(&mut oai, "provider-std", "openai", &[]);
    assert_eq!(
        oai.web_search.expect("oai").protocols,
        vec!["openai_responses", "openai_chat"]
    );

    let mut gem = item("gemini-2.5-pro", &["gemini"]);
    enrich_item_web_search(&mut gem, "provider-std", "gemini", &[]);
    let gem_ws = gem.web_search.expect("gem");
    assert_eq!(gem_ws.protocols, vec!["gemini"]);
    assert!(!gem_ws.with_function_tools);

    let mut gem_img = item("gemini-2.5-flash-image", &["gemini"]);
    enrich_item_web_search(&mut gem_img, "provider-std", "gemini", &[]);
    assert!(gem_img.web_search.expect("gem img").protocols.is_empty());

    let mut embed = item("text-embedding-3-large", &["embeddings"]);
    enrich_item_web_search(&mut embed, "provider-std", "openai", &[]);
    assert!(embed.web_search.is_none());

    // Preserves explicit capability already returned by plugin
    let explicit = zenpie_api::ModelWebSearchCapability {
        protocols: vec!["openai_chat".into()],
        with_function_tools: false,
        quirks: vec!["custom".into()],
    };
    let mut custom = item("deepseek-chat", &["openai"]);
    custom.web_search = Some(explicit.clone());
    enrich_item_web_search(&mut custom, "provider-deepseek", "deepseek", &[]);
    assert_eq!(custom.web_search.as_ref(), Some(&explicit));

    // Also verifies store.find_model enriches cached items seamlessly
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open(dir.path());
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-deepseek",
            provider_id: "deepseek",
            label: "DeepSeek",
            pool: "deepseek",
            protocols: &[
                "openai".into(),
                "anthropic".into(),
                "openai_responses".into(),
            ],
        },
        Ok(vec![item(
            "deepseek-v4.1-flash",
            &["openai", "anthropic", "openai_responses"],
        )]),
        5,
        1000,
    );
    let (_, stored) = store
        .find_model("provider-deepseek", "deepseek", "deepseek-v4.1-flash")
        .expect("stored");
    assert_eq!(
        stored.web_search.as_ref().expect("enriched").quirks,
        vec!["deepseek_native_web_tools"]
    );
    let _ = enrich_item_reasoning;
}
