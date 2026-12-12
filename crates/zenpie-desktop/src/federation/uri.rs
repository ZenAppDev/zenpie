//! `zenpie://connect` Docker / remote server pairing URI parser, endpoint derivation,
//! network-zone inference, and secret masking helpers.

use std::net::IpAddr;

use thiserror::Error;
use zenpie_api::NetworkZone;

/// Errors returned when parsing a `zenpie://connect` pairing URI or manual server address.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RemoteUriError {
    /// Input string was blank.
    #[error("请输入远程服务器配对串（zenpie://connect?...）或服务器地址")]
    EmptyInput,
    /// `zenpie://` scheme used an unsupported host/action.
    #[error("不支持的配对链接格式：{0}（应为 zenpie://connect?url=...&key=...）")]
    UnsupportedAction(String),
    /// Pairing URI omitted the `url` parameter.
    #[error("配对串缺少服务器地址参数（url=...）")]
    MissingUrl,
    /// Server URL had an unsupported scheme or malformed host.
    #[error("服务器地址格式不正确：{0}（请使用 http:// 或 https:// 开头）")]
    InvalidServerUrl(String),
}

/// Parsed connection parameters extracted from a `zenpie://connect?...` pairing URI or raw URL.
///
/// Implements a redacted [`std::fmt::Debug`] so secrets never leak into logs.
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedRemoteConnect {
    /// Derived or explicit server slug ID (`[a-z0-9_-]+`, never `"local"`).
    pub id: String,
    /// Human-readable display name (e.g. `"家里 NAS"` or `"192.168.1.50"`).
    pub name: String,
    /// Inferred or explicit network zone (`Local` / `Intranet` / `External`).
    pub zone: NetworkZone,
    /// Normalized admin API base URL (e.g. `http://192.168.1.50:3626`).
    pub admin_url: String,
    /// Normalized AI inference base URL (e.g. `http://192.168.1.50:3625`).
    pub inference_url: String,
    /// Extracted management key (`zp_adm_...`), if present.
    pub admin_key: Option<String>,
    /// Extracted AI invocation key (`zp_sk_...`), if present.
    pub api_key: Option<String>,
    /// Whether `http://` should be permitted for trusted LAN connections.
    pub allow_insecure_http: bool,
    /// Whether the input originated from a `zenpie://connect` pairing URI.
    pub from_pairing_uri: bool,
}

impl std::fmt::Debug for ParsedRemoteConnect {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedRemoteConnect")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("zone", &self.zone)
            .field("admin_url", &self.admin_url)
            .field("inference_url", &self.inference_url)
            .field(
                "admin_key",
                &self.admin_key.as_deref().map(mask_secret_preview),
            )
            .field("api_key", &self.api_key.as_deref().map(mask_secret_preview))
            .field("allow_insecure_http", &self.allow_insecure_http)
            .field("from_pairing_uri", &self.from_pairing_uri)
            .finish()
    }
}

/// Extract a `zenpie://...` URI token even if the user copied a surrounding `docker logs` box line,
/// markdown backticks, or quotes.
pub fn extract_pairing_uri_token(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let lower = trimmed.to_ascii_lowercase();
    let start = lower.find("zenpie://")?;
    let tail = &trimmed[start..];
    let end = tail
        .find(|ch: char| {
            ch.is_whitespace()
                || matches!(
                    ch,
                    '"' | '\'' | '`' | '<' | '>' | '│' | '║' | '|' | '）' | ')'
                )
        })
        .unwrap_or(tail.len());
    let candidate = &tail[..end];
    (candidate.len() > "zenpie://".len()).then_some(candidate)
}

/// Returns `true` when `input` contains a recognizable `zenpie://connect` (or `zenpie://pair`) URI.
pub fn looks_like_pairing_uri(input: &str) -> bool {
    let Some(token) = extract_pairing_uri_token(input) else {
        return false;
    };
    let rest = &token["zenpie://".len()..];
    let action_end = rest.find(['?', '/']).unwrap_or(rest.len());
    let action = &rest[..action_end];
    action.eq_ignore_ascii_case("connect") || action.eq_ignore_ascii_case("pair")
}

