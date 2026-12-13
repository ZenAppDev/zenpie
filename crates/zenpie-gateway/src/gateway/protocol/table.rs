//! 动态推理协议路由表：融合独占 `Slot::Protocol`、`Slot::Provider` 声明端点与同协议直通基线表。
//!
//! 取代原硬编码 `InferenceProtocol` 枚举，支持任意插件动态扩展入站路径（如对话协议、`embeddings`、
//! `rerank`、`systemone`、`images/generations`、`videos` 及自定义协议），同协议直通零解析透传。

use zenpie_api::ProtocolEndpointSpec;

/// 入站错误信封封装风格（与 `ProtocolEndpointSpec::error_style` 对齐）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum ErrorStyle {
    #[default]
    OpenAi,
    GoogleRpc,
}

impl ErrorStyle {
    pub(crate) fn parse(raw: &str, protocol_id: &str) -> Self {
        let lower = raw.trim().to_ascii_lowercase();
        match lower.as_str() {
            "google_rpc" | "google-rpc" | "gemini" => Self::GoogleRpc,
            "openai" | "openai_chat" | "openai_responses" | "anthropic" => Self::OpenAi,
            "" => {
                if protocol_id == "gemini" {
                    Self::GoogleRpc
                } else {
                    Self::OpenAi
                }
            }
            _ => Self::OpenAi,
        }
    }
}

/// 动态解析后的入站协议描述符（取代硬编码 `InferenceProtocol` 枚举）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct InboundProtocol {
    /// 规范化协议 ID（如 `openai_chat`、`anthropic`、`gemini`、`embeddings`、`images`、`videos` 或自定义协议）。
    pub(crate) id: String,
    /// 错误响应封装风格。
    pub(crate) error_style: ErrorStyle,
    /// 是否属于严格限制同协议直通的非对话协议（不进入跨协议转换、推理强度改写或 WebSearch 模拟）。
    pub(crate) is_passthrough: bool,
    /// 当请求同时携带 function tools 时，该协议原生是否允许并存原生 `web_search`。
    pub(crate) supports_native_web_search_with_function_tools: bool,
}

/// 规范化协议 ID 别名。
pub(crate) use zenpie_x::protocol::normalize_protocol;

impl InboundProtocol {
    pub(crate) fn from_id(raw: &str) -> Self {
        let id = normalize_protocol(raw);
        let is_passthrough = !zenpie_core::router::is_chat_protocol(&id);
        Self {
            error_style: if id == "gemini" {
                ErrorStyle::GoogleRpc
            } else {
                ErrorStyle::OpenAi
            },
            supports_native_web_search_with_function_tools: id != "gemini",
            is_passthrough,
            id,
        }
    }

    pub(crate) fn openai_chat() -> Self {
        Self::from_id("openai_chat")
    }

    pub(crate) fn gemini() -> Self {
        Self::from_id("gemini")
    }

    /// 规范化协议 ID 字符串。
    pub(crate) fn as_str(&self) -> &str {
        &self.id
    }

    /// 兼容旧版路由插件的 `route_ctx.protocol` 标识（新版同时读取 `canonical_protocol`）。
    pub(crate) fn router_compat_str(&self) -> &str {
        if self.id == "openai_chat" {
            "openai"
        } else {
            &self.id
        }
    }

    /// 是否属于严格限制同协议直通的非对话协议。
    pub(crate) fn is_passthrough(&self) -> bool {
        self.is_passthrough
    }
}

/// 路径模板携带模型名与动作后缀的入站目标（如 `/v1beta/models/{model}:{action}` 或自定义模板）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathModelTarget {
    /// 逻辑模型名（可含 `/`，如 `google/gemini-2.5-pro` 或联邦 `<peer_id>/<model>`）。
    pub(crate) model: String,
    /// 动作名（如 `generateContent`、`streamGenerateContent` 或自定义动作名）。
    pub(crate) action: String,
    /// 该动作是否代表流式响应。
    pub(crate) is_stream: bool,
    /// 剥离 `key` 鉴权参数后的查询串（如 `alt=sse`）。
    pub(crate) query: Option<String>,
    /// 从 `?key=...` 提取的网关 API Key（仅用于入站鉴权，绝不转发或落日志）。
    pub(crate) query_api_key: Option<String>,
    /// 规范化上游路径模板（如 `"/v1beta/models/{model}:{action}"`）。
    pub(crate) canonical_template: String,
}

