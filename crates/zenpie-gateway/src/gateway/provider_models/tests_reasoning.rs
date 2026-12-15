//! 透传协议自愈、WebSearch 能力解析、目录插件动态发现与富化桥接测试。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use serde_json::{Value, json};
use zenpie_api::{
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelLimit, ProviderModelsEntry,
};
use zenpie_core::config::GatewayConfig;
use zenpie_host::Slot;
use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};
use zenpie_x::SingleFlight;

use super::catalog_plugin::{
    EnrichRequest, discover_catalog_plugin, enrich_batch, refresh_catalog_if_stale,
};
use super::reasoning::protocol_from_supported_api;
use super::routes_sync::{
    normalize_provider_models, parse_model_web_search_capability, sync_routes_with_router_id,
};

struct MockCatalogPlugin {
    refresh_calls: Arc<AtomicUsize>,
    enrich_calls: Arc<AtomicUsize>,
    has_catalog_misses: bool,
}

impl SlotHandler for MockCatalogPlugin {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        _method: &'a str,
        payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        let v: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
        let call = v.get("call").unwrap_or(&v);
        let action = call.get("action").and_then(Value::as_str).unwrap_or("");
        let out = match action {
            "model-catalog-info" => json!({
                "ok": {
                    "capability": "model-catalog",
                    "label": "Custom Catalog Mock",
                    "source": "models.dev"
                }
            }),
            "model-catalog-refresh" => {
                self.refresh_calls.fetch_add(1, Ordering::SeqCst);
                json!({
                    "ok": {
                        "ok": true,
                        "refreshed": true,
                        "skipped": false,
                        "provider_count": 1,
                        "model_count": 2
                    }
                })
            }
            "model-catalog-enrich" => {
                self.enrich_calls.fetch_add(1, Ordering::SeqCst);
                let req = &call["requests"][0];
                json!({
                    "ok": {
                        "source": "models.dev",
                        "catalog_populated": true,
                        "has_catalog_misses": self.has_catalog_misses,
                        "results": [{
                            "plugin_id": req["plugin_id"],
                            "provider_id": req["provider_id"],
                            "models": [{
                                "id": "custom/think-pro",
                                "limit": {"context": 262144, "output": 524288},
                                "reasoning_efforts": ["low", "medium", "high", "xhigh"],
                                "capabilities": {
                                    "reasoning": true,
                                    "vision": true,
                                    "recommended": true,
                                    "dated_snapshot": false,
                                    "release_date": "2026-02-01"
                                }
                            }]
                        }]
                    }
                })
            }
            _ => json!({"err": {"code": "unsupported", "message": "unsupported"}}),
        };
        let bytes = serde_json::to_vec(&out).unwrap_or_default();
        Box::pin(async move { Ok(bytes) })
    }
}

