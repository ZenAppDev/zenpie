//! Inline `4×4` interface format compatibility state, pure matrix builder, and plain-Chinese
//! runtime summaries (`OpenAI Chat` / `OpenAI Responses` / `Claude` / `Gemini`).

mod matrix_view;
mod snippets;

use std::collections::BTreeSet;

use zenpie_api::{PoolStatus, ProtocolCapabilities, ProtocolStatus, ProviderCapabilityInfo};

use crate::pages::Status;
use crate::plugins::InstalledPluginRow;

#[cfg(test)]
pub(in crate::ui) use matrix_view::{PROTOCOL_ENDPOINT_COPY_COL_W, PROTOCOL_ENDPOINT_LEFT_COL_W};
#[cfg(test)]
pub(in crate::ui) use snippets::PROTOCOL_MATRIX_ROW_LABEL_W;
pub(in crate::ui) use snippets::ProtocolSnippetsView;

/// Built-in native codec identifier returned by `GET /api/v1/protocol`.
pub(super) const BUILTIN_PROTOCOL_ID: &str = "builtin";

/// Canonical ordering of the four chat inference formats (`14-protocol-translation.md`).
pub(super) const GATEWAY_PROTOCOLS: [&str; 4] =
    ["openai_chat", "openai_responses", "anthropic", "gemini"];

/// Canonical ordering of the three non-chat direct-forwarding formats.
pub(super) const PASSTHROUGH_GATEWAY_PROTOCOLS: [&str; 3] = ["embeddings", "rerank", "systemone"];

/// Normalize a protocol identifier to its canonical form.
pub(in crate::ui) fn normalize_protocol_id(raw: &str) -> String {
    crate::agent_sync::normalize_protocol(raw)
}

/// Normalize an AI endpoint listen address into a clean `http(s)://host:port` base URL.
pub(in crate::ui) fn normalize_gateway_base_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "http://127.0.0.1:3625".into();
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        trimmed.trim_end_matches('/').to_string()
    } else {
        format!("http://{}", trimmed.trim_end_matches('/'))
    }
}

/// User-facing descriptor for a single inference format supported by the active service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) struct ProtocolSpec {
    pub(in crate::ui) id: String,
    pub(in crate::ui) label: String,
    pub(in crate::ui) short_label: String,
    pub(in crate::ui) endpoint_path: Option<String>,
    pub(in crate::ui) method_path: String,
    pub(in crate::ui) typical_clients: String,
    pub(in crate::ui) usage_note: String,
}

