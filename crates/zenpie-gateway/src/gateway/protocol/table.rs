use std::collections::BTreeMap;

use axum::http::{HeaderMap, HeaderName, HeaderValue};
use zenpie_api::{
    ProtocolCapabilities, ProtocolConfig, ProtocolEndpointSpec, ProtocolLossyMode, protocol_headers,
};
use zenpie_core::config::ProtocolConfigRecord;
use zenpie_x::json::Value;

pub(crate) use zenpie_x::protocol::normalize_protocol;

const MAX_WARNINGS: usize = 32;
const MAX_WARNING_BYTES: usize = 256;
const MAX_WARNING_HEADER_BYTES: usize = 1024;

#[derive(Clone, Copy)]
struct BaselineSpec {
    id: &'static str,
    label: &'static str,
    aliases: &'static [&'static str],
    path: &'static str,
    stream_path: Option<&'static str>,
    path_prefixes: &'static [&'static str],
    stream_action_suffix: Option<&'static str>,
    error_style: &'static str,
    is_passthrough: bool,
    auth_headers: &'static [&'static str],
    allow_query_api_key: bool,
    native_ws: bool,
}

const fn base_spec(
    id: &'static str,
    label: &'static str,
    aliases: &'static [&'static str],
    path: &'static str,
    stream_path: Option<&'static str>,
    is_passthrough: bool,
    native_ws: bool,
) -> BaselineSpec {
    BaselineSpec {
        id,
        label,
        aliases,
        path,
        stream_path,
        path_prefixes: &[],
        stream_action_suffix: None,
        error_style: "openai",
        is_passthrough,
        auth_headers: &[],
        allow_query_api_key: false,
        native_ws,
    }
}

const BASELINE_SPECS: &[BaselineSpec] = &[
    base_spec(
        "openai_chat",
        "OpenAI Chat",
        &["openai", "chat"],
        "/v1/chat/completions",
        None,
        false,
        true,
    ),
    base_spec(
        "openai_responses",
        "OpenAI Responses",
        &["responses"],
        "/v1/responses",
        None,
        false,
        true,
    ),
    base_spec(
        "anthropic",
        "Anthropic Messages",
        &["messages"],
        "/v1/messages",
        None,
        false,
        true,
    ),
    BaselineSpec {
        path_prefixes: &[
            "/v1beta/models/",
            "/v1/models/",
            "/v1beta/publishers/",
            "/v1/publishers/",
        ],
        stream_action_suffix: Some(":streamGenerateContent"),
        error_style: "google_rpc",
        auth_headers: &["x-goog-api-key"],
        allow_query_api_key: true,
        ..base_spec(
            "gemini",
            "Gemini",
            &[],
            "/v1beta/models/{model}:generateContent",
            Some("/v1beta/models/{model}:streamGenerateContent"),
            false,
            false,
        )
    },
    base_spec(
        "embeddings",
        "Embeddings",
        &["embedding", "openai_embeddings"],
        "/v1/embeddings",
        None,
        true,
        false,
    ),
    base_spec(
        "rerank",
        "Rerank",
        &["reranking"],
        "/v1/rerank",
        None,
        true,
        false,
    ),
    base_spec(
        "images",
        "Images",
        &["image"],
        "/v1/images/generations",
        Some("/v1/images/edits"),
        true,
        false,
    ),
    base_spec(
        "videos",
        "Videos",
        &["video"],
        "/v1/videos",
        Some("/v1/videos/generations"),
        true,
        false,
    ),
];

fn opt_trimmed(s: Option<String>) -> Option<String> {
    s.map(|v| v.trim().to_string()).filter(|v| !v.is_empty())
}

fn norm_vec(src: impl IntoIterator<Item = String>, lower: bool) -> Vec<String> {
    src.into_iter()
        .map(|s| {
            let t = s.trim();
            if lower {
                t.to_ascii_lowercase()
            } else {
                t.to_string()
            }
        })
        .filter(|s| !s.is_empty())
        .collect()
}

