//! 本节点 `provider.*` 候选的协议校验、推理强度钳制、WebSearch 策略裁决与请求载荷构造。
//!
//! 跨协议转译与同协议推理/Token 上限/WebSearch 改写均委托独占 `Slot::Protocol` 插件；
//! 无需改写的同协议与非对话透传请求直接走零拷贝 `Body::from_bytes` 通道。

use axum::body::Bytes;
use axum::http::StatusCode;
use serde_json::{Value, json};
use zenpie_api::{NetworkZone, TraceHop};
use zenpie_host::Slot;
use zenpie_host::wasm::{Body, CallOutput};

use super::auth::pipeline_error_for;
use super::dispatch::{CandidateStep, DispatchState};
use super::reasoning::{
    ResolvedCandidateEffort, effort_clamp_get, has_protocol_thinking_safety_disable,
    model_capabilities_disable_reasoning, resolve_candidate_reasoning_effort,
    should_skip_post_translation_effort,
};
use super::route_resolve::{RouteCandidate, provider_hop, resolve_preferred_target_protocol};
use super::{CONTROL_BUDGET, validate_path_model, web_search};
use crate::gateway::Shared;
use crate::gateway::protocol::{
    ProtocolLease, TranslationError, normalize_protocol, same_protocol,
};

/// Maximum outbound JSON body size buffered for transient 502/503/504, 429 key-rotation, and
/// HTTP 400 effort-refusal retries (2 MiB).
const MAX_RETRY_BODY_BYTES: usize = 2 * 1024 * 1024;

pub(super) type TranslatedReqCtx = (
    ProtocolLease,
    Option<Value>,
    Vec<String>,
    Option<CallOutput>,
);

pub(super) struct PreparedProviderCall {
    pub(super) eff_model: String,
    pub(super) target_protocol: String,
    pub(super) needs_translation: bool,
    pub(super) is_private_local: bool,
    pub(super) model_max_output: Option<u64>,
    pub(super) effective_context_cap: Option<u64>,
    pub(super) model_pricing: Option<Value>,
    pub(super) sent_effort: Option<String>,
    pub(super) upstream_path: String,
    pub(super) req_headers: Vec<Value>,
    pub(super) req_body: Body,
    pub(super) wire_body_for_retry: Option<Bytes>,
    pub(super) translated_ctx: Option<TranslatedReqCtx>,
    pub(super) emulated_round0: Option<(Value, String)>,
}

/// Check generically whether WebSearch emulation is available: requires an active `Slot::Protocol`
/// plugin (for stand-in tool injection and round codecs) plus any reflected `web_search` tool
/// exported by active `Slot::Tools` plugins or an active `Slot::Mcp` plugin catalog.
pub(super) async fn can_emulate_web_search(s: &Shared, is_recursive_search: bool) -> bool {
    if is_recursive_search || s.bus.active(Slot::Protocol).is_none() {
        return false;
    }
    if crate::gateway::tools_reflect::find_plugin_tool_by_name(s, "web_search")
        .await
        .is_some()
    {
        return true;
    }
    if s.bus.active(Slot::Mcp).is_none() {
        return false;
    }
    let payload = serde_json::to_vec(&json!({
        "ctx": {
            "agent": Value::Null,
            "include_dynamic": false,
            "peers": [],
            "plugin_tools": [],
            "now_unix_secs": zenpie_x::now_unix_secs(),
        }
    }))
    .unwrap_or_default();
    let Ok(raw) = s
        .bus
        .invoke(
            &zenpie_host::bus::CallContext::host().with_budget(CONTROL_BUDGET),
            Slot::Mcp,
            "discover-catalog",
            &payload,
        )
        .await
    else {
        return false;
    };
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(&raw) else {
        return false;
    };
    items.iter().any(|item| {
        item.get("name").and_then(Value::as_str) == Some("web_search")
            || item.get("id").and_then(Value::as_str) == Some("web_search")
    })
}

async fn target_supports_ws_with_function_tools(s: &Shared, target_protocol: &str) -> bool {
    s.protocol
        .compiled_table(s)
        .await
        .inbound_by_id(target_protocol)
        .supports_native_web_search_with_function_tools
}

fn is_provider_plugin_active(s: &Shared, plugin_id: &str) -> bool {
    !plugin_id.is_empty()
        && (s.loader.has_slot(plugin_id, Slot::Provider)
            || s.bus
                .active_multi(Slot::Provider)
                .iter()
                .any(|id| id == plugin_id))
}

