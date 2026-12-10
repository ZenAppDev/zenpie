//! Protocol Translation (`协议转换`) UX for ZenPie Desktop:
//! - Replaces vague "接口格式自动转换" copy on `路由与限制` (`PageId::Routing`) with concrete,
//!   truthful, everyday-language answers to "转换什么" (exact active engine & real directed
//!   protocol pairs from `GET /api/v1/protocol`) and "怎么用" (zero-config AI Tools flow +
//!   copyable local gateway endpoints).
//! - Provides an interactive 580px Material 3 Detail Sheet (`open_protocol_detail_sheet`)
//!   showing the live `M → N` translation matrix, copyable endpoints and multi-protocol snippets,
//!   lossy degradation rules, and exclusive `protocol` slot plugin switching.
//! - Keeps every displayed protocol, endpoint, and capability 100% aligned with `zenpied`
//!   (`crates/zenpied/src/gateway/inference.rs`, `protocol.rs`, `protocol_codec.rs`).

use std::collections::BTreeSet;

use gpui_kit::component::{Icon, IconName, WindowExt};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    PoolStatus, ProtocolCapabilities, ProtocolConfig, ProtocolLossyMode, ProtocolStatus,
    ProviderCapabilityInfo, protocol_headers,
};

use super::components::{
    c, dot, metric_text, mono, mono_chip, section_divider, section_heading, status_pill,
    subtle_pill, text, tonal_section, weight,
};
use super::motion::{animate_sheet_enter, state_layer_hover};
use super::state::LiveMatrix;
use super::*;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::session::Command;

/// Built-in native codec identifier returned by `GET /api/v1/protocol` (`ADR-0014`).
const BUILTIN_PROTOCOL_ID: &str = "builtin";

/// Canonical ordering of the four gateway-native chat inference protocols (`14-protocol-translation.md`).
const GATEWAY_PROTOCOLS: [&str; 4] = ["openai_chat", "openai_responses", "anthropic", "gemini"];

/// Canonical ordering of the three non-chat same-protocol passthrough protocols (`passthrough-protocols-scope.md`).
const PASSTHROUGH_GATEWAY_PROTOCOLS: [&str; 3] = ["embeddings", "rerank", "systemone"];

/// Normalize a protocol identifier to its canonical gateway form (aligned with `zenpie_core::router::normalize_protocol`).
pub(super) fn normalize_protocol_id(raw: &str) -> String {
    crate::agent_sync::normalize_protocol(raw)
}

/// Normalize a gateway inference address into a clean `http(s)://host:port` base URL without trailing `/`.
pub(super) fn normalize_gateway_base_url(raw: &str) -> String {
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

/// User-facing descriptor for a single inference protocol supported by the gateway or plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ProtocolSpec {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) short_label: String,
    pub(super) endpoint_path: Option<String>,
    pub(super) method_path: String,
    pub(super) typical_clients: String,
    pub(super) usage_note: String,
}

/// Resolve human-readable display metadata and real gateway endpoint path for a protocol ID.
pub(super) fn protocol_spec(raw: &str) -> ProtocolSpec {
    let id = normalize_protocol_id(raw);
    match id.as_str() {
        "openai_chat" => ProtocolSpec {
            id,
            label: "OpenAI Chat".into(),
            short_label: "OpenAI Chat".into(),
            endpoint_path: Some("/v1/chat/completions".into()),
            method_path: "POST /v1/chat/completions".into(),
            typical_clients: "OpenCode、Zed、通用 OpenAI SDK 与第三方客户端".into(),
            usage_note: "最通用的对话接口，支持流式 SSE、工具调用与图片".into(),
        },
        "openai_responses" => ProtocolSpec {
            id,
            label: "OpenAI Responses".into(),
            short_label: "Responses".into(),
            endpoint_path: Some("/v1/responses".into()),
            method_path: "POST /v1/responses".into(),
            typical_clients: "Codex、新版 OpenAI Responses SDK".into(),
            usage_note: "OpenAI 新一代推理与工具事件流接口，可互转其他供应商".into(),
        },
        "anthropic" => ProtocolSpec {
            id,
            label: "Anthropic Messages".into(),
            short_label: "Anthropic".into(),
            endpoint_path: Some("/v1/messages".into()),
            method_path: "POST /v1/messages".into(),
            typical_clients: "Claude Code、Anthropic 官方 SDK".into(),
            usage_note: "Claude 原生格式，可透明调用 OpenAI / Gemini 供应商模型".into(),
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
            typical_clients: "代码索引、本地 RAG、OpenAI / Voyage / Jina / vLLM 嵌入客户端".into(),
            usage_note:
                "同协议直通（保留 input / dimensions / encoding_format 等全部字段，不做跨协议转换）"
                    .into(),
        },
        "rerank" => ProtocolSpec {
            id,
            label: "Rerank".into(),
            short_label: "Rerank".into(),
            endpoint_path: Some("/v1/rerank".into()),
            method_path: "POST /v1/rerank".into(),
            typical_clients: "检索重排客户端（兼容 Cohere / Jina / Voyage / vLLM 格式）".into(),
            usage_note: "同协议直通（保留 query / documents / top_n 等全部字段，不做跨协议转换）"
                .into(),
        },
        "systemone" => ProtocolSpec {
            id,
            label: "SystemOne".into(),
            short_label: "SystemOne".into(),
            endpoint_path: Some("/v1/systemone".into()),
            method_path: "POST /v1/systemone".into(),
            typical_clients: "TypeSafe Jev 结构化判定客户端与本机脚本".into(),
            usage_note: "同协议直通（保留 state / questions 等全部字段，不做跨协议转换）".into(),
        },
        other => {
            let label = if other.is_empty() {
                "未知协议".to_string()
            } else {
                other.to_string()
            };
            ProtocolSpec {
                id: other.to_string(),
                label: label.clone(),
                short_label: label,
                endpoint_path: None,
                method_path: "由扩展插件提供".into(),
                typical_clients: "自定义扩展协议客户端".into(),
                usage_note: "由当前激活的外部 protocol 插件声明".into(),
            }
        }
    }
}

/// Build a full copyable gateway endpoint URL for a protocol ID (returns `None` for custom protocols
/// without a fixed gateway path).
pub(super) fn build_gateway_endpoint_url(base_url: &str, protocol_id: &str) -> Option<String> {
    let spec = protocol_spec(protocol_id);
    let base = normalize_gateway_base_url(base_url);
    spec.endpoint_path.map(|path| format!("{base}{path}"))
}

/// Truthful runtime state of the exclusive `protocol` slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ProtocolEngineState {
    /// Built-in native 4-protocol codec is active (`active_plugin == Some("builtin")`).
    BuiltinActive,
    /// An external `Slot::Protocol` Wasm plugin is active and overrides the built-in codec.
    PluginActive {
        plugin_id: String,
        display_name: String,
        generation: Option<u64>,
    },
    /// At least one external `Slot::Protocol` plugin is installed on disk but none is enabled,
    /// so cross-protocol translation is disabled (same-protocol passthrough only).
    ExternalDisabled { installed_ids: Vec<String> },
    /// Connected to gateway, but no protocol translator is active.
    Inactive,
    /// Gateway status has not been loaded yet.
    Connecting,
}

impl ProtocolEngineState {
    pub(super) fn status(&self) -> Status {
        match self {
            Self::BuiltinActive | Self::PluginActive { .. } => Status::Ok,
            Self::ExternalDisabled { .. } => Status::Warn,
            Self::Inactive | Self::Connecting => Status::Idle,
        }
    }

