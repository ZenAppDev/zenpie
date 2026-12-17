//! 遗留路由把请求引向已卸载的供应商插件时，网关应剔除该候选并回退到直连解析。

use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{HeaderMap, StatusCode};
use serde_json::json;
use zenpie_api::ProviderModelItem;
use zenpie_core::config::NewPoolKey;
use zenpie_host::Slot;
use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

use super::tests_decision::make_shared;
use super::{
    InboundProtocol,
    auth::{Caller, check_federation_headers_for},
    dispatch::{ProxyDispatchArgs, proxy_dispatch},
};
use crate::gateway::provider_models::ProviderMeta;
use crate::gateway::trace::TraceBuilder;

/// 模拟 router-core 对「供应商/模型」的聚合：只按 provider + model 匹配已配置的候选，
/// 不校验候选的插件是否还在。
struct LegacyRouteRouter;

impl SlotHandler for LegacyRouteRouter {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        _method: &'a str,
        _payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        Box::pin(async move {
            Ok(serde_json::to_vec(&json!([{
                "target": "provider",
                "plugin": "provider-std",
                "provider": "kimi-code-cn",
                "pool": "kimi-code-cn",
                "model": "k3.1-pro",
                "protocols": ["openai"]
            }]))
            .unwrap_or_default())
        })
    }
}

struct NoopProvider;

impl SlotHandler for NoopProvider {
    fn invoke<'a>(
        &'a self,
        _ctx: &'a CallContext,
        _method: &'a str,
        _payload: &'a [u8],
    ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
        Box::pin(async move { Ok(b"{}".to_vec()) })
    }
}

#[tokio::test]
async fn router_candidate_of_uninstalled_provider_plugin_falls_back_to_direct_resolution() {
    let (_tmp, shared) = make_shared();
    shared
        .bus
        .activate(Slot::Router, "router-core", Arc::new(LegacyRouteRouter))
        .expect("activate router");

    // 该模型实际由仍在运行的 provider-kimi 提供。
    shared
        .bus
        .activate_multi(Slot::Provider, "provider-kimi", Arc::new(NoopProvider))
        .expect("activate provider");
    shared.provider_models.record_result(
        ProviderMeta {
            plugin_id: "provider-kimi",
            provider_id: "kimi-code-cn",
            label: "Kimi Coding (CN)",
            pool: "kimi-code-cn",
            protocols: &["openai_chat".into()],
        },
        Ok(vec![ProviderModelItem {
            id: "k3.1-pro".into(),
            enabled: true,
            protocols: vec!["openai_chat".into()],
            ..ProviderModelItem::default()
        }]),
        10,
        1_000,
    );
    shared
        .mutate_config("test.setup", |cfg| {
            let key = shared.key.clone();
            cfg.add_pool_key(
                &key,
                "provider-kimi",
                "kimi-code-cn",
                NewPoolKey {
                    label: "kimi",
                    secret: "sk-kimi",
                    weight: 1,
                    priority: 0,
                },
            )
            .expect("add kimi key");
            Ok(())
        })
        .expect("mutate_config");

    let caller = Caller {
        key_id: "k1".into(),
        agent: None,
        models: Vec::new(),
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
    };
    let oai = InboundProtocol::openai_chat();
    let fed = check_federation_headers_for(&shared, &HeaderMap::new(), &oai).expect("fed");
    let body = Bytes::from_static(
        br#"{"model":"kimi-code-cn/k3.1-pro","messages":[{"role":"user","content":"hi"}]}"#,
    );
    let mut tb = TraceBuilder::new_at(shared.instance_id(), "inference", 1_000);
    let (resp, _) = proxy_dispatch(
        Arc::clone(&shared),
        ProxyDispatchArgs {
            caller: &caller,
            fed: &fed,
            effective_agent: None,
            headers: &HeaderMap::new(),
            body: &body,
            protocol: &oai,
            path: "/v1/chat/completions",
            path_target: None,
            mw_rewrote_request: false,
            orig_model: Some("kimi-code-cn/k3.1-pro"),
            pre_parsed_request: None,
            tb: &mut tb,
        },
    )
    .await;

    // 测试里的供应商只是总线上的替身，没有可加载的 wasm 实例，所以止步于 provider_unavailable；
    // 关键在于请求已交给仍在运行的 provider-kimi，而不是 404「没有可用路由」。
    assert_eq!(resp.status, StatusCode::BAD_GATEWAY);
    let err: serde_json::Value =
        serde_json::from_slice(&resp.body.collect().await.expect("body")).expect("json");
    assert_eq!(err["error"]["code"], "provider_unavailable");

    let trace = tb.finish(resp.status.as_u16(), None);
    let hops: Vec<(Option<&str>, &str)> = trace
        .hops
        .iter()
        .map(|h| (h.plugin.as_deref(), h.outcome.as_str()))
        .collect();
    assert_eq!(
        hops,
        vec![
            (Some("provider-std"), "skipped"),
            (Some("provider-kimi"), "failed"),
        ]
    );
    assert!(
        trace.hops[0]
            .detail
            .as_deref()
            .is_some_and(|d| d.contains("未安装或已停用")),
        "遗留候选的跳过原因应留在链路里：{:?}",
        trace.hops[0].detail
    );
}