impl PathModelTarget {
    pub(crate) fn is_stream(&self) -> bool {
        self.is_stream
    }

    /// 构造发往 provider 插件、中间件或对等节点的规范路径（不含 `key` 参数）。
    pub(crate) fn canonical_path(&self, model: &str) -> String {
        let base = if self.canonical_template.is_empty() {
            format!("/v1beta/models/{model}:{}", self.action)
        } else if self.canonical_template.contains("{publisher}") {
            let (pub_seg, bare_model) = model.split_once('/').unwrap_or(("default", model));
            self.canonical_template
                .replace("{publisher}", pub_seg)
                .replace("{model}", bare_model)
                .replace("{action}", &self.action)
        } else {
            self.canonical_template
                .replace("{model}", model)
                .replace("{action}", &self.action)
        };
        match self.query.as_deref() {
            Some(q) if !q.is_empty() => format!("{base}?{q}"),
            _ => base,
        }
    }
}

/// 动态路由表命中结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum EndpointLookup {
    /// 命中具体协议端点。
    Matched {
        protocol: InboundProtocol,
        canonical_path: String,
        path_target: Option<PathModelTarget>,
    },
    /// 命中了已知动作前缀路由（如 Gemini），但路径模型或动作非法（鉴权后按该协议错误格式返回 400）。
    InvalidPath {
        protocol: InboundProtocol,
        query_api_key: Option<String>,
        reason: String,
    },
    /// 未知入站端点（返回 404）。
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
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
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

/// 校验路径型模型标识（允许用 `/` 分隔多段，如 `google/gemini-2.5-pro` 或 `<peer_id>/<model>`）。
pub(crate) fn validate_path_model(model: &str) -> Result<(), &'static str> {
    if model.is_empty() || model.starts_with('/') || model.ends_with('/') {
        return Err("模型名不能为空或以 / 开头结尾");
    }
    for seg in model.split('/') {
        validate_model_segment(seg)?;
    }
    Ok(())
}

/// 剥离查询串中的 `key` 鉴权参数，同时保留 `alt=sse` 等其余查询参数。
pub(crate) fn sanitize_query_api_key(raw_query: Option<&str>) -> (Option<String>, Option<String>) {
    let Some(raw) = raw_query.filter(|q| !q.is_empty()) else {
        return (None, None);
    };
    let mut kept = Vec::new();
    let mut api_key: Option<String> = None;
    for part in raw.split('&') {
        if part.is_empty() {
            continue;
        }
        let (k, v_opt) = match part.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (part, None),
        };
        if k.eq_ignore_ascii_case("key") {
            if api_key.is_none()
                && let Some(v) = v_opt
                && let Ok(decoded) = percent_decode_utf8(v)
            {
                let trimmed = decoded.trim();
                if !trimmed.is_empty() {
                    api_key = Some(trimmed.to_string());
                }
            }
            continue;
        }
        kept.push(part);
    }
    let sanitized = (!kept.is_empty()).then(|| kept.join("&"));
    (sanitized, api_key)
}

/// 从 `ProtocolEndpointSpec` 提取出的通用参数化动作路径模板。
#[derive(Debug, Clone)]
pub(crate) struct ActionTemplateInfo {
    pub(crate) non_stream_action: String,
    pub(crate) stream_action: String,
    pub(crate) canonical_template: String,
}

fn split_template_action(raw: &str) -> Option<(&str, &str)> {
    let idx = raw.rfind("{model}")?;
    let after = &raw[idx + "{model}".len()..];
    let action = after.strip_prefix(':')?;
    if action.is_empty() || action.contains('/') || action.contains('{') {
        return None;
    }
    Some((&raw[..idx + "{model}".len()], action))
}

impl ActionTemplateInfo {
    pub(crate) fn from_spec(spec: &ProtocolEndpointSpec) -> Option<Self> {
        let (base_tmpl, non_stream_action) = match split_template_action(&spec.path) {
            Some((base, act)) => (Some(base), act.to_string()),
            None => (None, String::new()),
        };
        let stream_action = spec
            .stream_path
            .as_deref()
            .and_then(split_template_action)
            .map(|(_, act)| act.to_string())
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
        let canonical_template = if let Some(base) = base_tmpl {
            format!("{base}:{{action}}")
        } else {
            let pfx = spec.path_prefixes.first()?;
            format!("{}{{model}}:{{action}}", pfx.trim_end_matches('/'))
        };
        Some(Self {
            non_stream_action,
            stream_action,
            canonical_template,
        })
    }
}