#[tokio::test]
async fn catalog_plugin_discovery_and_enrichment_use_arbitrary_slot_tools_id() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let guard = Arc::new(zenpie_host::probe::CrashGuard::open(dirs.state.clone()).expect("guard"));
    let shared = crate::gateway::Shared::new(crate::gateway::SharedInit {
        dirs,
        instance_id: "inst_catalog_test".into(),
        key: zenpie_core::crypto::MasterKey::from_bytes([0x55; 32]),
        config: GatewayConfig::default(),
        host_policy: zenpie_host::HostPolicy::default(),
        http_policy: zenpie_host::wasm::HttpPolicy::default(),
        allow_stdio_mcp: true,
        guard,
        safe_mode: false,
    })
    .expect("shared");
    let flight = SingleFlight::<bool>::default();

    // 无目录插件时：零调用、平滑降级
    assert!(discover_catalog_plugin(&shared).await.is_none());
    assert!(!refresh_catalog_if_stale(&shared, &flight, 1_000, false).await);

    let mut items = vec![ProviderModelItem {
        id: "custom/think-pro".into(),
        name: "Think Pro".into(),
        protocols: vec!["openai".into()],
        capabilities: Some(json!({"reasoning": true})),
        ..Default::default()
    }];
    let default_protocols = vec!["openai".to_string()];
    let mut batch = vec![EnrichRequest {
        plugin_id: "provider-std",
        provider_id: "custom",
        is_aggregator: false,
        default_protocols: &default_protocols,
        models: &mut items,
    }];
    let missed_before = enrich_batch(&shared, &mut batch).await;
    assert!(!missed_before);
    assert!(items[0].reasoning_efforts.is_empty());
    super::reasoning::sanitize_item_schema(&mut items[0], &["openai".into()]);
    assert_eq!(items[0].reasoning_efforts, vec!["low", "medium", "high"]);

    // 激活任意非硬编码插件 ID 的 Slot::Tools 目录插件后，自动发现并富化
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let enrich_calls = Arc::new(AtomicUsize::new(0));
    shared
        .bus
        .activate_multi(
            Slot::Tools,
            "thirdparty-catalog-plugin",
            Arc::new(MockCatalogPlugin {
                refresh_calls: Arc::clone(&refresh_calls),
                enrich_calls: Arc::clone(&enrich_calls),
                has_catalog_misses: true,
            }),
        )
        .expect("activate custom catalog plugin");

    let discovered = discover_catalog_plugin(&shared)
        .await
        .expect("discovered dynamically");
    assert_eq!(discovered.plugin_id, "thirdparty-catalog-plugin");
    assert_eq!(discovered.source, "models.dev");

    assert!(refresh_catalog_if_stale(&shared, &flight, 1_000, true).await);
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);

    let mut batch = vec![EnrichRequest {
        plugin_id: "provider-std",
        provider_id: "custom",
        is_aggregator: false,
        default_protocols: &default_protocols,
        models: &mut items,
    }];
    let missed_after = enrich_batch(&shared, &mut batch).await;
    assert!(
        missed_after,
        "enrich_batch must propagate has_catalog_misses from catalog plugin"
    );
    assert_eq!(enrich_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        items[0].reasoning_efforts,
        vec!["low", "medium", "high", "xhigh"]
    );
    assert_eq!(
        items[0].limit,
        Some(ProviderModelLimit {
            context: Some(262_144),
            output: Some(262_144),
        })
    );
    assert_eq!(
        items[0]
            .capabilities
            .as_ref()
            .and_then(|c| c.get("vision"))
            .and_then(Value::as_bool),
        Some(true)
    );
    assert_eq!(
        items[0]
            .capabilities
            .as_ref()
            .and_then(|c| c.get("release_date"))
            .and_then(Value::as_str),
        Some("2026-02-01")
    );
}