fn push_unique_str(dst: &mut Vec<String>, src: impl IntoIterator<Item = String>) {
    for item in src {
        if !item.is_empty() && !dst.contains(&item) {
            dst.push(item);
        }
    }
}

pub(crate) fn sanitize_warnings(raw: Option<&Value>) -> Vec<String> {
    let mut out = Vec::new();
    for s in raw
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .take(MAX_WARNINGS)
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let mut end = s.len().min(MAX_WARNING_BYTES);
        while end > 0 && !s.is_char_boundary(end) {
            end -= 1;
        }
        let clipped = &s[..end];
        if !out.iter().any(|existing| existing == clipped) {
            out.push(clipped.to_string());
        }
    }
    out
}

pub(crate) fn attach_warning_header(headers: &mut HeaderMap, warnings: &[String], expose: bool) {
    if !expose || warnings.is_empty() {
        return;
    }
    let mut joined = String::new();
    for clean in warnings
        .iter()
        .map(|w| {
            w.chars()
                .filter(|c| c.is_ascii_graphic() && *c != ',')
                .collect::<String>()
        })
        .filter(|c| !c.is_empty())
    {
        if joined.len() + clean.len() + usize::from(!joined.is_empty()) > MAX_WARNING_HEADER_BYTES {
            break;
        }
        if !joined.is_empty() {
            joined.push(',');
        }
        joined.push_str(&clean);
    }
    if let Ok(val) = HeaderValue::from_str(&joined)
        && !joined.is_empty()
    {
        headers.insert(
            HeaderName::from_static(protocol_headers::TRANSLATION_WARNINGS),
            val,
        );
    }
}

pub(crate) fn config_to_api(rec: &ProtocolConfigRecord) -> ProtocolConfig {
    ProtocolConfig {
        lossy_mode: ProtocolLossyMode::parse(&rec.lossy_mode).unwrap_or_default(),
        expose_warning_header: rec.expose_warning_header,
        max_instances: rec.max_instances,
    }
}

