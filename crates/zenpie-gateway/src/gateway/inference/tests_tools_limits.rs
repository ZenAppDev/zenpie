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
use super::reasoning::clamp_request_token_limits;
use super::router;
use crate::gateway::provider_models::ProviderMeta;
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
        guard,
        safe_mode: false,
    })
    .expect("shared");
    (tmp, shared, full_secret.into(), scoped_secret.into())
}

#[test]
fn quota_exhaustion_detector_separates_billing_quota_from_transient_rate_limit() {
    assert!(is_confirmed_quota_exhaustion(
        br#"{"error":{"code":"insufficient_quota","message":"You exceeded your current quota"}}"#
    ));
    assert!(is_confirmed_quota_exhaustion(
        "账户余额不足，请充值".as_bytes()
    ));
    assert!(is_confirmed_quota_exhaustion(
        br#"{"error":{"message":"Your credit balance is too low to access the API"}}"#
    ));
    assert!(!is_confirmed_quota_exhaustion(
        br#"{"error":{"code":"rate_limit_exceeded","message":"Too many requests per minute, try again in 5s"}}"#
    ));
    assert!(!is_confirmed_quota_exhaustion(
        br#"{"error":{"message":"TPM limit reached, please retry"}}"#
    ));
    assert!(!is_confirmed_quota_exhaustion(b"Bad Gateway"));
}

#[test]
fn universal_clamp_request_token_limits_covers_all_four_protocols_and_thinking_budgets() {
    // 1. OpenAI Chat: clamps both max_tokens and max_completion_tokens via min(req, real_limit), never inflates
    let mut oai = json!({"model": "m", "max_tokens": 300_000, "max_completion_tokens": 100_000, "thinking_budget": 90_000});
    assert!(clamp_request_token_limits(
        "openai_chat",
        &mut oai,
        Some(65_536),
        Some(200_000)
    ));
    assert_eq!(oai["max_tokens"], 65_536);
    assert_eq!(oai["max_completion_tokens"], 65_536);
    assert_eq!(oai["thinking_budget"], 65_535);

    let mut small = json!({"model": "m", "max_tokens": 4_096});
    assert!(!clamp_request_token_limits(
        "openai_chat",
        &mut small,
        Some(65_536),
        Some(200_000)
    ));
    assert_eq!(small["max_tokens"], 4_096);

    // 2. OpenAI Responses: clamps max_output_tokens using min(model_output, context_cap)
    let mut resp = json!({"model": "m", "max_output_tokens": 328_000});
    assert!(clamp_request_token_limits(
        "openai_responses",
        &mut resp,
        Some(328_000),
        Some(200_000)
    ));
    assert_eq!(resp["max_output_tokens"], 200_000);

    // 3. Anthropic: clamps max_tokens AND ensures thinking.budget_tokens < max_tokens
    let mut anth = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 64_000,
        "thinking": {"type": "enabled", "budget_tokens": 32_000}
    });
    assert!(clamp_request_token_limits(
        "anthropic",
        &mut anth,
        Some(16_384),
        Some(200_000)
    ));
    assert_eq!(anth["max_tokens"], 16_384);
    assert_eq!(anth["thinking"]["budget_tokens"], 16_383);

    // Anthropic max_tokens <= 1024 removes legacy enabled thinking cleanly
    let mut anth_tiny = json!({
        "model": "claude-sonnet-4-5",
        "max_tokens": 512,
        "thinking": {"type": "enabled", "budget_tokens": 2048}
    });
    assert!(clamp_request_token_limits(
        "anthropic",
        &mut anth_tiny,
        Some(16_384),
        None
    ));
    assert!(anth_tiny.get("thinking").is_none());

    // 4. Gemini: clamps generationConfig.maxOutputTokens and thinkingBudget < maxOutputTokens
    let mut gem = json!({
        "generationConfig": {
            "maxOutputTokens": 128_000,
            "thinkingConfig": {"thinkingBudget": 80_000}
        }
    });
    assert!(clamp_request_token_limits(
        "gemini",
        &mut gem,
        Some(65_536),
        Some(200_000)
    ));
    assert_eq!(gem["generationConfig"]["maxOutputTokens"], 65_536);
    assert_eq!(
        gem["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        65_535
    );
}

#[tokio::test]
async fn slot_tools_reflects_to_mcp_without_mcp_hub_scopes_media_models_and_rewrites_blobs() {
    let (_tmp, shared, full_key, scoped_key) = make_shared_with_keys();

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
