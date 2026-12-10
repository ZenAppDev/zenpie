//! 路由候选解析、请求头透传清洗、结果回执上报与追踪跳构造。

use std::time::{Duration, Instant};

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use base64::Engine as _;
use serde_json::{Value, json};
use zenpie_api::{RouteDecisionTrace, TraceHop};
use zenpie_host::Slot;
use zenpie_host::bus::{CallContext, ErrorCode, PluginError};

use super::{CONTROL_BUDGET, InferenceProtocol};
use crate::gateway::pipeline::b64;
use crate::gateway::protocol::normalize_protocol;
use crate::gateway::provider_models::active_provider_plugins;
use crate::gateway::routing::{
    RouteFeatures, RouterStepReply, build_prompt_digest, parse_router_reply,
};
use crate::gateway::trace::hop;
use crate::gateway::{Shared, lock};

fn default_target() -> String {
    "provider".into()
}

fn default_true() -> bool {
    true
}

fn deserialize_null_string<'de, D>(deserializer: D) -> Result<String, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(<Option<String> as serde::Deserialize>::deserialize(deserializer)?.unwrap_or_default())
}

/// router 返回的一个候选（支持本机 `provider` 与单跳 `peer`，08 规范 §4.2、14 规范 §5.1）。
///
/// 同时兼容新版 `target = "peer"` 字段以及 `router-core v0.1.x` 的
/// `plugin = "peer", provider = "<peer_id>"` 紧凑透传写法。
#[derive(Debug, Clone, serde::Deserialize)]
pub(super) struct RouteCandidate {
    #[serde(default)]
    pub(super) id: Option<String>,
    #[serde(default = "default_target")]
    pub(super) target: String,
    #[serde(default, deserialize_with = "deserialize_null_string")]
    pub(super) plugin: String,
    #[serde(default, deserialize_with = "deserialize_null_string")]
    pub(super) provider: String,
    #[serde(default)]
    pub(super) peer_id: Option<String>,
    #[serde(default)]
    pub(super) model: Option<String>,
    #[serde(default)]
    pub(super) pool: Option<String>,
    /// 目标上游协议（缺省表示与入站协议一致；与入站不同时触发独占 `protocol` 槽位转换，14 规范 §5.1）。
    #[serde(default)]
    pub(super) protocol: Option<String>,
    /// 是否允许跨协议转换（缺省 `true`，设为 `false` 时宿主二次防御拦截异协议转换）。
    #[serde(default = "default_true")]
    pub(super) allow_protocol_translation: bool,
    /// 默认 `false`：严禁从本机/内网静默回退到外部公网节点（08 规范 §4.3）。
    #[serde(default)]
    pub(super) allow_cross_zone_fallback: bool,
}

impl RouteCandidate {
    pub(super) fn is_peer(&self) -> bool {
        self.target == "peer" || self.plugin == "peer"
    }

    pub(super) fn resolved_peer_id(&self) -> Option<&str> {
        self.peer_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .or_else(|| (!self.provider.is_empty()).then_some(self.provider.as_str()))
    }

    pub(super) fn allows_cross_zone_fallback(&self) -> bool {
        self.allow_cross_zone_fallback
    }
}

