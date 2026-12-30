use axum::body::Bytes;
use axum::http::StatusCode;
use zenpie_api::{BillingMode, NetworkZone, ProviderModelItem, TraceHop};
use zenpie_host::Slot;
use zenpie_host::wasm::{Body, CallOutput};
use zenpie_x::json::{Value, json};

use super::auth::pipeline_error_for;
use super::dispatch::{CandidateStep, DispatchState, build_base_req_ctx};
use super::reasoning::{
    CandidateEffortInput, ResolvedCandidateEffort, effective_effort_pool, effort_clamp_get,
    has_protocol_thinking_safety_disable, model_capabilities_disable_reasoning,
    resolve_candidate_reasoning_effort, should_skip_post_translation_effort,
};
use super::route_resolve::{RouteCandidate, provider_hop, resolve_preferred_target_protocol};
use super::{CONTROL_BUDGET, rewrite_model_only_body, validate_path_model, web_search};
use crate::gateway::Shared;
use crate::gateway::protocol::{
    ProtocolLease, TranslationError, normalize_protocol, same_protocol,
};

const MAX_RETRY_BODY_BYTES: usize = 2 * 1024 * 1024;

pub(super) type TranslatedReqCtx = (
    ProtocolLease,
    Option<Value>,
    Vec<String>,
    Option<CallOutput>,
);

pub(super) struct PreparedProviderCall {
    pub(super) eff_plugin: String,
    pub(super) eff_model: String,
    pub(super) target_protocol: String,
    pub(super) needs_translation: bool,
    pub(super) is_private_local: bool,
    pub(super) model_max_output: Option<u64>,
    pub(super) effective_context_cap: Option<u64>,
    pub(super) model_pricing: Option<Value>,
    pub(super) billing_mode: BillingMode,
    pub(super) provider_multiplier: f64,
    pub(super) sent_effort: Option<String>,
    pub(super) upstream_path: String,
    pub(super) req_headers: Vec<Value>,
    pub(super) req_body: Body,
    pub(super) wire_body_for_retry: Option<Bytes>,
    pub(super) translated_ctx: Option<TranslatedReqCtx>,
    pub(super) emulated_round0: Option<(Value, String)>,
}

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
    let payload = zenpie_x::json::to_vec(&json!({
        "ctx": {
            "agent": Value::Null,
            "include_dynamic": false,
            "peers": [],
            "plugin_tools": [],
            "now_unix_secs": zenpie_x::now_unix_secs(),
        }
    }))
    .unwrap_or_default();
    let Ok(Value::Array(items)) = s
        .bus
        .invoke_value(
            &s.mcp_call_ctx(CONTROL_BUDGET),
            Slot::Mcp,
            "discover-catalog",
            &payload,
        )
        .await
    else {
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

pub(super) fn is_provider_plugin_active(s: &Shared, plugin_id: &str) -> bool {
    !plugin_id.is_empty()
        && (s.loader.has_slot(plugin_id, Slot::Provider)
            || s.bus
                .active_multi(Slot::Provider)
                .iter()
                .any(|id| id == plugin_id))
}

fn is_openai_native_effort_model(model: &str) -> bool {
    let bare = model
        .trim()
        .rsplit('/')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    bare.starts_with("o1")
        || bare.starts_with("o3")
        || bare.starts_with("o4")
        || bare.starts_with("gpt-5")
        || bare.starts_with("codex")
}

struct NativeSameProtoPrep<'a> {
    protocol_str: &'a str,
    body: &'a Bytes,
    request_meta: &'a super::request_meta::InboundRequestMeta,
    raw_body_model: Option<&'a str>,
    eff_model: &'a str,
    rewrite_model_field: bool,
    inject_effort: Option<&'a str>,
    effective_output_cap: Option<u64>,
    needs_synthetic_search_sanitize: bool,
    ws_needs_rewrite: bool,
}

