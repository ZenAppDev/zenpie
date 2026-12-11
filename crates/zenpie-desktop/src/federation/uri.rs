//! `zenpie://connect?...` 远程服务器一键配对串解析器、安全域推导与密钥脱敏辅助函数。

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use thiserror::Error;
use zenpie_api::NetworkZone;

/// 解析 `zenpie://connect?...` 配对串时返回的明确错误。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PairingUriError {
    /// 输入为空。
    #[error("请输入远程服务器配对串（zenpie://connect?...）")]
    EmptyInput,
    /// 不支持的 `zenpie://` 动作。
    #[error("不支持的配对链接格式：{0}（应为 zenpie://connect?url=...&key=...）")]
    UnsupportedAction(String),
    /// 缺少服务器地址参数。
    #[error("配对串缺少服务器地址参数（url=...）")]
    MissingUrl,
    /// 服务器 URL 格式不正确。
    #[error("服务器地址格式不正确：{0}（请使用 http:// 或 https:// 开头）")]
    InvalidServerUrl(String),
}

/// 从 `zenpie://connect?...` 解析出的远程节点连接参数。
///
/// 自定义 `Debug` 会对全部密钥做脱敏掩码，确保明文密钥绝不进入日志。
#[derive(Clone, PartialEq, Eq)]
pub struct ParsedPairingUri {
    /// 规范化节点短标识（仅限小写字母、数字、`-` 与 `_`，绝不为 `"local"`）。
    pub id: String,
    /// 展示名（如 `"docker-hk"` 或 `"192.168.1.50"`）。
    pub name: String,
    /// 推断或显式指定的安全域。
    pub zone: NetworkZone,
    /// 规范化管理面基础地址（默认端口 `:3626`）。
    pub admin_url: String,
    /// 规范化推理面基础地址（默认端口 `:3625`）。
    pub inference_url: String,
    /// 解析出的管理密钥（`zpa_...` / `zp_adm_...`）。
    pub admin_key: Option<String>,
    /// 解析出的推理调用密钥（`zpk_...` / `zp_sk_...`）。
    pub api_key: Option<String>,
    /// 内网/本机 `http://` 是否允许明文接入。
    pub allow_insecure_http: bool,
}

impl std::fmt::Debug for ParsedPairingUri {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ParsedPairingUri")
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
            .finish()
    }
}

/// 从整段输出（包括 `docker logs` 边框线、Markdown 反引号或引号）中提取 `zenpie://...` 链接。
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

/// 判断文本中是否包含可识别的 `zenpie://connect` 或 `zenpie://pair` 配对串。
pub fn looks_like_pairing_uri(input: &str) -> bool {
    let Some(token) = extract_pairing_uri_token(input) else {
        return false;
    };
    let rest = &token["zenpie://".len()..];
    let action_end = rest.find(['?', '/']).unwrap_or(rest.len());
    let action = &rest[..action_end];
    action.eq_ignore_ascii_case("connect") || action.eq_ignore_ascii_case("pair")
}

/// 将密钥格式化为不可逆掩码摘要（例如 `zpa_••••9f2a`），禁止回显完整明文。
pub fn mask_secret_preview(secret: &str) -> String {
    let s = secret.trim();
    if s.is_empty() {
        return String::new();
    }
    for prefix in ["zpa_", "zpk_", "zp_adm_", "zp_sk_"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            let tail: String = rest
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
            return if tail.is_empty() {
                format!("{prefix}••••")
            } else {
                format!("{prefix}••••{tail}")
            };
        }
    }
    let tail: String = s
        .chars()
        .rev()
        .take(4)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect();
    if s.chars().count() <= 4 {
        "••••".to_string()
    } else {
        format!("••••{tail}")
    }
}

fn percent_decode(raw: &str) -> String {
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
                let hex = |b: u8| match b {
                    b'0'..=b'9' => Some(b - b'0'),
                    b'a'..=b'f' => Some(b - b'a' + 10),
                    b'A'..=b'F' => Some(b - b'A' + 10),
                    _ => None,
                };
                if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                    out.push((h << 4) | l);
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

#[derive(Debug, Clone)]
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

fn parse_http_url(raw: &str) -> Result<SplitHttpUrl, PairingUriError> {
    let trimmed = raw
        .trim()
        .trim_matches(|c| matches!(c, '"' | '\'' | '`'))
        .trim();
    if trimmed.is_empty() {
        return Err(PairingUriError::EmptyInput);
    }
    let with_scheme = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let (scheme_raw, after_scheme) = with_scheme
        .split_once("://")
        .ok_or_else(|| PairingUriError::InvalidServerUrl(trimmed.into()))?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(PairingUriError::InvalidServerUrl(trimmed.into()));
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
        return Err(PairingUriError::InvalidServerUrl(trimmed.into()));
    }
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, hp)| hp);
    let (host, bracketed_host, port) = if let Some(rest) = host_port.strip_prefix('[') {
        let (v6, after_v6) = rest
            .split_once(']')
            .ok_or_else(|| PairingUriError::InvalidServerUrl(trimmed.into()))?;
        if v6.is_empty() {
            return Err(PairingUriError::InvalidServerUrl(trimmed.into()));
        }
        let port = if let Some(p_str) = after_v6.strip_prefix(':') {
            Some(
                p_str
                    .parse::<u16>()
                    .map_err(|_| PairingUriError::InvalidServerUrl(trimmed.into()))?,
            )
        } else if after_v6.is_empty() {
            None
        } else {
            return Err(PairingUriError::InvalidServerUrl(trimmed.into()));
        };
        (v6.to_string(), format!("[{v6}]"), port)
    } else if let Some((h, p_str)) = host_port.rsplit_once(':') {
        if h.is_empty() || h.contains(':') {
            return Err(PairingUriError::InvalidServerUrl(trimmed.into()));
        }
        let p = p_str
            .parse::<u16>()
            .map_err(|_| PairingUriError::InvalidServerUrl(trimmed.into()))?;
        (h.to_string(), h.to_string(), Some(p))
    } else {
        (host_port.to_string(), host_port.to_string(), None)
    };
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(PairingUriError::InvalidServerUrl(trimmed.into()));
    }
    Ok(SplitHttpUrl {
        scheme,
        host,
        bracketed_host,
        port,
        path: path_raw.to_string(),
    })
}