/// Resolve human-readable display metadata and endpoint path for a format ID.
pub(in crate::ui) fn protocol_spec(raw: &str) -> ProtocolSpec {
    let id = normalize_protocol_id(raw);
    match id.as_str() {
        "openai_chat" => ProtocolSpec {
            id,
            label: "OpenAI Chat".into(),
            short_label: "OpenAI Chat".into(),
            endpoint_path: Some("/v1/chat/completions".into()),
            method_path: "POST /v1/chat/completions".into(),
            typical_clients: "OpenCode、Zed、通用 OpenAI SDK 与第三方客户端".into(),
            usage_note: "通用对话接口，支持流式输出、工具调用与图片输入".into(),
        },
        "openai_responses" => ProtocolSpec {
            id,
            label: "OpenAI Responses".into(),
            short_label: "Responses".into(),
            endpoint_path: Some("/v1/responses".into()),
            method_path: "POST /v1/responses".into(),
            typical_clients: "Codex CLI、新版 OpenAI Responses SDK".into(),
            usage_note: "新一代推理与工具事件流接口，可自动互转其他供应商模型".into(),
        },
        "anthropic" => ProtocolSpec {
            id,
            label: "Anthropic Claude".into(),
            short_label: "Claude".into(),
            endpoint_path: Some("/v1/messages".into()),
            method_path: "POST /v1/messages".into(),
            typical_clients: "Claude Code、Anthropic 官方 SDK".into(),
            usage_note: "Claude 原生接口，可直接调用 OpenAI / Gemini 供应商模型".into(),
        },
        "gemini" => ProtocolSpec {
            id,
            label: "Google Gemini".into(),
            short_label: "Gemini".into(),
            endpoint_path: Some("/v1beta/models/{model}:generateContent".into()),
            method_path: "POST /v1beta/models/{model}:generateContent".into(),
            typical_clients: "Gemini SDK（流式用 :streamGenerateContent）".into(),
            usage_note: "同时兼容 /v1/models 与 publishers 路径别名".into(),
        },
        "embeddings" => ProtocolSpec {
            id,
            label: "Embeddings".into(),
            short_label: "Embeddings".into(),
            endpoint_path: Some("/v1/embeddings".into()),
            method_path: "POST /v1/embeddings".into(),
            typical_clients: "代码索引、本地知识库检索、OpenAI / Voyage / Jina 向量客户端".into(),
            usage_note:
                "按原格式直接转发（保留 input / dimensions 等全部字段，不参与对话格式互转）".into(),
        },
        "rerank" => ProtocolSpec {
            id,
            label: "Rerank".into(),
            short_label: "Rerank".into(),
            endpoint_path: Some("/v1/rerank".into()),
            method_path: "POST /v1/rerank".into(),
            typical_clients: "检索重排客户端（兼容 Cohere / Jina / Voyage / vLLM 格式）".into(),
            usage_note: "按原格式直接转发（保留 query / documents / top_n 等全部字段）".into(),
        },
        "systemone" => ProtocolSpec {
            id,
            label: "SystemOne".into(),
            short_label: "SystemOne".into(),
            endpoint_path: Some("/v1/systemone".into()),
            method_path: "POST /v1/systemone".into(),
            typical_clients: "结构化判定客户端与本机脚本".into(),
            usage_note: "按原格式直接转发（保留 state / questions 等全部字段）".into(),
        },
        other => {
            let label = if other.is_empty() {
                "未知格式".to_string()
            } else {
                other.to_string()
            };
            ProtocolSpec {
                id: other.to_string(),
                label: label.clone(),
                short_label: label,
                endpoint_path: None,
                method_path: "由扩展组件提供".into(),
                typical_clients: "自定义扩展格式客户端".into(),
                usage_note: "由当前启用的外部格式转换组件声明".into(),
            }
        }
    }
}

/// Build a full copyable AI endpoint URL for a format ID.
pub(in crate::ui) fn build_gateway_endpoint_url(
    base_url: &str,
    protocol_id: &str,
) -> Option<String> {
    let spec = protocol_spec(protocol_id);
    let base = normalize_gateway_base_url(base_url);
    spec.endpoint_path.map(|path| format!("{base}{path}"))
}

/// Truthful runtime state of the core `protocol` component.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum ProtocolEngineState {
    BuiltinActive,
    PluginActive {
        plugin_id: String,
        display_name: String,
        generation: Option<u64>,
    },
    ExternalDisabled {
        installed_ids: Vec<String>,
    },
    Inactive,
    Connecting,
}

impl ProtocolEngineState {
    pub(in crate::ui) fn status(&self) -> Status {
        match self {
            Self::BuiltinActive | Self::PluginActive { .. } => Status::Ok,
            Self::ExternalDisabled { .. } => Status::Warn,
            Self::Inactive | Self::Connecting => Status::Idle,
        }
    }

    pub(in crate::ui) fn pill_label(&self) -> &'static str {
        match self {
            Self::BuiltinActive => "内置引擎运行中",
            Self::PluginActive { .. } => "外部组件运行中",
            Self::ExternalDisabled { .. } => "已停用（仅相同格式转发）",
            Self::Inactive => "仅相同格式直接转发",
            Self::Connecting => "读取中",
        }
    }

    pub(in crate::ui) fn engine_title(&self) -> String {
        match self {
            Self::BuiltinActive => "内置接口格式转换引擎".into(),
            Self::PluginActive { display_name, .. } => format!("扩展组件 · {display_name}"),
            Self::ExternalDisabled { .. } => "外部格式转换组件已停用".into(),
            Self::Inactive => "接口格式转换未启用".into(),
            Self::Connecting => "正在连接本地服务".into(),
        }
    }

    pub(in crate::ui) fn is_active(&self) -> bool {
        matches!(self, Self::BuiltinActive | Self::PluginActive { .. })
    }
}