/// Format a secret key as a compact non-reversible preview (e.g. `zp_adm_••••9f2a`).
pub fn mask_secret_preview(secret: &str) -> String {
    let s = secret.trim();
    if s.is_empty() {
        return String::new();
    }
    for prefix in ["zp_adm_", "zp_sk_"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            let tail: String = rest
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            if tail.is_empty() {
                return format!("{prefix}••••");
            }
            return format!("{prefix}••••{tail}");
        }
    }
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= 6 {
        return "••••••".into();
    }
    let head: String = chars[..2].iter().collect();
    let tail: String = chars[chars.len() - 3..].iter().collect();
    format!("{head}••••{tail}")
}

/// Normalize an arbitrary display name or host into a valid `[a-z0-9_-]+` server identifier
/// (guaranteed non-empty and never `"local"`).
pub fn sanitize_server_id(raw: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if matches!(ch, '-' | '_' | '.' | ':') && !out.is_empty() && !prev_sep {
            out.push('-');
            prev_sep = true;
        }
    }
    while out.ends_with('-') || out.ends_with('_') {
        out.pop();
    }
    if out.is_empty() || out == "local" {
        let hash = raw.bytes().fold(0x811c_9dc5_u32, |acc, b| {
            (acc ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
        format!("remote-{:04x}", hash & 0xFFFF)
    } else {
        if out.len() > 36 {
            out.truncate(36);
            while out.ends_with('-') || out.ends_with('_') {
                out.pop();
            }
        }
        out
    }
}

/// Percent-decode a query key or value (`%XX` and `+` -> space).
pub fn percent_decode(raw: &str) -> String {
    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            b'%' if i + 2 < bytes.len() => {
                let hi = (bytes[i + 1] as char).to_digit(16);
                let lo = (bytes[i + 2] as char).to_digit(16);
                if let (Some(h), Some(l)) = (hi, lo) {
                    out.push(((h << 4) | l) as u8);
                    i += 3;
                } else {
                    out.push(bytes[i]);
                    i += 1;
                }
            }
            b => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SplitHttpUrl {
    scheme: String,
    host: String,
    bracketed_host: String,
    port: Option<u16>,
    path: String,
}

impl SplitHttpUrl {
    fn format_with_port(&self, port: Option<u16>) -> String {
        let port_part = port.map(|p| format!(":{p}")).unwrap_or_default();
        format!(
            "{}://{}{}{}",
            self.scheme, self.bracketed_host, port_part, self.path
        )
    }
}

fn parse_http_url(raw: &str) -> Result<SplitHttpUrl, RemoteUriError> {
    let trimmed = raw
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`'))
        .trim();
    if trimmed.is_empty() {
        return Err(RemoteUriError::EmptyInput);
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let (scheme_raw, after_scheme) = with_scheme
        .split_once("://")
        .ok_or_else(|| RemoteUriError::InvalidServerUrl(trimmed.into()))?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(RemoteUriError::InvalidServerUrl(trimmed.into()));
    }
    let (authority, path_raw) = match after_scheme.find(['/', '?', '#']) {
        Some(idx) => {
            let p = &after_scheme[idx..];
            let p_clean = p.split(['?', '#']).next().unwrap_or("");
            (&after_scheme[..idx], p_clean.trim_end_matches('/'))
        }
        None => (after_scheme, ""),
    };
    if authority.is_empty() {
        return Err(RemoteUriError::InvalidServerUrl(trimmed.into()));
    }
    // Strip optional userinfo@ if present
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);

    let (host, bracketed_host, port) = if let Some(rest) = host_port.strip_prefix('[') {
        let (v6, after_v6) = rest
            .split_once(']')
            .ok_or_else(|| RemoteUriError::InvalidServerUrl(trimmed.into()))?;
        if v6.is_empty() {
            return Err(RemoteUriError::InvalidServerUrl(trimmed.into()));
        }
        let port = if let Some(p_str) = after_v6.strip_prefix(':') {
            Some(
                p_str
                    .parse::<u16>()
                    .map_err(|_| RemoteUriError::InvalidServerUrl(trimmed.into()))?,
            )
        } else if after_v6.is_empty() {
            None
        } else {
            return Err(RemoteUriError::InvalidServerUrl(trimmed.into()));
        };
        (v6.to_string(), format!("[{v6}]"), port)
    } else if let Some((h, p_str)) = host_port.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return Err(RemoteUriError::InvalidServerUrl(trimmed.into()));
        }
        let p = p_str
            .parse::<u16>()
            .map_err(|_| RemoteUriError::InvalidServerUrl(trimmed.into()))?;
        (h.to_string(), h.to_string(), Some(p))
    } else {
        (host_port.to_string(), host_port.to_string(), None)
    };

    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(RemoteUriError::InvalidServerUrl(trimmed.into()));
    }

    let path = if path_raw.is_empty() {
        String::new()
    } else {
        path_raw.to_string()
    };

    Ok(SplitHttpUrl {
        scheme,
        host,
        bracketed_host,
        port,
        path,
    })
}

/// Infer [`NetworkZone`] (`Local` / `Intranet` / `External`) from a server URL's host.
pub fn infer_network_zone(url: &str) -> NetworkZone {
    let Ok(parsed) = parse_http_url(url) else {
        return NetworkZone::External;
    };
    NetworkZone::classify_host(&parsed.host)
}

fn parse_zone_param(raw: &str) -> Option<NetworkZone> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "local" => Some(NetworkZone::Local),
        "intranet" | "lan" => Some(NetworkZone::Intranet),
        "external" | "wan" | "public" => Some(NetworkZone::External),
        _ => None,
    }
}

/// Derive `(admin_url, inference_url)` from a single primary URL and optional explicit overrides.
pub fn derive_endpoints(
    primary_url: &str,
    explicit_admin: Option<&str>,
    explicit_inference: Option<&str>,
) -> Result<(String, String), RemoteUriError> {
    let base = parse_http_url(primary_url)?;
    let (default_admin, default_inference) = match base.port {
        Some(3626) => (
            base.format_with_port(Some(3626)),
            base.format_with_port(Some(3625)),
        ),
        Some(3625) => (
            base.format_with_port(Some(3626)),
            base.format_with_port(Some(3625)),
        ),
        Some(port) => {
            let full = base.format_with_port(Some(port));
            (full.clone(), full)
        }
        None => {
            // Bare host without port: if plain IP / LAN hostname, default to `:3626` / `:3625`;
            // if HTTPS domain (typical reverse proxy), preserve clean portless URL.
            if base.scheme == "http" && base.path.is_empty() {
                (
                    base.format_with_port(Some(3626)),
                    base.format_with_port(Some(3625)),
                )
            } else {
                let full = base.format_with_port(None);
                (full.clone(), full)
            }
        }
    };

    let admin_url = match explicit_admin.map(str::trim).filter(|s| !s.is_empty()) {
        Some(adm) => {
            let p = parse_http_url(adm)?;
            p.format_with_port(p.port)
        }
        None => default_admin,
    };
    let inference_url = match explicit_inference.map(str::trim).filter(|s| !s.is_empty()) {
        Some(inf) => {
            let p = parse_http_url(inf)?;
            p.format_with_port(p.port)
        }
        None => default_inference,
    };
    Ok((admin_url, inference_url))
}

/// Parse a strict `zenpie://connect?url=...&key=...&api_key=...&name=...` pairing URI.
pub fn parse_pairing_uri(raw: &str) -> Result<ParsedRemoteConnect, RemoteUriError> {
    let token = extract_pairing_uri_token(raw).ok_or_else(|| {
        if raw.trim().is_empty() {
            RemoteUriError::EmptyInput
        } else {
            RemoteUriError::UnsupportedAction(raw.trim().to_string())
        }
    })?;
    let after_scheme = &token["zenpie://".len()..];
    let (action_raw, query_raw) = match after_scheme.split_once('?') {
        Some((act, q)) => (act.trim_end_matches('/'), q),
        None => (after_scheme.trim_end_matches('/'), ""),
    };
    if !action_raw.eq_ignore_ascii_case("connect") && !action_raw.eq_ignore_ascii_case("pair") {
        return Err(RemoteUriError::UnsupportedAction(action_raw.to_string()));
    }
    let query = query_raw.split('#').next().unwrap_or(query_raw);

    let mut url_param: Option<String> = None;
    let mut admin_url_param: Option<String> = None;
    let mut inference_url_param: Option<String> = None;
    let mut key_param: Option<String> = None;
    let mut admin_key_param: Option<String> = None;
    let mut api_key_param: Option<String> = None;
    let mut name_param: Option<String> = None;
    let mut id_param: Option<String> = None;
    let mut zone_param: Option<NetworkZone> = None;
    let mut insecure_param: Option<bool> = None;

    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k_raw, v_raw) = pair.split_once('=').unwrap_or((pair, ""));
        let k = percent_decode(k_raw).trim().to_ascii_lowercase();
        let v = percent_decode(v_raw).trim().to_string();
        if v.is_empty() {
            continue;
        }
        match k.as_str() {
            "url" | "host" | "endpoint" => url_param = Some(v),
            "admin_url" | "admin" => admin_url_param = Some(v),
            "inference_url" | "api_url" | "inference" => inference_url_param = Some(v),
            "key" | "token" => key_param = Some(v),
            "admin_key" => admin_key_param = Some(v),
            "api_key" | "inference_key" => api_key_param = Some(v),
            "name" | "label" => name_param = Some(v),
            "id" => id_param = Some(v),
            "zone" => zone_param = parse_zone_param(&v),
            "insecure" | "allow_insecure_http" => {
                insecure_param = Some(matches!(
                    v.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                ));
            }
            _ => {}
        }
    }

    let primary = url_param
        .as_deref()
        .or(admin_url_param.as_deref())
        .or(inference_url_param.as_deref())
        .ok_or(RemoteUriError::MissingUrl)?;

    let (admin_url, inference_url) = derive_endpoints(
        primary,
        admin_url_param.as_deref(),
        inference_url_param.as_deref(),
    )?;
    let parsed_host = parse_http_url(&admin_url)?.host;
    let zone = zone_param.unwrap_or_else(|| NetworkZone::classify_host(&parsed_host));

    // Classify `key=` cleanly: `zp_sk_...` without explicit `api_key=` is an AI invocation key;
    // otherwise `admin_key=` or `key=` is the management key (`X-Zenpie-Admin-Key`).
    let (admin_key, api_key) = match (admin_key_param, key_param, api_key_param) {
        (Some(adm), _, api) => (Some(adm), api),
        (None, Some(k), None) if k.starts_with("zp_sk_") => (None, Some(k)),
        (None, Some(k), api) => (Some(k), api),
        (None, None, api) => (None, api),
    };

    let name = name_param
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| parsed_host.clone());
    let id = match id_param {
        Some(explicit) if !explicit.trim().is_empty() => sanitize_server_id(&explicit),
        _ => sanitize_server_id(if name != parsed_host {
            &name
        } else {
            &parsed_host
        }),
    };
    let is_http = admin_url.starts_with("http://") || inference_url.starts_with("http://");
    let allow_insecure_http = insecure_param.unwrap_or(is_http && zone != NetworkZone::External);

    Ok(ParsedRemoteConnect {
        id,
        name,
        zone,
        admin_url,
        inference_url,
        admin_key,
        api_key,
        allow_insecure_http,
        from_pairing_uri: true,
    })
}

/// Parse either a `zenpie://connect?...` pairing URI OR a manual `http(s)://host[:port]` / bare `host[:port]` address.
pub fn parse_connect_input(raw: &str) -> Result<ParsedRemoteConnect, RemoteUriError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(RemoteUriError::EmptyInput);
    }
    if extract_pairing_uri_token(trimmed).is_some()
        || trimmed.to_ascii_lowercase().starts_with("zenpie://")
    {
        return parse_pairing_uri(trimmed);
    }
    let cleaned = extract_address_candidate(trimmed);
    let (admin_url, inference_url) = derive_endpoints(&cleaned, None, None)?;
    let parsed_host = parse_http_url(&admin_url)?.host;
    let zone = NetworkZone::classify_host(&parsed_host);
    let is_http = admin_url.starts_with("http://");
    Ok(ParsedRemoteConnect {
        id: sanitize_server_id(&parsed_host),
        name: parsed_host,
        zone,
        admin_url,
        inference_url,
        admin_key: None,
        api_key: None,
        allow_insecure_http: is_http && zone != NetworkZone::External,
        from_pairing_uri: false,
    })
}

