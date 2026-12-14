//! 将 [`ResolvedProxy`] 应用到 `reqwest::ClientBuilder`，以及真实代理连通性测试。

use std::time::{Duration, Instant};

use super::detect::url_bypassed_by_no_proxy;
use super::{
    NetworkConfig, ProxyError, ProxyKind, ProxyMode, ProxyTarget, ProxyTestResult, ResolvedProxy,
    clean_opt, normalize_no_proxy, resolve_proxy, validate_proxy_url,
};

/// 将 [`ResolvedProxy`] 严格应用到 `reqwest::ClientBuilder`（遇到非法代理 URL 返回 [`ProxyError`]）。
///
/// 返回 `(builder, has_effective_proxy)`：调用方据此决定是否绕过直连 SSRF `PublicDns` 校验。
pub fn try_apply_proxy_to_reqwest(
    builder: reqwest::ClientBuilder,
    resolved: &ResolvedProxy,
) -> Result<(reqwest::ClientBuilder, bool), ProxyError> {
    // 总是先关闭 reqwest 隐式环境变量探测，确保 ResolvedProxy 是唯一生效真源。
    let mut builder = builder.no_proxy();
    if !resolved.has_proxy() {
        return Ok((builder, false));
    }
    let make_no_proxy = || {
        resolved
            .no_proxy
            .as_deref()
            .and_then(reqwest::NoProxy::from_string)
    };
    let mut applied = false;
    if let Some(url) = &resolved.http {
        let p = validate_proxy_url(url, ProxyKind::Http)?;
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if let Some(url) = &resolved.https {
        let p = validate_proxy_url(url, ProxyKind::Https)?;
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if let Some(url) = &resolved.all {
        let p = validate_proxy_url(url, ProxyKind::All)?;
        if resolved.http.is_none() || resolved.https.is_none() {
            builder = builder.proxy(p.no_proxy(make_no_proxy()));
            applied = true;
        }
    }
    Ok((builder, applied))
}

/// 将 [`ResolvedProxy`] 应用到 `reqwest::ClientBuilder`（遇到单条非法 URL 跳过而非失败）。
///
/// 返回 `(builder, has_effective_proxy)`。
pub fn apply_proxy_to_reqwest(
    builder: reqwest::ClientBuilder,
    resolved: &ResolvedProxy,
) -> (reqwest::ClientBuilder, bool) {
    let mut builder = builder.no_proxy();
    if !resolved.has_proxy() {
        return (builder, false);
    }
    let make_no_proxy = || {
        resolved
            .no_proxy
            .as_deref()
            .and_then(reqwest::NoProxy::from_string)
    };
    let mut applied = false;
    if let Some(url) = &resolved.http
        && let Ok(p) = reqwest::Proxy::http(url)
    {
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if let Some(url) = &resolved.https
        && let Ok(p) = reqwest::Proxy::https(url)
    {
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    if (resolved.http.is_none() || resolved.https.is_none())
        && let Some(url) = &resolved.all
        && let Ok(p) = reqwest::Proxy::all(url)
    {
        builder = builder.proxy(p.no_proxy(make_no_proxy()));
        applied = true;
    }
    (builder, applied)
}

/// 使用指定 [`NetworkConfig`] 探测目标 URL 连通性，返回状态码、延迟与针对该 URL 实际生效的脱敏代理摘要。
pub async fn test_proxy_connectivity(
    cfg: &NetworkConfig,
    test_url: &str,
) -> Result<ProxyTestResult, String> {
    test_proxy_connectivity_with_fallback(cfg, None, test_url).await
}

/// 使用指定 [`NetworkConfig`] 与可选兜底单代理地址探测目标 URL 连通性。
///
/// - 严格拒绝 HTTP `407`（代理鉴权失败）与 `5xx`（代理或目标网关故障），避免误报绿色连通；
/// - `Custom` 模式下若未配置任何代理、仅配置了与 `test_url` 协议不匹配的代理（例如仅配 `http_proxy` 却测试 `https://`），
///   或 `test_url` 命中 `no_proxy` 绕过规则，均直接返回明确错误说明，绝不静默直连误报成功；
/// - 返回的 `effective_proxy` 精确反映 `test_url` 协议实际命中的脱敏代理地址。
pub async fn test_proxy_connectivity_with_fallback(
    cfg: &NetworkConfig,
    fallback_single_url: Option<&str>,
    test_url: &str,
) -> Result<ProxyTestResult, String> {
    let resolved = resolve_proxy(cfg, fallback_single_url);
    probe_resolved_proxy(&resolved, test_url).await
}

/// 针对单个代理目标或临时代理 URL 探测目标地址连通性（用于多代理表逐行测试）。
///
/// 优先级：`ad_hoc_url`（若非空）> `target`（若提供）> `cfg` 默认解析结果。
pub async fn test_proxy_target_connectivity(
    cfg: &NetworkConfig,
    target: Option<&ProxyTarget>,
    ad_hoc_url: Option<&str>,
    test_url: &str,
) -> Result<ProxyTestResult, String> {
    let norm = cfg.normalized();
    let resolved = if let Some(url) = clean_opt(ad_hoc_url) {
        validate_proxy_url(&url, ProxyKind::All).map_err(|e| e.to_string())?;
        ResolvedProxy {
            mode: ProxyMode::Custom,
            source: "custom".into(),
            http: None,
            https: None,
            all: Some(url),
            no_proxy: normalize_no_proxy(clean_opt(Some(&norm.no_proxy)).as_deref(), None),
        }
    } else if let Some(target) = target {
        let target = target.normalized();
        if let ProxyTarget::Profile(id) = &target
            && norm.find_profile(id).is_none()
        {
            return Err(format!("代理配置 `{id}` 不存在，请先添加或保存该条目"));
        }
        norm.resolve_target(&target)
    } else {
        resolve_proxy(&norm, None)
    };
    probe_resolved_proxy(&resolved, test_url).await
}

async fn probe_resolved_proxy(
    resolved: &ResolvedProxy,
    test_url: &str,
) -> Result<ProxyTestResult, String> {
    let trimmed = test_url.trim();
    if !(trimmed.starts_with("http://") || trimmed.starts_with("https://")) {
        return Err("测试地址必须以 http:// 或 https:// 开头".into());
    }
    let parsed_url =
        reqwest::Url::parse(trimmed).map_err(|e| format!("测试地址格式不合法：{e}"))?;
    if !parsed_url.host_str().is_some_and(|h| !h.is_empty()) {
        return Err("测试地址缺少有效主机名".into());
    }
    if resolved.mode == ProxyMode::Custom {
        if !resolved.has_proxy() {
            return Err(
                "自定义代理模式下未填写任何代理地址，请配置 HTTP / HTTPS / 全局代理后再测试".into(),
            );
        }
        let scheme_matched = match parsed_url.scheme() {
            "https" => resolved.https.as_deref().or(resolved.all.as_deref()),
            "http" => resolved.http.as_deref().or(resolved.all.as_deref()),
            _ => None,
        };
        if scheme_matched.is_none() {
            if parsed_url.scheme() == "https" && resolved.http.is_some() {
                return Err(
                    "当前仅配置了 http_proxy，不会代理由 https:// 开头的测试地址；请补充 https_proxy / all_proxy，或改用 http:// 测试地址"
                        .into(),
                );
            }
            if parsed_url.scheme() == "http" && resolved.https.is_some() {
                return Err(
                    "当前仅配置了 https_proxy，不会代理由 http:// 开头的测试地址；请补充 http_proxy / all_proxy，或改用 https:// 测试地址"
                        .into(),
                );
            }
            return Err(format!(
                "当前自定义代理未覆盖 {}:// 协议，请补充对应代理或全局 all_proxy",
                parsed_url.scheme()
            ));
        }
        if url_bypassed_by_no_proxy(resolved.no_proxy.as_deref(), &parsed_url) {
            return Err(format!(
                "测试地址 {} 命中了 no_proxy 绕过规则，实际会直连而不经过自定义代理；请更换非绕过测试地址或调整 no_proxy",
                parsed_url.host_str().unwrap_or(trimmed)
            ));
        }
    }

    let tls =
        crate::tls::client_config(true, &[], false).map_err(|e| format!("TLS 初始化失败：{e}"))?;
    let builder = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(12))
        .user_agent(format!("zenpie-net-test/{}", env!("CARGO_PKG_VERSION")));
    let (builder, _) = try_apply_proxy_to_reqwest(builder, resolved).map_err(|e| e.to_string())?;
    let client = builder
        .build()
        .map_err(|e| format!("构造测试客户端失败：{e}"))?;

    let started = Instant::now();
    let resp = client
        .get(trimmed)
        .send()
        .await
        .map_err(|e| format!("连接测试地址失败：{e}"))?;
    let latency_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    let status = resp.status().as_u16();
    if status == 407 {
        return Err("代理鉴权失败 (HTTP 407)，请检查代理用户名与密码".into());
    }
    if status >= 500 {
        return Err(format!("代理或目标服务异常 (HTTP {status})"));
    }
    Ok(ProxyTestResult {
        test_url: trimmed.to_string(),
        status,
        latency_ms,
        mode: resolved.mode,
        source: resolved.source.clone(),
        effective_proxy: resolved.effective_proxy_for_url(trimmed),
    })
}