/// Collect installed external plugins occupying the core `protocol` slot.
pub(in crate::ui) fn installed_protocol_plugins(
    installed: &[InstalledPluginRow],
) -> Vec<&InstalledPluginRow> {
    installed
        .iter()
        .filter(|row| row.slots.iter().any(|s| s == "protocol"))
        .collect()
}

/// Resolve the truthful format engine state from live status and installed plugins.
pub(in crate::ui) fn resolve_engine_state(
    status: &ProtocolStatus,
    installed: &[InstalledPluginRow],
    connected: bool,
) -> ProtocolEngineState {
    match status.active_plugin.as_deref() {
        Some(BUILTIN_PROTOCOL_ID) => ProtocolEngineState::BuiltinActive,
        Some(id) if !id.trim().is_empty() => {
            let display_name = installed
                .iter()
                .find(|r| r.id == id)
                .map(|r| {
                    if r.name.trim().is_empty() {
                        r.id.clone()
                    } else {
                        r.name.clone()
                    }
                })
                .unwrap_or_else(|| id.to_string());
            ProtocolEngineState::PluginActive {
                plugin_id: id.to_string(),
                display_name,
                generation: status.generation,
            }
        }
        _ => {
            if !connected {
                return ProtocolEngineState::Connecting;
            }
            let ext_ids: Vec<String> = installed_protocol_plugins(installed)
                .into_iter()
                .map(|r| r.id.clone())
                .collect();
            if !ext_ids.is_empty() {
                ProtocolEngineState::ExternalDisabled {
                    installed_ids: ext_ids,
                }
            } else {
                ProtocolEngineState::Inactive
            }
        }
    }
}

/// Single cell in the `4×4` client-format -> provider-format compatibility matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::ui) enum MatrixCell {
    Passthrough,
    TranslateStreaming,
    TranslateSyncOnly,
    Unsupported,
}

impl MatrixCell {
    pub(in crate::ui) fn label(self) -> &'static str {
        match self {
            Self::Passthrough => "直接转发",
            Self::TranslateStreaming => "流式互转",
            Self::TranslateSyncOnly => "非流式转换",
            Self::Unsupported => "—",
        }
    }
}

/// Structured compatibility matrix strictly derived from `ProtocolStatus.capabilities`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in crate::ui) struct ProtocolMatrixModel {
    pub(in crate::ui) protocols: Vec<String>,
    pub(in crate::ui) directed_pairs: Vec<(String, String, bool)>,
    pub(in crate::ui) supports_strict: bool,
}

impl ProtocolMatrixModel {
    pub(in crate::ui) fn from_capabilities(caps: Option<&ProtocolCapabilities>) -> Self {
        let Some(caps) = caps else {
            return Self::default();
        };

        let mut raw_protocols = BTreeSet::new();
        for proto in &caps.protocols {
            let norm = normalize_protocol_id(proto);
            if !norm.is_empty() && !PASSTHROUGH_GATEWAY_PROTOCOLS.contains(&norm.as_str()) {
                raw_protocols.insert(norm);
            }
        }

        let mut pair_map: std::collections::BTreeMap<(String, String), bool> =
            std::collections::BTreeMap::new();
        for pair in &caps.pairs {
            let from = normalize_protocol_id(&pair.from);
            let to = normalize_protocol_id(&pair.to);
            if from.is_empty()
                || to.is_empty()
                || from == to
                || PASSTHROUGH_GATEWAY_PROTOCOLS.contains(&from.as_str())
                || PASSTHROUGH_GATEWAY_PROTOCOLS.contains(&to.as_str())
            {
                continue;
            }
            raw_protocols.insert(from.clone());
            raw_protocols.insert(to.clone());
            pair_map
                .entry((from, to))
                .and_modify(|streaming| *streaming = *streaming || pair.streaming)
                .or_insert(pair.streaming);
        }

        let mut protocols = Vec::with_capacity(raw_protocols.len());
        for builtin in GATEWAY_PROTOCOLS {
            if raw_protocols.remove(builtin) {
                protocols.push(builtin.to_string());
            }
        }
        protocols.extend(raw_protocols);

        let directed_pairs = pair_map
            .into_iter()
            .map(|((from, to), streaming)| (from, to, streaming))
            .collect();

        Self {
            protocols,
            directed_pairs,
            supports_strict: caps.supports_strict,
        }
    }