fn classify_ipv4_zone(v4: Ipv4Addr) -> NetworkZone {
    if v4.is_loopback() {
        NetworkZone::Local
    } else if v4.is_private()
        || v4.is_link_local()
        || (v4.octets()[0] == 100 && (64..=127).contains(&v4.octets()[1]))
    {
        NetworkZone::Intranet
    } else {
        NetworkZone::External
    }
}

fn classify_ipv6_zone(v6: Ipv6Addr) -> NetworkZone {
    if v6.is_loopback() {
        NetworkZone::Local
    } else if v6.is_unique_local() || v6.is_unicast_link_local() {
        NetworkZone::Intranet
    } else {
        NetworkZone::External
    }
}

/// 根据主机名/IP 自动推断安全域（`Local` / `Intranet` / `External`）。
pub fn infer_network_zone(url: &str) -> NetworkZone {
    let Ok(parsed) = parse_http_url(url) else {
        return NetworkZone::External;
    };
    let lower = parsed.host.trim().to_ascii_lowercase();
    if lower == "localhost" || lower.ends_with(".localhost") {
        return NetworkZone::Local;
    }
    if let Ok(ip) = lower.parse::<IpAddr>() {
        return match ip {
            IpAddr::V4(v4) => classify_ipv4_zone(v4),
            IpAddr::V6(v6) => classify_ipv6_zone(v6),
        };
    }
    if lower.ends_with(".local")
        || lower.ends_with(".lan")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
        || lower.ends_with(".ts.net")
        || !lower.contains('.')
    {
        NetworkZone::Intranet
    } else {
        NetworkZone::External
    }
}

fn derive_endpoints(
    primary: &str,
    explicit_admin: Option<&str>,
    explicit_inference: Option<&str>,
) -> Result<(String, String), PairingUriError> {
    let base = parse_http_url(primary)?;
    let admin = match explicit_admin {
        Some(a) => parse_http_url(a)?.format_with_port(parse_http_url(a)?.port),
        None => match base.port {
            Some(3625) => base.format_with_port(Some(3626)),
            Some(p) => base.format_with_port(Some(p)),
            None if base.scheme == "http" => base.format_with_port(Some(3626)),
            None => base.format_with_port(None),
        },
    };
    let inference = match explicit_inference {
        Some(inf) => parse_http_url(inf)?.format_with_port(parse_http_url(inf)?.port),
        None => match base.port {
            Some(3626) | None if base.scheme == "http" => base.format_with_port(Some(3625)),
            Some(3626) => base.format_with_port(Some(3625)),
            Some(p) => base.format_with_port(Some(p)),
            None => base.format_with_port(None),
        },
    };
    Ok((admin, inference))
}

fn parse_zone_param(raw: &str) -> Option<NetworkZone> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "local" | "本机" => Some(NetworkZone::Local),
        "intranet" | "lan" | "内网" => Some(NetworkZone::Intranet),
        "external" | "remote" | "wan" | "远端" => Some(NetworkZone::External),
        _ => None,
    }
}