#[test]
fn supported_apis_derives_passthrough_protocols_strips_default_openai_and_clears_reasoning() {
    for (raw_api, expected_proto) in [
        ("chat.completions", "openai_chat"),
        ("chat_completions", "openai_chat"),
        ("chat", "openai_chat"),
        ("openai_chat", "openai_chat"),
        ("/v1/chat/completions", "openai_chat"),
        ("responses", "openai_responses"),
        ("/v1/responses", "openai_responses"),
        ("openai_responses", "openai_responses"),
        ("messages", "anthropic"),
        ("/v1/messages", "anthropic"),
        ("anthropic", "anthropic"),
        ("generateContent", "gemini"),
        ("/v1beta/streamGenerateContent", "gemini"),
        ("gemini", "gemini"),
        ("embeddings", "embeddings"),
        ("/v1/embeddings", "embeddings"),
        ("/embedding", "embeddings"),
        ("openai_embeddings", "embeddings"),
        ("OPENAI-EMBEDDINGS", "embeddings"),
        ("rerank", "rerank"),
        ("/v1/reranking", "rerank"),
        ("openai_rerank", "rerank"),
        ("images", "images"),
        ("/v1/images/generations", "images"),
        ("images/edits", "images"),
        ("videos", "videos"),
        ("/v1/videos/generations", "videos"),
    ] {
        assert_eq!(
            protocol_from_supported_api(raw_api),
            Some(expected_proto),
            "supported_api `{raw_api}`"
        );
    }

    let raw = json!([
        {
            "id": "text-embedding-3-large",
            "protocols": ["openai"],
            "supported_apis": ["/v1/embeddings"],
            "capabilities": {"reasoning": true},
            "reasoning_efforts": ["low", "high"],
            "default_reasoning_effort": "high"
        },
        {
            "id": "bge-reranker-v2-m3",
            "supported_apis": ["openai_rerank", "reranking"],
            "capabilities": {"reasoning": true}
        },
        {
            "id": "multi-rag",
            "protocols": ["openai"],
            "supported_apis": ["embedding", "/v1/rerank"]
        },
        {
            "id": "direct-embed",
            "protocols": ["embeddings"],
            "capabilities": {"reasoning": true},
            "reasoning_efforts": ["medium", "high"],
            "default_reasoning_effort": "medium"
        },
        {
            "id": "omni-chat-embed",
            "protocols": ["openai"],
            "supported_apis": ["chat.completions", "responses", "/v1/embeddings"],
            "capabilities": {"reasoning": true}
        }
    ]);

    let list = normalize_provider_models(&raw, &["openai".into()]);
    let by_id: BTreeMap<&str, &ProviderModelItem> =
        list.iter().map(|m| (m.id.as_str(), m)).collect();

    assert_eq!(
        by_id["text-embedding-3-large"].protocols,
        vec!["embeddings"]
    );
    assert!(by_id["text-embedding-3-large"].reasoning_efforts.is_empty());
    assert_eq!(
        by_id["text-embedding-3-large"].default_reasoning_effort,
        None
    );

    assert_eq!(by_id["bge-reranker-v2-m3"].protocols, vec!["rerank"]);
    assert!(by_id["bge-reranker-v2-m3"].reasoning_efforts.is_empty());

    assert_eq!(by_id["multi-rag"].protocols, vec!["embeddings", "rerank"]);
    assert!(by_id["multi-rag"].reasoning_efforts.is_empty());

    assert_eq!(by_id["direct-embed"].protocols, vec!["embeddings"]);
    assert!(by_id["direct-embed"].reasoning_efforts.is_empty());
    assert_eq!(by_id["direct-embed"].default_reasoning_effort, None);

    assert_eq!(
        by_id["omni-chat-embed"].protocols,
        vec!["openai", "openai_responses", "embeddings"]
    );
    assert_eq!(
        by_id["omni-chat-embed"].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
}

#[test]
fn route_sync_self_heals_auto_discovered_passthrough_routes_without_touching_user_routes() {
    let mut cfg = GatewayConfig::default();
    let initial_router = json!({
        "routes": [
            {
                "name": "text-embedding-3-large",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [{
                    "target": "provider",
                    "plugin": "provider-zenmux",
                    "provider": "zenmux",
                    "pool": "zenmux",
                    "model": "text-embedding-3-large",
                    "protocols": ["openai"]
                }]
            },
            {
                "name": "bge-reranker-v2",
                "strategy": "failover",
                "auto_discovered": true,
                "candidates": [{
                    "target": "provider",
                    "plugin": "provider-zenmux",
                    "provider": "zenmux",
                    "pool": "zenmux",
                    "model": "bge-reranker-v2",
                    "protocol": "openai"
                }]
            },
            {
                "name": "jev-user-custom",
                "strategy": "round_robin",
                "auto_discovered": false,
                "candidates": [{
                    "target": "provider",
                    "plugin": "provider-zenmux",
                    "provider": "zenmux",
                    "pool": "zenmux",
                    "model": "jev-user-custom",
                    "protocols": ["openai"]
                }]
            }
        ]
    });
    cfg.router = zenpie_core::router::RouterConfig::from_legacy_value(&initial_router);

    let entries = vec![ProviderModelsEntry {
        plugin_id: "provider-zenmux".into(),
        provider_id: "zenmux".into(),
        label: "ZenMux".into(),
        pool: "zenmux".into(),
        protocols: vec!["openai".into()],
        status: ProviderModelFetchStatus::Ok,
        models: vec![
            ProviderModelItem {
                id: "text-embedding-3-large".into(),
                name: "text-embedding-3-large".into(),
                protocols: vec!["openai".into()],
                supported_apis: vec!["embeddings".into()],
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "bge-reranker-v2".into(),
                name: "bge-reranker-v2".into(),
                protocols: vec!["rerank".into()],
                supported_apis: vec!["rerank".into()],
                enabled: true,
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "jev-user-custom".into(),
                name: "jev-user-custom".into(),
                protocols: vec!["systemone".into()],
                supported_apis: vec!["systemone".into()],
                enabled: true,
                ..ProviderModelItem::default()
            },
        ],
        ..ProviderModelsEntry::default()
    }];

    let (added, pruned, healed) = sync_routes_with_router_id(&mut cfg, None, &entries, None);
    assert!(added.is_empty());
    assert_eq!(pruned, 0);
    assert_eq!(healed, 2);

    let embed_route = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "text-embedding-3-large")
        .expect("embed route");
    assert_eq!(embed_route.candidates[0].protocols, vec!["embeddings"]);
    assert_eq!(embed_route.candidates[0].protocol, None);

    let rerank_route = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "bge-reranker-v2")
        .expect("rerank route");
    assert_eq!(rerank_route.candidates[0].protocols, vec!["rerank"]);
    assert_eq!(rerank_route.candidates[0].protocol, None);

    let user_route = cfg
        .router
        .routes
        .iter()
        .find(|r| r.name == "jev-user-custom")
        .expect("user route");
    assert_eq!(user_route.strategy, "round_robin");
    assert_eq!(user_route.candidates[0].protocols, vec!["openai"]);

    let (_, _, healed_again) = sync_routes_with_router_id(&mut cfg, None, &entries, None);
    assert_eq!(healed_again, 0);
    assert!(cfg.plugin_settings.is_empty());

    // 动态 Slot::Router 插件 ID 的遗留配置也无需硬编码 router-core 即可解析
    let mut legacy_cfg = GatewayConfig::default();
    legacy_cfg
        .plugin_settings
        .entry("custom-router-plugin".into())
        .or_default()
        .insert(
            "default".into(),
            json!({
                "routes": [{
                    "name": "legacy-route",
                    "strategy": "failover",
                    "auto_discovered": false,
                    "candidates": [{
                        "plugin": "provider-zenmux",
                        "provider": "zenmux",
                        "model": "legacy-route",
                        "protocols": ["openai"]
                    }]
                }]
            }),
        );
    let (added_dyn, _, _) = sync_routes_with_router_id(
        &mut legacy_cfg,
        Some("custom-router-plugin"),
        &entries,
        None,
    );
    assert_eq!(added_dyn.len(), 3);
    assert!(
        legacy_cfg
            .router
            .routes
            .iter()
            .any(|r| r.name == "legacy-route")
    );
}

