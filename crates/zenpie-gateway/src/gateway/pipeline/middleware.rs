//! 中间件洋葱拦截链 `on-request` / `on-response` 执行实现。

use std::sync::atomic::Ordering;
use std::time::Duration;

use axum::body::Bytes;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use serde_json::{Value, json};
use zenpie_api::{MiddlewareErrorPolicy, PipelineSurface};
use zenpie_core::config::MiddlewareConfigRecord;
use zenpie_host::Slot;
use zenpie_host::bus::CallContext;
use zenpie_host::wasm::{Body, unwrap_result};

use super::{
    MAX_META_BYTES, MAX_REWRITTEN_REQUEST_BYTES, MiddlewareContext, OnRequestOutcome,
    PassedMiddleware, PipelineManager, PipelineRequest, PipelineResponse, Shared,
    check_protected_headers_unchanged, fail_closed_response, header_map_to_wire,
    is_protected_header, is_sensitive_request_header, json_byte_len, parse_policy,
    parse_wire_headers,
};

#[derive(serde::Deserialize)]
struct ModelOnlyEnvelope<'a> {
    #[serde(default, borrow)]
    model: Option<std::borrow::Cow<'a, str>>,
}

impl PipelineManager {
    /// 正序执行 `on-request` 链（`M1 → M2 → … → Mk`）。
    pub(crate) async fn run_on_request(
        &self,
        s: &Shared,
        mut req: PipelineRequest,
        mut ctx: MiddlewareContext,
    ) -> OnRequestOutcome {
        let cfg = s.config();
        let surface_str = ctx.surface.as_str();
        let original_url = req.url.clone();
        let bindings: Vec<MiddlewareConfigRecord> = cfg
            .pipeline
            .middlewares
            .into_iter()
            .filter(|m| {
                m.enabled
                    && m.surfaces.iter().any(|sf| sf == surface_str)
                    && s.loader.has_slot(&m.plugin_id, Slot::Middleware)
            })
            .collect();
        if bindings.is_empty() {
            return OnRequestOutcome::Continue {
                req,
                ctx,
                passed: Vec::new(),
            };
        }

        let extra_auth_headers: Vec<String> = s
            .protocol
            .cached_table()
            .map(|t| t.all_auth_headers.clone())
            .unwrap_or_default();
        let mut passed: Vec<PassedMiddleware> = Vec::with_capacity(bindings.len());
        for binding in bindings {
            let policy = parse_policy(&binding.on_error);
            let metrics = self.mw_metrics_for(&binding.plugin_id);
            let plugin = match s.loader.plugin(&binding.plugin_id).await {
                Ok(p) => p,
                Err(e) => {
                    let msg = format!("加载中间件 {} 失败：{e}", binding.plugin_id);
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, error = %e, "fail_open 跳过无法加载的中间件");
                    continue;
                }
            };
            metrics.requests_processed.fetch_add(1, Ordering::Relaxed);

            let call_ctx =
                CallContext::host().with_budget(Duration::from_millis(binding.timeout_ms.max(1)));
            let wire_ctx = ctx.to_wire();
            let wire_headers = header_map_to_wire(&req.headers, true, &extra_auth_headers);
            let method = req.method.clone();
            let url = req.url.clone();
            let timeout_ms = binding.timeout_ms;
            let body_input = Body::from_bytes(req.body.clone());
            let mut input_handle = 0u32;

            let call_res = plugin
                .call_with_bodies(
                    &call_ctx,
                    "middleware",
                    "on-request",
                    vec![body_input],
                    |h| {
                        input_handle = h[0];
                        serde_json::to_vec(&json!({
                            "ctx": wire_ctx,
                            "req": {
                                "method": method,
                                "url": url,
                                "headers": wire_headers,
                                "body": h[0],
                                "timeout-ms": timeout_ms,
                            }
                        }))
                        .unwrap_or_default()
                    },
                )
                .await;

            let mut out = match call_res {
                Ok(out) => out,
                Err(e) => {
                    let msg = format!("中间件 {} on-request 失败：{e}", binding.plugin_id);
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-request");
                    continue;
                }
            };

            let outcome = match unwrap_result(out.value.take().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) => {
                    let msg = format!("中间件 {} on-request 返回错误：{e}", binding.plugin_id);
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-request");
                    continue;
                }
            };

            let new_req_val = outcome.get("req").filter(|v| !v.is_null());
            let sc_val = outcome
                .get("short-circuit")
                .or_else(|| outcome.get("short_circuit"))
                .filter(|v| !v.is_null());