fn try_native_same_protocol_prep(p: NativeSameProtoPrep<'_>) -> Option<(Bytes, Option<String>)> {
    if p.needs_synthetic_search_sanitize
        || p.ws_needs_rewrite
        || p.request_meta.has_thinking_budget
        || p.request_meta.gen_max_output_tokens.is_some()
        || p.request_meta.gen_max_output_tokens_snake.is_some()
        || super::contains_subslice(p.body, b"zp_sig:")
    {
        return None;
    }
    let mut updates: Vec<(&str, Vec<u8>)> = Vec::new();
    let mut applied_effort = None;
    if let Some(eff) = p.inject_effort {
        let norm = eff.trim().to_ascii_lowercase();
        if p.protocol_str != "openai_chat"
            || !matches!(
                norm.as_str(),
                "minimal" | "low" | "medium" | "high" | "xhigh"
            )
            || !is_openai_native_effort_model(p.eff_model)
            || super::reasoning::body_mentions_reasoning(p.body, &[])
        {
            return None;
        }
        let encoded = zenpie_x::json::to_vec(&norm).ok()?;
        updates.push(("reasoning_effort", encoded));
        applied_effort = Some(norm);
    }
    if let Some(cap) = p.effective_output_cap {
        if p.request_meta.max_tokens.is_some_and(|v| v > cap) {
            updates.push(("max_tokens", cap.to_string().into_bytes()));
        }
        if p.request_meta
            .max_completion_tokens
            .is_some_and(|v| v > cap)
        {
            updates.push(("max_completion_tokens", cap.to_string().into_bytes()));
        }
        if p.request_meta.max_output_tokens.is_some_and(|v| v > cap) {
            updates.push(("max_output_tokens", cap.to_string().into_bytes()));
        }
    }
    if p.rewrite_model_field && p.raw_body_model != Some(p.eff_model) {
        let encoded = zenpie_x::json::to_vec(&p.eff_model).ok()?;
        updates.push(("model", encoded));
    }
    Some((
        super::request_meta::splice_top_level_fields(p.body, &updates),
        applied_effort,
    ))
}

fn needs_same_protocol_prep(
    is_passthrough: bool,
    body: &[u8],
    needs_synthetic_search_sanitize: bool,
    has_effort: bool,
    needs_token_clamp: bool,
    ws_needs_rewrite: bool,
) -> bool {
    !is_passthrough
        && (needs_synthetic_search_sanitize
            || has_effort
            || needs_token_clamp
            || ws_needs_rewrite
            || super::contains_subslice(body, b"zp_sig:"))
}

pub(super) fn effective_provider_plugin(s: &Shared, candidate: &RouteCandidate) -> String {
    if !candidate.plugin.is_empty() {
        return candidate.plugin.clone();
    }
    s.provider_models
        .resolve_plugin_for_provider(&candidate.provider)
        .unwrap_or_default()
}

