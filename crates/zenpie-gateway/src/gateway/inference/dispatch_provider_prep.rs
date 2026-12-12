//! 本节点 `provider.*` 候选的协议校验、推理强度钳制、WebSearch 策略裁决与请求载荷构造。

use axum::body::Bytes;
use axum::http::StatusCode;
use serde_json::{Value, json};
use zenpie_api::{NetworkZone, TraceHop};
use zenpie_host::Slot;
use zenpie_host::wasm::{Body, CallOutput};

use super::auth::pipeline_error_for;
use super::dispatch::{CandidateStep, DispatchState};
use super::reasoning::{
    clamp_request_token_limits, effort_clamp_get, inject_reasoning_effort,
    should_skip_post_translation_effort,
};
use super::route_resolve::{RouteCandidate, provider_hop};
use super::{CONTROL_BUDGET, validate_gemini_model, web_search};
use crate::gateway::Shared;
use crate::gateway::protocol::{
    ProtocolLease, TranslationError, normalize_protocol, same_protocol,
};
use crate::gateway::provider_models::clamp_effort;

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
    pub(super) sent_effort: Option<String>,
    pub(super) upstream_path: String,
    pub(super) req_headers: Vec<Value>,
    pub(super) req_body: Body,
    pub(super) wire_body_for_retry: Option<Bytes>,
    pub(super) translated_ctx: Option<TranslatedReqCtx>,
    pub(super) emulated_round0: Option<(Value, String)>,
}