#[test]
fn parse_model_web_search_capability_normalizes_protocols_and_quirks() {
    let cap = parse_model_web_search_capability(Some(&json!({
        "protocols": ["Messages", "openai-responses", "anthropic"],
        "with_function_tools": true,
        "quirks": ["Omit_Include_Sources", "omit_include_sources"]
    })))
    .expect("web_search cap");
    assert_eq!(cap.protocols, vec!["anthropic", "openai_responses"]);
    assert!(cap.with_function_tools);
    assert_eq!(cap.quirks, vec!["omit_include_sources"]);

    let empty = parse_model_web_search_capability(Some(&json!({
        "protocols": [],
        "with_function_tools": false,
        "quirks": []
    })))
    .expect("explicit empty cap");
    assert!(empty.protocols.is_empty());
    assert!(!empty.with_function_tools);
}

#[tokio::test]
async fn auto_refresh_loop_runs_initial_tick_without_waiting_poll_interval_and_stays_zero_network_when_unconfigured()
 {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let guard = Arc::new(zenpie_host::probe::CrashGuard::open(dirs.state.clone()).expect("guard"));
    let shared = Arc::new(
        crate::gateway::Shared::new(crate::gateway::SharedInit {
            dirs,
            instance_id: "inst_auto_refresh_test".into(),
            key: zenpie_core::crypto::MasterKey::from_bytes([0x66; 32]),
            config: GatewayConfig::default(),
            host_policy: zenpie_host::HostPolicy::default(),
            http_policy: zenpie_host::wasm::HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard,
            safe_mode: false,
        })
        .expect("shared"),
    );

    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let enrich_calls = Arc::new(AtomicUsize::new(0));
    shared
        .bus
        .activate_multi(
            Slot::Tools,
            "thirdparty-catalog-plugin",
            Arc::new(MockCatalogPlugin {
                refresh_calls: Arc::clone(&refresh_calls),
                enrich_calls: Arc::clone(&enrich_calls),
                has_catalog_misses: false,
            }),
        )
        .expect("activate custom catalog plugin");

    // Seed an entry belonging to an inactive provider so the first auto-refresh tick visibly
    // runs `retain_plugins` well before the 60s poll interval.
    shared.provider_models.record_result(
        super::store::ProviderMeta {
            plugin_id: "provider-removed",
            provider_id: "removed",
            label: "Removed",
            pool: "removed",
            protocols: &["openai".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "old-model".into(),
            name: "Old Model".into(),
            protocols: vec!["openai".into()],
            ..ProviderModelItem::default()
        }]),
        10,
        1_000,
    );
    assert_eq!(shared.provider_models.snapshot(1_000).providers.len(), 1);

    let task = tokio::spawn(super::auto_refresh_loop_with_schedule(
        Arc::clone(&shared),
        Arc::clone(&shared.provider_models),
        std::time::Duration::from_millis(25),
        std::time::Duration::from_secs(60),
    ));

    // Initial tick must execute quickly (far earlier than the 60s poll interval).
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        loop {
            if shared.provider_models.snapshot(1_000).providers.is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
    })
    .await
    .expect("initial auto-refresh tick should run shortly after startup");

    // With no configured providers, background auto-refresh must NOT invoke catalog refresh.
    assert_eq!(
        refresh_calls.load(Ordering::SeqCst),
        0,
        "unconfigured gateway must not trigger catalog refresh on background auto-refresh"
    );
    assert_eq!(enrich_calls.load(Ordering::SeqCst), 0);

    // Graceful shutdown stops the loop promptly.
    shared.request_shutdown();
    tokio::time::timeout(std::time::Duration::from_secs(2), task)
        .await
        .expect("auto_refresh_loop should exit promptly on shutdown")
        .expect("task join");

    // Manual forced refresh (`force: true`) still refreshes the catalog plugin explicitly.
    let _ = super::refresh_models(
        &shared,
        &shared.provider_models,
        super::RefreshFilter {
            plugin_id: None,
            provider_id: None,
            sync_routes: false,
            force: true,
        },
    )
    .await;
    assert_eq!(refresh_calls.load(Ordering::SeqCst), 1);
}