pub(crate) fn config_from_api(cfg: &ProtocolConfig) -> ProtocolConfigRecord {
    ProtocolConfigRecord {
        lossy_mode: cfg.lossy_mode.as_str().to_string(),
        expose_warning_header: cfg.expose_warning_header,
        max_instances: cfg.max_instances,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ErrorStyle {
    #[default]
    OpenAi,
    GoogleRpc,
}

impl ErrorStyle {
    pub(crate) fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "google_rpc" | "google-rpc" => Self::GoogleRpc,
            _ => Self::OpenAi,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InboundProtocol {
    pub(crate) id: String,
    pub(crate) error_style: ErrorStyle,
    pub(crate) is_passthrough: bool,
    pub(crate) supports_native_web_search_with_function_tools: bool,
    pub(crate) auth_headers: Vec<String>,
    pub(crate) allow_query_api_key: bool,
    pub(crate) model_in_path: bool,
}

impl InboundProtocol {
    fn from_id(raw: &str) -> Self {
        let id = normalize_protocol(raw);
        let is_passthrough = !zenpie_core::router::is_chat_protocol(&id);
        Self {
            error_style: ErrorStyle::OpenAi,
            supports_native_web_search_with_function_tools: !is_passthrough,
            auth_headers: Vec::new(),
            allow_query_api_key: false,
            model_in_path: false,
            is_passthrough,
            id,
        }
    }
    pub(crate) fn openai_chat() -> Self {
        Self::from_id("openai_chat")
    }
    pub(crate) fn as_str(&self) -> &str {
        &self.id
    }
    pub(crate) fn router_compat_str(&self) -> &str {
        if self.id == "openai_chat" {
            "openai"
        } else {
            &self.id
        }
    }
    pub(crate) fn is_passthrough(&self) -> bool {
        self.is_passthrough
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathModelTarget {
    pub(crate) model: String,
    pub(crate) action: String,
    pub(crate) is_stream: bool,
    pub(crate) query: Option<String>,
    pub(crate) query_api_key: Option<String>,
    pub(crate) canonical_template: String,
}

impl PathModelTarget {
    pub(crate) fn is_stream(&self) -> bool {
        self.is_stream
    }

    pub(crate) fn canonical_path(&self, model: &str) -> String {
        let base = if self.canonical_template.is_empty() {
            format!("/{model}:{}", self.action)
        } else if self.canonical_template.contains("{publisher}") {
            let (pub_seg, bare) = model.split_once('/').unwrap_or(("default", model));
            self.canonical_template
                .replace("{publisher}", pub_seg)
                .replace("{model}", bare)
                .replace("{action}", &self.action)
        } else {
            self.canonical_template
                .replace("{model}", model)
                .replace("{action}", &self.action)
        };
        match self.query.as_deref().filter(|q| !q.is_empty()) {
            Some(q) => format!("{base}?{q}"),
            None => base,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EndpointLookup {
    Matched {
        protocol: InboundProtocol,
        canonical_path: String,
        path_target: Option<PathModelTarget>,
    },
    InvalidPath {
        protocol: InboundProtocol,
        query_api_key: Option<String>,
        reason: String,
    },
    NotFound,
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn percent_decode_utf8(input: &str) -> Result<String, &'static str> {
    let bytes = input.as_bytes();
    let (mut out, mut i) = (Vec::with_capacity(bytes.len()), 0);
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err("URL 百分号编码不完整");
            }
            let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) else {
                return Err("URL 百分号编码含非法十六进制字符");
            };
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| "URL 解码结果不是合法 UTF-8")
}

fn validate_model_segment(seg: &str) -> Result<(), &'static str> {
    if seg.is_empty() || seg == "." || seg == ".." {
        return Err("模型路径段不能为空或包含 . / ..");
    }
    if seg.bytes().any(|b| {
        b < 0x20
            || b == 0x7f
            || b.is_ascii_whitespace()
            || matches!(b, b'/' | b'\\' | b'?' | b'#' | b':')
    }) {
        return Err("模型路径段包含非法字符");
    }
    Ok(())
}

fn validate_leaf_model_segment(seg: &str) -> Result<(), &'static str> {
    match seg.split_once(':') {
        Some((base, tag)) => {
            validate_model_segment(base)?;
            validate_model_segment(tag)
        }
        None => validate_model_segment(seg),
    }
}

pub(crate) fn validate_path_model(model: &str) -> Result<(), &'static str> {
    if model.is_empty() || model.starts_with('/') || model.ends_with('/') {
        return Err("模型名不能为空或以 / 开头结尾");
    }
    match model.rsplit_once('/') {
        Some((prefix, leaf)) => {
            prefix.split('/').try_for_each(validate_model_segment)?;
            validate_leaf_model_segment(leaf)
        }
        None => validate_leaf_model_segment(model),
    }
}

pub(crate) fn sanitize_query_api_key(raw_query: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(raw) = raw_query.filter(|q| !q.is_empty()) else {
        return (None, None);
    };
    let (mut kept, mut api_key) = (Vec::new(), None);
    for part in raw.split('&').filter(|p| !p.is_empty()) {
        let (k, v_opt) = part
            .split_once('=')
            .map_or((part, None), |(k, v)| (k, Some(v)));
        if k.eq_ignore_ascii_case("key") {
            if api_key.is_none()
                && let Some(decoded) = v_opt.and_then(|v| percent_decode_utf8(v).ok())
                && !decoded.trim().is_empty()
            {
                api_key = Some(decoded.trim().to_string());
            }
            continue;
        }
        kept.push(part);
    }
    ((!kept.is_empty()).then(|| kept.join("&")), api_key)
}

#[derive(Debug, Clone)]
struct ActionTemplateInfo {
    non_stream_action: String,
    stream_action: String,
    canonical_template: String,
}

fn split_template_action(raw: &str) -> Option<(&str, &str)> {
    let idx = raw.rfind("{model}")?;
    let action = raw[idx + "{model}".len()..].strip_prefix(':')?;
    (!action.is_empty() && !action.contains('/') && !action.contains('{'))
        .then_some((&raw[..idx + "{model}".len()], action))
}

impl ActionTemplateInfo {
    fn from_spec(spec: &ProtocolEndpointSpec) -> Option<Self> {
        let (base_tmpl, non_stream_action) = split_template_action(&spec.path)
            .map_or((None, String::new()), |(b, a)| (Some(b), a.to_string()));
        let stream_action = spec
            .stream_path
            .as_deref()
            .and_then(split_template_action)
            .map(|(_, a)| a.to_string())
            .or_else(|| {
                spec.stream_action_suffix
                    .as_deref()
                    .map(|s| s.trim_start_matches(':').to_string())
                    .filter(|s| !s.is_empty())
            })
            .unwrap_or_default();
        if non_stream_action.is_empty() && stream_action.is_empty() && spec.path_prefixes.is_empty()
        {
            return None;
        }
        let canonical_template = match base_tmpl {
            Some(base) => format!("{base}:{{action}}"),
            None => format!(
                "{}{{model}}:{{action}}",
                spec.path_prefixes.first()?.trim_end_matches('/')
            ),
        };
        Some(Self {
            non_stream_action,
            stream_action,
            canonical_template,
        })
    }

    fn parse_target(
        &self,
        publisher: Option<&str>,
        rest: &str,
        query: Option<String>,
        query_api_key: Option<String>,
    ) -> Result<PathModelTarget, String> {
        let (raw_model, raw_action) = rest.rsplit_once(':').ok_or_else(|| {
            format!(
                "路径缺少动作后缀（需为 :{} 或 :{}）",
                self.non_stream_action, self.stream_action
            )
        })?;
        let is_stream =
            if !self.non_stream_action.is_empty() && raw_action == self.non_stream_action {
                false
            } else if !self.stream_action.is_empty() && raw_action == self.stream_action {
                true
            } else {
                return Err(format!(
                    "不支持的路径动作 `{raw_action}`，仅支持 {} 与 {}",
                    self.non_stream_action, self.stream_action
                ));
            };
        let decoded_model = percent_decode_utf8(raw_model).map_err(str::to_string)?;
        let model = match publisher {
            Some(raw_pub) => {
                let decoded_pub = percent_decode_utf8(raw_pub).map_err(str::to_string)?;
                validate_model_segment(&decoded_pub).map_err(str::to_string)?;
                validate_leaf_model_segment(&decoded_model).map_err(str::to_string)?;
                format!("{decoded_pub}/{decoded_model}")
            }
            None => {
                let norm = if self.canonical_template.contains("/models/{model}") {
                    decoded_model
                        .strip_prefix("models/")
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&decoded_model)
                } else {
                    &decoded_model
                };
                validate_path_model(norm).map_err(str::to_string)?;
                norm.to_string()
            }
        };
        Ok(PathModelTarget {
            model,
            action: raw_action.to_string(),
            is_stream,
            query,
            query_api_key,
            canonical_template: self.canonical_template.clone(),
        })
    }
}

fn match_template_prefix<'a>(template: &str, path: &'a str) -> Option<(Option<&'a str>, &'a str)> {
    let (before_action, _) = split_template_action(template)?;
    let model_idx = before_action.find("{model}")?;
    if !before_action[model_idx + "{model}".len()..].is_empty() {
        return None;
    }
    let before_model = &before_action[..model_idx];
    if let Some((pre_pub, infix)) = before_model.split_once("{publisher}") {
        if infix.is_empty() {
            return None;
        }
        let (pub_seg, rest) = path.strip_prefix(pre_pub)?.split_once(infix)?;
        return Some((Some(pub_seg), rest));
    }
    (!before_model.contains('{'))
        .then(|| path.strip_prefix(before_model).map(|rest| (None, rest)))
        .flatten()
}