    pub(in crate::ui) fn directed_pair_count(&self) -> usize {
        self.directed_pairs.len()
    }

    pub(in crate::ui) fn streaming_pair_count(&self) -> usize {
        self.directed_pairs.iter().filter(|(_, _, s)| *s).count()
    }

    pub(in crate::ui) fn cell(&self, from: &str, to: &str) -> MatrixCell {
        let f = normalize_protocol_id(from);
        let t = normalize_protocol_id(to);
        if f == t {
            return MatrixCell::Passthrough;
        }
        match self
            .directed_pairs
            .iter()
            .find(|(pf, pt, _)| pf == &f && pt == &t)
        {
            Some((_, _, true)) => MatrixCell::TranslateStreaming,
            Some((_, _, false)) => MatrixCell::TranslateSyncOnly,
            None => MatrixCell::Unsupported,
        }
    }
}

pub(in crate::ui) fn format_capability_summary(
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
) -> String {
    match state {
        ProtocolEngineState::Connecting => "正在读取本地服务接口格式状态".into(),
        ProtocolEngineState::ExternalDisabled { .. } => {
            "接口格式转换已暂停 · 当前仅支持相同格式直接转发".into()
        }
        ProtocolEngineState::Inactive => "当前未启用接口格式转换，仅支持相同格式直接转发".into(),
        ProtocolEngineState::BuiltinActive | ProtocolEngineState::PluginActive { .. } => {
            let p_count = matrix.protocols.len();
            let pair_count = matrix.directed_pair_count();
            let stream_count = matrix.streaming_pair_count();
            if p_count == 0 || pair_count == 0 {
                "转换组件已加载，当前仅支持相同格式直接转发".into()
            } else if stream_count == pair_count {
                format!("{p_count} 种对话格式 · {pair_count} 组双向互转（均支持流式输出）")
            } else if stream_count > 0 {
                format!(
                    "{p_count} 种对话格式 · {pair_count} 组格式转换（其中 {stream_count} 组支持流式）"
                )
            } else {
                format!("{p_count} 种对话格式 · {pair_count} 组非流式转换")
            }
        }
    }
}

pub(in crate::ui) fn format_protocol_row_badge(
    matrix: &ProtocolMatrixModel,
    protocol_id: &str,
    active: bool,
) -> String {
    if !active {
        return "仅相同格式直接转发".into();
    }
    let norm = normalize_protocol_id(protocol_id);
    let out_count = matrix
        .directed_pairs
        .iter()
        .filter(|(from, _, _)| from == &norm)
        .count();
    let in_count = matrix
        .directed_pairs
        .iter()
        .filter(|(_, to, _)| to == &norm)
        .count();
    match (out_count, in_count) {
        (0, 0) => "仅相同格式直接转发".into(),
        (o, i) if o == i => format!("双向互转（其余 {o} 种）"),
        (o, 0) => format!("可转出至 {o} 种格式"),
        (0, i) => format!("可从 {i} 种格式转入"),
        (o, i) => format!("转出 {o} / 转入 {i} 种"),
    }
}

pub(in crate::ui) fn format_runtime_stats(status: &ProtocolStatus, active: bool) -> String {
    let mut parts = Vec::new();
    if status.active_streams > 0 {
        parts.push(format!("进行中 {} 条流", status.active_streams));
    }
    if status.translations_ok > 0 || status.translations_failed > 0 {
        parts.push(format!("已转换 {} 次", status.translations_ok));
        if status.translations_failed > 0 {
            parts.push(format!("失败 {} 次", status.translations_failed));
        }
    }
    if parts.is_empty() {
        if active {
            "相同格式直接转发 · 不同格式自动转换".into()
        } else {
            "当前暂无不同格式转换记录".into()
        }
    } else {
        parts.join(" · ")
    }
}