    pub(super) fn pill_label(&self) -> &'static str {
        match self {
            Self::BuiltinActive => "内置运行中",
            Self::PluginActive { .. } => "扩展运行中",
            Self::ExternalDisabled { .. } => "已停用（仅直通）",
            Self::Inactive => "仅同协议直通",
            Self::Connecting => "读取中",
        }
    }

    pub(super) fn engine_title(&self) -> String {
        match self {
            Self::BuiltinActive => "内置协议转换引擎".into(),
            Self::PluginActive { display_name, .. } => format!("扩展引擎 · {display_name}"),
            Self::ExternalDisabled { .. } => "外部协议插件已停用".into(),
            Self::Inactive => "协议转换未激活".into(),
            Self::Connecting => "正在连接本地网关".into(),
        }
    }

    pub(super) fn is_active(&self) -> bool {
        matches!(self, Self::BuiltinActive | Self::PluginActive { .. })
    }
}

/// Collect installed external plugins occupying the exclusive `protocol` slot.
pub(super) fn installed_protocol_plugins(
    installed: &[InstalledPluginRow],
) -> Vec<&InstalledPluginRow> {
    installed
        .iter()
        .filter(|row| row.slots.iter().any(|s| s == "protocol"))
        .collect()
}

/// Resolve the truthful protocol engine state from live status and installed plugins.
pub(super) fn resolve_engine_state(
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

/// Single cell in the directed `inbound (M) -> upstream (N)` translation matrix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum MatrixCell {
    /// Same protocol (`M == N`): zero-copy passthrough, never invokes translator.
    Passthrough,
    /// Cross-protocol translation with streaming SSE & non-streaming support.
    TranslateStreaming,
    /// Cross-protocol translation (non-streaming only).
    TranslateSyncOnly,
    /// Conversion not declared by the active translator.
    Unsupported,
}

impl MatrixCell {
    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Passthrough => "直通",
            Self::TranslateStreaming => "流式互转",
            Self::TranslateSyncOnly => "非流式",
            Self::Unsupported => "—",
        }
    }
}

/// Structured capability matrix strictly derived from `ProtocolStatus.capabilities`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(super) struct ProtocolMatrixModel {
    pub(super) protocols: Vec<String>,
    pub(super) directed_pairs: Vec<(String, String, bool)>,
    pub(super) supports_strict: bool,
}

impl ProtocolMatrixModel {
    /// Derive a normalized, deduplicated matrix from optional `ProtocolCapabilities`.
    pub(super) fn from_capabilities(caps: Option<&ProtocolCapabilities>) -> Self {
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

        // Present the 4 gateway-native protocols in canonical order first, then any custom ones.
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

    pub(super) fn directed_pair_count(&self) -> usize {
        self.directed_pairs.len()
    }

    pub(super) fn streaming_pair_count(&self) -> usize {
        self.directed_pairs.iter().filter(|(_, _, s)| *s).count()
    }

    pub(super) fn cell(&self, from: &str, to: &str) -> MatrixCell {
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

/// Concise capability summary line strictly truthful to the active state & matrix.
pub(super) fn format_capability_summary(
    state: &ProtocolEngineState,
    matrix: &ProtocolMatrixModel,
) -> String {
    match state {
        ProtocolEngineState::Connecting => "等待读取本地服务协议转换状态".into(),
        ProtocolEngineState::ExternalDisabled { .. } => {
            "跨格式转换已关闭 · 当前仅允许客户端与供应商使用同一种协议直通".into()
        }
        ProtocolEngineState::Inactive => "未启用跨格式转换 · 当前仅支持同协议直通".into(),
        ProtocolEngineState::BuiltinActive | ProtocolEngineState::PluginActive { .. } => {
            let p_count = matrix.protocols.len();
            let pair_count = matrix.directed_pair_count();
            let stream_count = matrix.streaming_pair_count();
            if p_count == 0 || pair_count == 0 {
                "引擎已加载，但未声明跨协议转换对（仅支持同协议直通）".into()
            } else if stream_count == pair_count {
                format!("{p_count} 套协议 · {pair_count} 组双向互转（均支持流式 SSE）")
            } else if stream_count > 0 {
                format!(
                    "{p_count} 套协议 · {pair_count} 组有向转换（其中 {stream_count} 组支持流式）"
                )
            } else {
                format!("{p_count} 套协议 · {pair_count} 组非流式转换")
            }
        }
    }
}

/// Concise per-protocol translation direction subtitle derived from real `matrix.directed_pairs`.
pub(super) fn format_protocol_row_badge(
    matrix: &ProtocolMatrixModel,
    protocol_id: &str,
    active: bool,
) -> String {
    if !active {
        return "仅同协议直通".into();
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
        (0, 0) => "仅同协议直通".into(),
        (o, i) if o == i => format!("双向互转（其余 {o} 种）"),
        (o, 0) => format!("可转出至 {o} 种格式"),
        (0, i) => format!("可从 {i} 种格式转入"),
        (o, i) => format!("转出 {o} / 转入 {i} 种"),
    }
}

/// Concise runtime statistics note for the card header.
pub(super) fn format_runtime_stats(status: &ProtocolStatus, active: bool) -> String {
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
            "同协议零拷贝直通 · 异协议自动转换".into()
        } else {
            "当前暂无跨协议转换记录".into()
        }
    } else {
        parts.join(" · ")
    }
}

/// Build a concrete, truthful contextual example grounded in the user's configured providers.
pub(super) fn summarize_configured_provider_protocols(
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
        let raw_protos: &[String] = &cap.protocols;
        if raw_protos.is_empty() {
            continue;
        }
        for raw in raw_protos {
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
        return "举例：Claude Code 发 Anthropic 格式请求时，可直接调用仅支持 OpenAI 兼容格式的供应商模型；OpenAI / Codex / Gemini 客户端也能反过来调用其他格式的模型。".into();
    }

    // Order in canonical order for readability.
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
            "你已配置的供应商原生支持 {provider_formats}；开启协议转换后，其他接口格式的 AI 工具也可跨格式调用这些模型。"
        );
    }

    let client_formats: Vec<String> = active_protocols
        .iter()
        .map(|p| protocol_spec(p).short_label)
        .collect();
    format!(
        "你已配置的供应商原生支持 {provider_formats}；现在任意 {} 客户端连入本机网关时，都可直接透明调用，遇到格式不同自动互转。",
        client_formats.join(" / ")
    )
}

/// Protocol example tabs inside the interactive Protocol Detail Sheet.
pub(super) const EXAMPLE_TAB_LABELS: [&str; 4] =
    ["OpenAI Chat", "OpenAI Responses", "Anthropic", "Gemini"];

