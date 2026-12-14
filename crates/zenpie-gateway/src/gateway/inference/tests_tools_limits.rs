//! Tests for `Slot::Tools` -> `/mcp` reflection, #62 quota-vs-transient 429/502 handling,
//! and #65/#67/#70 universal `min(requested_or_cap, model_real_limit)` clamping.

use std::sync::Arc;

use base64::Engine as _;
use serde_json::{Value, json};
use zenpie_api::ProviderModelItem;
use zenpie_core::config::{ApiKeyRecord, GatewayConfig};
use zenpie_core::crypto::{MasterKey, hash_secret};
use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};
use zenpie_host::probe::CrashGuard;
use zenpie_host::wasm::HttpPolicy;
use zenpie_host::{HostPolicy, Slot};
use zenpie_x::dirs::Dirs;

use super::dispatch_provider::is_confirmed_quota_exhaustion;
use super::router;
use crate::gateway::provider_models::ProviderMeta;
use crate::gateway::tools_reflect::available_media_models_for_caller;
use crate::gateway::{Shared, SharedInit};

fn make_shared_with_keys() -> (tempfile::TempDir, Arc<Shared>, String, String) {
    let tmp = tempfile::tempdir().expect("tempdir");
    let dirs = Dirs::under(tmp.path());
    dirs.ensure().expect("ensure dirs");
    let key = MasterKey::generate().expect("key");
    let mut cfg = GatewayConfig::default();
    let full_secret = "zp_live_full_access";
    let scoped_secret = "zp_live_scoped_image";
    cfg.api_keys.push(ApiKeyRecord {
        id: "k_full".into(),
        label: "full".into(),
        sha256: hash_secret(full_secret),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: 1,
    });
    cfg.api_keys.push(ApiKeyRecord {
        id: "k_scoped".into(),
        label: "scoped".into(),
        sha256: hash_secret(scoped_secret),
        agent: None,
        models: vec!["openai/gpt-image-1".into()],
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: 1,
    });
    let guard = Arc::new(CrashGuard::open(&dirs.state).expect("guard"));
    let shared = Shared::new(SharedInit {
        dirs,
        instance_id: "inst-tools-test".into(),
        key,
        config: cfg,
        host_policy: HostPolicy::default(),
        http_policy: HttpPolicy::default(),
        allow_stdio_mcp: true,
        guard,
        safe_mode: false,
    })
    .expect("shared");
    (tmp, shared, full_secret.into(), scoped_secret.into())
}

#[test]
fn quota_exhaustion_detector_separates_billing_quota_from_transient_rate_limit() {
    let markers: Vec<String> = [
        "insufficient_quota",
        "credit balance is too low",
        "余额不足",
    ]
    .into_iter()
    .map(str::to_string)
    .collect();
    assert!(is_confirmed_quota_exhaustion(
        br#"{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}"#,
        &markers,
    ));
    assert!(is_confirmed_quota_exhaustion(
        "账户余额不足，请充值".as_bytes(),
        &markers,
    ));
    assert!(is_confirmed_quota_exhaustion(
        br#"{"error":{"message":"Your credit balance is too low to access the API"}}"#,
        &markers,
    ));
    assert!(!is_confirmed_quota_exhaustion(
        br#"{"error":{"code":"rate_limit_exceeded","message":"Too many requests per minute, try again in 5s"}}"#,
        &markers,
    ));
    assert!(!is_confirmed_quota_exhaustion(
        br#"{"error":{"message":"TPM limit reached, please retry"}}"#,
        &markers,
    ));
    assert!(!is_confirmed_quota_exhaustion(b"Bad Gateway", &markers));
}