#[test]
fn record_result_detects_metadata_only_changes_and_skips_identical_refetch() {
    use super::store::{ProviderMeta, ProviderModelsStore};
    use super::tests_sync::item;

    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let protocols = vec!["openai".to_string()];
    let meta = ProviderMeta {
        plugin_id: "provider-demo",
        provider_id: "demo",
        label: "Demo",
        pool: "demo",
        protocols: &protocols,
    };

    let base_model = item("demo-model", &["openai"]);
    let (_, first_changed) = store.record_result(meta, Ok(vec![base_model.clone()]), 20, 1_000);
    assert!(first_changed);

    // Identical model list and metadata -> changed must be false (no spurious SSE).
    let (same_entry, same_changed) =
        store.record_result(meta, Ok(vec![base_model.clone()]), 18, 1_100);
    assert!(!same_changed);
    assert!(same_entry.added.is_empty());
    assert!(same_entry.removed.is_empty());

    // Same model ID, updated reasoning_efforts & limit -> changed must be true!
    let mut enriched = base_model;
    enriched.limit = Some(ProviderModelLimit {
        context: Some(200_000),
        output: Some(32_000),
    });
    enriched.reasoning_efforts = vec!["low".into(), "medium".into(), "high".into()];
    let (meta_entry, meta_changed) = store.record_result(meta, Ok(vec![enriched]), 22, 1_200);
    assert!(meta_changed);
    assert!(meta_entry.added.is_empty());
    assert!(meta_entry.removed.is_empty());
    assert_eq!(
        meta_entry.models[0].reasoning_efforts,
        vec!["low", "medium", "high"]
    );
}