/// Build a copyable, truthful curl call example for each of the 4 gateway-native protocols.
pub(super) fn protocol_example_snippet(tab: usize, base_url: &str) -> String {
    let base = normalize_gateway_base_url(base_url);
    match tab {
        0 => format!(
            "# OpenAI Chat（可跨格式调用 Anthropic / Gemini 等模型）\n\
             curl {base}/v1/chat/completions \\\n\
               -H \"Authorization: Bearer YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"model\": \"YOUR_ENABLED_MODEL\",\n\
                 \"stream\": true,\n\
                 \"messages\": [{{\"role\": \"user\", \"content\": \"你好\"}}]\n\
               }}'"
        ),
        1 => format!(
            "# OpenAI Responses（Codex / 新版 SDK，自动跨协议）\n\
             curl {base}/v1/responses \\\n\
               -H \"Authorization: Bearer YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"model\": \"YOUR_ENABLED_MODEL\",\n\
                 \"stream\": true,\n\
                 \"input\": \"你好\"\n\
               }}'"
        ),
        2 => format!(
            "# Anthropic Messages（Claude Code，可调用 OpenAI 模型）\n\
             curl {base}/v1/messages \\\n\
               -H \"x-api-key: YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"anthropic-version: 2023-06-01\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"model\": \"YOUR_ENABLED_MODEL\",\n\
                 \"max_tokens\": 1024,\n\
                 \"stream\": true,\n\
                 \"messages\": [{{\"role\": \"user\", \"content\": \"你好\"}}]\n\
               }}'"
        ),
        _ => format!(
            "# Google Gemini（流式改 :streamGenerateContent?alt=sse）\n\
             curl \"{base}/v1beta/models/YOUR_ENABLED_MODEL:generateContent\" \\\n\
               -H \"x-goog-api-key: YOUR_ZENPIE_API_KEY\" \\\n\
               -H \"Content-Type: application/json\" \\\n\
               -d '{{\n\
                 \"contents\": [{{\n\
                   \"role\": \"user\",\n\
                   \"parts\": [{{\"text\": \"你好\"}}]\n\
                 }}]\n\
               }}'"
        ),
    }
}

/// Protocols to show in the endpoint list: active matrix protocols if available, otherwise the 4
/// gateway-native protocols (which always serve same-protocol passthrough).
fn endpoint_list_protocols(matrix: &ProtocolMatrixModel) -> Vec<String> {
    if !matrix.protocols.is_empty() {
        matrix.protocols.clone()
    } else {
        GATEWAY_PROTOCOLS.iter().map(|s| (*s).to_string()).collect()
    }
}

/// Render a color-coded badge for a single cell in the `M → N` matrix.
fn render_matrix_cell_badge(p: &Palette, cell: MatrixCell) -> Div {
    let dark = p.is_dark();
    let (fg, bg) = match cell {
        MatrixCell::Passthrough => (p.text_secondary, c(p.surface_container_high())),
        MatrixCell::TranslateStreaming => (p.ok, c(p.ok).opacity(if dark { 0.18 } else { 0.11 })),
        MatrixCell::TranslateSyncOnly => {
            (p.warn, c(p.warn).opacity(if dark { 0.18 } else { 0.11 }))
        }
        MatrixCell::Unsupported => (
            p.text_tertiary(),
            c(p.surface_container_high()).opacity(0.45),
        ),
    };
    div()
        .px(px(6.))
        .py(px(3.))
        .rounded(px(6.))
        .bg(bg)
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(super::components::scaled_rem(11.))
                .font_weight(weight(500))
                .line_height(super::components::scaled_rem(14.))
                .text_color(c(fg))
                .whitespace_nowrap()
                .child(cell.label()),
        )
}

// =========================================================================
// Interactive 580px Material 3 Detail Sheet
// =========================================================================

struct ProtocolDetailSheetView {
    shell: Entity<ShellView>,
    _shell_sub: Subscription,
    tx: UnboundedSender<Command>,
    example_tab: usize,
    copied_notice: Option<String>,
    sheet_anim_id: SharedString,
}

/// Open the interactive 580px Material 3 Protocol Translation Detail Sheet showing the live
/// directed `M → N` matrix, copyable endpoints & examples, feature coverage, and slot management.
pub(super) fn open_protocol_detail_sheet(
    window: &mut Window,
    cx: &mut App,
    shell: Entity<ShellView>,
    tx: UnboundedSender<Command>,
) {
    let sheet_anim_id: SharedString =
        format!("protocol-detail-sheet-{}", zenpie_x::now_unix_secs()).into();
    let view = cx.new(|cx: &mut Context<ProtocolDetailSheetView>| {
        let sub = cx.observe(&shell, |_, _, cx| cx.notify());
        ProtocolDetailSheetView {
            shell: shell.clone(),
            _shell_sub: sub,
            tx,
            example_tab: 0,
            copied_notice: None,
            sheet_anim_id,
        }
    });

    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(580.))
            .overlay_closable(true)
            .title("协议转换 · 转换矩阵与接入说明")
            .child(view.clone())
    });
}