/// 通用动作路径模板解析参数。
pub(crate) struct ActionParseArgs<'a> {
    pub(crate) publisher: Option<&'a str>,
    pub(crate) rest: &'a str,
    pub(crate) non_stream_action: &'a str,
    pub(crate) stream_action: &'a str,
    pub(crate) canonical_template: &'a str,
    pub(crate) sanitized_query: Option<String>,
    pub(crate) query_api_key: Option<String>,
}

/// 按通用 `{model}:{action}` 规则解析路径尾部与可选 `{publisher}` 前缀段。
pub(crate) fn parse_action_path_target(
    args: ActionParseArgs<'_>,
) -> Result<PathModelTarget, String> {
    let ActionParseArgs {
        publisher,
        rest,
        non_stream_action,
        stream_action,
        canonical_template,
        sanitized_query,
        query_api_key,
    } = args;
    let Some((raw_model, raw_action)) = rest.rsplit_once(':') else {
        return Err(format!(
            "路径缺少动作后缀（需为 :{non_stream_action} 或 :{stream_action}）"
        ));
    };
    let is_stream = if !non_stream_action.is_empty() && raw_action == non_stream_action {
        false
    } else if !stream_action.is_empty() && raw_action == stream_action {
        true
    } else {
        return Err(format!(
            "不支持的路径动作 `{raw_action}`，仅支持 {non_stream_action} 与 {stream_action}"
        ));
    };
    let decoded_model = percent_decode_utf8(raw_model).map_err(str::to_string)?;
    let model = match publisher {
        Some(raw_pub) => {
            let decoded_pub = percent_decode_utf8(raw_pub).map_err(str::to_string)?;
            validate_model_segment(&decoded_pub).map_err(str::to_string)?;
            validate_model_segment(&decoded_model).map_err(str::to_string)?;
            format!("{decoded_pub}/{decoded_model}")
        }
        None => {
            let normalized = if canonical_template.contains("/models/{model}") {
                decoded_model
                    .strip_prefix("models/")
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&decoded_model)
            } else {
                &decoded_model
            };
            validate_path_model(normalized).map_err(str::to_string)?;
            normalized.to_string()
        }
    };
    Ok(PathModelTarget {
        model,
        action: raw_action.to_string(),
        is_stream,
        query: sanitized_query,
        query_api_key,
        canonical_template: canonical_template.to_string(),
    })
}

fn match_template_prefix<'a>(template: &str, path: &'a str) -> Option<(Option<&'a str>, &'a str)> {
    let (before_action, _) = split_template_action(template)?;
    let model_idx = before_action.find("{model}")?;
    let tail_after_model = &before_action[model_idx + "{model}".len()..];
    if !tail_after_model.is_empty() {
        return None;
    }
    let before_model = &before_action[..model_idx];
    if let Some((pre_pub, infix)) = before_model.split_once("{publisher}") {
        let rest_after_pre = path.strip_prefix(pre_pub)?;
        if infix.is_empty() {
            return None;
        }
        let (pub_seg, rest) = rest_after_pre.split_once(infix)?;
        return Some((Some(pub_seg), rest));
    }
    if before_model.contains('{') {
        return None;
    }
    path.strip_prefix(before_model).map(|rest| (None, rest))
}

/// 标准化单条插件声明端点描述。
pub(crate) fn normalize_endpoint_spec(mut spec: ProtocolEndpointSpec) -> ProtocolEndpointSpec {
    spec.id = normalize_protocol(&spec.id);
    if spec.method.trim().is_empty() {
        spec.method = "POST".to_string();
    } else {
        spec.method = spec.method.trim().to_ascii_uppercase();
    }
    spec.path = spec.path.trim().to_string();
    spec.stream_path = spec
        .stream_path
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    spec.path_prefixes = spec
        .path_prefixes
        .into_iter()
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect();
    spec.error_style = match ErrorStyle::parse(&spec.error_style, &spec.id) {
        ErrorStyle::GoogleRpc => "google_rpc".to_string(),
        ErrorStyle::OpenAi => "openai".to_string(),
    };
    spec
}