/// 将任意名称规整为有效的远程节点 ID（仅小写字母、数字、`-` 与 `_`，绝不返回 `"local"`）。
pub fn sanitize_server_id(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if (ch == '-' || ch == '_' || ch == '.' || ch.is_whitespace())
            && !out.is_empty()
            && !prev_dash
        {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() || trimmed == "local" {
        "remote-node".to_string()
    } else {
        trimmed
    }
}

/// 从管理地址与 `/api/v1/status.inference_addr` 解析桌面端真正可达的推理 URL（防止对端返回 `0.0.0.0:3625` 覆盖公网域名/IP）。
pub fn resolve_reachable_inference_url(admin_url: &str, reported_inference: &str) -> String {
    let trimmed = reported_inference.trim().trim_end_matches('/');
    if !trimmed.is_empty()
        && (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && let Ok(parsed) = parse_http_url(trimmed)
        && !matches!(
            parsed.host.as_str(),
            "0.0.0.0" | "127.0.0.1" | "localhost" | "::"
        )
    {
        return trimmed.to_string();
    }
    let port = parse_http_url(trimmed)
        .ok()
        .and_then(|p| p.port)
        .unwrap_or(3625);
    if let Ok(admin) = parse_http_url(admin_url) {
        if admin.scheme == "https" && admin.port.is_none() {
            return format!("https://{}", admin.bracketed_host);
        }
        return format!("{}://{}:{}", admin.scheme, admin.bracketed_host, port);
    }
    trimmed.to_string()
}

/// 解析 `zenpie://connect?url=...&key=...&api_key=...&name=...` 配对链接。
pub fn parse_pairing_uri(raw: &str) -> Result<ParsedPairingUri, PairingUriError> {
    let token = extract_pairing_uri_token(raw).ok_or_else(|| {
        if raw.trim().is_empty() {
            PairingUriError::EmptyInput
        } else {
            PairingUriError::UnsupportedAction(raw.trim().to_string())
        }
    })?;
    let after_scheme = &token["zenpie://".len()..];
    let (action_raw, query_raw) = match after_scheme.split_once('?') {
        Some((act, q)) => (act.trim_end_matches('/'), q),
        None => (after_scheme.trim_end_matches('/'), ""),
    };
    if !action_raw.eq_ignore_ascii_case("connect") && !action_raw.eq_ignore_ascii_case("pair") {
        return Err(PairingUriError::UnsupportedAction(action_raw.to_string()));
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
        .ok_or(PairingUriError::MissingUrl)?;
    let (admin_url, inference_url) = derive_endpoints(
        primary,
        admin_url_param.as_deref(),
        inference_url_param.as_deref(),
    )?;
    let zone = zone_param.unwrap_or_else(|| infer_network_zone(&admin_url));

    let (admin_key, api_key) = match (admin_key_param, key_param, api_key_param) {
        (Some(adm), _, api) => (Some(adm), api),
        (None, Some(k), None) if k.starts_with("zp_sk_") || k.starts_with("zpk_") => {
            (None, Some(k))
        }
        (None, Some(k), api) => (Some(k), api),
        (None, None, api) => (None, api),
    };

    let parsed_host = parse_http_url(&admin_url)?.host;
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

    Ok(ParsedPairingUri {
        id,
        name,
        zone,
        admin_url,
        inference_url,
        admin_key,
        api_key,
        allow_insecure_http,
    })
}

/// 生成供命令行面板 `⌘K` 与状态提示使用的脱敏摘要（绝不输出明文密钥）。
pub fn pairing_preview_label(raw: &str) -> Option<String> {
    let parsed = parse_pairing_uri(raw).ok()?;
    let key_badge = parsed
        .admin_key
        .as_deref()
        .or(parsed.api_key.as_deref())
        .map(mask_secret_preview)
        .unwrap_or_else(|| "无密钥".to_string());
    Some(format!("{} · {}", parsed.name, key_badge))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_pairing_uri_with_encoded_name_and_docker_box_wrapping() {
        let line = "│ 配对码: `zenpie://connect?url=http%3A%2F%2F192.168.1.50%3A3626&key=zpa_admin_demo9f2a&api_key=zpk_api_demo4c1d&name=%E5%AE%B6%E9%87%8C+NAS+%26+GPU` │";
        assert!(looks_like_pairing_uri(line));
        let parsed = parse_pairing_uri(line).expect("parsed");
        assert_eq!(parsed.name, "家里 NAS & GPU");
        assert_eq!(parsed.admin_url, "http://192.168.1.50:3626");
        assert_eq!(parsed.inference_url, "http://192.168.1.50:3625");
        assert_eq!(parsed.admin_key.as_deref(), Some("zpa_admin_demo9f2a"));
        assert_eq!(parsed.api_key.as_deref(), Some("zpk_api_demo4c1d"));
        assert_eq!(parsed.zone, NetworkZone::Intranet);
        assert!(parsed.allow_insecure_http);

        let debug_str = format!("{parsed:?}");
        assert!(!debug_str.contains("zpa_admin_demo9f2a"));
        assert!(!debug_str.contains("zpk_api_demo4c1d"));
        assert!(debug_str.contains("zpa_••••9f2a"));
        assert!(debug_str.contains("zpk_••••4c1d"));
    }

    #[test]
    fn classifies_inference_only_key_and_rejects_missing_url() {
        let inf_only = parse_pairing_uri(
            "zenpie://connect?url=https://hk.example.com:3626&key=zpk_call8877&id=cloud-hk",
        )
        .expect("parsed");
        assert_eq!(inf_only.id, "cloud-hk");
        assert_eq!(inf_only.zone, NetworkZone::External);
        assert!(inf_only.admin_key.is_none());
        assert_eq!(inf_only.api_key.as_deref(), Some("zpk_call8877"));

        assert_eq!(
            parse_pairing_uri("zenpie://connect?key=zpa_123"),
            Err(PairingUriError::MissingUrl)
        );
    }
}