pub(in crate::ui) fn summarize_configured_provider_protocols(
    caps: &[ProviderCapabilityInfo],
    keypools: &[PoolStatus],
    active_protocols: &[String],
) -> String {
    let mut configured_protocols = Vec::new();
    let mut seen = BTreeSet::new();

    for cap in caps {
        let has_key = keypools.iter().any(|kp| {
            kp.plugin == cap.plugin_id && kp.pool == cap.provider_id && !kp.keys.is_empty()
        });
        if !has_key {
            continue;
        }
        for raw in &cap.protocols {
            let norm = normalize_protocol_id(raw);
            if !norm.is_empty()
                && !PASSTHROUGH_GATEWAY_PROTOCOLS.contains(&norm.as_str())
                && seen.insert(norm.clone())
            {
                configured_protocols.push(norm);
            }
        }
    }

    if configured_protocols.is_empty() {
        return "举例：Claude Code 发送 Claude 格式请求时，可直接调用仅支持 OpenAI 兼容格式的供应商模型；Codex、OpenCode 与 Gemini 客户端也能反过来调用其他格式的模型。".into();
    }

    let mut ordered = Vec::new();
    for builtin in GATEWAY_PROTOCOLS {
        if configured_protocols.iter().any(|p| p == builtin) {
            ordered.push(protocol_spec(builtin).label);
        }
    }
    for extra in &configured_protocols {
        if !GATEWAY_PROTOCOLS.contains(&extra.as_str()) {
            ordered.push(protocol_spec(extra).label);
        }
    }

    let provider_formats = ordered.join(" / ");
    if active_protocols.is_empty() {
        return format!(
            "你已配置的供应商原生支持 {provider_formats}；开启接口格式转换后，其他接口格式的 AI 工具也可直接调用这些模型。"
        );
    }

    let client_formats: Vec<String> = active_protocols
        .iter()
        .map(|p| protocol_spec(p).short_label)
        .collect();
    format!(
        "你已配置的供应商原生支持 {provider_formats}；现在任意 {} 客户端连入本地服务时均可直接调用，相同格式直接转发，不同格式自动转换。",
        client_formats.join(" / ")
    )
}

#[cfg(test)]
mod tests {
    use zenpie_api::{PoolKeyStatus, ProtocolCapabilities, ProtocolPair};

    use super::snippets::{protocol_example_snippet, protocol_sdk_snippet};
    use super::*;
    use crate::plugins::PluginHost;

    fn builtin_caps() -> ProtocolCapabilities {
        let protos = ["openai_chat", "openai_responses", "anthropic", "gemini"];
        let mut pairs = Vec::new();
        for from in protos {
            for to in protos {
                if from != to {
                    pairs.push(ProtocolPair {
                        from: from.into(),
                        to: to.into(),
                        streaming: true,
                    });
                }
            }
        }
        ProtocolCapabilities {
            schema_version: 1,
            protocols: protos.iter().map(|s| (*s).into()).collect(),
            pairs,
            supports_strict: true,
            endpoints: Vec::new(),
        }
    }