#[test]
fn apply_enriched_entries_returns_only_changed_entries_and_persists() {
    use super::store::{ProviderMeta, ProviderModelsStore};
    use super::tests_sync::item;

    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let protocols = vec!["openai".to_string()];

    let m_a = item("model-a", &["openai"]);
    let m_b = item("model-b", &["openai"]);
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-a",
            provider_id: "pa",
            label: "PA",
            pool: "pa",
            protocols: &protocols,
        },
        Ok(vec![m_a.clone()]),
        10,
        1_000,
    );
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-b",
            provider_id: "pb",
            label: "PB",
            pool: "pb",
            protocols: &protocols,
        },
        Ok(vec![m_b.clone()]),
        10,
        1_050,
    );

    let mut m_a_enriched = m_a;
    m_a_enriched.limit = Some(ProviderModelLimit {
        context: Some(128_000),
        output: Some(16_384),
    });
    m_a_enriched.reasoning_efforts = vec!["low".into(), "high".into()];

    let changed = store.apply_enriched_entries(
        vec![
            ("provider-a".into(), "pa".into(), vec![m_a_enriched.clone()]),
            ("provider-b".into(), "pb".into(), vec![m_b.clone()]),
        ],
        1_200,
    );
    assert_eq!(
        changed,
        vec![("provider-a".to_string(), "pa".to_string(), 1usize, 1_000u64)]
    );

    // Repeating with identical enriched entries reports zero changes.
    let changed_again = store.apply_enriched_entries(
        vec![
            ("provider-a".into(), "pa".into(), vec![m_a_enriched]),
            ("provider-b".into(), "pb".into(), vec![m_b]),
        ],
        1_300,
    );
    assert!(changed_again.is_empty());

    // Enriched metadata survives disk reopen.
    let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let (_, found) = reopened
        .find_model("provider-a", "pa", "model-a")
        .expect("persisted model-a");
    assert_eq!(
        found.limit,
        Some(ProviderModelLimit {
            context: Some(128_000),
            output: Some(16_384),
        })
    );
    assert_eq!(found.reasoning_efforts, vec!["low", "high"]);
}

#[test]
fn version_staleness_tracks_provider_and_catalog_plugin_upgrades_across_restarts() {
    use std::time::Duration;

    use super::store::{
        AUTO_REFRESH_INITIAL_DELAY, AUTO_REFRESH_POLL_INTERVAL, ProviderMeta, ProviderModelsStore,
    };
    use super::tests_sync::item;

    assert_eq!(AUTO_REFRESH_INITIAL_DELAY, Duration::from_secs(3));
    assert!(AUTO_REFRESH_INITIAL_DELAY < AUTO_REFRESH_POLL_INTERVAL);

    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let protocols = vec!["openai".to_string()];

    // Legacy entry without recorded plugin version stays fresh inside TTL.
    let legacy_meta = ProviderMeta {
        plugin_id: "provider-legacy",
        provider_id: "legacy",
        label: "Legacy",
        pool: "legacy",
        protocols: &protocols,
    };
    store.record_result(legacy_meta, Ok(vec![item("m0", &["openai"])]), 10, 1_000);
    assert!(!store.is_stale_for_version("provider-legacy", "legacy", 1_100, Some("1.0.0")));

    // Version-tracked multi-provider plugin records per-(plugin, provider) version.
    let meta_cn = ProviderMeta {
        plugin_id: "provider-glm",
        provider_id: "glm-cn",
        label: "GLM CN",
        pool: "glm-cn",
        protocols: &protocols,
    };
    let meta_intl = ProviderMeta {
        plugin_id: "provider-glm",
        provider_id: "glm-intl",
        label: "GLM Intl",
        pool: "glm-intl",
        protocols: &protocols,
    };
    store.record_result_with_version(
        meta_cn,
        Some("1.0.0"),
        Ok(vec![item("glm-5", &["openai"])]),
        10,
        1_000,
    );
    store.record_result_with_version(
        meta_intl,
        Some("1.0.0"),
        Ok(vec![item("glm-5", &["openai"])]),
        10,
        1_000,
    );
    assert!(!store.is_stale_for_version("provider-glm", "glm-cn", 1_100, Some("1.0.0")));
    assert!(!store.is_stale_for_version("provider-glm", "glm-cn", 1_100, None));

    // Upgrading plugin to 1.1.0 marks both providers stale even within Fresh TTL.
    assert!(store.is_stale_for_version("provider-glm", "glm-cn", 1_100, Some("1.1.0")));
    assert!(store.is_stale_for_version("provider-glm", "glm-intl", 1_100, Some("1.1.0")));

    // Failed fetch does not overwrite recorded version baseline.
    store.record_result_with_version(
        meta_cn,
        Some("1.1.0"),
        Err((ProviderModelFetchStatus::Error, "timeout".into())),
        50,
        1_120,
    );
    assert!(store.is_stale_for_version("provider-glm", "glm-cn", 1_130, Some("1.1.0")));

    // Refreshing only glm-cn updates its baseline to 1.1.0 while glm-intl remains stale.
    store.record_result_with_version(
        meta_cn,
        Some("1.1.0"),
        Ok(vec![item("glm-5", &["openai"])]),
        12,
        1_150,
    );
    assert!(!store.is_stale_for_version("provider-glm", "glm-cn", 1_200, Some("1.1.0")));
    assert!(store.is_stale_for_version("provider-glm", "glm-intl", 1_200, Some("1.1.0")));

    // Catalog plugin version tracking.
    assert!(store.catalog_plugin_changed("catalog-tools", "1.0.0"));
    store.record_catalog_plugin("catalog-tools", "1.0.0", 1_200);
    assert!(!store.catalog_plugin_changed("catalog-tools", "1.0.0"));
    assert!(store.catalog_plugin_changed("catalog-tools", "1.1.0"));
    assert!(store.catalog_plugin_changed("other-catalog", "1.0.0"));

    // Both provider versions and catalog plugin version survive reopen from disk.
    let reopened = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    assert!(!reopened.is_stale_for_version("provider-glm", "glm-cn", 1_250, Some("1.1.0")));
    assert!(reopened.is_stale_for_version("provider-glm", "glm-intl", 1_250, Some("1.1.0")));
    assert!(!reopened.catalog_plugin_changed("catalog-tools", "1.0.0"));
    assert!(reopened.catalog_plugin_changed("catalog-tools", "1.1.0"));

    // Cleanup removes version metadata alongside entries.
    assert!(reopened.remove_entry("provider-glm", "glm-cn"));
    assert!(reopened.is_stale_for_version("provider-glm", "glm-cn", 1_260, Some("1.1.0")));
    reopened.retain_plugins(&BTreeSet::new());
    assert!(reopened.snapshot(1_270).providers.is_empty());
}