impl ProtocolDetailSheetView {
    fn copy_text(&mut self, value: String, label: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(value));
        let msg = format!("已复制{label}");
        self.copied_notice = Some(msg.clone());
        self.shell.update(cx, |shell, cx| {
            if let Some(live) = &mut shell.live {
                live.message = Some(msg.clone());
            }
            cx.notify();
        });
        cx.notify();
    }

    fn navigate_and_close(&self, page: PageId, window: &mut Window, cx: &mut Context<Self>) {
        self.shell.update(cx, |shell, cx| {
            shell.goto(page);
            cx.notify();
        });
        window.close_sheet(cx);
    }

    fn navigate_to_plugins_and_close(
        &self,
        tab: PluginTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.shell.update(cx, |shell, cx| {
            shell.open_plugins_tab(tab, cx);
        });
        window.close_sheet(cx);
    }

    fn render_matrix_section(
        &self,
        p: &Palette,
        state: &ProtocolEngineState,
        matrix: &ProtocolMatrixModel,
    ) -> Div {
        let mut section = div().flex().flex_col().gap(px(8.)).child(section_heading(
            p,
            IconName::Replace,
            "支持互转矩阵（入站客户端 → 上游供应商）",
            None,
        ));

        if matrix.protocols.is_empty() {
            return section.child(
                tonal_section(p).p(px(14.)).child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    if matches!(state, ProtocolEngineState::ExternalDisabled { .. }) {
                        "当前外部协议转换插件已停用，仅允许入站客户端与上游供应商使用同一种协议直通。启用插件或在「插件管理」卸载以恢复内置 4 协议互通。"
                    } else {
                        "当前未激活跨协议转换能力，网关仅允许同协议零拷贝直通。"
                    },
                )),
            );
        }

        let mut header_row = div()
            .px(px(10.))
            .py(px(8.))
            .bg(c(p.surface_container_high()))
            .flex()
            .items_center()
            .gap(px(6.))
            .child(div().w(px(110.)).flex_none().child(text(
                type_scale::SUB,
                p.text_secondary,
                "入站 \\ 上游",
            )));
        for target in &matrix.protocols {
            let spec = protocol_spec(target);
            header_row = header_row.child(
                div().flex_1().min_w_0().flex().justify_center().child(
                    text(type_scale::SUB, p.text_primary, spec.short_label)
                        .font_weight(weight(600))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                ),
            );
        }

        let mut table = tonal_section(p).overflow_hidden().child(header_row);
        for from in &matrix.protocols {
            let from_spec = protocol_spec(from);
            let mut row = div()
                .px(px(10.))
                .py(px(8.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div().w(px(110.)).flex_none().child(
                        text(type_scale::SUB, p.text_primary, from_spec.short_label)
                            .font_weight(weight(500))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
                );
            for to in &matrix.protocols {
                let cell = matrix.cell(from, to);
                row = row.child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(render_matrix_cell_badge(p, cell)),
                );
            }
            table = table.child(row);
        }

        section = section.child(table).child(text(
            type_scale::SUB,
            p.text_secondary,
            "说明：同协议候选永远排在最前并走零拷贝直通；只有客户端协议与供应商协议不一致时才自动执行请求与响应转换。",
        ));
        section
    }

    fn render_passthrough_section(
        &self,
        p: &Palette,
        base_url: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let mut rows = tonal_section(p).overflow_hidden();
        for (idx, proto_id) in PASSTHROUGH_GATEWAY_PROTOCOLS.iter().enumerate() {
            let spec = protocol_spec(proto_id);
            let full_url = build_gateway_endpoint_url(base_url, proto_id);
            let copy_label = format!("{} 接口地址", spec.label);
            let mut row = div()
                .px(px(12.))
                .py(px(9.))
                .when(idx > 0, |d| {
                    d.border_t_1().border_color(c(p.outline_variant()))
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    text(type_scale::BODY, p.text_primary, spec.label.clone())
                                        .font_weight(weight(600)),
                                )
                                .child(mono_chip(p, spec.method_path.clone(), cx))
                                .child(subtle_pill(p, "仅同协议直通")),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("{} · {}", spec.typical_clients, spec.usage_note),
                        )),
                );

            if let Some(url) = full_url {
                row = row.child(
                    Button::new(SharedString::from(format!(
                        "proto-sheet-copy-pass-{proto_id}"
                    )))
                    .label("复制")
                    .icon(IconName::Copy)
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.copy_text(url.clone(), &copy_label, cx);
                    })),
                );
            }
            rows = rows.child(row);
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::Network,
                "非对话推理协议 · 同协议直通端点（不参与跨协议互转）",
                None,
            ))
            .child(rows)
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "复用同一把本地访问密钥、多密钥池切换、跨候选故障切换与单跳联邦转发；同步编程 AI 工具配置时自动剔除纯透传模型。",
            ))
    }

    fn render_endpoints_and_examples(
        &self,
        p: &Palette,
        base_url: &str,
        matrix: &ProtocolMatrixModel,
        cx: &mut Context<Self>,
    ) -> Div {
        let protos = endpoint_list_protocols(matrix);
        let mut rows = tonal_section(p).overflow_hidden();

        for (idx, proto_id) in protos.iter().enumerate() {
            let spec = protocol_spec(proto_id);
            let full_url = build_gateway_endpoint_url(base_url, proto_id);
            let copy_label = format!("{} 接口地址", spec.label);
            let mut row = div()
                .px(px(12.))
                .py(px(10.))
                .when(idx > 0, |d| {
                    d.border_t_1().border_color(c(p.outline_variant()))
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    text(type_scale::BODY, p.text_primary, spec.label.clone())
                                        .font_weight(weight(600)),
                                )
                                .child(mono_chip(p, spec.method_path.clone(), cx)),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("{} · {}", spec.typical_clients, spec.usage_note),
                        )),
                );

            if let Some(url) = full_url {
                row = row.child(
                    Button::new(SharedString::from(format!("proto-sheet-copy-{proto_id}")))
                        .label("复制")
                        .icon(IconName::Copy)
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.copy_text(url.clone(), &copy_label, cx);
                        })),
                );
            }
            rows = rows.child(row);
        }

        // Model discovery endpoints note
        let models_line = format!(
            "模型目录查询：GET {base_url}/v1/models（列出全部启用模型及 protocols，跨对话协议可达模型附带 translated: true） · GET {base_url}/v1beta/models（Gemini）"
        );

        // Example snippet switcher
        let hover_bg = state_layer_hover(p, false);
        let mut tab_bar = div()
            .flex()
            .flex_wrap()
            .p(px(3.))
            .gap(px(2.))
            .rounded(px(10.))
            .bg(c(p.segment_track()));
        for (idx, label) in EXAMPLE_TAB_LABELS.iter().enumerate() {
            let active = idx == self.example_tab;
            tab_bar = tab_bar.child(
                div()
                    .id(SharedString::from(format!("proto-ex-tab-{idx}")))
                    .cursor_pointer()
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(8.))
                    .when(active, |d| d.bg(c(p.primary_container)))
                    .when(!active, |d| d.hover(move |h| h.bg(hover_bg)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.example_tab = idx;
                        cx.notify();
                    }))
                    .child(
                        text(
                            type_scale::SUB,
                            if active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            },
                            *label,
                        )
                        .font_weight(weight(if active {
                            600
                        } else {
                            500
                        })),
                    ),
            );
        }

        let snippet = protocol_example_snippet(self.example_tab, base_url);
        let snippet_copy = snippet.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Globe,
                "怎么用：本机网关入站接口与示例",
                Some(
                    Button::new("proto-sheet-goto-gw")
                        .label("管理访问密钥")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate_and_close(PageId::Gateway, window, cx);
                        }))
                        .into_any_element(),
                ),
            ))
            .child(rows)
            .child(text(type_scale::SUB, p.text_secondary, models_line))
            .child(
                tonal_section(p)
                    .p(px(12.))
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(tab_bar)
                            .child(
                                Button::new("proto-sheet-copy-snippet")
                                    .label("复制示例")
                                    .icon(IconName::Copy)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.copy_text(snippet_copy.clone(), "调用示例", cx);
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .p(px(12.))
                            .rounded(px(8.))
                            .bg(c(p.surface_container_high()))
                            .overflow_hidden()
                            .child(mono(p.text_primary, snippet, cx)),
                    ),
            )
    }

    fn render_coverage_section(&self, p: &Palette) -> Div {
        let items = [
            (
                "已完整转换的内容",
                "系统提示词、多轮文本与图片（Base64 / URL）、工具定义与工具调用/结果（Tool Use / Function Calling）、思考/推理文本、基础采样参数（max_tokens / temperature / top_p / stop）、流式 SSE 增量事件与 Token 用量、非 2xx 错误体规范化。",
            ),
            (
                "厂商专属参数降级规则",
                "跨协议无法直接表达的字段（如 OpenAI 的 logprobs / seed / n>1 / previous_response_id、Anthropic 的 cache_control、跨厂商加密思考签名）在「尽量兼容」下会安全忽略并记入请求明细与可选响应头；「严格校验」下会直接返回 400 错误。",
            ),
        ];

        let mut box_div = tonal_section(p).p(px(14.)).gap(px(10.));
        for (idx, (title, desc)) in items.iter().enumerate() {
            box_div = box_div.child(
                div()
                    .when(idx > 0, |d| {
                        d.pt(px(10.))
                            .border_t_1()
                            .border_color(c(p.outline_variant()))
                    })
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(text(type_scale::BODY, p.text_primary, *title).font_weight(weight(500)))
                    .child(text(type_scale::SUB, p.text_secondary, *desc)),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::Info,
                "转换范围与降级说明",
                None,
            ))
            .child(box_div)
    }

    fn render_slot_section(
        &self,
        p: &Palette,
        state: &ProtocolEngineState,
        ext_plugins: &[InstalledPluginRow],
        cx: &mut Context<Self>,
    ) -> Div {
        let mut box_div = tonal_section(p).p(px(14.)).gap(px(10.));

        if ext_plugins.is_empty() {
            box_div = box_div.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                text(type_scale::BODY, p.text_primary, "当前使用内置 4 协议引擎")
                                    .font_weight(weight(500)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "未安装外部 protocol 插件时自动生效，开箱即用；如需替换为自定义协议插件，可在「插件管理」中安装。",
                            )),
                    )
                    .child(
                        Button::new("proto-sheet-open-plugins")
                            .label("前往插件市场")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.navigate_to_plugins_and_close(PluginTab::Catalog, window, cx);
                            })),
                    ),
            );
        } else {
            box_div = box_div.child(text(
                type_scale::SUB,
                p.text_secondary,
                "protocol 为独占槽位：磁盘存在外部 protocol 插件时以外部插件状态为准（如需恢复内置引擎，请在「插件管理」中卸载外部协议插件）。",
            ));
            for (idx, plugin) in ext_plugins.iter().enumerate() {
                let is_active = matches!(
                    state,
                    ProtocolEngineState::PluginActive { plugin_id, .. } if plugin_id == &plugin.id
                );
                let label = if plugin.name.trim().is_empty() {
                    plugin.id.clone()
                } else {
                    plugin.name.clone()
                };
                let pid_act = plugin.id.clone();
                let pid_dis = plugin.id.clone();
                let tx_act = self.tx.clone();
                let tx_dis = self.tx.clone();

                box_div = box_div.child(
                    div()
                        .when(idx > 0, |d| {
                            d.pt(px(8.))
                                .border_t_1()
                                .border_color(c(p.outline_variant()))
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(p, if is_active { Status::Ok } else { Status::Idle }))
                                .child(
                                    text(type_scale::BODY, p.text_primary, label)
                                        .font_weight(weight(500)),
                                )
                                .child(mono_chip(p, format!("v{}", plugin.version), cx))
                                .child(status_pill(
                                    p,
                                    if is_active { Status::Ok } else { Status::Idle },
                                    if is_active {
                                        "当前激活"
                                    } else {
                                        "未启用"
                                    },
                                )),
                        )
                        .child(if is_active {
                            Button::new(SharedString::from(format!("proto-slot-off-{}", plugin.id)))
                                .label("停用")
                                .outline()
                                .compact()
                                .on_click(move |_, _, _| {
                                    let _ = tx_dis.send(Command::SetPluginEnabled {
                                        id: pid_dis.clone(),
                                        host: PluginHost::Gateway,
                                        enabled: false,
                                    });
                                })
                        } else {
                            Button::new(SharedString::from(format!("proto-slot-on-{}", plugin.id)))
                                .label("设为当前引擎")
                                .primary()
                                .compact()
                                .on_click(move |_, _, _| {
                                    let _ = tx_act.send(Command::SwitchExclusive {
                                        id: pid_act.clone(),
                                        slot: "protocol".into(),
                                        host: PluginHost::Gateway,
                                    });
                                })
                        }),
                );
            }
            box_div = box_div.child(
                div().flex().justify_end().child(
                    Button::new("proto-sheet-manage-plugins")
                        .label("在插件管理中查看")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.navigate_to_plugins_and_close(PluginTab::Middleware, window, cx);
                        })),
                ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::GalleryVerticalEnd,
                "转换引擎槽位（内置 / 扩展插件）",
                None,
            ))
            .child(box_div)
    }
}