    fn sample_protocol_plugin(id: &str, name: &str, active: bool) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: name.into(),
            version: "1.1.0".into(),
            kind: "wasm".into(),
            host: PluginHost::Gateway,
            slots: vec!["protocol".into()],
            enabled: active,
            active,
            can_rollback: false,
            pinned: false,
            state_label: if active {
                "运行中".into()
            } else {
                "已停用".into()
            },
            source: "official".into(),
            update: None,
            pending_reasons: Vec::new(),
            sha256: None,
            capabilities: serde_json::Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn normalizes_protocol_aliases_and_endpoint_urls() {
        assert_eq!(normalize_protocol_id("openai"), "openai_chat");
        assert_eq!(normalize_protocol_id("responses"), "openai_responses");
        assert_eq!(normalize_protocol_id("Claude"), "anthropic");
        assert_eq!(normalize_protocol_id("google"), "gemini");
        assert_eq!(normalize_protocol_id("openai_embeddings"), "embeddings");
        assert_eq!(normalize_protocol_id("Cohere_Rerank"), "rerank");
        assert_eq!(normalize_protocol_id("JEV"), "systemone");
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "openai").as_deref(),
            Some("http://127.0.0.1:3625/v1/chat/completions")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "anthropic").as_deref(),
            Some("http://127.0.0.1:3625/v1/messages")
        );
        let mut caps_with_pass = builtin_caps();
        caps_with_pass.protocols.push("embeddings".into());
        let matrix = ProtocolMatrixModel::from_capabilities(Some(&caps_with_pass));
        assert_eq!(
            matrix.protocols,
            vec!["openai_chat", "openai_responses", "anthropic", "gemini"]
        );
    }

    #[core::prelude::v1::test]
    fn resolves_engine_states_and_4x4_matrix_accurately() {
        let empty = ProtocolStatus::default();
        assert_eq!(
            resolve_engine_state(&empty, &[], false),
            ProtocolEngineState::Connecting
        );
        let builtin = ProtocolStatus {
            active_plugin: Some("builtin".into()),
            generation: Some(1),
            capabilities: Some(builtin_caps()),
            ..ProtocolStatus::default()
        };
        assert_eq!(
            resolve_engine_state(&builtin, &[], true),
            ProtocolEngineState::BuiltinActive
        );
        let ext_disabled = vec![sample_protocol_plugin(
            "protocol-bridge",
            "接口格式转换",
            false,
        )];
        assert_eq!(
            resolve_engine_state(&empty, &ext_disabled, true),
            ProtocolEngineState::ExternalDisabled {
                installed_ids: vec!["protocol-bridge".into()],
            }
        );

        let full = ProtocolMatrixModel::from_capabilities(Some(&builtin_caps()));
        assert_eq!(full.directed_pair_count(), 12);
        assert_eq!(full.streaming_pair_count(), 12);
        assert_eq!(full.cell("openai", "openai_chat"), MatrixCell::Passthrough);
        assert_eq!(
            full.cell("anthropic", "openai_chat"),
            MatrixCell::TranslateStreaming
        );
        assert_eq!(
            format_protocol_row_badge(&full, "openai_chat", true),
            "双向互转（其余 3 种）"
        );
        assert_eq!(
            format_protocol_row_badge(&full, "openai_chat", false),
            "仅相同格式直接转发"
        );
    }

    #[core::prelude::v1::test]
    fn runtime_stats_and_snippets_use_plain_chinese() {
        let idle = ProtocolStatus::default();
        assert!(format_runtime_stats(&idle, true).contains("相同格式直接转发"));
        assert!(format_runtime_stats(&idle, false).contains("暂无"));

        let busy = ProtocolStatus {
            active_streams: 2,
            translations_ok: 14,
            translations_failed: 1,
            ..ProtocolStatus::default()
        };
        let line = format_runtime_stats(&busy, true);
        assert!(line.contains("进行中 2 条流"));
        assert!(line.contains("已转换 14 次"));
        assert!(line.contains("失败 1 次"));

        let base = "http://127.0.0.1:3625";
        assert!(protocol_example_snippet(0, base).contains("/v1/chat/completions"));
        assert!(protocol_example_snippet(1, base).contains("/v1/responses"));
        assert!(protocol_example_snippet(2, base).contains("/v1/messages"));
        assert!(
            protocol_example_snippet(3, base)
                .contains("/v1beta/models/YOUR_ENABLED_MODEL:generateContent")
        );
        assert!(protocol_sdk_snippet(0, base).contains("base_url"));

        let caps = vec![ProviderCapabilityInfo {
            plugin_id: "provider-glm".into(),
            provider_id: "glm-coding".into(),
            name: "智谱 GLM".into(),
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        }];
        let pools = vec![PoolStatus {
            plugin: "provider-glm".into(),
            pool: "glm-coding".into(),
            strategy: "round_robin".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "primary".into(),
                masked: "sk-••••9f2a".into(),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        }];
        let active_protos: Vec<String> = GATEWAY_PROTOCOLS.iter().map(|s| (*s).into()).collect();
        let summary = summarize_configured_provider_protocols(&caps, &pools, &active_protos);
        assert!(summary.contains("OpenAI Chat"));
    }
}