fn extract_address_candidate(raw: &str) -> String {
    for line in raw.lines() {
        let stripped = line
            .trim()
            .trim_matches(|c| matches!(c, '│' | '║' | '|' | '"' | '\'' | '`'))
            .trim();
        if stripped.is_empty() {
            continue;
        }
        for tok in stripped.split_whitespace() {
            let clean_tok = tok.trim_matches(|c| matches!(c, '"' | '\'' | '`' | ',' | ';'));
            if clean_tok.contains("://")
                || clean_tok.parse::<IpAddr>().is_ok()
                || clean_tok.contains(':')
                || clean_tok.contains('.')
            {
                return clean_tok.to_string();
            }
        }
        return stripped.to_string();
    }
    raw.trim().to_string()
}

/// 根据桌面端实际连通的 `admin_url` 与服务器自报的 `inference_addr` 解析可达的 AI 接口地址。
///
/// Docker 容器内 `inference_addr` 常为 `0.0.0.0:3625` 或 `127.0.0.1:3625`，直接回传给远程桌面端无法连接；
/// 此处保留 `admin_url` 的真实可达主机名，并结合上报端口（当 `admin_url` 显式携带端口时）合成可达 URL。
pub fn resolve_reachable_inference_url(admin_url: &str, reported_inference_addr: &str) -> String {
    let (normalized_admin, derived_inf) = derive_endpoints(admin_url, None, None)
        .unwrap_or_else(|_| (admin_url.to_string(), admin_url.to_string()));
    let reported = reported_inference_addr.trim().trim_end_matches('/');
    if reported.is_empty() {
        return derived_inf;
    }

    if (reported.starts_with("http://") || reported.starts_with("https://"))
        && !reported.contains("://0.0.0.0")
        && !reported.contains("://[")
        && (!reported.contains("://127.0.0.1") || normalized_admin.contains("://127.0.0.1"))
        && (!reported.contains("://localhost") || normalized_admin.contains("://localhost"))
    {
        return reported.to_string();
    }

    // 提取上报地址中的端口号（例如 `0.0.0.0:3625` -> `3625`），仅在 `admin_url` 带显式端口时替换端口。
    let reported_port = reported
        .rsplit_once(':')
        .and_then(|(_, p)| p.parse::<u16>().ok());
    if let Some(port) = reported_port
        && let Some((scheme, rest)) = normalized_admin.split_once("://")
    {
        let authority = rest.split('/').next().unwrap_or(rest);
        if let Some((host, admin_port_str)) = authority.rsplit_once(':')
            && !host.is_empty()
            && !admin_port_str.contains(']')
            && admin_port_str.parse::<u16>().is_ok()
        {
            return format!("{scheme}://{host}:{port}");
        }
    }
    derived_inf
}