impl Render for ProtocolDetailSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, reduce_motion, connected, base_url, proto_status, ext_plugins) = {
            let shell_ref = self.shell.read(cx);
            let p = *shell_ref.palette();
            let rm = shell_ref.reduce_motion();
            let (connected, base_url, proto_status, ext_plugins) = match &shell_ref.live {
                Some(live) => {
                    let connected = live.overview.is_some();
                    let base = live
                        .overview
                        .as_ref()
                        .map(|ov| normalize_gateway_base_url(&ov.status.inference_addr))
                        .unwrap_or_else(|| "http://127.0.0.1:3625".into());
                    let installed = live
                        .local_plugins
                        .as_ref()
                        .map(|lp| lp.installed.as_slice())
                        .unwrap_or(&[]);
                    let ext: Vec<InstalledPluginRow> = installed_protocol_plugins(installed)
                        .into_iter()
                        .cloned()
                        .collect();
                    (connected, base, live.protocol.clone(), ext)
                }
                None => (
                    false,
                    "http://127.0.0.1:3625".into(),
                    ProtocolStatus::default(),
                    Vec::new(),
                ),
            };
            (p, rm, connected, base_url, proto_status, ext_plugins)
        };

        let state = resolve_engine_state(&proto_status, &ext_plugins, connected);
        let matrix = ProtocolMatrixModel::from_capabilities(proto_status.capabilities.as_ref());
        let cap_summary = format_capability_summary(&state, &matrix);

        let max_instances = if proto_status.max_instances > 0 {
            proto_status.max_instances
        } else {
            proto_status.config.max_instances
        };

        let stat_cell = |idx: usize, label: &str, value: String, note: String| {
            div()
                .flex_1()
                .min_w_0()
                .px(px(12.))
                .when(idx > 0, |d| {
                    d.border_l_1().border_color(c(p.outline_variant()))
                })
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(text(type_scale::SUB, p.text_secondary, label.to_string()))
                .child(metric_text(p.text_primary, value))
                .child(text(type_scale::SUB, p.text_tertiary(), note))
        };

        let mut body = div().flex().flex_col().gap(px(16.)).pb(px(16.));

        if let Some(notice) = &self.copied_notice {
            body = body.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.ok).opacity(if p.is_dark() { 0.16 } else { 0.10 }))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(Icon::new(IconName::Check).size(px(14.)).text_color(c(p.ok)))
                    .child(text(type_scale::SUB, p.ok, notice.clone())),
            );
        }

        // 1. Live engine overview + compact telemetry
        body = body
            .child(
                tonal_section(&p)
                    .p(px(14.))
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .flex_wrap()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .flex_wrap()
                                    .gap(px(8.))
                                    .child(dot(&p, state.status()))
                                    .child(
                                        text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            state.engine_title(),
                                        )
                                        .font_weight(weight(600)),
                                    )
                                    .child(status_pill(&p, state.status(), state.pill_label())),
                            )
                            .when_some(proto_status.generation, |d, generation| {
                                d.child(subtle_pill(&p, format!("代次 v{generation}")))
                            }),
                    )
                    .child(text(type_scale::SUB, p.text_secondary, cap_summary))
                    .child(
                        div()
                            .pt(px(10.))
                            .border_t_1()
                            .border_color(c(p.outline_variant()))
                            .flex()
                            .items_stretch()
                            .child(stat_cell(
                                0,
                                "累计转换",
                                proto_status.translations_ok.to_string(),
                                if proto_status.translations_failed > 0 {
                                    format!("失败 {} 次", proto_status.translations_failed)
                                } else {
                                    "跨协议成功次数".into()
                                },
                            ))
                            .child(stat_cell(
                                1,
                                "当前活跃流",
                                proto_status.active_streams.to_string(),
                                format!("并发上限 {max_instances}"),
                            ))
                            .child(stat_cell(
                                2,
                                "兼容模式",
                                if proto_status.config.lossy_mode == ProtocolLossyMode::Strict {
                                    "严格校验".into()
                                } else {
                                    "尽量兼容".into()
                                },
                                if matrix.supports_strict {
                                    "支持双档切换".into()
                                } else {
                                    "仅尽量兼容".into()
                                },
                            )),
                    ),
            )
            // 2. Real M -> N matrix (4x4 CHAT_PROTOCOLS)
            .child(self.render_matrix_section(&p, &state, &matrix))
            // 2b. Compact read-only same-protocol passthrough endpoints (/v1/embeddings, /v1/rerank, /v1/systemone)
            .child(self.render_passthrough_section(&p, &base_url, cx))
            // 3. Copyable endpoints & curl snippets
            .child(self.render_endpoints_and_examples(&p, &base_url, &matrix, cx))
            // 4. What is translated & degradation rules
            .child(self.render_coverage_section(&p))
            // 5. Exclusive slot management
            .child(self.render_slot_section(&p, &state, &ext_plugins, cx))
            // Footer actions
            .child(section_divider(&p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new("proto-sheet-goto-agents")
                                    .label("前往 AI 工具")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.navigate_and_close(PageId::Agents, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("proto-sheet-goto-req")
                                    .label("查看转换记录")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.navigate_and_close(PageId::Requests, window, cx);
                                    })),
                            ),
                    )
                    .child(
                        Button::new("proto-sheet-close")
                            .label("完成")
                            .outline()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    ),
            );

        animate_sheet_enter(body, self.sheet_anim_id.clone(), reduce_motion)
    }
}