/// Check generically whether WebSearch emulation is available via any reflected `web_search` tool
/// exported by active `Slot::Tools` plugins or an active `Slot::Mcp` plugin catalog.
pub(super) async fn can_emulate_web_search(s: &Shared, is_recursive_search: bool) -> bool {
    if is_recursive_search {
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

pub(super) async fn prepare_provider_candidate(
    state: &mut DispatchState<'_>,
    candidate: &RouteCandidate,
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
        ref inbound_web_search,
        ref inbound_effort,
        protocol,
        protocol_str,
        path,
        gemini,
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
    // 本节点自有 provider 候选
    let eff_model = candidate
        .model
        .as_deref()
        .filter(|m| !m.is_empty())
        .unwrap_or(model);
    let target_protocol = candidate
        .protocol
        .as_deref()
        .filter(|p| !p.trim().is_empty())
        .map(normalize_protocol)
        .unwrap_or_else(|| protocol_str.to_string());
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
    let eff_plugin = if !candidate.plugin.is_empty() {
        candidate.plugin.clone()
    } else {
        s.provider_models
            .resolve_plugin_for_provider(&candidate.provider)
            .unwrap_or_default()
    };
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
    // Determine effective reasoning effort, model token limits, and WebSearch capability metadata.
    // Non-chat passthrough protocols strictly skip reasoning effort, token clamping, & WebSearch.
    let (
        model_max_output,
        effective_context_cap,
        is_media_only,
        model_web_search,
        inject_effort,
        mut sent_effort,
    ) = if is_passthrough {
        (None, None, false, None, None, None)
    } else {
        let model_meta = s
            .provider_models
            .find_model(&candidate.plugin, &candidate.provider, eff_model)
            .map(|(_, item)| item);
        let model_efforts = model_meta
            .as_ref()
            .map(|m| m.reasoning_efforts.clone())
            .unwrap_or_default();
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
        let model_ws = model_meta.as_ref().and_then(|m| m.web_search.clone());
        let cached_clamp = effort_clamp_get(s, &candidate.provider, eff_model);
        let (inject, sent) = match inbound_effort.as_deref() {
            None => {
                let desired = cfg_snapshot
                    .model_policy
                    .reasoning_effort_for_agent(effective_agent);
                let supported_pool = cached_clamp.as_deref().unwrap_or(&model_efforts);
                if let Some(desired) = desired
                    && let Some(clamped) = clamp_effort(desired, supported_pool)
                {
                    (Some(clamped.clone()), Some(clamped))
                } else {
                    (None, None)
                }
            }
            Some(inb) => {
                let supported_pool = cached_clamp.as_deref().unwrap_or(&model_efforts);
                if !supported_pool.is_empty()
                    && let Some(clamped) = clamp_effort(inb, supported_pool)
                    && clamped != inb
                {
                    (Some(clamped.clone()), Some(clamped))
                } else {
                    (None, Some(inb.to_string()))
                }
            }
        };
        (max_output, eff_ctx_cap, media_only, model_ws, inject, sent)
    };
    if let Some(ref eff) = sent_effort {
        tb.trace.reasoning_effort = Some(eff.clone());
    }
    let ws_action = match inbound_web_search.as_ref() {
        Some(inb_ws) => {
            let policy_mode =
                cfg_snapshot.effective_web_search_mode(&eff_plugin, &candidate.provider);
            let can_emulate = can_emulate_web_search(s, is_recursive_search).await;
            let action = web_search::resolve_web_search_action(
                policy_mode,
                &target_protocol,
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
                let effective_inject = inject_effort
                    .as_deref()
                    .filter(|eff| !should_skip_post_translation_effort(&t.warnings, eff));
                if let Some(ref sent) = sent_effort
                    && should_skip_post_translation_effort(&t.warnings, sent)
                {
                    sent_effort = None;
                    tb.trace.reasoning_effort = None;
                }
                let want_emulate = matches!(
                    ws_action,
                    Some(web_search::ResolvedWebSearchAction::Emulate)
                );
                if !is_passthrough {
                    match t.body.collect().await {
                        Ok(mut bytes) => {
                            let mut parsed_opt = serde_json::from_slice::<Value>(&bytes).ok();
                            let mut mutated = false;
                            if let Some(parsed) = parsed_opt.as_mut() {
                                if let Some(eff) = effective_inject {
                                    inject_reasoning_effort(
                                        parsed,
                                        &target_protocol,
                                        eff_model,
                                        model_max_output,
                                        eff,
                                    );
                                    mutated = true;
                                }
                                if clamp_request_token_limits(
                                    &target_protocol,
                                    parsed,
                                    model_max_output,
                                    effective_context_cap,
                                ) {
                                    mutated = true;
                                }
                                if mutated && let Ok(rewritten) = serde_json::to_vec(parsed) {
                                    bytes = rewritten;
                                }
                            }
                            let emulated_info = if want_emulate && let Some(mut parsed) = parsed_opt
                            {
                                let standin = t
                                    .meta
                                    .as_ref()
                                    .and_then(|m| {
                                        m.get("emulated_search_tool").and_then(Value::as_str)
                                    })
                                    .filter(|s| !s.is_empty())
                                    .map(str::to_string)
                                    .unwrap_or_else(|| {
                                        // Built-in fallback codec drops native search; inject stand-in directly.
                                        let inb_ws = inbound_web_search
                                            .as_ref()
                                            .expect("emulate implies inbound_web_search");
                                        web_search::inject_target_standin_tool(
                                            &target_protocol,
                                            &mut parsed,
                                            inb_ws,
                                        )
                                    });
                                Some((parsed, standin))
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
        let mut emulated_info: Option<(Value, String)> = None;
        let ws_needs_rewrite = matches!(
            ws_action.as_ref(),
            Some(web_search::ResolvedWebSearchAction::Strip)
                | Some(web_search::ResolvedWebSearchAction::Emulate)
        ) || matches!(
            ws_action.as_ref(),
            Some(web_search::ResolvedWebSearchAction::Native(q)) if !q.is_empty()
        );
        let (p, bytes) = match gemini {
            Some(g) => {
                if let Err(reason) = validate_gemini_model(eff_model) {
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
                let raw_bytes = if is_passthrough {
                    body.clone()
                } else {
                    let mut candidate_req = request.clone();
                    let mut mutated = false;
                    if let Some(ref eff) = inject_effort {
                        inject_reasoning_effort(
                            &mut candidate_req,
                            &target_protocol,
                            eff_model,
                            model_max_output,
                            eff,
                        );
                        mutated = true;
                    }
                    if clamp_request_token_limits(
                        &target_protocol,
                        &mut candidate_req,
                        model_max_output,
                        effective_context_cap,
                    ) {
                        mutated = true;
                    }
                    if ws_needs_rewrite {
                        match ws_action.as_ref() {
                            Some(web_search::ResolvedWebSearchAction::Strip) => {
                                web_search::strip_native_web_search_in_place(
                                    protocol,
                                    &mut candidate_req,
                                );
                            }
                            Some(web_search::ResolvedWebSearchAction::Native(quirks)) => {
                                web_search::apply_same_protocol_native_quirks(
                                    &target_protocol,
                                    eff_model,
                                    quirks,
                                    &mut candidate_req,
                                );
                            }
                            Some(web_search::ResolvedWebSearchAction::Emulate) => {
                                let inb_ws = inbound_web_search
                                    .as_ref()
                                    .expect("emulate implies inbound_web_search");
                                let standin = web_search::inject_target_standin_tool(
                                    &target_protocol,
                                    &mut candidate_req,
                                    inb_ws,
                                );
                                emulated_info = Some((candidate_req.clone(), standin));
                            }
                            None => {}
                        }
                        mutated = true;
                    }
                    if mutated {
                        Bytes::from(
                            serde_json::to_vec(&candidate_req).unwrap_or_else(|_| body.to_vec()),
                        )
                    } else {
                        body.clone()
                    }
                };
                (g.canonical_path(eff_model), raw_bytes)
            }
            None => {
                let raw_bytes = if is_passthrough && raw_body_model == Some(eff_model) {
                    body.clone()
                } else {
                    let mut candidate_req = request.clone();
                    let mut mutated = false;
                    if raw_body_model != Some(eff_model) {
                        candidate_req["model"] = Value::String(eff_model.to_string());
                        mutated = true;
                    }
                    if !is_passthrough {
                        if let Some(ref eff) = inject_effort {
                            inject_reasoning_effort(
                                &mut candidate_req,
                                &target_protocol,
                                eff_model,
                                model_max_output,
                                eff,
                            );
                            mutated = true;
                        }
                        if clamp_request_token_limits(
                            &target_protocol,
                            &mut candidate_req,
                            model_max_output,
                            effective_context_cap,
                        ) {
                            mutated = true;
                        }
                        if ws_needs_rewrite {
                            match ws_action.as_ref() {
                                Some(web_search::ResolvedWebSearchAction::Strip) => {
                                    web_search::strip_native_web_search_in_place(
                                        protocol,
                                        &mut candidate_req,
                                    );
                                }
                                Some(web_search::ResolvedWebSearchAction::Native(quirks)) => {
                                    web_search::apply_same_protocol_native_quirks(
                                        &target_protocol,
                                        eff_model,
                                        quirks,
                                        &mut candidate_req,
                                    );
                                }
                                Some(web_search::ResolvedWebSearchAction::Emulate) => {
                                    let inb_ws = inbound_web_search
                                        .as_ref()
                                        .expect("emulate implies inbound_web_search");
                                    let standin = web_search::inject_target_standin_tool(
                                        &target_protocol,
                                        &mut candidate_req,
                                        inb_ws,
                                    );
                                    emulated_info = Some((candidate_req.clone(), standin));
                                }
                                None => {}
                            }
                            mutated = true;
                        }
                    }
                    if mutated {
                        Bytes::from(
                            serde_json::to_vec(&candidate_req).unwrap_or_else(|_| body.to_vec()),
                        )
                    } else {
                        body.clone()
                    }
                };
                (path.to_string(), raw_bytes)
            }
        };
        let retry_buf =
            (!is_passthrough && bytes.len() <= MAX_RETRY_BODY_BYTES).then(|| bytes.clone());
        (
            p,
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
        sent_effort,
        upstream_path,
        req_headers,
        req_body,
        wire_body_for_retry,
        translated_ctx,
        emulated_round0,
    })
}