#[test]
fn available_media_models_includes_multimodal_and_filters_zero_usable_key_pools() {
    let (_tmp, shared, _, _) = make_shared_with_keys();

    // Configure real usable keys for openai + zenmux, and disable xai's only key (0 usable).
    shared
        .mutate_config("test.media_keys", |cfg| {
            let key = shared.key.clone();
            cfg.add_pool_key(
                &key,
                "provider-std",
                "openai",
                zenpie_core::config::NewPoolKey {
                    label: "oai",
                    secret: "sk-oai-live",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add openai key");
            cfg.add_pool_key(
                &key,
                "provider-zenmux",
                "zenmux",
                zenpie_core::config::NewPoolKey {
                    label: "zm",
                    secret: "sk-zm-live",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add zenmux key");
            cfg.add_pool_key(
                &key,
                "provider-xai",
                "xai",
                zenpie_core::config::NewPoolKey {
                    label: "xai-dead",
                    secret: "sk-xai-dead",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add xai key");
            Ok(())
        })
        .expect("mutate_config");
    shared.rebuild_keypools().expect("rebuild_keypools");
    // Mark xai's only key invalid so `s.keypools` has 0 usable keys for xai.
    let xai_kid = shared
        .keypools
        .snapshot("provider-xai", "xai")
        .into_iter()
        .next()
        .expect("xai key")
        .id
        .0;
    shared.keypools.restore_health(
        &[zenpie_host::wasm::PersistedKeyHealth {
            plugin_id: "provider-xai".into(),
            pool_id: "xai".into(),
            key_id: xai_kid,
            status: "invalid".into(),
            cooldown_until_unix_ms: None,
            consecutive_failures: 1,
        }],
        1_000,
    );

    // 1) Configured OpenAI with dedicated image model
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "openai",
            label: "OpenAI",
            pool: "openai",
            protocols: &["openai".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "gpt-image-1".into(),
            name: "GPT Image 1".into(),
            protocols: vec!["images".into()],
            supported_apis: vec!["images".into()],
            capabilities: Some(json!({
                "output_modalities": ["image"],
                "output": {"text": false, "image": true, "video": false}
            })),
            ..ProviderModelItem::default()
        }]),
        5,
        1_000,
    );
    // 2) Configured ZenMux with multimodal `["text", "image"]` model (`google/gemini-nano-banana-3`)
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-zenmux",
            provider_id: "zenmux",
            label: "ZenMux",
            pool: "zenmux",
            protocols: &["openai".into(), "gemini".into()],
        },
        Ok(vec![
            ProviderModelItem {
                id: "google/gemini-nano-banana-3".into(),
                name: "Gemini Nano Banana 3".into(),
                protocols: vec!["gemini".into(), "openai_chat".into()],
                preferred_api: Some("gemini".into()),
                capabilities: Some(json!({
                    "output_modalities": ["text", "image"],
                    "output": {"text": true, "image": true, "video": false}
                })),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "anthropic/claude-opus-4-7".into(),
                name: "Claude Opus 4.7".into(),
                protocols: vec!["anthropic".into()],
                capabilities: Some(json!({
                    "output_modalities": ["text"],
                    "output": {"text": true, "image": false, "video": false}
                })),
                ..ProviderModelItem::default()
            },
        ]),
        5,
        1_000,
    );
    // 3) Dead-key xAI provider (0 usable keys) -> MUST be filtered out
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-xai",
            provider_id: "xai",
            label: "xAI",
            pool: "xai",
            protocols: &["images".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "grok-imagine".into(),
            name: "Grok Imagine".into(),
            protocols: vec!["images".into()],
            capabilities: Some(json!({"output_modalities": ["image"]})),
            ..ProviderModelItem::default()
        }]),
        5,
        1_000,
    );
    // 4) Unconfigured provider (0 keys in cfg + keypools) -> MUST be filtered out
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-volcengine",
            provider_id: "volcengine",
            label: "Volcengine",
            pool: "volcengine",
            protocols: &["images".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "seedream-4".into(),
            name: "Seedream 4".into(),
            protocols: vec!["images".into()],
            capabilities: Some(json!({"output_modalities": ["image"]})),
            ..ProviderModelItem::default()
        }]),
        5,
        1_000,
    );

    let models = available_media_models_for_caller(&shared, None);
    let ids: Vec<&str> = models
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .collect();
    assert!(ids.contains(&"openai/gpt-image-1"), "{ids:?}");
    assert!(
        ids.contains(&"zenmux/google/gemini-nano-banana-3"),
        "multimodal [text, image] model must be exposed to media-gen: {ids:?}"
    );
    assert!(
        !ids.contains(&"zenmux/anthropic/claude-opus-4-7"),
        "text-only model must not be exposed: {ids:?}"
    );
    assert!(
        !ids.contains(&"xai/grok-imagine"),
        "provider with 0 usable keys must be filtered out: {ids:?}"
    );
    assert!(
        !ids.contains(&"volcengine/seedream-4"),
        "unconfigured provider must be filtered out: {ids:?}"
    );

    let nano = models
        .iter()
        .find(|m| m["id"] == "zenmux/google/gemini-nano-banana-3")
        .expect("nano banana");
    assert_eq!(nano["output_modalities"], json!(["text", "image"]));
    assert_eq!(nano["protocols"], json!(["gemini", "openai_chat"]));
    assert_eq!(nano["preferred_api"], json!("gemini"));
}