// =========================================================================
// Page 2 (`路由与限制`) Section Renderer
// =========================================================================

impl ShellView {
    /// Open the interactive Protocol Translation Detail Sheet from any page (`路由与限制` / `本地网关与密钥`).
    pub(super) fn open_protocol_details(
        &self,
        live: &LiveMatrix,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let shell = cx.entity();
        open_protocol_detail_sheet(window, cx, shell, live.tx.clone());
    }

    /// Clear, self-explanatory Protocol Translation section rendered inside `路由与限制` (`PageId::Routing`).
    pub(super) fn protocol_translation_section(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let cfg = live.protocol.config.clone();
        let connected = live.overview.is_some();
        let base_url = live
            .overview
            .as_ref()
            .map(|ov| normalize_gateway_base_url(&ov.status.inference_addr))
            .unwrap_or_else(|| "http://127.0.0.1:3625".into());
        let installed = live
            .local_plugins
            .as_ref()
            .map(|lp| lp.installed.as_slice())
            .unwrap_or(&[]);
        let ext_plugins: Vec<InstalledPluginRow> = installed_protocol_plugins(installed)
            .into_iter()
            .cloned()
            .collect();

        let state = resolve_engine_state(&live.protocol, installed, connected);
        let matrix = ProtocolMatrixModel::from_capabilities(live.protocol.capabilities.as_ref());
        let cap_summary = format_capability_summary(&state, &matrix);
        let stats_note = format_runtime_stats(&live.protocol, state.is_active());
        let provider_context = summarize_configured_provider_protocols(
            &live.provider_capabilities,
            &live.keypools,
            &matrix.protocols,
        );

        let is_strict = cfg.lossy_mode == ProtocolLossyMode::Strict;
        let strict_supported = !state.is_active() || matrix.supports_strict;

        let cfg_for_seg = cfg.clone();
        let mode_ctrl = if strict_supported {
            self.segmented(
                "proto-compat-mode",
                &["尽量兼容".into(), "严格校验".into()],
                usize::from(is_strict),
                move |this, idx, _, _| {
                    if let Some(live) = &mut this.live {
                        let mut next = cfg_for_seg.clone();
                        next.lossy_mode = if idx == 1 {
                            ProtocolLossyMode::Strict
                        } else {
                            ProtocolLossyMode::BestEffort
                        };
                        let _ = live.tx.send(Command::SaveProtocol(next));
                    }
                },
                cx,
            )
            .into_any_element()
        } else {
            subtle_pill(p, "当前插件仅支持尽量兼容").into_any_element()
        };

        let cfg_for_warn = cfg.clone();
        let warn_switch = Switch::new("proto-warn-header-switch")
            .checked(cfg.expose_warning_header)
            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                if let Some(live) = &mut this.live {
                    let _ = live.tx.send(Command::SaveProtocol(ProtocolConfig {
                        expose_warning_header: *checked,
                        ..cfg_for_warn.clone()
                    }));
                }
                cx.notify();
            }));

        // Endpoint rows answering "转换什么" with exact copyable gateway paths
        let display_protos = endpoint_list_protocols(&matrix);
        let mut endpoint_list = div()
            .rounded(px(10.))
            .bg(c(p.surface_container_high()))
            .overflow_hidden()
            .flex()
            .flex_col();

        for (idx, proto_id) in display_protos.iter().enumerate() {
            let spec = protocol_spec(proto_id);
            let full_url = build_gateway_endpoint_url(&base_url, proto_id);
            let copy_notice = format!("已复制 {} 接口地址", spec.label);
            let row_badge = format_protocol_row_badge(&matrix, proto_id, state.is_active());
            let mut row = div()
                .px(px(12.))
                .py(px(9.))
                .when(idx > 0, |d| {
                    d.border_t_1().border_color(c(p.outline_variant()))
                })
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .w(px(156.))
                        .flex_none()
                        .flex()
                        .flex_col()
                        .gap(px(1.))
                        .child(
                            text(type_scale::BODY, p.text_primary, spec.label.clone())
                                .font_weight(weight(500)),
                        )
                        .child(text(type_scale::SUB, p.text_tertiary(), row_badge)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(mono_chip(p, spec.method_path.clone(), cx)),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            spec.typical_clients,
                        )),
                );

            if let Some(url) = full_url {
                row = row.child(
                    Button::new(SharedString::from(format!("proto-copy-ep-{proto_id}")))
                        .label("复制地址")
                        .icon(IconName::Copy)
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(url.clone()));
                            if let Some(live) = &mut this.live {
                                live.message = Some(copy_notice.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            endpoint_list = endpoint_list.child(row);
        }

        let base_copy = base_url.clone();
        let how_to_use_box = div()
            .rounded(px(10.))
            .bg(c(p.surface_container_high()))
            .p(px(12.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                text(type_scale::BODY, p.text_primary, "1. 已接入的 AI 工具自动生效")
                                    .font_weight(weight(500)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "在「AI 工具」同步后直接选任意已启用的模型即可——同格式直通，跨格式自动转换，无需手动开关。",
                            )),
                    )
                    .child(
                        Button::new("proto-goto-agents")
                            .label("前往 AI 工具")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goto(PageId::Agents);
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(
                                text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    "2. 第三方客户端或脚本手动接入",
                                )
                                .font_weight(weight(500)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "将 Base URL 指向 {base_url} 并携带本地访问密钥，按上方任一接口格式发请求；实际转换轨迹可在「请求明细」查看。"
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .flex_wrap()
                            .gap(px(6.))
                            .child(
                                Button::new("proto-copy-base")
                                    .label("复制网关地址")
                                    .icon(IconName::Copy)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            base_copy.clone(),
                                        ));
                                        if let Some(live) = &mut this.live {
                                            live.message = Some("已复制本地网关地址".into());
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("proto-goto-gateway")
                                    .label("访问密钥")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.goto(PageId::Gateway);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("proto-goto-requests")
                                    .label("请求明细")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.goto(PageId::Requests);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        let mut card = tonal_section(p).p(px(16.)).gap(px(14.)).child(
            // Status & active engine header row
            div()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(dot(p, state.status()))
                        .child(
                            text(type_scale::BODY, p.text_primary, state.engine_title())
                                .font_weight(weight(600)),
                        )
                        .child(status_pill(p, state.status(), state.pill_label()))
                        .child(text(type_scale::SUB, p.text_secondary, cap_summary)),
                )
                .child(text(type_scale::SUB, p.text_secondary, stats_note)),
        );

        // If an external protocol plugin is installed but disabled, make the pause explicit and actionable.
        if let ProtocolEngineState::ExternalDisabled { ref installed_ids } = state {
            let first_id = installed_ids.first().cloned();
            let mut warn_row = div()
                .px(px(12.))
                .py(px(10.))
                .rounded(px(10.))
                .bg(c(p.warn).opacity(if p.is_dark() { 0.16 } else { 0.10 }))
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Icon::new(IconName::TriangleAlert)
                                .size(px(15.))
                                .text_color(c(p.warn)),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_primary,
                            format!(
                                "已安装外部协议插件（{}）但当前未启用，因此跨格式转换已暂停；启用插件或卸载后自动恢复内置 4 协议引擎。",
                                installed_ids.join("、")
                            ),
                        )),
                );
            let mut warn_actions = div().flex_none().flex().items_center().gap(px(6.));
            if let Some(pid) = first_id {
                warn_actions = warn_actions.child(
                    Button::new("proto-enable-ext")
                        .label("启用插件")
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let _ = live.tx.send(Command::SwitchExclusive {
                                    id: pid.clone(),
                                    slot: "protocol".into(),
                                    host: PluginHost::Gateway,
                                });
                            }
                            cx.notify();
                        })),
                );
            }
            warn_actions = warn_actions.child(
                Button::new("proto-manage-ext")
                    .label("插件管理")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_plugins_tab(PluginTab::Middleware, cx);
                    })),
            );
            warn_row = warn_row.child(warn_actions);
            card = card.child(warn_row);
        }

        // Block 1: What it converts
        let what_heading = if state.is_active() {
            "转换什么 · 以下接口格式可自动互转（含流式 SSE、工具调用与思考内容）"
        } else {
            "网关入站接口 · 当前未开启跨格式转换，仅支持同协议直通"
        };
        card = card
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        text(type_scale::SUB, p.text_primary, what_heading)
                            .font_weight(weight(600)),
                    )
                    .child(endpoint_list)
                    .child(text(type_scale::SUB, p.text_secondary, provider_context)),
            )
            // Block 2: How to use it
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        text(type_scale::SUB, p.text_primary, "怎么用 · 自动生效，无需逐个配置")
                            .font_weight(weight(600)),
                    )
                    .child(how_to_use_box),
            )
            // Block 3: Lossy degradation & diagnostic header controls
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "参数不兼容时的处理"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "尽量兼容会忽略目标协议不支持的专属参数（如 cache_control、logprobs、seed）以保证正常回答；严格校验则直接返回 400 错误。",
                            )),
                    )
                    .child(mode_ctrl),
            )
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "在响应头附带转换提示"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "发生参数忽略或降级映射时，在响应头附加 {} 方便排查（同时记入请求明细）。",
                                    protocol_headers::TRANSLATION_WARNINGS
                                ),
                            )),
                    )
                    .child(warn_switch),
            );

        // Optional external plugin slot summary row when user has installed external protocol plugins
        if !ext_plugins.is_empty() {
            let names: Vec<String> = ext_plugins
                .iter()
                .map(|r| {
                    if r.name.trim().is_empty() {
                        r.id.clone()
                    } else {
                        r.name.clone()
                    }
                })
                .collect();
            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "已安装的外部协议插件"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "检测到 {}；可在「转换矩阵与用法」中一键切换或在「插件管理」卸载恢复内置引擎。",
                                    names.join("、")
                                ),
                            )),
                    )
                    .child(
                        Button::new("proto-slot-open-plugins")
                            .label("管理插件")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.open_plugins_tab(PluginTab::Middleware, cx);
                            })),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Replace,
                "协议转换",
                Some(
                    Button::new("proto-open-detail-sheet")
                        .label("转换矩阵与用法")
                        .icon(IconName::Info)
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(live) = &this.live {
                                this.open_protocol_details(live, window, cx);
                            }
                        }))
                        .into_any_element(),
                ),
            ))
            .child(card)
    }
}