/// Fast zero-parse byte scan detecting cross-protocol signature envelopes (`zp_sig:<proto>:<b64url>`)
/// so same-protocol switches invoke `prepare-same-protocol` instead of zero-copy passthrough.
fn body_mentions_foreign_signature(body: &[u8]) -> bool {
    const MARKER: &[u8] = b"zp_sig:";
    body.windows(MARKER.len()).any(|w| w == MARKER)
}

fn needs_same_protocol_prep(
    is_passthrough: bool,
    body: &[u8],
    needs_synthetic_search_sanitize: bool,
    has_effort: bool,
    has_max_output: bool,
    has_context_cap: bool,
    ws_needs_rewrite: bool,
) -> bool {
    !is_passthrough
        && (needs_synthetic_search_sanitize
            || has_effort
            || has_max_output
            || has_context_cap
            || ws_needs_rewrite
            || body_mentions_foreign_signature(body))
}

fn rewrite_model_only_body(
    request: &Value,
    raw_body: &Bytes,
    raw_body_model: Option<&str>,
    eff_model: &str,
) -> Bytes {
    if raw_body_model == Some(eff_model) {
        return raw_body.clone();
    }
    let mut candidate_req = if request.is_object() {
        request.clone()
    } else if let Ok(v @ Value::Object(_)) = serde_json::from_slice::<Value>(raw_body) {
        v
    } else {
        return raw_body.clone();
    };
    candidate_req["model"] = Value::String(eff_model.to_string());
    Bytes::from(serde_json::to_vec(&candidate_req).unwrap_or_else(|_| raw_body.to_vec()))
}

#[cfg(test)]
pub(super) async fn prepare_provider_candidate(
    state: &mut DispatchState<'_>,
    candidate: &RouteCandidate,
) -> Result<PreparedProviderCall, CandidateStep> {
    prepare_provider_candidate_with_guard(state, candidate, None).await
}