/// 网关同协议直通基线端点表（即使未安装任何 `Slot::Protocol` 插件也保持同协议零拷贝透传）。
pub(crate) fn baseline_endpoints() -> Vec<ProtocolEndpointSpec> {
    vec![
        ProtocolEndpointSpec {
            id: "openai_chat".into(),
            aliases: vec!["openai".into(), "chat".into()],
            method: "POST".into(),
            path: "/v1/chat/completions".into(),
            stream_path: None,
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: true,
        },
        ProtocolEndpointSpec {
            id: "openai_responses".into(),
            aliases: vec!["responses".into()],
            method: "POST".into(),
            path: "/v1/responses".into(),
            stream_path: None,
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: true,
        },
        ProtocolEndpointSpec {
            id: "anthropic".into(),
            aliases: vec!["claude".into(), "messages".into()],
            method: "POST".into(),
            path: "/v1/messages".into(),
            stream_path: None,
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: true,
        },
        ProtocolEndpointSpec {
            id: "gemini".into(),
            aliases: vec!["google".into()],
            method: "POST".into(),
            path: "/v1beta/models/{model}:generateContent".into(),
            stream_path: Some("/v1beta/models/{model}:streamGenerateContent".into()),
            path_prefixes: vec![
                "/v1beta/models/".into(),
                "/v1/models/".into(),
                "/v1beta/publishers/".into(),
                "/v1/publishers/".into(),
            ],
            stream_action_suffix: Some(":streamGenerateContent".into()),
            error_style: "google_rpc".into(),
            supports_native_web_search_with_function_tools: false,
        },
        ProtocolEndpointSpec {
            id: "embeddings".into(),
            aliases: vec!["embedding".into(), "openai_embeddings".into()],
            method: "POST".into(),
            path: "/v1/embeddings".into(),
            stream_path: None,
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: false,
        },
        ProtocolEndpointSpec {
            id: "rerank".into(),
            aliases: vec!["reranking".into(), "cohere_rerank".into()],
            method: "POST".into(),
            path: "/v1/rerank".into(),
            stream_path: None,
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: false,
        },
        ProtocolEndpointSpec {
            id: "systemone".into(),
            aliases: vec!["decisions".into(), "jev".into()],
            method: "POST".into(),
            path: "/v1/systemone".into(),
            stream_path: None,
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: false,
        },
        ProtocolEndpointSpec {
            id: "images".into(),
            aliases: vec!["image".into()],
            method: "POST".into(),
            path: "/v1/images/generations".into(),
            stream_path: Some("/v1/images/edits".into()),
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: false,
        },
        ProtocolEndpointSpec {
            id: "videos".into(),
            aliases: vec!["video".into()],
            method: "POST".into(),
            path: "/v1/videos".into(),
            stream_path: Some("/v1/videos/generations".into()),
            path_prefixes: Vec::new(),
            stream_action_suffix: None,
            error_style: "openai".into(),
            supports_native_web_search_with_function_tools: false,
        },
    ]
}

/// 合并动态端点表：优先级为 `Slot::Protocol` 声明 > `Slot::Provider` 声明 > 同协议直通基线。
pub(crate) fn merge_endpoint_specs(
    protocol_specs: &[ProtocolEndpointSpec],
    provider_specs: &[ProtocolEndpointSpec],
) -> Vec<ProtocolEndpointSpec> {
    let mut out: Vec<ProtocolEndpointSpec> = Vec::new();
    let mut push_spec = |raw: &ProtocolEndpointSpec| {
        let norm = normalize_endpoint_spec(raw.clone());
        if norm.id.is_empty() {
            return;
        }
        if let Some(existing) = out
            .iter_mut()
            .find(|e| e.id == norm.id && e.path == norm.path && e.method == norm.method)
        {
            if existing.stream_path.is_none() {
                existing.stream_path = norm.stream_path;
            }
            if existing.stream_action_suffix.is_none() {
                existing.stream_action_suffix = norm.stream_action_suffix;
            }
            for pfx in norm.path_prefixes {
                if !existing.path_prefixes.contains(&pfx) {
                    existing.path_prefixes.push(pfx);
                }
            }
            return;
        }
        out.push(norm);
    };
    for spec in protocol_specs {
        push_spec(spec);
    }
    for spec in provider_specs {
        push_spec(spec);
    }
    for spec in baseline_endpoints() {
        push_spec(&spec);
    }
    out
}

fn spec_to_inbound(spec: &ProtocolEndpointSpec, translatable_ids: &[String]) -> InboundProtocol {
    let id = normalize_protocol(&spec.id);
    let is_chat =
        zenpie_core::router::is_chat_protocol(&id) || translatable_ids.iter().any(|t| t == &id);
    let is_passthrough = !is_chat || zenpie_core::router::is_passthrough_only_protocol(&id);
    InboundProtocol {
        error_style: ErrorStyle::parse(&spec.error_style, &id),
        is_passthrough,
        supports_native_web_search_with_function_tools: spec
            .supports_native_web_search_with_function_tools,
        id,
    }
}