#[tokio::test]
async fn refresh_endpoint_honors_force_false_query_and_store_detects_new_model_ids() {
    use zenpie_api::{RefreshProviderModelsRequest, paths};

    use super::store::{ProviderMeta, ProviderModelsStore};
    use super::tests_sync::item;

    // 1. Pure filter builder defaults to force=true and respects ?force=false.
    let default_filter = super::build_refresh_filter(None, RefreshProviderModelsRequest::default());
    assert!(default_filter.force);
    assert!(default_filter.sync_routes);

    let swr_filter = super::build_refresh_filter(
        Some(false),
        RefreshProviderModelsRequest {
            plugin_id: Some("  ".into()),
            provider_id: Some("demo".into()),
            sync_routes: false,
        },
    );
    assert!(!swr_filter.force);
    assert_eq!(swr_filter.plugin_id, None);
    assert_eq!(swr_filter.provider_id.as_deref(), Some("demo"));
    assert!(!swr_filter.sync_routes);

    // 2. Store new-model-ID detection drives conditional catalog re-check.
    let dir = tempfile::tempdir().expect("tempdir");
    let store = ProviderModelsStore::open_with_ttl(dir.path(), 1800);
    let m1 = item("model-v1", &["openai"]);
    let m2 = item("model-v2", &["openai"]);
    assert!(!store.has_new_model_ids("provider-x", "px", &[]));
    assert!(store.has_new_model_ids("provider-x", "px", std::slice::from_ref(&m1)));
    store.record_result(
        ProviderMeta {
            plugin_id: "provider-x",
            provider_id: "px",
            label: "PX",
            pool: "px",
            protocols: &["openai".into()],
        },
        Ok(vec![m1.clone()]),
        10,
        1_000,
    );
    assert!(!store.has_new_model_ids("provider-x", "px", std::slice::from_ref(&m1)));
    assert!(store.has_new_model_ids("provider-x", "px", &[m1, m2]));

    // 3. End-to-end Axum route: ?force=false keeps unconfigured gateway zero-network,
    //    while default POST (no query) forces a refresh.
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let guard = Arc::new(zenpie_host::probe::CrashGuard::open(dirs.state.clone()).expect("guard"));
    let shared = Arc::new(
        crate::gateway::Shared::new(crate::gateway::SharedInit {
            dirs,
            instance_id: "inst_refresh_query_test".into(),
            key: zenpie_core::crypto::MasterKey::from_bytes([0x77; 32]),
            config: GatewayConfig::default(),
            host_policy: zenpie_host::HostPolicy::default(),
            http_policy: zenpie_host::wasm::HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard,
            safe_mode: false,
        })
        .expect("shared"),
    );
    let refresh_calls = Arc::new(AtomicUsize::new(0));
    let enrich_calls = Arc::new(AtomicUsize::new(0));
    shared
        .bus
        .activate_multi(
            Slot::Tools,
            "thirdparty-catalog-plugin",
            Arc::new(MockCatalogPlugin {
                refresh_calls: Arc::clone(&refresh_calls),
                enrich_calls: Arc::clone(&enrich_calls),
                has_catalog_misses: false,
            }),
        )
        .expect("activate catalog plugin");

    let app = super::admin_routes().with_state(Arc::clone(&shared));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let addr = listener.local_addr().expect("local_addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");
    let resp_swr = client
        .post(format!(
            "http://{addr}{}?force=false",
            paths::PROVIDERS_MODELS_REFRESH
        ))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("send swr");
    assert_eq!(resp_swr.status(), 200);
    assert_eq!(
        refresh_calls.load(Ordering::SeqCst),
        0,
        "?force=false with 0 configured providers must stay strictly zero-network"
    );

    let resp_force = client
        .post(format!("http://{addr}{}", paths::PROVIDERS_MODELS_REFRESH))
        .header("content-type", "application/json")
        .body("{}")
        .send()
        .await
        .expect("send force");
    assert_eq!(resp_force.status(), 200);
    assert_eq!(
        refresh_calls.load(Ordering::SeqCst),
        1,
        "default POST without ?force= must preserve force=true behavior"
    );
    server.abort();
}