            // req 与 short-circuit 同时为 Some 时按出错策略处理（fail_closed 拦截、fail_open 旁路跳过），见 10-middleware-and-observer.md 的「请求处理链」一节
            if new_req_val.is_some() && sc_val.is_some() {
                let msg = format!(
                    "中间件 {} on-request 冲突载荷：同时返回了 req 与 short-circuit",
                    binding.plugin_id
                );
                metrics.record_error(msg.clone());
                if policy == MiddlewareErrorPolicy::FailClosed {
                    return OnRequestOutcome::FailClosed {
                        plugin_id: binding.plugin_id,
                        message: msg,
                    };
                }
                tracing::warn!(plugin = %binding.plugin_id, "{msg}，fail_open 旁路跳过");
                continue;
            }

            // 校验并写入 middleware_meta（单中间件上限 64 KiB）
            if let Some(meta) = outcome.get("meta").filter(|v| !v.is_null()) {
                let meta_len = json_byte_len(meta);
                if meta_len > MAX_META_BYTES {
                    let msg = format!(
                        "中间件 {} 写入的 meta 大小 {meta_len} 字节超过上限 {MAX_META_BYTES}",
                        binding.plugin_id
                    );
                    metrics.record_error(msg.clone());
                    if policy == MiddlewareErrorPolicy::FailClosed {
                        return OnRequestOutcome::FailClosed {
                            plugin_id: binding.plugin_id,
                            message: msg,
                        };
                    }
                    tracing::warn!(plugin = %binding.plugin_id, "{msg}，fail_open 旁路跳过");
                    continue;
                }
                ctx.middleware_meta
                    .insert(binding.plugin_id.clone(), meta.clone());
            }

            // 短路响应路径：跳过后续中间件与上游，仅对已通过的外层前缀执行 on-response（10-middleware-and-observer.md）
            if let Some(sc) = sc_val {
                let sc_status = sc
                    .get("status")
                    .and_then(Value::as_u64)
                    .and_then(|s| StatusCode::from_u16(s as u16).ok())
                    .unwrap_or(StatusCode::OK);
                let sc_headers_raw = sc
                    .get("headers")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    .unwrap_or(&[]);
                let parsed_headers = match parse_wire_headers(sc_headers_raw) {
                    Ok(h) => h,
                    Err(e) => {
                        let msg =
                            format!("中间件 {} short-circuit 头不合法：{e}", binding.plugin_id);
                        metrics.record_error(msg.clone());
                        if policy == MiddlewareErrorPolicy::FailClosed {
                            return OnRequestOutcome::FailClosed {
                                plugin_id: binding.plugin_id,
                                message: msg,
                            };
                        }
                        continue;
                    }
                };
                if let Err(e) = check_protected_headers_unchanged(&req.headers, &parsed_headers) {
                    return OnRequestOutcome::ScopeViolation {
                        plugin_id: binding.plugin_id,
                        message: e,
                    };
                }
                let mut sc_headers = HeaderMap::new();
                for (name, bytes) in parsed_headers {
                    if let (Ok(n), Ok(v)) = (
                        HeaderName::from_bytes(name.as_bytes()),
                        HeaderValue::from_bytes(&bytes),
                    ) {
                        sc_headers.append(n, v);
                    }
                }
                let body_handle = sc.get("body").and_then(Value::as_u64).unwrap_or(0) as u32;
                let sc_body = out.take_body(body_handle).unwrap_or_else(Body::empty);
                let mut hold = Vec::new();
                if body_handle != 0 && body_handle != input_handle {
                    hold.push(out);
                }
                metrics.short_circuited.fetch_add(1, Ordering::Relaxed);
                ctx.short_circuited_by = Some(binding.plugin_id.clone());
                ctx.trace_ids.push(binding.plugin_id.clone());
                return OnRequestOutcome::ShortCircuit {
                    resp: PipelineResponse {
                        status: sc_status,
                        headers: sc_headers,
                        body: sc_body,
                        hold,
                        leases: Vec::new(),
                    },
                    ctx,
                    passed,
                    by: binding.plugin_id,
                };
            }