pub(super) async fn prepare_provider_candidate_with_guard(
    state: &mut DispatchState<'_>,
    candidate: &RouteCandidate,
    guard: Option<&crate::gateway::trace::InFlightGuard>,
) -> Result<PreparedProviderCall, CandidateStep> {
    let DispatchState {
        ref s,
        ref cfg_snapshot,
        local_zone,
        ref proto_cfg,
        is_passthrough,
        caller,
        fed,
        effective_agent,
        ref body,
        ref request,
        ref raw_body_model,
        is_recursive_search,
        needs_synthetic_search_sanitize,
        ref inbound_web_search,
        ref inbound_effort,
        protocol,
        protocol_str,
        ref translatable_protocols,
        path,
        path_target,
        ref model,
        stream,
        ref forward,
        ref ctx,
        ref mut last,
        ref mut attempted_private_zone,
        ref mut attempted_any_candidate,
        ref mut tb,
        ..
    } = *state;
    let raw_body_model = raw_body_model.as_deref();
    let eff_model = candidate
        .model
        .as_deref()
        .filter(|m| !m.is_empty())
        .unwrap_or(model);
    let eff_plugin = if !candidate.plugin.is_empty() {
        candidate.plugin.clone()
    } else {
        s.provider_models
            .resolve_plugin_for_provider(&candidate.provider)
            .unwrap_or_default()
    };
    let mut target_protocol = candidate
        .protocol
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .map(normalize_protocol)
        .unwrap_or_else(|| protocol_str.to_string());
    if !is_passthrough
        && !eff_plugin.is_empty()
        && let Some(pref) =
            cfg_snapshot.provider_preferred_protocol(&eff_plugin, &candidate.provider)
    {
        let supported_protocols = s
            .provider_models
            .find_model(&eff_plugin, &candidate.provider, eff_model)
            .map(|(_, item)| item.protocols)
            .unwrap_or_default();
        if let Some(forced) = resolve_preferred_target_protocol(
            Some(&pref),
            protocol_str,
            &supported_protocols,
            translatable_protocols,
            candidate.allow_protocol_translation,
        ) {
            target_protocol = forced;
        }
    }
    let needs_translation = !same_protocol(protocol_str, &target_protocol);
    if (is_passthrough && needs_translation)
        || (!is_passthrough && zenpie_core::router::is_passthrough_only_protocol(&target_protocol))
    {
        tb.hop(provider_hop(
            candidate,
            "skipped",
            Some(format!(
                "协议 `{protocol_str}` 与 `{target_protocol}` 严禁跨类转换，已跳过候选"
            )),
        ));
        return Err(CandidateStep::Next);
    }
    if !caller.allows_zone_env(local_zone, cfg_snapshot.env.as_deref()) {
        tb.hop(provider_hop(
            candidate,
            "blocked",
            Some(format!("API Key 不允许安全域 {}", local_zone.as_str())),
        ));
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::FORBIDDEN,
            "zone_not_allowed",
            format!("当前 API Key 不允许访问安全域 {}", local_zone.as_str()),
        ));
        return Err(CandidateStep::Next);
    }
    let is_private_local = matches!(local_zone, NetworkZone::Local | NetworkZone::Intranet);
    let awaiting_proto_err = needs_translation
        && candidate.allow_protocol_translation
        && s.bus.active(Slot::Protocol).is_none();
    if !awaiting_proto_err
        && !candidate.plugin.is_empty()
        && !is_provider_plugin_active(s, &candidate.plugin)
    {
        tb.hop(provider_hop(
            candidate,
            "skipped",
            Some(format!("供应商插件 `{}` 未安装或已停用", candidate.plugin)),
        ));
        return Err(CandidateStep::Next);
    }
    if !eff_plugin.is_empty()
        && !candidate.provider.is_empty()
        && !cfg_snapshot.is_model_enabled(&eff_plugin, &candidate.provider, eff_model)
    {
        tb.hop(provider_hop(
            candidate,
            "skipped",
            Some("模型已在供应商配置中停用".into()),
        ));
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::NOT_FOUND,
            "model_disabled",
            format!(
                "模型 `{eff_model}` 已在供应商 `{}` 中停用",
                candidate.provider
            ),
        ));
        return Err(CandidateStep::Next);
    }
    *attempted_any_candidate = true;
    if let Some(g) = guard {
        g.set_target(Some(&candidate.provider), Some(eff_model), s.now_ms());
    }
    if needs_translation && !candidate.allow_protocol_translation {
        if is_private_local {
            *attempted_private_zone = true;
        }
        tb.hop(provider_hop(
            candidate,
            "blocked",
            Some("该路由候选已禁用跨协议转换".into()),
        ));
        *last = Some(pipeline_error_for(
            protocol,
            StatusCode::BAD_REQUEST,
            "protocol_translation_disabled",
            "该路由候选已禁用跨协议转换",
        ));
        return Err(CandidateStep::Next);
    }
    // Non-chat passthrough protocols strictly skip reasoning effort, token clamping, & WebSearch.
    let (
        model_max_output,
        effective_context_cap,
        is_media_only,
        model_web_search,
        model_capabilities,
        model_pricing,
        model_disables_reasoning,
        model_default_effort,
        inject_effort,
        mut sent_effort,
        trace_effort,
    ) = if is_passthrough {
        (
            None, None, false, None, None, None, false, None, None, None, None,
        )
    } else {
        let model_meta = s
            .provider_models
            .find_model(&eff_plugin, &candidate.provider, eff_model)
            .map(|(_, item)| item);
        let model_capabilities = model_meta.as_ref().map(|m| {
            let mut obj = serde_json::Map::new();
            if let Some(lim) = &m.limit
                && let Ok(v) = serde_json::to_value(lim)
            {
                obj.insert("limit".into(), v);
            }
            if !m.reasoning_efforts.is_empty() {
                obj.insert("reasoning_efforts".into(), json!(m.reasoning_efforts));
            }
            if let Some(def) = &m.default_reasoning_effort {
                obj.insert("default_reasoning_effort".into(), json!(def));
            }
            if !m.protocols.is_empty() {
                obj.insert("protocols".into(), json!(m.protocols));
            }
            if let Some(caps) = &m.capabilities {
                obj.insert("capabilities".into(), caps.clone());
            }
            if let Some(ws) = &m.web_search
                && let Ok(v) = serde_json::to_value(ws)
            {
                obj.insert("web_search".into(), v);
            }
            Value::Object(obj)
        });
        let model_pricing = model_meta.as_ref().and_then(|m| {
            m.capabilities
                .as_ref()
                .and_then(|c| c.get("pricing").or_else(|| c.get("cost")))
                .cloned()
        });
        let model_efforts = model_meta
            .as_ref()
            .map(|m| m.reasoning_efforts.clone())
            .unwrap_or_default();
        let model_default_effort = model_meta
            .as_ref()
            .and_then(|m| m.default_reasoning_effort.clone());
        let model_ctx = model_meta
            .as_ref()
            .and_then(|m| m.limit.as_ref())
            .and_then(|l| l.context)
            .filter(|&v| v > 0);
        let policy_cap = cfg_snapshot
            .model_policy
            .effective_context_cap(effective_agent)
            .filter(|&v| v > 0);
        let eff_ctx_cap = match (model_ctx, policy_cap) {
            (Some(m), Some(p)) => Some(m.min(p)),
            (Some(m), None) => Some(m),
            (None, Some(p)) => Some(p),
            (None, None) => None,
        };
        let max_output = model_meta
            .as_ref()
            .and_then(|m| m.limit.as_ref())
            .and_then(|l| l.output)
            .filter(|&v| v > 0)
            .map(|o| eff_ctx_cap.map_or(o, |c| o.min(c)));
        let media_only = model_meta
            .as_ref()
            .is_some_and(zenpie_api::ProviderModelItem::is_media_only_model);
        let disables_reasoning = !media_only
            && model_meta
                .as_ref()
                .is_some_and(|m| model_capabilities_disable_reasoning(m.capabilities.as_ref()));
        let model_ws = model_meta.as_ref().and_then(|m| m.web_search.clone());
        let cached_clamp = effort_clamp_get(s, &candidate.provider, eff_model);
        let policy_effort = cfg_snapshot
            .model_policy
            .reasoning_effort_for_agent(effective_agent);
        let ResolvedCandidateEffort {
            inject,
            sent,
            trace,
        } = resolve_candidate_reasoning_effort(
            inbound_effort.as_deref(),
            policy_effort,
            model_meta.is_some(),
            disables_reasoning,
            &model_efforts,
            model_default_effort.as_deref(),
            cached_clamp.as_deref(),
        );
        (
            max_output,
            eff_ctx_cap,
            media_only,
            model_ws,
            model_capabilities,
            model_pricing,
            disables_reasoning,
            model_default_effort,
            inject,
            sent,
            trace,
        )
    };
    tb.trace.reasoning_effort = trace_effort;
    let ws_action = match inbound_web_search.as_ref() {
        Some(inb_ws) => {
            let policy_mode =
                cfg_snapshot.effective_web_search_mode(&eff_plugin, &candidate.provider);
            let can_emulate = can_emulate_web_search(s, is_recursive_search).await;
            let target_ws_with_fn = if needs_translation {
                target_supports_ws_with_function_tools(s, &target_protocol).await
            } else {
                protocol.supports_native_web_search_with_function_tools
            };
            let action = web_search::resolve_web_search_action(
                policy_mode,
                &target_protocol,
                target_ws_with_fn,
                is_media_only,
                model_web_search.as_ref(),
                inb_ws,
                can_emulate,
            );
            tb.trace.web_search_mode = Some(action.trace_label().to_string());
            Some(action)
        }
        None => None,
    };

    let (
        upstream_path,
        req_headers,
        req_body,
        wire_body_for_retry,
        translated_ctx,
        emulated_round0,
    ) = if needs_translation {
        let mut req_ctx = json!({
            "schema_version": 1,
            "request_id": fed.request_id,
            "from_protocol": protocol_str,
            "to_protocol": target_protocol,
            "inbound_model": model,
            "upstream_model": eff_model,
            "stream": stream,
            "lossy_mode": proto_cfg.lossy_mode,
            "agent_id": effective_agent,
        });
        if let Some(ref eff) = inject_effort {
            req_ctx["reasoning_effort"] = json!(eff);
        }
        if let Some(max_out) = model_max_output {
            req_ctx["model_max_output"] = json!(max_out);
        }
        if let Some(ctx_cap) = effective_context_cap {
            req_ctx["effective_context_cap"] = json!(ctx_cap);
        }
        if let Some(ref mc) = model_capabilities {
            req_ctx["model_capabilities"] = mc.clone();
        }
        match ws_action.as_ref() {
            Some(web_search::ResolvedWebSearchAction::Native(quirks)) => {
                req_ctx["web_search_mode"] = json!("native");
                if !quirks.is_empty() {
                    req_ctx["web_search_quirks"] = json!(quirks);
                }
            }
            Some(web_search::ResolvedWebSearchAction::Emulate) => {
                req_ctx["web_search_mode"] = json!("emulate");
            }
            Some(web_search::ResolvedWebSearchAction::Strip) => {
                req_ctx["web_search_mode"] = json!("drop");
            }
            None => {}
        }
        match s
            .protocol
            .translate_request(
                s,
                ctx,
                crate::gateway::protocol::TranslateRequestInput {
                    req_ctx,
                    method: "POST",
                    url: path,
                    headers: forward.clone(),
                    body: body.clone(),
                    timeout_ms: 600_000,
                },
            )
            .await
        {
            Ok(t) => {
                let skipped_by_safety = t
                    .meta
                    .as_ref()
                    .and_then(|m| m.get("reasoning_skipped_by_safety"))
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || sent_effort
                        .as_deref()
                        .is_some_and(|sent| should_skip_post_translation_effort(&t.warnings, sent));
                let has_safety_warning = has_protocol_thinking_safety_disable(&t.warnings);
                if skipped_by_safety {
                    sent_effort = None;
                    // When `t.warnings` carries `disabled:thinking_*` into `TraceHop.translation_warnings`,
                    // leave `reasoning_effort = None` so `trace_drawer` displays `已自动关闭（协议兼容保护）`;
                    // otherwise record `"off"` explicitly.
                    tb.trace.reasoning_effort = (!has_safety_warning).then(|| "off".to_string());
                } else if let Some(applied) = t
                    .meta
                    .as_ref()
                    .and_then(|m| m.get("applied_reasoning_effort"))
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                {
                    sent_effort = Some(applied.to_string());
                    tb.trace.reasoning_effort = Some(applied.to_string());
                } else if inject_effort.is_some() {
                    sent_effort = None;
                    tb.trace.reasoning_effort = (!has_safety_warning).then(|| "off".to_string());
                }

                let want_emulate = matches!(
                    ws_action,
                    Some(web_search::ResolvedWebSearchAction::Emulate)
                );
                if !is_passthrough {
                    match t.body.collect().await {
                        Ok(bytes) => {
                            let emulated_info = if want_emulate
                                && let Some(standin) = t
                                    .meta
                                    .as_ref()
                                    .and_then(|m| {
                                        m.get("emulated_search_tool").and_then(Value::as_str)
                                    })
                                    .filter(|s| !s.is_empty())
                                && let Ok(parsed) = serde_json::from_slice::<Value>(&bytes)
                            {
                                Some((parsed, standin.to_string()))
                            } else {
                                None
                            };
                            let bytes = Bytes::from(bytes);
                            let retry_buf =
                                (bytes.len() <= MAX_RETRY_BODY_BYTES).then(|| bytes.clone());
                            (
                                t.url,
                                t.headers,
                                Body::from_bytes(bytes),
                                retry_buf,
                                Some((t.lease, t.meta, t.warnings, t._hold)),
                                emulated_info,
                            )
                        }
                        Err(e) => {
                            if is_private_local {
                                *attempted_private_zone = true;
                            }
                            tb.hop(TraceHop {
                                upstream_protocol: Some(target_protocol.clone()),
                                translated: true,
                                ..provider_hop(
                                    candidate,
                                    "failed",
                                    Some(format!("protocol_translation_failed: {}", e.message)),
                                )
                            });
                            *last = Some(pipeline_error_for(
                                protocol,
                                StatusCode::BAD_GATEWAY,
                                "translation_failed",
                                e.message,
                            ));
                            return Err(CandidateStep::Next);
                        }
                    }
                } else {
                    (
                        t.url,
                        t.headers,
                        t.body,
                        None,
                        Some((t.lease, t.meta, t.warnings, t._hold)),
                        None,
                    )
                }
            }
            Err(TranslationError::PluginRequired(msg)) => {
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    upstream_protocol: Some(target_protocol.clone()),
                    translated: true,
                    ..provider_hop(candidate, "failed", Some(msg.clone()))
                });
                *last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::SERVICE_UNAVAILABLE,
                    "protocol_plugin_required",
                    msg,
                ));
                return Err(CandidateStep::Next);
            }
            Err(TranslationError::Rejected(msg)) => {
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    upstream_protocol: Some(target_protocol.clone()),
                    translated: true,
                    ..provider_hop(candidate, "failed", Some(msg.clone()))
                });
                *last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::BAD_REQUEST,
                    "unsupported_feature",
                    msg,
                ));
                return Err(CandidateStep::Next);
            }
            Err(TranslationError::Failed(msg)) => {
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    upstream_protocol: Some(target_protocol.clone()),
                    translated: true,
                    ..provider_hop(
                        candidate,
                        "failed",
                        Some(format!("protocol_translation_failed: {msg}")),
                    )
                });
                *last = Some(pipeline_error_for(
                    protocol,
                    StatusCode::BAD_GATEWAY,
                    "translation_failed",
                    msg,
                ));
                return Err(CandidateStep::Next);
            }
        }
    } else {
        if matches!(ws_action, Some(web_search::ResolvedWebSearchAction::Strip))
            && proto_cfg.lossy_mode.eq_ignore_ascii_case("strict")
        {
            if is_private_local {
                *attempted_private_zone = true;
            }
            let msg = "unsupported_feature (dropped:hosted_tool:web_search): target provider does not support native web_search".to_string();
            tb.hop(provider_hop(candidate, "failed", Some(msg.clone())));
            *last = Some(pipeline_error_for(
                protocol,
                StatusCode::BAD_REQUEST,
                "unsupported_feature",
                msg,
            ));
            return Err(CandidateStep::Next);
        }
        let upstream_path = match path_target {
            Some(g) => {
                if let Err(reason) = validate_path_model(eff_model) {
                    if is_private_local {
                        *attempted_private_zone = true;
                    }
                    tb.hop(provider_hop(candidate, "failed", Some(reason.to_string())));
                    *last = Some(pipeline_error_for(
                        protocol,
                        StatusCode::BAD_GATEWAY,
                        "invalid_candidate_model",
                        format!("路由候选模型 `{eff_model}` 不合法：{reason}"),
                    ));
                    return Err(CandidateStep::Next);
                }
                g.canonical_path(eff_model)
            }
            None => path.to_string(),
        };

        let ws_needs_rewrite = matches!(
            ws_action.as_ref(),
            Some(web_search::ResolvedWebSearchAction::Strip)
                | Some(web_search::ResolvedWebSearchAction::Emulate)
        ) || matches!(
            ws_action.as_ref(),
            Some(web_search::ResolvedWebSearchAction::Native(q)) if !q.is_empty()
        );
        let needs_protocol_prep = needs_same_protocol_prep(
            is_passthrough,
            body,
            needs_synthetic_search_sanitize,
            inject_effort.is_some(),
            model_max_output.is_some(),
            effective_context_cap.is_some(),
            ws_needs_rewrite,
        );

        let mut emulated_info: Option<(Value, String)> = None;
        let bytes = if !needs_protocol_prep {
            // Pure zero-copy passthrough (or simple model-name rewrite when alias differs).
            if path_target.is_some() {
                body.clone()
            } else {
                rewrite_model_only_body(request, body, raw_body_model, eff_model)
            }
        } else {
            let mut prep_ctx = json!({
                "schema_version": 1,
                "request_id": fed.request_id,
                "protocol": protocol_str,
                "from_protocol": protocol_str,
                "to_protocol": target_protocol,
                "inbound_model": model,
                "upstream_model": eff_model,
                "stream": stream,
                "sanitize_synthetic_search": needs_synthetic_search_sanitize,
                "rewrite_model_field": path_target.is_none(),
            });
            if let Some(ref eff) = inject_effort {
                prep_ctx["reasoning_effort"] = json!(eff);
            }
            if let Some(max_out) = model_max_output {
                prep_ctx["model_max_output"] = json!(max_out);
            }
            if let Some(ctx_cap) = effective_context_cap {
                prep_ctx["effective_context_cap"] = json!(ctx_cap);
            }
            if let Some(ref mc) = model_capabilities {
                prep_ctx["model_capabilities"] = mc.clone();
            }
            match ws_action.as_ref() {
                Some(web_search::ResolvedWebSearchAction::Strip) => {
                    prep_ctx["web_search"] = json!({ "action": "strip" });
                }
                Some(web_search::ResolvedWebSearchAction::Native(quirks)) if !quirks.is_empty() => {
                    prep_ctx["web_search"] = json!({ "action": "native", "quirks": quirks });
                }
                Some(web_search::ResolvedWebSearchAction::Emulate) => {
                    let mut ws_obj = json!({ "action": "emulate" });
                    if let Some(inb_ws) = inbound_web_search.as_ref() {
                        ws_obj["inbound"] = inb_ws.to_json();
                    }
                    prep_ctx["web_search"] = ws_obj;
                }
                _ => {}
            }
            match s
                .protocol
                .call_request_control_op(
                    s,
                    ctx,
                    crate::gateway::protocol::ControlRequestInput {
                        op: "prepare-same-protocol",
                        req_ctx: prep_ctx,
                        url: &upstream_path,
                        headers: forward.clone(),
                        body: body.clone(),
                    },
                )
                .await
            {
                Ok(Some(out)) => {
                    if let Some(applied) = out
                        .meta
                        .get("applied_reasoning_effort")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                    {
                        sent_effort = Some(applied.to_string());
                        tb.trace.reasoning_effort = Some(applied.to_string());
                    } else if inject_effort.is_some() {
                        sent_effort = None;
                        tb.trace.reasoning_effort = Some("off".to_string());
                    }
                    if matches!(
                        ws_action,
                        Some(web_search::ResolvedWebSearchAction::Emulate)
                    ) && let Some(standin) = out
                        .meta
                        .get("emulated_search_tool")
                        .and_then(Value::as_str)
                        .filter(|s| !s.is_empty())
                        && let Ok(parsed) = serde_json::from_slice::<Value>(&out.body)
                    {
                        emulated_info = Some((parsed, standin.to_string()));
                    }
                    out.body
                }
                Ok(None) | Err(_) => {
                    // Graceful degradation when no protocol plugin is installed or control op unsupported.
                    if inject_effort.is_some() && inbound_effort.is_none() {
                        sent_effort = None;
                        tb.trace.reasoning_effort = model_default_effort
                            .as_deref()
                            .map(|s| s.trim().to_ascii_lowercase())
                            .filter(|s| !s.is_empty() && s != "default")
                            .or_else(|| model_disables_reasoning.then(|| "off".to_string()));
                    }
                    if path_target.is_some() {
                        body.clone()
                    } else {
                        rewrite_model_only_body(request, body, raw_body_model, eff_model)
                    }
                }
            }
        };
        let retry_buf =
            (!is_passthrough && bytes.len() <= MAX_RETRY_BODY_BYTES).then(|| bytes.clone());
        (
            upstream_path,
            forward.clone(),
            Body::from_bytes(bytes),
            retry_buf,
            None,
            emulated_info,
        )
    };
    Ok(PreparedProviderCall {
        eff_model: eff_model.to_string(),
        target_protocol,
        needs_translation,
        is_private_local,
        model_max_output,
        effective_context_cap,
        model_pricing,
        sent_effort,
        upstream_path,
        req_headers,
        req_body,
        wire_body_for_retry,
        translated_ctx,
        emulated_round0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn needs_same_protocol_prep_detects_foreign_zp_sig_marker() {
        let plain = br#"{"model":"claude-sonnet-4","messages":[]}"#;
        let with_sig =
            br#"{"model":"claude-sonnet-4","messages":[{"role":"assistant","content":[{"type":"thinking","signature":"zp_sig:openai_responses:abc123"}]}]}"#;

        assert!(!needs_same_protocol_prep(
            false, plain, false, false, false, false, false
        ));
        assert!(needs_same_protocol_prep(
            false, with_sig, false, false, false, false, false
        ));
        // Non-chat passthrough endpoints never invoke chat protocol prep even if payload contains marker bytes.
        assert!(!needs_same_protocol_prep(
            true, with_sig, false, false, false, false, false
        ));
    }

    #[tokio::test]
    async fn prepare_provider_candidate_sets_inflight_target_before_io_and_updates_on_failover() {
        use std::collections::BTreeSet;
        use std::sync::{Arc, Mutex};

        use axum::body::Bytes;
        use axum::http::HeaderMap;
        use zenpie_api::{InFlightRequest, RequestPhase};
        use zenpie_host::bus::{BoxFuture, BusError, CallContext, SlotHandler};

        use crate::gateway::inference::InboundProtocol;
        use crate::gateway::inference::auth::{Caller, check_federation_headers_for};
        use crate::gateway::inference::route_resolve::OutcomeSession;
        use crate::gateway::trace::TraceBuilder;

        struct StubProvider;
        impl SlotHandler for StubProvider {
            fn invoke<'a>(
                &'a self,
                _: &'a CallContext,
                _: &'a str,
                _: &'a [u8],
            ) -> BoxFuture<'a, Result<Vec<u8>, BusError>> {
                Box::pin(async { Ok(b"{}".to_vec()) })
            }
        }

        let (_tmp, shared) = crate::gateway::inference::tests_decision::make_shared();
        for pid in ["plugin-a", "plugin-b"] {
            shared
                .bus
                .activate_multi(Slot::Provider, pid, Arc::new(StubProvider))
                .expect("activate");
        }
        let emitted: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&emitted);
        shared
            .inflight
            .set_emit_sink(Arc::new(move |ev| sink.lock().expect("lock").push(ev)));

        let guard = shared.inflight.register(InFlightRequest {
            request_id: "req_early_target".into(),
            instance_id: shared.instance_id().to_string(),
            kind: "inference".into(),
            agent: Some("test-agent".into()),
            provider: None,
            model: Some("alias-model".into()),
            protocol: Some("openai_chat".into()),
            phase: RequestPhase::Routing,
            started_at_ms: shared.now_ms(),
            phase_since_ms: shared.now_ms(),
            ttft_ms: None,
            active_tool: None,
            output_tokens_est: None,
        });
        assert_eq!(shared.inflight.snapshot()[0].provider, None);

        let caller = Caller {
            key_id: "k_test".into(),
            agent: Some("test-agent".into()),
            models: Vec::new(),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
        };
        let protocol = InboundProtocol::openai_chat();
        let headers = HeaderMap::new();
        let fed = check_federation_headers_for(&shared, &headers, &protocol).expect("fed");
        let req_json =
            json!({"model": "alias-model", "messages": [{"role": "user", "content": "hi"}]});
        let body = Bytes::from(serde_json::to_vec(&req_json).expect("json"));
        let mut tb = TraceBuilder::new_at(shared.instance_id(), "inference", shared.now_ms());
        let cfg_snapshot = shared.config();
        let proto_cfg = cfg_snapshot.protocol.clone();

        let mut state = DispatchState {
            s: Arc::clone(&shared),
            cfg_snapshot,
            local_zone: NetworkZone::Local,
            proto_cfg,
            is_passthrough: false,
            caller: &caller,
            fed: &fed,
            effective_agent: Some("test-agent"),
            headers: &headers,
            body,
            request: req_json,
            raw_body_model: Some("alias-model".into()),
            is_recursive_search: false,
            needs_synthetic_search_sanitize: false,
            inbound_web_search: None,
            inbound_effort: None,
            protocol: &protocol,
            protocol_str: protocol.as_str(),
            translatable_protocols: Vec::new(),
            path: "/v1/chat/completions",
            path_target: None,
            model: "alias-model".into(),
            stream: true,
            forward: Vec::new(),
            ctx: CallContext::host(),
            outcome_session: OutcomeSession {
                session_key: String::new(),
                route_model: "alias-model".into(),
                first_user_hash: String::new(),
            },
            last: None,
            attempted_private_zone: false,
            exhausted_peers: BTreeSet::new(),
            had_target_failure: false,
            had_affinity_breaking_failure: false,
            cleared_affinity: false,
            attempted_any_candidate: false,
            tb: &mut tb,
        };

        let make_cand = |plugin: &str, provider: &str, model: &str| RouteCandidate {
            id: None,
            target: "provider".into(),
            plugin: plugin.into(),
            provider: provider.into(),
            pool: None,
            peer_id: None,
            model: Some(model.into()),
            protocol: Some("openai_chat".into()),
            allow_protocol_translation: true,
            allow_cross_zone_fallback: false,
        };

        // Uninstalled/disabled plugin candidate is skipped cleanly BEFORE attempted/set_target.
        let dead = make_cand("plugin-uninstalled", "provider-dead", "model-dead");
        assert!(matches!(
            prepare_provider_candidate_with_guard(&mut state, &dead, Some(&guard)).await,
            Err(CandidateStep::Next)
        ));
        assert!(!state.attempted_any_candidate && state.last.is_none());
        assert_eq!(shared.inflight.snapshot()[0].provider, None);
        assert_eq!(
            state.tb.trace.hops.last().map(|h| h.outcome.as_str()),
            Some("skipped")
        );

        let cand1 = make_cand("plugin-a", "provider-a", "model-1");
        assert!(
            prepare_provider_candidate_with_guard(&mut state, &cand1, Some(&guard))
                .await
                .is_ok()
        );
        let snap1 = shared.inflight.snapshot();
        assert_eq!(snap1[0].provider.as_deref(), Some("provider-a"));
        assert_eq!(snap1[0].model.as_deref(), Some("model-1"));

        let cand2 = make_cand("plugin-b", "provider-b", "model-2");
        assert!(
            prepare_provider_candidate_with_guard(&mut state, &cand2, Some(&guard))
                .await
                .is_ok()
        );
        let snap2 = shared.inflight.snapshot();
        assert_eq!(snap2[0].provider.as_deref(), Some("provider-b"));
        assert_eq!(snap2[0].model.as_deref(), Some("model-2"));

        let events = emitted.lock().expect("lock");
        assert!(events.iter().any(|ev| ev["provider"] == "provider-a"));
        assert!(events.iter().any(|ev| ev["provider"] == "provider-b"));
        drop(events);
        guard.complete(true, 200, 10, shared.now_ms());
    }
}