/// 在动态端点路由表中匹配 `(method, path, raw_query)`。
pub(crate) fn lookup_endpoint(
    specs: &[ProtocolEndpointSpec],
    translatable_ids: &[String],
    method: &str,
    path: &str,
    raw_query: Option<&str>,
) -> EndpointLookup {
    let method_upper = method.trim().to_ascii_uppercase();
    // 1. 精确路径匹配（含独立 stream_path / 别名路径如 /v1/images/edits、/v1/videos/generations）
    for spec in specs {
        let spec_method = if spec.method.is_empty() {
            "POST"
        } else {
            spec.method.as_str()
        };
        if !spec_method.eq_ignore_ascii_case(&method_upper) {
            continue;
        }
        let exact_match = (!spec.path.is_empty() && !spec.path.contains('{') && spec.path == path)
            || spec
                .stream_path
                .as_deref()
                .is_some_and(|sp| !sp.contains('{') && sp == path);
        if exact_match {
            return EndpointLookup::Matched {
                protocol: spec_to_inbound(spec, translatable_ids),
                canonical_path: path.to_string(),
                path_target: None,
            };
        }
    }

    // 2. 通用参数化模板与前缀动作路径匹配（支持 `{model}`、`{publisher}` 与 `:{action}` 声明）
    for spec in specs {
        let spec_method = if spec.method.is_empty() {
            "POST"
        } else {
            spec.method.as_str()
        };
        if !spec_method.eq_ignore_ascii_case(&method_upper) {
            continue;
        }
        let Some(tmpl) = ActionTemplateInfo::from_spec(spec) else {
            continue;
        };
        let matched = match_template_prefix(&spec.path, path)
            .or_else(|| {
                spec.stream_path
                    .as_deref()
                    .and_then(|sp| match_template_prefix(sp, path))
            })
            .map(|(pub_opt, rest)| Ok((pub_opt, rest)))
            .or_else(|| {
                spec.path_prefixes.iter().find_map(|prefix| {
                    let tail = path.strip_prefix(prefix.as_str())?;
                    if prefix.ends_with("/publishers/") {
                        Some(match tail.split_once("/models/") {
                            Some((pub_name, rest)) => Ok((Some(pub_name), rest)),
                            None => Err("路径缺少 /models/ 段".to_string()),
                        })
                    } else {
                        Some(Ok((None, tail)))
                    }
                })
            });
        let Some(match_res) = matched else {
            continue;
        };
        let protocol = spec_to_inbound(spec, translatable_ids);
        let (sanitized_query, query_api_key) = sanitize_query_api_key(raw_query);
        let parsed = match match_res {
            Ok((publisher, rest)) => parse_action_path_target(ActionParseArgs {
                publisher,
                rest,
                non_stream_action: &tmpl.non_stream_action,
                stream_action: &tmpl.stream_action,
                canonical_template: &tmpl.canonical_template,
                sanitized_query,
                query_api_key: query_api_key.clone(),
            }),
            Err(reason) => Err(reason),
        };
        return match parsed {
            Ok(target) => {
                let canonical = target.canonical_path(&target.model);
                EndpointLookup::Matched {
                    protocol,
                    canonical_path: canonical,
                    path_target: Some(target),
                }
            }
            Err(reason) => EndpointLookup::InvalidPath {
                protocol,
                query_api_key,
                reason,
            },
        };
    }

    EndpointLookup::NotFound
}

/// 生成 `GET /` 对外宣称的推理面端点列表。
pub(crate) fn advertised_endpoints(specs: &[ProtocolEndpointSpec]) -> Vec<String> {
    let mut out = vec![
        "/healthz".to_string(),
        "/v1/models".to_string(),
        "/v1beta/models".to_string(),
    ];
    for spec in specs {
        if !spec.path.is_empty() && !out.contains(&spec.path) {
            out.push(spec.path.clone());
        }
        if let Some(sp) = &spec.stream_path
            && !sp.is_empty()
            && !out.contains(sp)
        {
            out.push(sp.clone());
        }
    }
    for fixed in ["/v1/media/{id}", "/v1/videos/{id}/content", "/mcp"] {
        if !out.iter().any(|p| p == fixed) {
            out.push(fixed.to_string());
        }
    }
    out
}