#[tokio::test]
async fn selection_update_without_router_plugin_does_not_pollute_router_config() {
    use zenpie_api::{
        ProviderModelItem, ProviderModelsResponse, UpdateProviderModelsSelectionRequest, paths,
    };

    use super::store::ProviderMeta;

    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = zenpie_x::dirs::Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let guard = Arc::new(zenpie_host::probe::CrashGuard::open(dirs.state.clone()).expect("guard"));
    let shared = Arc::new(
        crate::gateway::Shared::new(crate::gateway::SharedInit {
            dirs,
            instance_id: "inst_selection_no_router_test".into(),
            key: zenpie_core::crypto::MasterKey::from_bytes([0x55; 32]),
            config: GatewayConfig::default(),
            host_policy: zenpie_host::HostPolicy::default(),
            http_policy: zenpie_host::wasm::HttpPolicy::default(),
            allow_stdio_mcp: true,
            guard,
            safe_mode: false,
        })
        .expect("shared"),
    );

    struct DummyProvider;
    impl SlotHandler for DummyProvider {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            _method: &'a str,
            _payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            Box::pin(async move { Ok(b"{}".to_vec()) })
        }
    }
    shared
        .bus
        .activate_multi(Slot::Provider, "provider-openai", Arc::new(DummyProvider))
        .expect("activate provider");
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-openai",
            provider_id: "openai",
            label: "OpenAI",
            pool: "openai",
            protocols: &["openai_chat".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "gpt-4.1".into(),
            enabled: false,
            protocols: vec!["openai_chat".into()],
            ..ProviderModelItem::default()
        }]),
        10,
        1_000,
    );

    let app = super::admin_routes().with_state(Arc::clone(&shared));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("local_addr");
    let server = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    let client = zenpie_core::net::http_client(&zenpie_core::net::NetConfig {
        no_proxy: true,
        ..zenpie_core::net::NetConfig::default()
    })
    .expect("http client");
    let req = UpdateProviderModelsSelectionRequest {
        plugin_id: "provider-openai".into(),
        provider_id: "openai".into(),
        mode: "allowlist".into(),
        enabled: vec!["gpt-4.1".into()],
        disabled: Vec::new(),
    };
    let resp = client
        .put(format!(
            "http://{addr}{}",
            paths::PROVIDERS_MODELS_SELECTION
        ))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&req).expect("serialize"))
        .send()
        .await
        .expect("send selection");
    assert_eq!(resp.status(), 200);
    let body: ProviderModelsResponse =
        serde_json::from_slice(&resp.bytes().await.expect("bytes")).expect("json");
    assert!(
        body.routes_added.is_empty(),
        "without Slot::Router active, routes_added must be empty: {:?}",
        body.routes_added
    );
    let cfg_after = shared.config();
    assert!(
        cfg_after.is_model_enabled("provider-openai", "openai", "gpt-4.1"),
        "model_visibility must be persisted"
    );
    assert!(
        cfg_after.router.is_empty(),
        "cfg.router must stay untouched without Slot::Router, got {:?}",
        cfg_after.router
    );
    server.abort();
}