#[cfg(test)]
mod tests {
    use zenpie_api::{PoolKeyStatus, ProtocolCapabilities, ProtocolPair};

    use super::*;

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
    fn normalizes_protocol_aliases_and_gateway_urls() {
        assert_eq!(normalize_protocol_id("openai"), "openai_chat");
        assert_eq!(normalize_protocol_id("OpenAI-Chat"), "openai_chat");
        assert_eq!(normalize_protocol_id(" chat "), "openai_chat");
        assert_eq!(normalize_protocol_id("responses"), "openai_responses");
        assert_eq!(
            normalize_protocol_id("OpenAI-Responses"),
            "openai_responses"
        );
        assert_eq!(normalize_protocol_id("ANTHROPIC"), "anthropic");
        assert_eq!(normalize_protocol_id("Claude"), "anthropic");
        assert_eq!(normalize_protocol_id("google"), "gemini");
        assert_eq!(normalize_protocol_id("embedding"), "embeddings");
        assert_eq!(normalize_protocol_id("OpenAI-Embeddings"), "embeddings");
        assert_eq!(normalize_protocol_id("openai_embeddings"), "embeddings");
        assert_eq!(normalize_protocol_id("reranking"), "rerank");
        assert_eq!(normalize_protocol_id("Cohere_Rerank"), "rerank");
        assert_eq!(normalize_protocol_id("openai_rerank"), "rerank");
        assert_eq!(normalize_protocol_id("system_one"), "systemone");
        assert_eq!(normalize_protocol_id("System-One"), "systemone");
        assert_eq!(normalize_protocol_id("decisions"), "systemone");
        assert_eq!(normalize_protocol_id("decision"), "systemone");
        assert_eq!(normalize_protocol_id("JEV"), "systemone");
        assert_eq!(normalize_protocol_id("custom_proto"), "custom_proto");

        assert_eq!(
            normalize_gateway_base_url("127.0.0.1:3625"),
            "http://127.0.0.1:3625"
        );
        assert_eq!(
            normalize_gateway_base_url("http://127.0.0.1:3625/"),
            "http://127.0.0.1:3625"
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "openai").as_deref(),
            Some("http://127.0.0.1:3625/v1/chat/completions")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "openai_responses").as_deref(),
            Some("http://127.0.0.1:3625/v1/responses")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "anthropic").as_deref(),
            Some("http://127.0.0.1:3625/v1/messages")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "gemini").as_deref(),
            Some("http://127.0.0.1:3625/v1beta/models/{model}:generateContent")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "embeddings").as_deref(),
            Some("http://127.0.0.1:3625/v1/embeddings")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "cohere_rerank").as_deref(),
            Some("http://127.0.0.1:3625/v1/rerank")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "decisions").as_deref(),
            Some("http://127.0.0.1:3625/v1/systemone")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "custom_proto"),
            None
        );

        let emb = protocol_spec("openai_embeddings");
        assert_eq!(emb.id, "embeddings");
        assert_eq!(emb.label, "Embeddings");
        assert_eq!(emb.method_path, "POST /v1/embeddings");

        let rrk = protocol_spec("reranking");
        assert_eq!(rrk.id, "rerank");
        assert_eq!(rrk.label, "Rerank");
        assert_eq!(rrk.method_path, "POST /v1/rerank");

        let sys1 = protocol_spec("jev");
        assert_eq!(sys1.id, "systemone");
        assert_eq!(sys1.label, "SystemOne");
        assert_eq!(sys1.method_path, "POST /v1/systemone");

        // Top 4x4 matrix stays strictly 4 CHAT_PROTOCOLS even if capabilities carry passthrough names.
        let mut caps_with_pass = builtin_caps();
        caps_with_pass.protocols.push("embeddings".into());
        caps_with_pass.protocols.push("rerank".into());
        caps_with_pass.protocols.push("systemone".into());
        let matrix = ProtocolMatrixModel::from_capabilities(Some(&caps_with_pass));
        assert_eq!(
            matrix.protocols,
            vec!["openai_chat", "openai_responses", "anthropic", "gemini"]
        );
        assert_eq!(
            PASSTHROUGH_GATEWAY_PROTOCOLS,
            ["embeddings", "rerank", "systemone"]
        );
    }

    #[core::prelude::v1::test]
    fn resolves_all_five_truthful_engine_states() {
        // 1. Disconnected -> Connecting (never falsely green!)
        let empty = ProtocolStatus::default();
        assert_eq!(
            resolve_engine_state(&empty, &[], false),
            ProtocolEngineState::Connecting
        );
        assert_eq!(
            resolve_engine_state(&empty, &[], false).status(),
            Status::Idle
        );

        // 2. Built-in active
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
        assert_eq!(
            resolve_engine_state(&builtin, &[], true).status(),
            Status::Ok
        );

        // 3. External plugin active
        let ext = vec![sample_protocol_plugin(
            "protocol-bridge",
            "Protocol Bridge",
            true,
        )];
        let plugin_status = ProtocolStatus {
            active_plugin: Some("protocol-bridge".into()),
            generation: Some(3),
            capabilities: Some(builtin_caps()),
            ..ProtocolStatus::default()
        };
        assert_eq!(
            resolve_engine_state(&plugin_status, &ext, true),
            ProtocolEngineState::PluginActive {
                plugin_id: "protocol-bridge".into(),
                display_name: "Protocol Bridge".into(),
                generation: Some(3),
            }
        );

        // 4. External plugin installed on disk but explicitly disabled -> Warn (passthrough only)
        let ext_disabled = vec![sample_protocol_plugin(
            "protocol-bridge",
            "Protocol Bridge",
            false,
        )];
        let disabled_state = resolve_engine_state(&empty, &ext_disabled, true);
        assert_eq!(
            disabled_state,
            ProtocolEngineState::ExternalDisabled {
                installed_ids: vec!["protocol-bridge".into()],
            }
        );
        assert_eq!(disabled_state.status(), Status::Warn);
        assert!(!disabled_state.is_active());

        // 5. Connected with no active engine and no installed external plugin -> Inactive
        assert_eq!(
            resolve_engine_state(&empty, &[], true),
            ProtocolEngineState::Inactive
        );
    }

    #[core::prelude::v1::test]
    fn builds_accurate_matrix_for_builtin_and_partial_custom_plugins() {
        let full = ProtocolMatrixModel::from_capabilities(Some(&builtin_caps()));
        assert_eq!(
            full.protocols,
            vec!["openai_chat", "openai_responses", "anthropic", "gemini"]
        );
        assert_eq!(full.directed_pair_count(), 12);
        assert_eq!(full.streaming_pair_count(), 12);
        assert!(full.supports_strict);
        assert_eq!(full.cell("openai", "openai_chat"), MatrixCell::Passthrough);
        assert_eq!(
            full.cell("anthropic", "openai_chat"),
            MatrixCell::TranslateStreaming
        );
        assert_eq!(
            full.cell("gemini", "openai_responses"),
            MatrixCell::TranslateStreaming
        );
        assert!(
            format_capability_summary(&ProtocolEngineState::BuiltinActive, &full)
                .contains("12 组双向互转")
        );

        // Partial custom plugin with one non-streaming pair and a custom protocol
        let partial_caps = ProtocolCapabilities {
            schema_version: 1,
            protocols: vec!["openai".into(), "anthropic".into()],
            pairs: vec![
                ProtocolPair {
                    from: "anthropic".into(),
                    to: "openai_chat".into(),
                    streaming: true,
                },
                ProtocolPair {
                    from: "openai_chat".into(),
                    to: "custom_x".into(),
                    streaming: false,
                },
            ],
            supports_strict: false,
        };
        let partial = ProtocolMatrixModel::from_capabilities(Some(&partial_caps));
        assert_eq!(
            partial.protocols,
            vec!["openai_chat", "anthropic", "custom_x"]
        );
        assert_eq!(partial.directed_pair_count(), 2);
        assert_eq!(partial.streaming_pair_count(), 1);
        assert!(!partial.supports_strict);
        assert_eq!(
            partial.cell("anthropic", "openai_chat"),
            MatrixCell::TranslateStreaming
        );
        assert_eq!(
            partial.cell("openai_chat", "custom_x"),
            MatrixCell::TranslateSyncOnly
        );
        assert_eq!(
            partial.cell("openai_chat", "anthropic"),
            MatrixCell::Unsupported
        );
        assert_eq!(
            format_protocol_row_badge(&full, "openai_chat", true),
            "双向互转（其余 3 种）"
        );
        assert_eq!(
            format_protocol_row_badge(&full, "openai_chat", false),
            "仅同协议直通"
        );
        assert_eq!(
            format_protocol_row_badge(&partial, "anthropic", true),
            "可转出至 1 种格式"
        );
        assert_eq!(
            format_protocol_row_badge(&partial, "openai_chat", true),
            "双向互转（其余 1 种）"
        );
        assert_eq!(
            format_protocol_row_badge(&partial, "custom_x", true),
            "可从 1 种格式转入"
        );
    }

    #[core::prelude::v1::test]
    fn provider_context_only_cites_configured_providers() {
        let caps = vec![
            ProviderCapabilityInfo {
                plugin_id: "provider-glm".into(),
                plugin_name: "GLM".into(),
                provider_id: "glm-coding".into(),
                name: "Zhipu GLM Coding Plan".into(),
                auth: vec!["api_key".into()],
                quota_supported: None,
                quota_pool: None,
                protocols: vec!["openai_chat".into()],
                supports_custom_instances: false,
                default_base_url: None,
                extra_pools: Vec::new(),
            },
            ProviderCapabilityInfo {
                plugin_id: "provider-anthropic".into(),
                plugin_name: "Anthropic".into(),
                provider_id: "anthropic".into(),
                name: "Anthropic".into(),
                auth: vec!["api_key".into()],
                quota_supported: None,
                quota_pool: None,
                protocols: vec!["anthropic".into()],
                supports_custom_instances: false,
                default_base_url: None,
                extra_pools: Vec::new(),
            },
        ];

        // Only GLM has a configured key; Anthropic is unconfigured and must NOT be cited.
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
        assert!(!summary.contains("原生支持 OpenAI Chat / Anthropic"));

        // Empty pools -> general example fallback
        let fallback = summarize_configured_provider_protocols(&caps, &[], &active_protos);
        assert!(fallback.contains("Claude Code"));
    }

    #[core::prelude::v1::test]
    fn example_snippets_cover_all_four_real_gateway_endpoints() {
        let base = "http://127.0.0.1:3625";
        assert!(protocol_example_snippet(0, base).contains("/v1/chat/completions"));
        assert!(protocol_example_snippet(1, base).contains("/v1/responses"));
        assert!(protocol_example_snippet(2, base).contains("/v1/messages"));
        assert!(
            protocol_example_snippet(3, base)
                .contains("/v1beta/models/YOUR_ENABLED_MODEL:generateContent")
        );
    }

    #[core::prelude::v1::test]
    fn runtime_stats_reports_active_streams_and_counts() {
        let idle = ProtocolStatus::default();
        assert!(format_runtime_stats(&idle, true).contains("零拷贝直通"));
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
    }
}