pub(super) fn build_model_capabilities_json(
    m: &zenpie_api::ProviderModelItem,
    route_efforts: &[String],
) -> Value {
    let mut obj = zenpie_x::json::Map::new();
    if let Some(lim) = &m.limit
        && let Ok(v) = zenpie_x::json::to_value(lim)
    {
        obj.insert("limit".into(), v);
    }
    let disables_reasoning = model_capabilities_disable_reasoning(m.capabilities.as_ref());
    let effs = if !disables_reasoning || !m.reasoning_efforts.is_empty() {
        effective_effort_pool(route_efforts, &m.reasoning_efforts)
    } else {
        Vec::new()
    };
    let advertised = if !effs.is_empty() {
        &effs
    } else {
        &m.reasoning_efforts
    };
    if !advertised.is_empty() {
        obj.insert("reasoning_efforts".into(), json!(advertised));
    }
    if let Some(def) = &m.default_reasoning_effort
        && (advertised.is_empty() || advertised.iter().any(|e| e.eq_ignore_ascii_case(def)))
    {
        obj.insert("default_reasoning_effort".into(), json!(def));
    }
    if !m.protocols.is_empty() {
        obj.insert("protocols".into(), json!(m.protocols));
    }
    if let Some(caps) = &m.capabilities {
        obj.insert("capabilities".into(), caps.clone());
    }
    if let Some(ws) = &m.web_search
        && let Ok(v) = zenpie_x::json::to_value(ws)
    {
        obj.insert("web_search".into(), v);
    }
    Value::Object(obj)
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
        is_passthrough,
        caller,
        fed,
        effective_agent,
        ref body,
        ref request_meta,
        ref raw_body_model,
        is_recursive_search,
        ref mut can_emulate_ws,
        needs_synthetic_search_sanitize,
        ref inbound_web_search,
        ref inbound_effort,
        ref route_reasoning_efforts,
        protocol,
        protocol_str,
        ref translatable_protocols,
        path,
        path_target,
        ref model,
        stream,
        ref forward,
        req_t0,
        ref ctx,
        ref mut last,
        ref mut attempted_private_zone,
        ref mut attempted_any_candidate,
        ref mut tb,
        ..
    } = *state;
    let remaining_timeout_ms = fed
        .budget
        .saturating_sub(req_t0.elapsed())
        .max(std::time::Duration::from_secs(1))
        .as_millis() as u64;
    let raw_body_model = raw_body_model.as_deref();
    let eff_model = candidate
        .model
        .as_deref()
        .filter(|m| !m.is_empty())
        .unwrap_or(model);
    let eff_plugin = effective_provider_plugin(s, candidate);
    let model_meta = s
        .provider_models
        .find_model(&eff_plugin, &candidate.provider, eff_model)
        .map(|(_, item)| item);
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
        let supported_protocols = model_meta
            .as_ref()
            .map(|item| item.protocols.as_slice())
            .unwrap_or_default();
        if let Some(forced) = resolve_preferred_target_protocol(
            Some(&pref),
            protocol_str,
            supported_protocols,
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
    if !awaiting_proto_err && !eff_plugin.is_empty() && !is_provider_plugin_active(s, &eff_plugin) {
        tb.hop(provider_hop(
            candidate,
            "skipped",
            Some(format!("供应商插件 `{eff_plugin}` 未安装或已停用")),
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
    let model_pricing = crate::gateway::routing::resolve_request_pricing(
        s,
        cfg_snapshot,
        &eff_plugin,
        &candidate.provider,
        &[eff_model, model],
        model_meta.as_deref().and_then(ProviderModelItem::pricing),
    )
    .await;
    let provider_multiplier = cfg_snapshot
        .pricing_overrides
        .provider_multiplier(&candidate.provider);
    let billing_mode = crate::gateway::routing::resolve_provider_billing_mode(
        s,
        cfg_snapshot,
        &eff_plugin,
        &candidate.provider,
        candidate.pool.as_deref(),
        Some(eff_model),
    )
    .await;
    let (
        model_max_output,
        effective_context_cap,
        is_media_only,
        model_web_search,
        model_capabilities,
        model_disables_reasoning,
        model_default_effort,
        inject_effort,
        mut sent_effort,
        trace_effort,
    ) = if is_passthrough {
        let model_ctx = model_meta
            .as_ref()
            .and_then(|m| m.limit.as_ref())
            .and_then(|l| l.context)
            .filter(|&v| v > 0);
        (
            None, model_ctx, false, None, None, false, None, None, None, None,
        )
    } else {
        let model_efforts = model_meta
            .as_ref()
            .map(|m| m.reasoning_efforts.as_slice())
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
        let route_ctx_cap = if !cfg_snapshot.router.is_empty() {
            cfg_snapshot
                .router
                .resolve_route(model)
                .and_then(|r| r.max_context_tokens)
                .filter(|&v| v > 0)
        } else {
            crate::gateway::state::effective_router_config(s)
                .resolve_route(model)
                .and_then(|r| r.max_context_tokens)
                .filter(|&v| v > 0)
        };
        let eff_ctx_cap = [model_ctx, policy_cap, route_ctx_cap]
            .into_iter()
            .flatten()
            .min();
        let max_output = model_meta
            .as_ref()
            .and_then(|m| m.limit.as_ref())
            .and_then(|l| l.output)
            .filter(|&v| v > 0)
            .map(|o| eff_ctx_cap.map_or(o, |c| o.min(c)));
        let media_only = model_meta
            .as_deref()
            .is_some_and(ProviderModelItem::is_media_only_model);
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
        } = resolve_candidate_reasoning_effort(CandidateEffortInput {
            inbound_effort: inbound_effort.as_deref(),
            policy_effort,
            model_known: model_meta.is_some(),
            model_disables_reasoning: disables_reasoning,
            model_efforts,
            model_default_effort: model_default_effort.as_deref(),
            cached_clamp: cached_clamp.as_deref(),
            route_efforts: route_reasoning_efforts,
        });
        (
            max_output,
            eff_ctx_cap,
            media_only,
            model_ws,
            model_meta,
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
            let can_emulate = match *can_emulate_ws {
                Some(v) => v,
                None => {
                    let v = can_emulate_web_search(s, is_recursive_search).await;
                    *can_emulate_ws = Some(v);
                    v
                }
            };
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
        let mut req_ctx = build_base_req_ctx(
            &fed.request_id,
            (protocol_str, &target_protocol),
            (model, eff_model),
            stream,
            &cfg_snapshot.protocol.lossy_mode,
            effective_agent,
        );
        if let Some(ref eff) = inject_effort {
            req_ctx["reasoning_effort"] = json!(eff);
        }
        if let Some(max_out) = model_max_output {
            req_ctx["model_max_output"] = json!(max_out);
        }
        if let Some(ctx_cap) = effective_context_cap {
            req_ctx["effective_context_cap"] = json!(ctx_cap);
        }
        if let Some(ref m) = model_capabilities {
            req_ctx["model_capabilities"] =
                build_model_capabilities_json(m, route_reasoning_efforts);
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
                    timeout_ms: remaining_timeout_ms,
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
                const MAX_TRANSLATED_REQUEST_BYTES: usize = 16 * 1024 * 1024;
                match t.body.collect_limited(MAX_TRANSLATED_REQUEST_BYTES).await {
                    Ok(bytes) => {
                        let emulated_info = if want_emulate
                            && let Some(standin) = t
                                .meta
                                .as_ref()
                                .and_then(|m| m.get("emulated_search_tool").and_then(Value::as_str))
                                .filter(|s| !s.is_empty())
                            && let Ok(parsed) = zenpie_x::json::from_slice::<Value>(&bytes)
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
            }
            Err(err) => {
                let (status, code, msg, detail) = match err {
                    TranslationError::PluginRequired(m) => (
                        StatusCode::SERVICE_UNAVAILABLE,
                        "protocol_plugin_required",
                        m.clone(),
                        m,
                    ),
                    TranslationError::Rejected(m) => {
                        (StatusCode::BAD_REQUEST, "unsupported_feature", m.clone(), m)
                    }
                    TranslationError::Failed(m) => {
                        let d = format!("protocol_translation_failed: {m}");
                        (StatusCode::BAD_GATEWAY, "translation_failed", m, d)
                    }
                };
                if is_private_local {
                    *attempted_private_zone = true;
                }
                tb.hop(TraceHop {
                    upstream_protocol: Some(target_protocol.clone()),
                    translated: true,
                    ..provider_hop(candidate, "failed", Some(detail))
                });
                *last = Some(pipeline_error_for(protocol, status, code, msg));
                return Err(CandidateStep::Next);
            }
        }
    } else {
        if matches!(ws_action, Some(web_search::ResolvedWebSearchAction::Strip))
            && cfg_snapshot
                .protocol
                .lossy_mode
                .eq_ignore_ascii_case("strict")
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
        let effective_output_cap = match (model_max_output, effective_context_cap) {
            (Some(a), Some(b)) if a > 0 && b > 0 => Some(a.min(b)),
            (Some(a), _) if a > 0 => Some(a),
            (_, Some(b)) if b > 0 => Some(b),
            _ => None,
        };
        let needs_token_clamp =
            effective_output_cap.is_some_and(|cap| request_meta.needs_token_clamp(cap));
        let needs_protocol_prep = needs_same_protocol_prep(
            is_passthrough,
            body,
            needs_synthetic_search_sanitize,
            inject_effort.is_some(),
            needs_token_clamp,
            ws_needs_rewrite,
        );

        let mut emulated_info: Option<(Value, String)> = None;
        let bytes = if !needs_protocol_prep {
            if path_target.is_some() {
                body.clone()
            } else {
                rewrite_model_only_body(body, raw_body_model, eff_model)
            }
        } else if let Some((fast_bytes, applied)) =
            try_native_same_protocol_prep(NativeSameProtoPrep {
                protocol_str,
                body,
                request_meta,
                raw_body_model,
                eff_model,
                rewrite_model_field: path_target.is_none(),
                inject_effort: inject_effort.as_deref(),
                effective_output_cap,
                needs_synthetic_search_sanitize,
                ws_needs_rewrite,
            })
        {
            if let Some(applied) = applied {
                sent_effort = Some(applied.clone());
                tb.trace.reasoning_effort = Some(applied);
            }
            fast_bytes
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
            if let Some(ref m) = model_capabilities {
                prep_ctx["model_capabilities"] =
                    build_model_capabilities_json(m, route_reasoning_efforts);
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
                Ok(Some(out)) if !out.body.is_empty() => {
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
                        && let Ok(parsed) = zenpie_x::json::from_slice::<Value>(&out.body)
                    {
                        emulated_info = Some((parsed, standin.to_string()));
                    }
                    out.body
                }
                Ok(Some(_)) | Ok(None) | Err(_) => {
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
                        rewrite_model_only_body(body, raw_body_model, eff_model)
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
        eff_plugin,
        eff_model: eff_model.to_string(),
        target_protocol,
        needs_translation,
        is_private_local,
        model_max_output,
        effective_context_cap,
        model_pricing,
        billing_mode,
        provider_multiplier,
        sent_effort,
        upstream_path,
        req_headers,
        req_body,
        wire_body_for_retry,
        translated_ctx,
        emulated_round0,
    })
}