pub(super) async fn ask_router(s: &Shared, ctx: Value) -> Result<Value, PluginError> {
    if s.bus.active(Slot::Router).is_some() {
        let payload = serde_json::to_vec(&json!({"route-ctx": ctx})).unwrap_or_default();
        let out = s
            .bus
            .invoke(
                &CallContext::host().with_budget(CONTROL_BUDGET),
                Slot::Router,
                "select-candidates",
                &payload,
            )
            .await
            .map_err(|e| e.into_plugin_error())?;
        return serde_json::from_slice(&out)
            .map_err(|e| PluginError::internal(format!("router 返回值不是 JSON：{e}")));
    }
    let cfg = s.config();
    let router_cfg = if !cfg.router.is_empty() {
        cfg.router
    } else {
        zenpie_core::router::RouterConfig::from_legacy_value(
            &cfg.settings("router-core", "default"),
        )
    };
    let op = ctx.get("op").and_then(Value::as_str).unwrap_or("route");
    if op == "list-models" {
        let models = zenpie_core::router::RouterEngine::list_models(&router_cfg);
        return serde_json::to_value(models)
            .map_err(|e| PluginError::internal(format!("内置 router 序列化模型列表失败：{e}")));
    }
    let model = ctx.get("model").and_then(Value::as_str).unwrap_or_default();
    let proto = ctx
        .get("canonical_protocol")
        .or_else(|| ctx.get("protocol"))
        .and_then(Value::as_str)
        .unwrap_or("openai_chat");
    let translatable: Vec<String> = ctx
        .get("translatable_protocols")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let exact_only = ctx
        .get("exact_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let default_only = ctx
        .get("default_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let selected = {
        let mut engine = lock(&s.router_engine);
        if default_only {
            engine.select_default_candidates(&router_cfg, proto, &translatable)
        } else if exact_only {
            engine.select_candidates_exact(&router_cfg, model, proto, &translatable)
        } else {
            engine.select_candidates(&router_cfg, model, proto, &translatable)
        }
    };
    if selected.is_empty()
        && !default_only
        && let Some(target) = router_cfg.aliases.get(model)
        && let Some((peer_id, remote_model)) = target.split_once('/')
        && cfg.peers.iter().any(|p| p.id == peer_id)
    {
        let allow_tx = !zenpie_core::router::is_passthrough_only_protocol(proto);
        return Ok(json!([{
            "target": "peer",
            "peer_id": peer_id,
            "model": remote_model,
            "allow_protocol_translation": allow_tx,
            "allow_cross_zone_fallback": false,
        }]));
    }
    serde_json::to_value(selected)
        .map_err(|e| PluginError::internal(format!("内置 router 序列化候选失败：{e}")))
}

/// Resolve unambiguous provider-qualified model IDs (`{provider_id}/{model_id}` or
/// `{plugin_id}/{provider_id}/{model_id}`) directly from enabled discovered provider models.
pub(super) fn resolve_provider_qualified_candidates(
    s: &Shared,
    cfg: &zenpie_core::config::GatewayConfig,
    model: &str,
    inbound_protocol: &str,
    translatable_protocols: &[String],
) -> Vec<RouteCandidate> {
    let active_plugins = active_provider_plugins(s);
    let Some((entry, item)) = s
        .provider_models
        .find_by_provider_qualified_for_active_plugins(cfg, &active_plugins, model)
    else {
        return Vec::new();
    };
    let raw_protos = if item.protocols.is_empty() {
        &entry.protocols
    } else {
        &item.protocols
    };
    let mut norm_protos: Vec<String> = raw_protos
        .iter()
        .map(|p| normalize_protocol(p))
        .filter(|p| !p.is_empty())
        .collect();
    if norm_protos.is_empty() {
        norm_protos.push("openai_chat".to_string());
    }
    let inbound = normalize_protocol(inbound_protocol);
    let allow_tx = !zenpie_core::router::is_passthrough_only_protocol(&inbound);
    let chosen_proto = if norm_protos.iter().any(|p| p == &inbound) {
        Some(inbound)
    } else {
        translatable_protocols
            .iter()
            .map(|p| normalize_protocol(p))
            .find(|tp| norm_protos.iter().any(|cp| cp == tp))
    };
    let Some(target_proto) = chosen_proto else {
        return Vec::new();
    };
    vec![RouteCandidate {
        id: None,
        target: "provider".into(),
        plugin: entry.plugin_id,
        provider: entry.provider_id,
        peer_id: None,
        model: Some(item.id),
        pool: (!entry.pool.is_empty()).then_some(entry.pool),
        protocol: Some(target_proto),
        allow_protocol_translation: allow_tx,
        allow_cross_zone_fallback: false,
    }]
}

pub(super) struct RouteQuery<'a> {
    pub(super) request: &'a Value,
    pub(super) protocol: InferenceProtocol,
    pub(super) translatable_protocols: &'a [String],
    pub(super) model: &'a str,
    pub(super) agent: Option<&'a str>,
    pub(super) stream: bool,
    pub(super) exact_only: bool,
    pub(super) now_ms: u64,
    pub(super) features: &'a RouteFeatures,
}