pub(crate) fn normalize_endpoint_spec(mut spec: ProtocolEndpointSpec) -> ProtocolEndpointSpec {
    spec.id = normalize_protocol(&spec.id);
    spec.label = opt_trimmed(spec.label);
    spec.aliases = norm_vec(spec.aliases, true);
    spec.method = if spec.method.trim().is_empty() {
        "POST".into()
    } else {
        spec.method.trim().to_ascii_uppercase()
    };
    spec.path = spec.path.trim().to_string();
    spec.stream_path = opt_trimmed(spec.stream_path);
    spec.path_prefixes = norm_vec(spec.path_prefixes, false);
    spec.supported_api_aliases = norm_vec(spec.supported_api_aliases, true);
    spec.auth_headers = norm_vec(spec.auth_headers, true);
    spec.error_style = match ErrorStyle::parse(&spec.error_style) {
        ErrorStyle::GoogleRpc => "google_rpc",
        ErrorStyle::OpenAi => "openai",
    }
    .into();
    spec
}

fn baseline_endpoints() -> Vec<ProtocolEndpointSpec> {
    let vecs = |s: &[&str]| s.iter().map(|&x| x.to_string()).collect();
    BASELINE_SPECS
        .iter()
        .map(|b| ProtocolEndpointSpec {
            id: b.id.into(),
            label: Some(b.label.into()),
            aliases: vecs(b.aliases),
            method: "POST".into(),
            path: b.path.into(),
            stream_path: b.stream_path.map(Into::into),
            path_prefixes: vecs(b.path_prefixes),
            stream_action_suffix: b.stream_action_suffix.map(Into::into),
            error_style: b.error_style.into(),
            is_passthrough: Some(b.is_passthrough),
            auth_headers: vecs(b.auth_headers),
            allow_query_api_key: b.allow_query_api_key,
            supports_native_web_search_with_function_tools: Some(b.native_ws),
            ..Default::default()
        })
        .collect()
}

