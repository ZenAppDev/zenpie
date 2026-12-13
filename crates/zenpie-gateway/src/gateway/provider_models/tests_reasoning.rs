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
    discover_catalog_plugin, enrich_provider_models, refresh_catalog_if_stale,
};
use super::reasoning::protocol_from_supported_api;
use super::routes_sync::{
    normalize_provider_models, parse_model_web_search_capability, sync_routes_with_router_id,
};

struct MockCatalogPlugin {
    refresh_calls: Arc<AtomicUsize>,
    enrich_calls: Arc<AtomicUsize>,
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
    let flight = SingleFlight::<()>::default();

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
    enrich_provider_models(
        &shared,
        "provider-std",
        "custom",
        &["openai".into()],
        &mut items,
    )
    .await;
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

    enrich_provider_models(
        &shared,
        "provider-std",
        "custom",
        &["openai".into()],
        &mut items,
    )
    .await;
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
        ("COHERE_RERANK", "rerank"),
        ("systemone", "systemone"),
        ("/v1/system_one", "systemone"),
        ("system-one", "systemone"),
        ("decisions", "systemone"),
        ("decision", "systemone"),
        ("JEV", "systemone"),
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
            "supported_apis": ["cohere_rerank", "reranking"],
            "capabilities": {"reasoning": true}
        },
        {
            "id": "jev-decision-v1",
            "protocols": ["openai_chat"],
            "supported_apis": ["/v1/decisions"]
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

    assert_eq!(by_id["jev-decision-v1"].protocols, vec!["systemone"]);
    assert!(by_id["jev-decision-v1"].reasoning_efforts.is_empty());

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

    let (added, pruned, healed) =
        sync_routes_with_router_id(&mut cfg, None, &entries, &BTreeSet::new());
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

    let (_, _, healed_again) =
        sync_routes_with_router_id(&mut cfg, None, &entries, &BTreeSet::new());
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
        &BTreeSet::new(),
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