#[tokio::test]
async fn slot_tools_reflects_to_mcp_without_mcp_hub_scopes_media_models_and_rewrites_blobs() {
    let (_tmp, shared, full_key, scoped_key) = make_shared_with_keys();
    shared
        .mutate_config("test.openai_key", |cfg| {
            let key = shared.key.clone();
            cfg.add_pool_key(
                &key,
                "provider-std",
                "openai",
                zenpie_core::config::NewPoolKey {
                    label: "oai",
                    secret: "sk-oai-media",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add openai key");
            Ok(())
        })
        .expect("add openai key");
    shared.rebuild_keypools().expect("rebuild_keypools");

    // Seed two media-only models in provider_models store
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-std",
            provider_id: "openai",
            label: "OpenAI",
            pool: "openai",
            protocols: &["openai".into()],
        },
        Ok(vec![
            ProviderModelItem {
                id: "gpt-image-1".into(),
                name: "GPT Image 1".into(),
                protocols: vec!["images".into()],
                supported_apis: vec!["images".into()],
                capabilities: Some(json!({
                    "output_modalities": ["image"],
                    "output": {"text": false, "image": true, "video": false}
                })),
                ..ProviderModelItem::default()
            },
            ProviderModelItem {
                id: "sora-2".into(),
                name: "Sora 2".into(),
                protocols: vec!["videos".into()],
                supported_apis: vec!["videos".into()],
                capabilities: Some(json!({
                    "output_modalities": ["video"],
                    "output": {"text": false, "image": false, "video": true}
                })),
                ..ProviderModelItem::default()
            },
        ]),
        5,
        1_000,
    );

    struct MockMediaTools;
    impl SlotHandler for MockMediaTools {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let v: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
            let out = match method {
                "discover-tools" => json!([{
                    "name": "generate_image",
                    "title": "Generate Image",
                    "description": "Generate an image",
                    "category": "media"
                }]),
                "load-tool-schema" => {
                    let models: Vec<String> = v
                        .pointer("/ctx/available_media_models")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|m| m.get("id").and_then(Value::as_str))
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({
                        "type": "object",
                        "properties": {
                            "prompt": {"type": "string"},
                            "model": {"type": "string", "enum": models}
                        },
                        "required": ["prompt"]
                    })
                }
                "call-tool" => {
                    assert_eq!(v["name"], "generate_image");
                    assert_eq!(v["ctx"]["caller_key_id"], "k_scoped");
                    json!({
                        "content": [{"type": "text", "text": "Generated 1 image."}],
                        "isError": false,
                        "_meta": {
                            "zenpie/media_blobs": [{
                                "data_b64": base64::engine::general_purpose::STANDARD.encode(b"FAKEPNG"),
                                "mime_type": "image/png",
                                "inline": true
                            }]
                        }
                    })
                }
                _ => Value::Null,
            };
            let bytes = serde_json::to_vec(&out).unwrap_or_default();
            Box::pin(async move { Ok(bytes) })
        }
    }

    shared
        .bus
        .activate_multi(Slot::Tools, "tools-media-gen", Arc::new(MockMediaTools))
        .expect("activate tools-media-gen");

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind");
    let addr = listener.local_addr().expect("addr");
    let base_url = format!("http://{addr}");
    let app = router(Arc::clone(&shared));
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    let client =
        zenpie_core::net::http_client(&zenpie_core::net::NetConfig::default()).expect("client");

    // 1. tools/list with full key sees BOTH media models in dynamic schema enum (no Slot::Mcp needed!)
    let list_full = client
        .post(format!("{base_url}/mcp"))
        .header("authorization", format!("Bearer {full_key}"))
        .header("content-type", "application/json")
        .body(json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"}).to_string())
        .send()
        .await
        .expect("resp");
    assert_eq!(list_full.status(), reqwest::StatusCode::OK);
    let body_full: Value =
        serde_json::from_slice(&list_full.bytes().await.expect("bytes")).expect("json");
    let tools_full = body_full["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools_full.len(), 1);
    assert_eq!(tools_full[0]["name"], "generate_image");
    assert_eq!(tools_full[0]["title"], "Generate Image");
    assert_eq!(
        tools_full[0]["inputSchema"]["properties"]["model"]["enum"],
        json!(["openai/gpt-image-1", "openai/sora-2"])
    );

    // 2. tools/list with scoped key sees ONLY its allowed media model
    let list_scoped = client
        .post(format!("{base_url}/mcp"))
        .header("authorization", format!("Bearer {scoped_key}"))
        .header("content-type", "application/json")
        .body(json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}).to_string())
        .send()
        .await
        .expect("resp");
    let body_scoped: Value =
        serde_json::from_slice(&list_scoped.bytes().await.expect("bytes")).expect("json");
    assert_eq!(
        body_scoped["result"]["tools"][0]["inputSchema"]["properties"]["model"]["enum"],
        json!(["openai/gpt-image-1"])
    );

    // 3. tools/call dispatches directly to tools-media-gen, strips media_blobs, signs URL, and fetches it via GET /v1/media/{id}
    let call_resp = client
        .post(format!("{base_url}/mcp"))
        .header("authorization", format!("Bearer {scoped_key}"))
        .header("content-type", "application/json")
        .body(
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "tools/call",
                "params": {"name": "generate_image", "arguments": {"prompt": "a cat"}}
            })
            .to_string(),
        )
        .send()
        .await
        .expect("resp");
    assert_eq!(call_resp.status(), reqwest::StatusCode::OK);
    let call_json: Value =
        serde_json::from_slice(&call_resp.bytes().await.expect("bytes")).expect("json");
    let res = &call_json["result"];
    assert!(res["_meta"].get("zenpie/media_blobs").is_none());
    let signed_url = res["_meta"]["zenpie/files"][0]["url"]
        .as_str()
        .expect("signed url");
    assert!(signed_url.starts_with(&format!("{base_url}/v1/media/")));
    let fetch_resp = client.get(signed_url).send().await.expect("fetch");
    assert_eq!(fetch_resp.status(), reqwest::StatusCode::OK);
    assert_eq!(&fetch_resp.bytes().await.expect("bytes")[..], b"FAKEPNG");
    srv.abort();
}