            // 改写请求路径（req = Some）
            if let Some(nr) = new_req_val {
                if let Some(new_url) = nr.get("url").and_then(Value::as_str)
                    && new_url != original_url
                {
                    return OnRequestOutcome::ScopeViolation {
                        plugin_id: binding.plugin_id,
                        message: format!(
                            "中间件尝试将请求 URL 从 `{original_url}` 改写为 `{new_url}`"
                        ),
                    };
                }
                if let Some(hlist) = nr.get("headers").and_then(Value::as_array) {
                    let parsed = match parse_wire_headers(hlist) {
                        Ok(h) => h,
                        Err(e) => {
                            let msg = format!("中间件 {} 改写请求头失败：{e}", binding.plugin_id);
                            metrics.record_error(msg.clone());
                            if policy == MiddlewareErrorPolicy::FailClosed {
                                return OnRequestOutcome::FailClosed {
                                    plugin_id: binding.plugin_id,
                                    message: msg,
                                };
                            }
                            continue;
                        }
                    };
                    if let Err(e) = check_protected_headers_unchanged(&req.headers, &parsed) {
                        return OnRequestOutcome::ScopeViolation {
                            plugin_id: binding.plugin_id,
                            message: e,
                        };
                    }
                    // 保留原始鉴权头与受保护联邦头，合并中间件输出的其他业务头
                    let mut merged = HeaderMap::new();
                    for (k, v) in &req.headers {
                        if is_sensitive_request_header(k.as_str(), &extra_auth_headers)
                            || is_protected_header(k.as_str())
                        {
                            merged.append(k.clone(), v.clone());
                        }
                    }
                    for (name, bytes) in parsed {
                        if is_sensitive_request_header(&name, &extra_auth_headers)
                            || is_protected_header(&name)
                        {
                            continue;
                        }
                        if let (Ok(n), Ok(v)) = (
                            HeaderName::from_bytes(name.as_bytes()),
                            HeaderValue::from_bytes(&bytes),
                        ) {
                            merged.append(n, v);
                        }
                    }
                    req.headers = merged;
                }
                if let Some(new_h) = nr.get("body").and_then(Value::as_u64) {
                    let new_h = new_h as u32;
                    if new_h != input_handle {
                        let new_body = out.take_body(new_h).unwrap_or_else(Body::empty);
                        match new_body.collect().await {
                            Ok(bytes) if bytes.len() <= MAX_REWRITTEN_REQUEST_BYTES => {
                                req.body = Bytes::from(bytes);
                                if ctx.surface == PipelineSurface::Inference
                                    && !ctx.model_in_path
                                    && let Ok(env) =
                                        serde_json::from_slice::<ModelOnlyEnvelope<'_>>(&req.body)
                                    && let Some(m) = env.model
                                {
                                    ctx.model = Some(m.into_owned());
                                }
                            }
                            Ok(bytes) => {
                                let msg = format!(
                                    "中间件 {} 改写后的请求体 {} 字节超过上限",
                                    binding.plugin_id,
                                    bytes.len()
                                );
                                metrics.record_error(msg.clone());
                                if policy == MiddlewareErrorPolicy::FailClosed {
                                    return OnRequestOutcome::FailClosed {
                                        plugin_id: binding.plugin_id,
                                        message: msg,
                                    };
                                }
                                continue;
                            }
                            Err(e) => {
                                let msg =
                                    format!("读取中间件 {} 新请求体失败：{e}", binding.plugin_id);
                                metrics.record_error(msg.clone());
                                if policy == MiddlewareErrorPolicy::FailClosed {
                                    return OnRequestOutcome::FailClosed {
                                        plugin_id: binding.plugin_id,
                                        message: msg,
                                    };
                                }
                                continue;
                            }
                        }
                    }
                }
            }

