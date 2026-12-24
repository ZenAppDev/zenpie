use std::net::IpAddr;

use zenpie_api::NetworkZone;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteUriError {
    EmptyInput,
    UnsupportedAction(String),
    MissingUrl,
    InvalidServerUrl(String),
}

impl std::fmt::Display for RemoteUriError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyInput => {
                f.write_str("请输入远程服务器配对串（zenpie://connect?...）或服务器地址")
            }
            Self::UnsupportedAction(v) => write!(
                f,
                "不支持的配对链接格式：{v}（应为 zenpie://connect?url=...&key=...）"
            ),
            Self::MissingUrl => f.write_str("配对串缺少服务器地址参数（url=...）"),
            Self::InvalidServerUrl(v) => write!(
                f,
                "服务器地址格式不正确：{v}（请使用 http:// 或 https:// 开头）"
            ),
        }
    }
}

impl std::error::Error for RemoteUriError {}

#[derive(Clone, PartialEq, Eq)]
pub struct ParsedRemoteConnect {
    pub id: String,
    pub name: String,
    pub zone: NetworkZone,
    pub admin_url: String,
    pub inference_url: String,
    pub admin_key: Option<String>,
    pub api_key: Option<String>,
    pub allow_insecure_http: bool,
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

pub fn extract_pairing_uri_token(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    let tail = &trimmed[trimmed.to_ascii_lowercase().find("zenpie://")?..];
    let end = tail
        .find(|c: char| {
            c.is_whitespace()
                || matches!(
                    c,
                    '"' | '\'' | '`' | '<' | '>' | '│' | '║' | '|' | '）' | ')'
                )
        })
        .unwrap_or(tail.len());
    (end > "zenpie://".len()).then_some(&tail[..end])
}

pub fn looks_like_pairing_uri(input: &str) -> bool {
    extract_pairing_uri_token(input).is_some_and(|tok| {
        let rest = &tok["zenpie://".len()..];
        let act = rest.split(['?', '/']).next().unwrap_or(rest);
        act.eq_ignore_ascii_case("connect") || act.eq_ignore_ascii_case("pair")
    })
}

pub fn normalize_http_url(raw: &str) -> String {
    let s = raw.trim().trim_end_matches('/');
    if s.is_empty() {
        return format!("http://127.0.0.1:{}", zenpie_api::DEFAULT_INFERENCE_PORT);
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        s.into()
    } else {
        format!("http://{s}")
    }
}

pub fn compact_host_port(url: &str) -> String {
    url.trim()
        .trim_start_matches("https://")
        .trim_start_matches("http://")
        .trim_end_matches('/')
        .into()
}

pub fn mask_secret_preview(secret: &str) -> String {
    let s = secret.trim();
    if s.is_empty() {
        return String::new();
    }
    for prefix in ["zpa_", "zpk_"] {
        if let Some(rest) = s.strip_prefix(prefix) {
            let tail: String = rest
                .chars()
                .rev()
                .take(4)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect();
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

pub fn sanitize_server_id(raw: &str) -> String {
    let (mut out, mut prev) = (String::new(), false);
    for ch in raw.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev = false;
        } else if matches!(ch, '-' | '_' | '.' | ':') && !out.is_empty() && !prev {
            out.push('-');
            prev = true;
        }
    }
    if out.len() > 36 {
        out.truncate(36);
    }
    while out.ends_with(['-', '_']) {
        out.pop();
    }
    if out.is_empty() || out == "local" {
        let h = raw.bytes().fold(0x811c_9dc5_u32, |a, b| {
            (a ^ u32::from(b)).wrapping_mul(0x0100_0193)
        });
        format!("remote-{:04x}", h & 0xFFFF)
    } else {
        out
    }
}

pub fn percent_decode(raw: &str) -> String {
    let (bytes, mut i) = (raw.as_bytes(), 0);
    let mut out = Vec::with_capacity(bytes.len());
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(h), Some(l)) = (
                (bytes[i + 1] as char).to_digit(16),
                (bytes[i + 2] as char).to_digit(16),
            )
        {
            out.push(((h << 4) | l) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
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
        let pp = port.map(|p| format!(":{p}")).unwrap_or_default();
        format!(
            "{}://{}{}{}",
            self.scheme, self.bracketed_host, pp, self.path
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
    let bad = || RemoteUriError::InvalidServerUrl(trimmed.into());
    let with_scheme = if trimmed.contains("://") {
        trimmed.into()
    } else {
        format!("http://{trimmed}")
    };
    let (scheme_raw, after) = with_scheme.split_once("://").ok_or_else(bad)?;
    let scheme = scheme_raw.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return Err(bad());
    }
    let (authority, path) = match after.find(['/', '?', '#']) {
        Some(idx) => (
            &after[..idx],
            after[idx..]
                .split(['?', '#'])
                .next()
                .unwrap_or("")
                .trim_end_matches('/')
                .into(),
        ),
        None => (after, String::new()),
    };
    if authority.is_empty() {
        return Err(bad());
    }
    let hp = authority.rsplit_once('@').map_or(authority, |(_, x)| x);
    let parse_p = |s: &str| s.parse::<u16>().map_err(|_| bad());
    let (host, bracketed_host, port): (String, String, Option<u16>) =
        if let Some(rest) = hp.strip_prefix('[') {
            let (v6, tail) = rest.split_once(']').ok_or_else(bad)?;
            if v6.is_empty() {
                return Err(bad());
            }
            let p = if let Some(ps) = tail.strip_prefix(':') {
                Some(parse_p(ps)?)
            } else if tail.is_empty() {
                None
            } else {
                return Err(bad());
            };
            (v6.into(), format!("[{v6}]"), p)
        } else if let Some((h, ps)) = hp.rsplit_once(':') {
            if h.is_empty() || h.contains(':') {
                return Err(bad());
            }
            (h.into(), h.into(), Some(parse_p(ps)?))
        } else {
            (hp.into(), hp.into(), None)
        };
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return Err(bad());
    }
    Ok(SplitHttpUrl {
        scheme,
        host,
        bracketed_host,
        port,
        path,
    })
}

pub fn infer_network_zone(url: &str) -> NetworkZone {
    parse_http_url(url).map_or(NetworkZone::External, |p| {
        NetworkZone::classify_host(&p.host)
    })
}

fn override_ep(explicit: Option<&str>, fallback: String) -> Result<String, RemoteUriError> {
    match explicit.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => {
            let p = parse_http_url(raw)?;
            Ok(p.format_with_port(p.port))
        }
        None => Ok(fallback),
    }
}

pub fn derive_endpoints(
    primary_url: &str,
    explicit_admin: Option<&str>,
    explicit_inference: Option<&str>,
) -> Result<(String, String), RemoteUriError> {
    let base = parse_http_url(primary_url)?;
    let (da, di) = match base.port {
        Some(3625 | 3626) => (
            base.format_with_port(Some(3626)),
            base.format_with_port(Some(3625)),
        ),
        None if base.scheme == "http" && base.path.is_empty() => (
            base.format_with_port(Some(3626)),
            base.format_with_port(Some(3625)),
        ),
        port => {
            let f = base.format_with_port(port);
            (f.clone(), f)
        }
    };
    Ok((
        override_ep(explicit_admin, da)?,
        override_ep(explicit_inference, di)?,
    ))
}

pub fn parse_pairing_uri(raw: &str) -> Result<ParsedRemoteConnect, RemoteUriError> {
    let token = extract_pairing_uri_token(raw).ok_or_else(|| {
        if raw.trim().is_empty() {
            RemoteUriError::EmptyInput
        } else {
            RemoteUriError::UnsupportedAction(raw.trim().into())
        }
    })?;
    let (act, qraw) = token["zenpie://".len()..]
        .split_once('?')
        .unwrap_or((&token["zenpie://".len()..], ""));
    let action = act.trim_end_matches('/');
    if !action.eq_ignore_ascii_case("connect") && !action.eq_ignore_ascii_case("pair") {
        return Err(RemoteUriError::UnsupportedAction(action.into()));
    }
    let (mut url_p, mut adm_p, mut inf_p) = (None, None, None);
    let (mut key_p, mut ak_p, mut api_p) = (None, None, None);
    let (mut name_p, mut id_p, mut zone_p, mut insec_p) = (None, None, None, None);
    for pair in qraw
        .split('#')
        .next()
        .unwrap_or("")
        .split('&')
        .filter(|p| !p.is_empty())
    {
        let (kr, vr) = pair.split_once('=').unwrap_or((pair, ""));
        let (k, v) = (
            percent_decode(kr).trim().to_ascii_lowercase(),
            percent_decode(vr).trim().to_string(),
        );
        if v.is_empty() {
            continue;
        }
        match k.as_str() {
            "url" | "host" | "endpoint" => url_p = Some(v),
            "admin_url" | "admin" => adm_p = Some(v),
            "inference_url" | "api_url" | "inference" => inf_p = Some(v),
            "key" | "token" => key_p = Some(v),
            "admin_key" => ak_p = Some(v),
            "api_key" | "inference_key" => api_p = Some(v),
            "name" | "label" => name_p = Some(v),
            "id" => id_p = Some(v),
            "zone" => {
                zone_p = match v.to_ascii_lowercase().as_str() {
                    "local" => Some(NetworkZone::Local),
                    "intranet" | "lan" => Some(NetworkZone::Intranet),
                    "external" | "wan" | "public" => Some(NetworkZone::External),
                    _ => None,
                }
            }
            "insecure" | "allow_insecure_http" => {
                insec_p = Some(matches!(
                    v.to_ascii_lowercase().as_str(),
                    "1" | "true" | "yes" | "on"
                ))
            }
            _ => {}
        }
    }
    let primary = url_p
        .as_deref()
        .or(adm_p.as_deref())
        .or(inf_p.as_deref())
        .ok_or(RemoteUriError::MissingUrl)?;
    let (admin_url, inference_url) = derive_endpoints(primary, adm_p.as_deref(), inf_p.as_deref())?;
    let host = parse_http_url(&admin_url)?.host;
    let zone = zone_p.unwrap_or_else(|| NetworkZone::classify_host(&host));
    let (admin_key, api_key) = match (ak_p, key_p, api_p) {
        (Some(a), _, api) => (Some(a), api),
        (None, Some(k), None) if k.starts_with("zpk_") => (None, Some(k)),
        (None, Some(k), api) => (Some(k), api),
        (None, None, api) => (None, api),
    };
    let name = name_p
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| host.clone());
    let id = sanitize_server_id(
        id_p.as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&name),
    );
    let allow_insecure_http = insec_p.unwrap_or_else(|| {
        admin_url.starts_with("http://") || inference_url.starts_with("http://")
    });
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
    let candidate = trimmed
        .lines()
        .find_map(|line| {
            let s = line
                .trim()
                .trim_matches(|c| matches!(c, '│' | '║' | '|' | '"' | '\'' | '`'))
                .trim();
            (!s.is_empty()).then(|| {
                s.split_whitespace()
                    .find_map(|tok| {
                        let t = tok.trim_matches(|c| matches!(c, '"' | '\'' | '`' | ',' | ';'));
                        (t.contains("://") || t.parse::<IpAddr>().is_ok() || t.contains([':', '.']))
                            .then_some(t)
                    })
                    .unwrap_or(s)
            })
        })
        .unwrap_or(trimmed);
    let (admin_url, inference_url) = derive_endpoints(candidate, None, None)?;
    let host = parse_http_url(&admin_url)?.host;
    let allow_insecure_http = admin_url.starts_with("http://");
    Ok(ParsedRemoteConnect {
        id: sanitize_server_id(&host),
        zone: NetworkZone::classify_host(&host),
        name: host,
        admin_url,
        inference_url,
        admin_key: None,
        api_key: None,
        allow_insecure_http,
        from_pairing_uri: false,
    })
}