fn merge_endpoint_specs(
    protocol_specs: &[ProtocolEndpointSpec],
    provider_specs: &[ProtocolEndpointSpec],
) -> Vec<ProtocolEndpointSpec> {
    let mut out: Vec<ProtocolEndpointSpec> = Vec::new();
    let baseline = baseline_endpoints();
    for raw in protocol_specs.iter().chain(provider_specs).chain(&baseline) {
        let norm = normalize_endpoint_spec(raw.clone());
        if norm.id.is_empty() {
            continue;
        }
        if let Some(ex) = out
            .iter_mut()
            .find(|e| e.id == norm.id && e.path == norm.path && e.method == norm.method)
        {
            ex.label = ex.label.take().or(norm.label);
            ex.stream_path = ex.stream_path.take().or(norm.stream_path);
            ex.stream_action_suffix = ex.stream_action_suffix.take().or(norm.stream_action_suffix);
            ex.is_passthrough = ex.is_passthrough.or(norm.is_passthrough);
            ex.supports_native_web_search_with_function_tools = ex
                .supports_native_web_search_with_function_tools
                .or(norm.supports_native_web_search_with_function_tools);
            ex.allow_query_api_key |= norm.allow_query_api_key;
            push_unique_str(&mut ex.aliases, norm.aliases);
            push_unique_str(&mut ex.path_prefixes, norm.path_prefixes);
            push_unique_str(&mut ex.supported_api_aliases, norm.supported_api_aliases);
            push_unique_str(&mut ex.auth_headers, norm.auth_headers);
        } else {
            out.push(norm);
        }
    }
    out
}

fn spec_to_inbound(spec: &ProtocolEndpointSpec, translatable_ids: &[String]) -> InboundProtocol {
    let id = normalize_protocol(&spec.id);
    let is_passthrough = spec.is_passthrough.unwrap_or_else(|| {
        !(zenpie_core::router::is_chat_protocol(&id) || translatable_ids.iter().any(|t| t == &id))
            || zenpie_core::router::is_passthrough_only_protocol(&id)
    });
    InboundProtocol {
        error_style: ErrorStyle::parse(&spec.error_style),
        is_passthrough,
        supports_native_web_search_with_function_tools: spec
            .supports_native_web_search_with_function_tools
            .unwrap_or(!is_passthrough),
        auth_headers: spec.auth_headers.clone(),
        allow_query_api_key: spec.allow_query_api_key,
        model_in_path: spec.path.contains("{model}") || !spec.path_prefixes.is_empty(),
        id,
    }
}