/// 生成供命令面板 `⌘K` 与状态提示使用的脱敏摘要（绝不输出明文密钥）。
pub fn pairing_preview_label(raw: &str) -> Option<String> {
    let parsed = parse_pairing_uri(raw).ok()?;
    let key_badge = parsed
        .admin_key
        .as_deref()
        .or(parsed.api_key.as_deref())
        .map(mask_secret_preview)
        .unwrap_or_else(|| "无密钥".to_string());
    Some(format!("{}（{}）", parsed.name, key_badge))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_full_docker_pairing_uri_with_utf8_name_and_derives_ports() {
        let uri = "zenpie://connect?url=http%3A%2F%2F192.168.1.50%3A3626&key=zp_adm_secret1234&api_key=zp_sk_call5678&name=%E5%AE%B6%E9%87%8C+NAS";
        assert!(looks_like_pairing_uri(uri));
        let parsed = parse_connect_input(uri).expect("valid pairing uri");
        assert!(parsed.from_pairing_uri);
        assert_eq!(parsed.name, "家里 NAS");
        assert_eq!(parsed.id, "nas");
        assert_eq!(parsed.zone, NetworkZone::Intranet);
        assert_eq!(parsed.admin_url, "http://192.168.1.50:3626");
        assert_eq!(parsed.inference_url, "http://192.168.1.50:3625");
        assert_eq!(parsed.admin_key.as_deref(), Some("zp_adm_secret1234"));
        assert_eq!(parsed.api_key.as_deref(), Some("zp_sk_call5678"));
        assert!(parsed.allow_insecure_http);

        // Debug output MUST redact both secrets!
        let dbg = format!("{parsed:?}");
        assert!(!dbg.contains("zp_adm_secret1234"));
        assert!(!dbg.contains("zp_sk_call5678"));
        assert!(dbg.contains("zp_adm_••••1234"));
    }

    #[test]
    fn extracts_pairing_uri_directly_from_docker_logs_box_line_or_backticks() {
        let log_line = "│ 配对串: `zenpie://connect?url=https://ai.example.com&key=zp_adm_9988aabb&id=cloud-hk` │";
        assert!(looks_like_pairing_uri(log_line));
        let parsed = parse_connect_input(log_line).expect("extract from log box");
        assert_eq!(parsed.id, "cloud-hk");
        assert_eq!(parsed.zone, NetworkZone::External);
        assert_eq!(parsed.admin_url, "https://ai.example.com");
        assert_eq!(parsed.inference_url, "https://ai.example.com");
        assert_eq!(parsed.admin_key.as_deref(), Some("zp_adm_9988aabb"));
        assert!(!parsed.allow_insecure_http);
    }

    #[test]
    fn parses_manual_lan_ipv4_ipv6_and_tailscale_addresses() {
        let lan = parse_connect_input("10.0.0.12:3626").expect("bare lan host:port");
        assert!(!lan.from_pairing_uri);
        assert_eq!(lan.admin_url, "http://10.0.0.12:3626");
        assert_eq!(lan.inference_url, "http://10.0.0.12:3625");
        assert_eq!(lan.zone, NetworkZone::Intranet);
        assert!(lan.allow_insecure_http);

        let ts = parse_connect_input("http://100.88.1.9").expect("tailscale cgnat");
        assert_eq!(ts.zone, NetworkZone::Intranet);
        assert_eq!(ts.admin_url, "http://100.88.1.9:3626");
        assert_eq!(ts.inference_url, "http://100.88.1.9:3625");

        let v6 = parse_connect_input("http://[fd12:3456::1]:3626").expect("ipv6 ula");
        assert_eq!(v6.zone, NetworkZone::Intranet);
        assert_eq!(v6.admin_url, "http://[fd12:3456::1]:3626");
        assert_eq!(v6.inference_url, "http://[fd12:3456::1]:3625");
    }

    #[test]
    fn rejects_invalid_uris_and_prevents_local_id_collision() {
        assert_eq!(parse_connect_input("   "), Err(RemoteUriError::EmptyInput));
        assert!(matches!(
            parse_connect_input("zenpie://unknown?url=http://1.2.3.4"),
            Err(RemoteUriError::UnsupportedAction(_))
        ));
        assert_eq!(
            parse_connect_input("zenpie://connect?key=zp_adm_123"),
            Err(RemoteUriError::MissingUrl)
        );
        assert_ne!(sanitize_server_id("local"), "local");
        assert_ne!(sanitize_server_id("!!!"), "");
    }
}