            ctx.trace_ids.push(binding.plugin_id.clone());
            passed.push(PassedMiddleware {
                plugin_id: binding.plugin_id,
                on_error: policy,
                timeout_ms: binding.timeout_ms,
                plugin,
                metrics,
            });
        }

        OnRequestOutcome::Continue { req, ctx, passed }
    }

    /// 逆序执行 `on-response` 链（`Mk → … → M2 → M1`），支持 `BodyHandle` 零拷贝透传与管道串联。
    pub(crate) async fn run_on_response(
        &self,
        mut resp: PipelineResponse,
        ctx: &MiddlewareContext,
        passed: Vec<PassedMiddleware>,
    ) -> PipelineResponse {
        if passed.is_empty() {
            return resp;
        }
        let wire_ctx = ctx.to_wire();
        for mw in passed.into_iter().rev() {
            let body_backup = resp.body.try_clone_bytes();
            let orig_headers = resp.headers.clone();
            let orig_status = resp.status;
            let wire_headers = header_map_to_wire(&resp.headers, false, &[]);
            let call_ctx =
                CallContext::host().with_budget(Duration::from_millis(mw.timeout_ms.max(1)));
            let mut input_handle = 0u32;
            let status_u16 = resp.status.as_u16();
            let ctx_clone = wire_ctx.clone();
            let body_in = std::mem::replace(&mut resp.body, Body::empty());

            let call_res = mw
                .plugin
                .call_with_bodies(&call_ctx, "middleware", "on-response", vec![body_in], |h| {
                    input_handle = h[0];
                    serde_json::to_vec(&json!({
                        "ctx": ctx_clone,
                        "resp": {
                            "status": status_u16,
                            "headers": wire_headers,
                            "body": h[0],
                        }
                    }))
                    .unwrap_or_default()
                })
                .await;

            let mut out = match call_res {
                Ok(out) => out,
                Err(e) => {
                    let msg = format!("中间件 {} on-response 失败：{e}", mw.plugin_id);
                    mw.metrics.record_error(msg.clone());
                    if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                        return fail_closed_response(&mw.plugin_id, &msg);
                    }
                    tracing::warn!(plugin = %mw.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-response");
                    resp.status = orig_status;
                    resp.headers = orig_headers;
                    if let Some(b) = body_backup {
                        resp.body = b;
                    }
                    continue;
                }
            };

            let val = match unwrap_result(out.value.take().unwrap_or(Value::Null)) {
                Ok(v) => v,
                Err(e) => {
                    let msg = format!("中间件 {} on-response 返回错误：{e}", mw.plugin_id);
                    mw.metrics.record_error(msg.clone());
                    if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                        return fail_closed_response(&mw.plugin_id, &msg);
                    }
                    tracing::warn!(plugin = %mw.plugin_id, error = %e, "fail_open 旁路跳过中间件 on-response");
                    // 插件同步返回 Err 时，若未消费原句柄则尝试取回原流
                    resp.status = orig_status;
                    resp.headers = orig_headers;
                    resp.body = out
                        .take_body(input_handle)
                        .or(body_backup)
                        .unwrap_or_else(Body::empty);
                    continue;
                }
            };

            let next_status = val
                .get("status")
                .and_then(Value::as_u64)
                .and_then(|s| StatusCode::from_u16(s as u16).ok())
                .unwrap_or(orig_status);

            let parsed_headers = match val.get("headers").and_then(Value::as_array) {
                Some(hlist) => match parse_wire_headers(hlist) {
                    Ok(h) => Some(h),
                    Err(e) => {
                        let msg = format!("中间件 {} on-response 头不合法：{e}", mw.plugin_id);
                        mw.metrics.record_error(msg.clone());
                        if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                            return fail_closed_response(&mw.plugin_id, &msg);
                        }
                        resp.status = orig_status;
                        resp.headers = orig_headers;
                        resp.body = out
                            .take_body(input_handle)
                            .or(body_backup)
                            .unwrap_or_else(Body::empty);
                        continue;
                    }
                },
                None => None,
            };

            if let Some(ref parsed) = parsed_headers
                && let Err(e) = check_protected_headers_unchanged(&orig_headers, parsed)
            {
                mw.metrics.record_error(e.clone());
                if mw.on_error == MiddlewareErrorPolicy::FailClosed {
                    return fail_closed_response(&mw.plugin_id, &e);
                }
                // fail_open 时忽略受保护头的伪造并恢复原响应
                resp.status = orig_status;
                resp.headers = orig_headers;
                resp.body = out
                    .take_body(input_handle)
                    .or(body_backup)
                    .unwrap_or_else(Body::empty);
                continue;
            }

            if let Some(parsed) = parsed_headers {
                let mut next_headers = HeaderMap::new();
                for (name, bytes) in parsed {
                    if is_protected_header(&name) {
                        continue;
                    }
                    if let (Ok(n), Ok(v)) = (
                        HeaderName::from_bytes(name.as_bytes()),
                        HeaderValue::from_bytes(&bytes),
                    ) {
                        next_headers.append(n, v);
                    }
                }
                // 保留宿主受保护响应头（如 x-zenpie-request-id）
                for (k, v) in &orig_headers {
                    if is_protected_header(k.as_str()) {
                        next_headers.append(k.clone(), v.clone());
                    }
                }
                resp.headers = next_headers;
            }

            resp.status = next_status;
            let out_handle = val
                .get("body")
                .and_then(Value::as_u64)
                .map_or(input_handle, |h| h as u32);
            if out_handle == input_handle {
                // 零拷贝直通：直接取回原流，立即释放本次 CallOutput 句柄表
                resp.body = out.take_body(input_handle).unwrap_or_else(Body::empty);
            } else {
                // 管道改写或新体替换：取出新流，并将 CallOutput 压入 hold 维持流式后台泵送直至流结束
                resp.body = out.take_body(out_handle).unwrap_or_else(Body::empty);
                resp.hold.push(out);
            }
        }
        resp
    }
}