#[derive(Debug, Clone)]
struct CompiledExactEntry {
    method: String,
    path: String,
    stream_path: Option<String>,
    protocol: InboundProtocol,
}

#[derive(Debug, Clone)]
struct CompiledActionEntry {
    method: String,
    path: String,
    stream_path: Option<String>,
    path_prefixes: Vec<String>,
    template: ActionTemplateInfo,
    protocol: InboundProtocol,
}

#[derive(Debug, Clone)]
pub(crate) struct CompiledProtocolTable {
    pub(crate) protocol_plugin_id: Option<String>,
    pub(crate) protocol_generation: Option<u64>,
    exact_entries: Vec<CompiledExactEntry>,
    action_entries: Vec<CompiledActionEntry>,
    by_id: BTreeMap<String, InboundProtocol>,
    alias_map: BTreeMap<String, String>,
    pub(crate) all_auth_headers: Vec<String>,
    pub(crate) quota_exhausted_markers: Vec<String>,
    pub(crate) web_search_markers: Vec<String>,
    pub(crate) reasoning_markers: Vec<String>,
    pub(crate) advertised: Vec<String>,
}

impl CompiledProtocolTable {
    pub(crate) fn build(
        protocol_plugin_id: Option<String>,
        protocol_generation: Option<u64>,
        caps: Option<&ProtocolCapabilities>,
        provider_specs: &[ProtocolEndpointSpec],
        provider_quota_markers: &[String],
    ) -> Self {
        let proto_specs = caps.map_or(&[][..], |c| c.endpoints.as_slice());
        let translatable_ids = caps.map(|c| c.protocols.clone()).unwrap_or_default();
        let specs = merge_endpoint_specs(proto_specs, provider_specs);

        let (mut exact_entries, mut action_entries, mut all_auth_headers) =
            (Vec::new(), Vec::new(), Vec::new());
        let (mut by_id, mut alias_map) = (BTreeMap::new(), BTreeMap::new());
        for spec in &specs {
            let method = if spec.method.is_empty() {
                "POST".into()
            } else {
                spec.method.clone()
            };
            let protocol = spec_to_inbound(spec, &translatable_ids);
            by_id
                .entry(protocol.id.clone())
                .or_insert_with(|| protocol.clone());
            for alias in &spec.aliases {
                alias_map
                    .entry(alias.clone())
                    .or_insert_with(|| protocol.id.clone());
            }
            push_unique_str(&mut all_auth_headers, spec.auth_headers.iter().cloned());

            let exact_path = if !spec.path.is_empty() && !spec.path.contains('{') {
                spec.path.clone()
            } else {
                String::new()
            };
            let exact_stream = spec
                .stream_path
                .as_deref()
                .filter(|sp| !sp.contains('{'))
                .map(str::to_string);
            if !exact_path.is_empty() || exact_stream.is_some() {
                exact_entries.push(CompiledExactEntry {
                    method: method.clone(),
                    path: exact_path,
                    stream_path: exact_stream,
                    protocol: protocol.clone(),
                });
            }
            if let Some(template) = ActionTemplateInfo::from_spec(spec) {
                action_entries.push(CompiledActionEntry {
                    method,
                    path: spec.path.clone(),
                    stream_path: spec.stream_path.clone(),
                    path_prefixes: spec.path_prefixes.clone(),
                    template,
                    protocol,
                });
            }
        }

        let mut quota_exhausted_markers = Vec::new();
        if let Some(c) = caps {
            push_unique_str(
                &mut quota_exhausted_markers,
                norm_vec(c.quota_exhausted_markers.iter().cloned(), true),
            );
        }
        push_unique_str(
            &mut quota_exhausted_markers,
            norm_vec(provider_quota_markers.iter().cloned(), true),
        );
        push_unique_str(&mut quota_exhausted_markers, ["insufficient_quota".into()]);
        let advertised = advertised_endpoints(&specs);
        Self {
            protocol_plugin_id,
            protocol_generation,
            exact_entries,
            action_entries,
            by_id,
            alias_map,
            all_auth_headers,
            quota_exhausted_markers,
            web_search_markers: caps
                .map(|c| norm_vec(c.web_search_markers.iter().cloned(), false))
                .unwrap_or_default(),
            reasoning_markers: caps
                .map(|c| norm_vec(c.reasoning_markers.iter().cloned(), false))
                .unwrap_or_default(),
            advertised,
        }
    }