/// 两步按需选路：Step 1 固定 `prompt_digest: null`；仅当插件返回 `{"need_prompt_digest": true}`
/// 时构造一次脱敏摘要并重入，严格限制最多调用 2 次防止死循环。
pub(super) async fn resolve_route_candidates(
    s: &Shared,
    q: RouteQuery<'_>,
) -> (Vec<RouteCandidate>, Option<RouteDecisionTrace>) {
    let RouteQuery {
        request,
        protocol,
        translatable_protocols,
        model,
        agent,
        stream,
        exact_only,
        now_ms,
        features,
    } = q;
    let protocol_str = protocol.as_str();
    // 兼容旧版 router-core v0.1.x：`protocol` 对 OpenAI Chat 传 `"openai"`，同时附带 `canonical_protocol` 与 `translatable_protocols`
    let mut route_ctx = json!({
        "op": "route",
        "model": model,
        "protocol": protocol.router_compat_str(),
        "canonical_protocol": protocol_str,
        "translatable_protocols": translatable_protocols,
        "agent": agent,
        "stream": stream,
        "exact_only": exact_only,
        "now_ms": now_ms,
        "session_key": features.session_key,
        "first_user_hash": features.first_user_hash,
        "has_images": features.has_images,
        "is_compact": features.is_compact,
        "prompt_digest": Value::Null,
    });
    let Ok(step1) = ask_router(s, route_ctx.clone()).await else {
        return (Vec::new(), None);
    };
    match parse_router_reply::<RouteCandidate>(step1) {
        RouterStepReply::Resolved {
            candidates,
            decision,
        } => (candidates, decision),
        RouterStepReply::NeedPromptDigest => {
            if protocol.is_passthrough() {
                tracing::debug!(
                    %model,
                    protocol = %protocol_str,
                    "透传协议禁止构造 prompt_digest 与二次选路重入，已忽略 need_prompt_digest"
                );
                return (Vec::new(), None);
            }
            let digest = build_prompt_digest(request, protocol_str, &s.keypools);
            route_ctx["prompt_digest"] = serde_json::to_value(&digest).unwrap_or(Value::Null);
            let Ok(step2) = ask_router(s, route_ctx).await else {
                return (Vec::new(), None);
            };
            match parse_router_reply::<RouteCandidate>(step2) {
                RouterStepReply::Resolved {
                    candidates,
                    decision,
                } => (candidates, decision),
                RouterStepReply::NeedPromptDigest => {
                    tracing::warn!(
                        %model,
                        "router 插件在第二步仍返回 need_prompt_digest，已中止重入"
                    );
                    (Vec::new(), None)
                }
            }
        }
    }
}

/// 转发给 provider / 对等节点时必须剥离的客户端请求头（其余如 `User-Agent`、6 家 Agent 会话头与协议头一律原样透传）。
///
/// 包含客户端凭据、`x-zenpie-*` 联邦内部头、宿主保留的逐跳/传输头（与 `zenpie-host` 的 `RESERVED_HEADERS` 对齐），
/// 以及 `accept-encoding`（避免上游返回压缩字节导致中间件或 403 错误体解析失效）。
const STRIP_FORWARD_HEADERS: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "x-api-key",
    "x-goog-api-key",
    "x-zenpie-admin-key",
    "cookie",
    "host",
    "content-length",
    "transfer-encoding",
    "connection",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
    "proxy-connection",
    "expect",
    "accept-encoding",
];

fn should_forward_client_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    !lower.starts_with("x-zenpie-") && !STRIP_FORWARD_HEADERS.contains(&lower.as_str())
}

pub(super) fn collect_forward_headers(headers: &HeaderMap) -> Vec<Value> {
    headers
        .iter()
        .filter(|(k, _)| should_forward_client_header(k.as_str()))
        .map(|(k, v)| json!({"name": k.as_str(), "value": b64(v.as_bytes())}))
        .collect()
}

/// 组装转发给联邦对等节点的非保留请求头：
/// - 发生跨协议请求转换（`translated_headers` 为 `Some`）时，转发 `translate-request` 产出的请求头，
///   保留其注入的目标协议头（如 `anthropic-version`）且不泄漏其已剥离的源协议专有头；
/// - 未发生转换时回退至入站 `inbound_headers`；
/// - 两种路径均通过 [`should_forward_client_header`] 剥离凭据、逐跳、`x-zenpie-*` 与 `content-type`。
pub(super) fn resolve_peer_forward_headers(
    inbound_headers: &HeaderMap,
    translated_headers: Option<&[Value]>,
) -> Vec<(HeaderName, HeaderValue)> {
    let mut out = Vec::new();
    match translated_headers {
        Some(wire_list) => {
            for item in wire_list {
                let (Some(name), Some(val_b64)) = (
                    item.get("name").and_then(Value::as_str),
                    item.get("value").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if name.eq_ignore_ascii_case("content-type") || !should_forward_client_header(name)
                {
                    continue;
                }
                let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(val_b64) else {
                    continue;
                };
                if let (Ok(hn), Ok(hv)) = (
                    HeaderName::from_bytes(name.as_bytes()),
                    HeaderValue::from_bytes(&bytes),
                ) {
                    out.push((hn, hv));
                }
            }
        }
        None => {
            for (k, val) in inbound_headers {
                let name = k.as_str();
                if !name.eq_ignore_ascii_case("content-type") && should_forward_client_header(name)
                {
                    out.push((k.clone(), val.clone()));
                }
            }
        }
    }
    out
}

pub(super) fn retryable(code: ErrorCode) -> bool {
    matches!(
        code,
        ErrorCode::QuotaExhausted
            | ErrorCode::Timeout
            | ErrorCode::DeviceUnavailable
            | ErrorCode::Internal
            | ErrorCode::Refused
            | ErrorCode::Unauthorized
            | ErrorCode::NeedsReauth
            | ErrorCode::AuthExpired
    )
}

#[derive(Debug, Clone)]
pub(super) struct OutcomeSession {
    pub(super) session_key: String,
    pub(super) route_model: String,
    pub(super) first_user_hash: String,
}

pub(super) struct OutcomeArgs<'a> {
    pub(super) ok: bool,
    pub(super) detail: &'a str,
    pub(super) status: Option<u16>,
    pub(super) error_code: Option<&'a str>,
    pub(super) affinity_break: bool,
    pub(super) failover_rebind: bool,
    pub(super) clear_affinity: bool,
}