#[tokio::test]
async fn web_search_three_modes_native_quirks_mcp_hub_cache_and_third_party_mcp_delegation() {
    use std::collections::BTreeMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use zenpie_api::ModelWebSearchCapability;
    use zenpie_core::config::WebSearchMode;

    // Mode 1: Model-native capability decision carries plugin-declared quirks to Slot::Protocol
    let (_tmp, shared, _, _) = make_shared_with_keys();
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-deepseek",
            provider_id: "deepseek",
            label: "DeepSeek",
            pool: "deepseek",
            protocols: &["anthropic".into(), "openai_responses".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "deepseek-v4.1-flash".into(),
            name: "DeepSeek Flash".into(),
            protocols: vec!["anthropic".into(), "openai_responses".into()],
            web_search: Some(ModelWebSearchCapability {
                protocols: vec!["anthropic".into(), "openai_responses".into()],
                with_function_tools: true,
                quirks: vec!["deepseek_native_web_tools".into()],
            }),
            ..ProviderModelItem::default()
        }]),
        5,
        1000,
    );
    let (_, ds_meta) = shared
        .provider_models
        .find_model("provider-deepseek", "deepseek", "deepseek-v4.1-flash")
        .expect("deepseek stored");
    let inb_anth = super::web_search::InboundWebSearchInfo {
        max_uses: Some(3),
        allowed_domains: Vec::new(),
        blocked_domains: Vec::new(),
        has_function_tools: false,
    };
    let action = super::web_search::resolve_web_search_action(
        WebSearchMode::Auto,
        "anthropic",
        true,
        ds_meta.is_media_only_model(),
        ds_meta.web_search.as_ref(),
        &inb_anth,
        true,
    );
    assert_eq!(
        action,
        super::web_search::ResolvedWebSearchAction::Native(vec![
            "deepseek_native_web_tools".into()
        ])
    );

    // Mode 2: mcp-hub built-in 3rd-party API with `now_unix_secs` cache hit & `from_inference`
    struct MockMcpHub {
        upstream_hits: AtomicUsize,
        cache: Mutex<BTreeMap<String, (u64, Value)>>,
        delegated_mode: bool,
    }
    impl SlotHandler for MockMcpHub {
        fn invoke<'a>(
            &'a self,
            _ctx: &'a CallContext,
            method: &'a str,
            payload: &'a [u8],
        ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
            let v: Value = serde_json::from_slice(payload).unwrap_or(Value::Null);
            let now = v
                .pointer("/ctx/now_unix_secs")
                .and_then(Value::as_u64)
                .expect("ctx.now_unix_secs must be passed");
            assert!(now > 0, "ctx.now_unix_secs must be non-zero");
            if method == "discover-catalog" {
                return Box::pin(async move { Ok(b"[]".to_vec()) });
            }
            assert_eq!(method, "call-tool");
            assert_eq!(
                v.pointer("/ctx/from_inference").and_then(Value::as_bool),
                Some(true),
                "run_mcp_web_search must pass ctx.from_inference=true"
            );
            let query = v
                .pointer("/args/query")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let delegated = self.delegated_mode;
            Box::pin(async move {
                if delegated {
                    let out = json!({
                        "content": [{
                            "type": "text",
                            "text": "1. [MCP Doc](https://mcp.example.test/doc) - Delegated result\n[2] MCP Ref\nURL: https://mcp.example.test/ref\nReference guide"
                        }]
                    });
                    return Ok(serde_json::to_vec(&out).unwrap_or_default());
                }
                let mut cache = self.cache.lock().expect("cache lock");
                if let Some((ts, cached)) = cache.get(&query)
                    && now.saturating_sub(*ts) < 600
                {
                    return Ok(serde_json::to_vec(cached).unwrap_or_default());
                }
                self.upstream_hits.fetch_add(1, Ordering::SeqCst);
                let fresh = json!({
                    "content": [{
                        "type": "text",
                        "text": json!({
                            "source": "searx",
                            "results": [{"title": "Cached Hit", "url": "https://searx.test/1", "snippet": "via now_unix_secs"}]
                        }).to_string()
                    }]
                });
                cache.insert(query, (now, fresh.clone()));
                Ok(serde_json::to_vec(&fresh).unwrap_or_default())
            })
        }
    }

    let hub_builtin = Arc::new(MockMcpHub {
        upstream_hits: AtomicUsize::new(0),
        cache: Mutex::new(BTreeMap::new()),
        delegated_mode: false,
    });
    shared
        .bus
        .activate(
            Slot::Mcp,
            "mcp-hub",
            Arc::clone(&hub_builtin) as Arc<dyn SlotHandler>,
        )
        .expect("activate");
    let cat = super::mcp::local_mcp_catalog(&shared, None, Some("claude"), false, json!([]))
        .await
        .expect("catalog");
    assert!(cat.is_empty());

    let h1 = super::web_search::run_mcp_web_search(
        &shared,
        Some("claude"),
        "rust async",
        Some(5),
        &[],
        &[],
    )
    .await
    .expect("first search");
    let h2 = super::web_search::run_mcp_web_search(
        &shared,
        Some("claude"),
        "rust async",
        Some(5),
        &[],
        &[],
    )
    .await
    .expect("second cached search");
    assert_eq!(hub_builtin.upstream_hits.load(Ordering::SeqCst), 1);
    let h1_inner: Value =
        serde_json::from_str(h1["content"][0]["text"].as_str().expect("h1 text")).expect("h1 json");
    let h2_inner: Value =
        serde_json::from_str(h2["content"][0]["text"].as_str().expect("h2 text")).expect("h2 json");
    assert_eq!(h1_inner["results"][0]["url"], "https://searx.test/1");
    assert_eq!(h2_inner["results"][0]["title"], "Cached Hit");

    // Mode 3: User-configured 3rd-party MCP server delegation returning raw MCP tool payload
    let hub_delegated = Arc::new(MockMcpHub {
        upstream_hits: AtomicUsize::new(0),
        cache: Mutex::new(BTreeMap::new()),
        delegated_mode: true,
    });
    shared
        .bus
        .activate(Slot::Mcp, "mcp-hub", hub_delegated)
        .expect("activate delegated");
    let h3 =
        super::web_search::run_mcp_web_search(&shared, Some("claude"), "mcp docs", None, &[], &[])
            .await
            .expect("delegated search");
    let text = h3["content"][0]["text"].as_str().expect("raw text content");
    assert!(text.contains("https://mcp.example.test/doc"));
    assert!(text.contains("https://mcp.example.test/ref"));
}