    pub(crate) fn inbound_by_id(&self, raw: &str) -> InboundProtocol {
        let norm = self.normalize_protocol(raw);
        self.by_id
            .get(&norm)
            .cloned()
            .unwrap_or_else(|| InboundProtocol::from_id(&norm))
    }

    pub(crate) fn normalize_protocol(&self, raw: &str) -> String {
        let lower = raw.trim().to_ascii_lowercase();
        self.alias_map
            .get(&lower)
            .cloned()
            .unwrap_or_else(|| normalize_protocol(&lower))
    }

    pub(crate) fn lookup(
        &self,
        method: &str,
        path: &str,
        raw_query: Option<&str>,
    ) -> EndpointLookup {
        let m = method.trim();
        for entry in &self.exact_entries {
            if entry.method.eq_ignore_ascii_case(m)
                && ((!entry.path.is_empty() && entry.path == path)
                    || entry.stream_path.as_deref() == Some(path))
            {
                return EndpointLookup::Matched {
                    protocol: entry.protocol.clone(),
                    canonical_path: path.to_string(),
                    path_target: None,
                };
            }
        }
        for entry in &self.action_entries {
            if !entry.method.eq_ignore_ascii_case(m) {
                continue;
            }
            let matched = match_template_prefix(&entry.path, path)
                .or_else(|| {
                    entry
                        .stream_path
                        .as_deref()
                        .and_then(|sp| match_template_prefix(sp, path))
                })
                .map(Ok)
                .or_else(|| {
                    entry.path_prefixes.iter().find_map(|prefix| {
                        let tail = path.strip_prefix(prefix.as_str())?;
                        Some(if prefix.ends_with("/publishers/") {
                            tail.split_once("/models/")
                                .map(|(p, r)| (Some(p), r))
                                .ok_or_else(|| "路径缺少 /models/ 段".to_string())
                        } else {
                            Ok((None, tail))
                        })
                    })
                });
            let Some(match_res) = matched else {
                continue;
            };
            let (sanitized_query, query_api_key) = sanitize_query_api_key(raw_query);
            let parsed = match_res.and_then(|(pub_opt, rest)| {
                entry
                    .template
                    .parse_target(pub_opt, rest, sanitized_query, query_api_key.clone())
            });
            return match parsed {
                Ok(target) => {
                    let canonical = target.canonical_path(&target.model);
                    EndpointLookup::Matched {
                        protocol: entry.protocol.clone(),
                        canonical_path: canonical,
                        path_target: Some(target),
                    }
                }
                Err(reason) => EndpointLookup::InvalidPath {
                    protocol: entry.protocol.clone(),
                    query_api_key,
                    reason,
                },
            };
        }
        EndpointLookup::NotFound
    }
}

pub(crate) fn advertised_endpoints(specs: &[ProtocolEndpointSpec]) -> Vec<String> {
    let mut out = vec![
        "/healthz".into(),
        "/v1/models".into(),
        "/v1beta/models".into(),
    ];
    for spec in specs {
        push_unique_str(&mut out, [spec.path.clone()]);
        if let Some(sp) = &spec.stream_path {
            push_unique_str(&mut out, [sp.clone()]);
        }
    }
    push_unique_str(
        &mut out,
        ["/v1/media/{id}", "/v1/videos/{id}/content", "/mcp"]
            .into_iter()
            .map(Into::into),
    );
    out
}