pub(super) async fn report_outcome(
    s: &Shared,
    candidate: &RouteCandidate,
    session: &OutcomeSession,
    args: OutcomeArgs<'_>,
) {
    if s.bus.active(Slot::Router).is_some() {
        let now_ms = s.now_ms();
        let payload = if candidate.is_peer() {
            json!({"outcome": {
                "target": "peer",
                "peer_id": candidate.resolved_peer_id(),
                "model": candidate.model,
                "id": candidate.id,
                "ok": args.ok,
                "detail": args.detail,
                "status": args.status,
                "error_code": args.error_code,
                "session_key": session.session_key,
                "route_model": session.route_model,
                "first_user_hash": session.first_user_hash,
                "now_ms": now_ms,
                "affinity_break": args.affinity_break,
                "failover_rebind": args.failover_rebind,
                "clear_affinity": args.clear_affinity,
            }})
        } else {
            json!({"outcome": {
                "target": "provider",
                "plugin": candidate.plugin,
                "provider": candidate.provider,
                "model": candidate.model,
                "id": candidate.id,
                "ok": args.ok,
                "detail": args.detail,
                "status": args.status,
                "error_code": args.error_code,
                "session_key": session.session_key,
                "route_model": session.route_model,
                "first_user_hash": session.first_user_hash,
                "now_ms": now_ms,
                "affinity_break": args.affinity_break,
                "failover_rebind": args.failover_rebind,
                "clear_affinity": args.clear_affinity,
            }})
        };
        let _ = s
            .bus
            .invoke(
                &CallContext::host().with_budget(Duration::from_secs(5)),
                Slot::Router,
                "on-outcome",
                &serde_json::to_vec(&payload).unwrap_or_default(),
            )
            .await;
        return;
    }
    let outcome = zenpie_core::router::RouteOutcome {
        target: if candidate.is_peer() {
            "peer".into()
        } else {
            "provider".into()
        },
        plugin: (!candidate.plugin.is_empty()).then(|| candidate.plugin.clone()),
        provider: (!candidate.provider.is_empty()).then(|| candidate.provider.clone()),
        peer_id: candidate.resolved_peer_id().map(str::to_string),
        model: candidate.model.clone().unwrap_or_default(),
        ok: args.ok,
    };
    lock(&s.router_engine).record_outcome(&outcome);
}

pub(super) async fn report_clear_affinity(s: &Shared, session: &OutcomeSession, detail: &str) {
    if s.bus.active(Slot::Router).is_none() {
        return;
    }
    let payload = json!({"outcome": {
        "target": "route",
        "ok": false,
        "detail": detail,
        "session_key": session.session_key,
        "route_model": session.route_model,
        "first_user_hash": session.first_user_hash,
        "now_ms": s.now_ms(),
        "affinity_break": true,
        "failover_rebind": false,
        "clear_affinity": true,
    }});
    let _ = s
        .bus
        .invoke(
            &CallContext::host().with_budget(Duration::from_secs(5)),
            Slot::Router,
            "on-outcome",
            &serde_json::to_vec(&payload).unwrap_or_default(),
        )
        .await;
}

pub(super) fn peer_hop(
    peer_id: &str,
    model: Option<&str>,
    outcome: &str,
    detail: Option<String>,
) -> TraceHop {
    TraceHop {
        peer_id: Some(peer_id.to_string()),
        model: model.map(str::to_string),
        detail,
        ..hop("peer", outcome)
    }
}

pub(super) fn provider_hop(c: &RouteCandidate, outcome: &str, detail: Option<String>) -> TraceHop {
    TraceHop {
        plugin: Some(c.plugin.clone()).filter(|p| !p.is_empty()),
        provider: Some(c.provider.clone()).filter(|p| !p.is_empty()),
        model: c.model.clone(),
        detail,
        ..hop("provider", outcome)
    }
}

pub(super) fn ms_since(t0: Instant) -> u64 {
    t0.elapsed().as_millis() as u64
}
