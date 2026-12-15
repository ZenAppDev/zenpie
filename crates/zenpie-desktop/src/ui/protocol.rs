//! Dynamic interface format compatibility state, matrix builder, and plain-Chinese
//! runtime summaries driven by `Slot::Protocol` (`protocol-catalog` / `protocol-snippets`).

mod copy;
mod detail_view;
mod matrix_view;
mod snippets;

use std::collections::BTreeSet;

use serde::Deserialize;
use zenpie_api::{PoolStatus, ProtocolCapabilities, ProtocolStatus, ProviderCapabilityInfo};

use crate::pages::Status;
use crate::plugins::InstalledPluginRow;

pub(in crate::ui) use copy::{
    canonical_chat_protocol_label, normalize_status_item_label, normalize_status_item_value,
    normalize_status_summary,
};

pub(in crate::ui) use detail_view::{render_compat_policy_controls, render_target_mapping_chip};
#[cfg(test)]
pub(in crate::ui) use matrix_view::{PROTOCOL_ENDPOINT_COPY_COL_W, PROTOCOL_ENDPOINT_LEFT_COL_W};
pub(in crate::ui) use matrix_view::{
    ProtocolAction, ProtocolWorkspaceState, endpoint_list_protocols, passthrough_list_protocols,
    render_protocol_engine_drawer_body,
};
#[cfg(test)]
pub(in crate::ui) use snippets::PROTOCOL_MATRIX_ROW_LABEL_W;
pub(in crate::ui) use snippets::expand_snippet_base_url;

/// Built-in native codec identifier returned by `GET /api/v1/protocol` when active.
pub(super) const BUILTIN_PROTOCOL_ID: &str = "builtin";

/// Normalize a protocol identifier to its canonical form.
pub(in crate::ui) fn normalize_protocol_id(raw: &str) -> String {
    crate::agent_sync::normalize_protocol(raw)
}

/// Normalize an AI endpoint listen address into a clean `http(s)://host:port` base URL.
pub(in crate::ui) fn normalize_gateway_base_url(raw: &str) -> String {
    crate::federation::normalize_http_url(raw)
}

/// Single protocol catalog item returned by `Slot::Protocol` `protocol-catalog` action.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct ProtocolCatalogItem {
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) category: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) short_label: String,
    #[serde(default)]
    pub(crate) method: String,
    #[serde(default)]
    pub(crate) endpoint_path: Option<String>,
    #[serde(default)]
    pub(crate) stream_endpoint_path: Option<String>,
    #[serde(default)]
    pub(crate) method_path: String,
    #[serde(default)]
    pub(crate) typical_clients: String,
    #[serde(default)]
    pub(crate) usage_note: String,
    #[serde(default)]
    pub(crate) full_url: Option<String>,
}

/// Cached `protocol-catalog` response from the active `Slot::Protocol` plugin.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub(crate) struct ProtocolCatalogMeta {
    #[serde(default)]
    pub(crate) base_url: String,
    #[serde(default)]
    pub(crate) protocols: Vec<ProtocolCatalogItem>,
    #[serde(default)]
    pub(crate) supports_strict: bool,
    #[serde(default)]
    pub(crate) matrix_summary: String,
    #[serde(default)]
    pub(crate) matrix_note: String,
    #[serde(default)]
    pub(crate) strict_note: String,
}

/// Single code snippet entry returned by `Slot::Protocol` `protocol-snippets` action.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub(crate) struct ProtocolSnippetItem {
    pub(crate) protocol_id: String,
    #[serde(default)]
    pub(crate) label: String,
    #[serde(default)]
    pub(crate) short_label: String,
    #[serde(default)]
    pub(crate) curl: String,
    #[serde(default)]
    pub(crate) python_sdk: String,
}

/// Cached `protocol-snippets` response from the active `Slot::Protocol` plugin.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Default)]
pub(crate) struct ProtocolSnippetsMeta {
    #[serde(default)]
    pub(crate) base_url: String,
    #[serde(default)]
    pub(crate) snippets: Vec<ProtocolSnippetItem>,
}

/// Parse `Slot::Protocol` `protocol-catalog` action response JSON.
pub(crate) fn parse_protocol_catalog_meta(
    value: &serde_json::Value,
) -> Option<ProtocolCatalogMeta> {
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return None;
    }
    let root = value.get("data").unwrap_or(value);
    let mut cat: ProtocolCatalogMeta = serde_json::from_value(root.clone()).ok()?;
    cat.protocols.retain(|p| !p.id.trim().is_empty());
    if cat.protocols.is_empty() {
        return None;
    }
    Some(cat)
}

/// Parse `Slot::Protocol` `protocol-snippets` action response JSON.
pub(crate) fn parse_protocol_snippets_meta(
    value: &serde_json::Value,
) -> Option<ProtocolSnippetsMeta> {
    if value.get("ok").and_then(serde_json::Value::as_bool) == Some(false) {
        return None;
    }
    let root = value.get("data").unwrap_or(value);
    let mut meta: ProtocolSnippetsMeta = serde_json::from_value(root.clone()).ok()?;
    meta.snippets.retain(|s| !s.protocol_id.trim().is_empty());
    if meta.snippets.is_empty() {
        return None;
    }
    Some(meta)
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

fn default_protocol_display_label(id: &str) -> String {
    if let Some(canon) = canonical_chat_protocol_label(id) {
        return canon.to_string();
    }
    match id {
        "" => "未知协议".into(),
        other => other.to_string(),
    }
}

/// Resolve display metadata and endpoint path from cached `protocol-catalog` or `ProtocolCapabilities`.
pub(in crate::ui) fn protocol_spec(
    raw: &str,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
) -> ProtocolSpec {
    let id = normalize_protocol_id(raw);
    let canonical = canonical_chat_protocol_label(&id);
    if let Some(item) = catalog.and_then(|c| {
        c.protocols
            .iter()
            .find(|p| p.id == id || normalize_protocol_id(&p.id) == id)
    }) {
        let label = if !item.label.trim().is_empty() {
            item.label.trim().to_string()
        } else if let Some(canon) = canonical {
            canon.to_string()
        } else {
            default_protocol_display_label(&id)
        };
        let short_label = if !item.short_label.trim().is_empty() {
            item.short_label.trim().to_string()
        } else if let Some(canon) = canonical {
            canon.to_string()
        } else {
            label.clone()
        };
        let endpoint_path = item
            .endpoint_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);
        let method_path = if !item.method_path.trim().is_empty() {
            item.method_path.clone()
        } else if let Some(ep) = &endpoint_path {
            let m = if item.method.trim().is_empty() {
                "POST"
            } else {
                item.method.trim()
            };
            format!("{m} {ep}")
        } else {
            "由协议插件提供".into()
        };
        return ProtocolSpec {
            id,
            label,
            short_label,
            endpoint_path,
            method_path,
            typical_clients: item.typical_clients.clone(),
            usage_note: item.usage_note.clone(),
        };
    }

    if let Some(ep) = caps.and_then(|c| {
        c.endpoints
            .iter()
            .find(|e| e.id == id || normalize_protocol_id(&e.id) == id)
    }) {
        let label = ep
            .label
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| default_protocol_display_label(&id));
        let path = (!ep.path.trim().is_empty()).then(|| ep.path.clone());
        let method = if ep.method.trim().is_empty() {
            "POST"
        } else {
            ep.method.trim()
        };
        let method_path = path
            .as_deref()
            .map(|p| format!("{method} {p}"))
            .unwrap_or_else(|| "由协议插件提供".into());
        return ProtocolSpec {
            id,
            label: label.clone(),
            short_label: label,
            endpoint_path: path,
            method_path,
            typical_clients: "通用接口客户端".into(),
            usage_note: "由当前激活的协议转换组件声明".into(),
        };
    }

    let label = default_protocol_display_label(&id);
    ProtocolSpec {
        id,
        label: label.clone(),
        short_label: label,
        endpoint_path: None,
        method_path: "按原协议直转".into(),
        typical_clients: "同协议直连客户端".into(),
        usage_note: "安装接口协议转换插件后可展示完整端点与互转说明".into(),
    }
}

/// Build a full copyable AI endpoint URL for a format ID.
pub(in crate::ui) fn build_gateway_endpoint_url(
    base_url: &str,
    protocol_id: &str,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
) -> Option<String> {
    let spec = protocol_spec(protocol_id, catalog, caps);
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
            Self::PluginActive { .. } => "组件运行中",
            Self::ExternalDisabled { .. } => "已停用（仅同协议直转）",
            Self::Inactive => "仅同协议直接转发",
            Self::Connecting => "读取中",
        }
    }

    pub(in crate::ui) fn engine_title(&self) -> String {
        match self {
            Self::BuiltinActive => "内置接口协议转换引擎".into(),
            Self::PluginActive { display_name, .. } => format!("协议转换组件 · {display_name}"),
            Self::ExternalDisabled { .. } => "协议转换组件已停用".into(),
            Self::Inactive => "未启用跨协议转换组件".into(),
            Self::Connecting => "正在连接本地服务".into(),
        }
    }

    pub(in crate::ui) fn is_active(&self) -> bool {
        matches!(self, Self::BuiltinActive | Self::PluginActive { .. })
    }
}

/// Collect installed plugins occupying the core `protocol` slot.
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

/// Single cell in the client-format -> provider-format compatibility matrix.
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

/// Structured compatibility matrix derived from `ProtocolCapabilities` and `ProtocolCatalogMeta`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub(in crate::ui) struct ProtocolMatrixModel {
    pub(in crate::ui) protocols: Vec<String>,
    pub(in crate::ui) directed_pairs: Vec<(String, String, bool)>,
    pub(in crate::ui) supports_strict: bool,
}

impl ProtocolMatrixModel {
    pub(in crate::ui) fn from_capabilities(
        caps: Option<&ProtocolCapabilities>,
        catalog: Option<&ProtocolCatalogMeta>,
    ) -> Self {
        let Some(caps) = caps else {
            return Self::default();
        };

        let passthrough_set: BTreeSet<String> = catalog
            .map(|cat| {
                cat.protocols
                    .iter()
                    .filter(|p| p.category.eq_ignore_ascii_case("passthrough"))
                    .map(|p| normalize_protocol_id(&p.id))
                    .collect()
            })
            .unwrap_or_default();

        let mut pair_map: std::collections::BTreeMap<(String, String), bool> =
            std::collections::BTreeMap::new();
        let mut pair_protos = BTreeSet::new();
        for pair in &caps.pairs {
            let from = normalize_protocol_id(&pair.from);
            let to = normalize_protocol_id(&pair.to);
            if from.is_empty()
                || to.is_empty()
                || from == to
                || passthrough_set.contains(&from)
                || passthrough_set.contains(&to)
            {
                continue;
            }
            pair_protos.insert(from.clone());
            pair_protos.insert(to.clone());
            pair_map
                .entry((from, to))
                .and_modify(|streaming| *streaming = *streaming || pair.streaming)
                .or_insert(pair.streaming);
        }

        let mut protocols = Vec::new();
        let mut seen = BTreeSet::new();
        if let Some(cat) = catalog {
            for item in &cat.protocols {
                if item.category.eq_ignore_ascii_case("passthrough") {
                    continue;
                }
                let norm = normalize_protocol_id(&item.id);
                if !norm.is_empty()
                    && (pair_protos.is_empty() || pair_protos.contains(&norm))
                    && seen.insert(norm.clone())
                {
                    protocols.push(norm);
                }
            }
        }
        for proto in &caps.protocols {
            let norm = normalize_protocol_id(proto);
            if !norm.is_empty()
                && !passthrough_set.contains(&norm)
                && (pair_protos.is_empty() || pair_protos.contains(&norm))
                && seen.insert(norm.clone())
            {
                protocols.push(norm);
            }
        }
        for norm in pair_protos {
            if seen.insert(norm.clone()) {
                protocols.push(norm);
            }
        }

        let directed_pairs = pair_map
            .into_iter()
            .map(|((from, to), streaming)| (from, to, streaming))
            .collect();

        Self {
            protocols,
            directed_pairs,
            supports_strict: caps.supports_strict || catalog.is_some_and(|c| c.supports_strict),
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
        ProtocolEngineState::Connecting => "正在读取本地服务接口协议状态".into(),
        ProtocolEngineState::ExternalDisabled { .. } => {
            "接口协议转换已暂停 · 当前仅支持相同协议直接转发".into()
        }
        ProtocolEngineState::Inactive => "当前未启用接口协议转换，仅支持相同协议直接转发".into(),
        ProtocolEngineState::BuiltinActive | ProtocolEngineState::PluginActive { .. } => {
            let p_count = matrix.protocols.len();
            let pair_count = matrix.directed_pair_count();
            let stream_count = matrix.streaming_pair_count();
            if p_count == 0 || pair_count == 0 {
                "转换组件已加载，当前仅支持相同协议直接转发".into()
            } else if stream_count == pair_count {
                format!("{p_count} 种对话协议 · {pair_count} 组双向互转（均支持流式输出）")
            } else if stream_count > 0 {
                format!(
                    "{p_count} 种对话协议 · {pair_count} 组协议转换（其中 {stream_count} 组支持流式）"
                )
            } else {
                format!("{p_count} 种对话协议 · {pair_count} 组非流式转换")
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
        return "仅相同协议直接转发".into();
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
        (0, 0) => "仅相同协议直接转发".into(),
        (o, i) if o == i => format!("双向互转（其余 {o} 种）"),
        (o, 0) => format!("可转出至 {o} 种协议"),
        (0, i) => format!("可从 {i} 种协议转入"),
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
            "相同协议直接转发 · 不同协议自动转换".into()
        } else {
            "当前暂无不同协议转换记录".into()
        }
    } else {
        parts.join(" · ")
    }
}

pub(in crate::ui) fn summarize_configured_provider_protocols(
    caps: &[ProviderCapabilityInfo],
    keypools: &[PoolStatus],
    active_protocols: &[String],
    catalog: Option<&ProtocolCatalogMeta>,
    proto_caps: Option<&ProtocolCapabilities>,
) -> String {
    let passthrough_set: BTreeSet<String> = catalog
        .map(|cat| {
            cat.protocols
                .iter()
                .filter(|p| p.category.eq_ignore_ascii_case("passthrough"))
                .map(|p| normalize_protocol_id(&p.id))
                .collect()
        })
        .unwrap_or_default();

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
            if !norm.is_empty() && !passthrough_set.contains(&norm) && seen.insert(norm.clone()) {
                configured_protocols.push(norm);
            }
        }
    }

    if configured_protocols.is_empty() {
        return "启用接口协议转换组件后，任意协议客户端接入本地服务时均可自动互转至已配置的模型供应商。".into();
    }

    let ordered: Vec<String> = configured_protocols
        .iter()
        .map(|p| protocol_spec(p, catalog, proto_caps).label)
        .collect();
    let provider_formats = ordered.join(" / ");
    if active_protocols.is_empty() {
        return format!(
            "你已配置的供应商原生支持 {provider_formats}；安装并启用接口协议转换组件后，其他接口协议的 AI 工具也可直接调用这些模型。"
        );
    }

    let client_formats: Vec<String> = active_protocols
        .iter()
        .map(|p| protocol_spec(p, catalog, proto_caps).short_label)
        .collect();
    format!(
        "你已配置的供应商原生支持 {provider_formats}；现在任意 {} 客户端连入本地服务时均可直接调用，相同协议直接转发，不同协议自动转换。",
        client_formats.join(" / ")
    )
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_api::{PoolKeyStatus, ProtocolCapabilities, ProtocolPair};

    use super::*;
    use crate::plugins::PluginHost;

    fn sample_protocol_catalog() -> ProtocolCatalogMeta {
        serde_json::from_value(json!({
            "base_url": "http://127.0.0.1:3625",
            "supports_strict": true,
            "protocols": [
                {
                    "id": "openai_chat",
                    "category": "chat",
                    "label": "OpenAI Chat",
                    "short_label": "OpenAI Chat",
                    "method": "POST",
                    "endpoint_path": "/v1/chat/completions",
                    "method_path": "POST /v1/chat/completions",
                    "typical_clients": "OpenCode、Zed",
                    "usage_note": "通用对话接口"
                },
                {
                    "id": "anthropic",
                    "category": "chat",
                    "label": "Anthropic Claude",
                    "short_label": "Claude",
                    "method": "POST",
                    "endpoint_path": "/v1/messages",
                    "method_path": "POST /v1/messages",
                    "typical_clients": "Claude Code",
                    "usage_note": "Claude 原生接口"
                },
                {
                    "id": "embeddings",
                    "category": "passthrough",
                    "label": "Embeddings",
                    "short_label": "Embeddings",
                    "method": "POST",
                    "endpoint_path": "/v1/embeddings",
                    "method_path": "POST /v1/embeddings",
                    "typical_clients": "向量检索客户端",
                    "usage_note": "按原协议直转"
                }
            ]
        }))
        .expect("sample catalog")
    }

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
            ..ProtocolCapabilities::default()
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
    fn normalizes_protocol_aliases_and_resolves_catalog_urls() {
        let cat = sample_protocol_catalog();
        assert_eq!(normalize_protocol_id("openai"), "openai_chat");
        assert_eq!(normalize_protocol_id("responses"), "openai_responses");
        assert_eq!(normalize_protocol_id("anthropic_messages"), "anthropic");
        assert_eq!(normalize_protocol_id("gemini"), "gemini");
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "openai", Some(&cat), None).as_deref(),
            Some("http://127.0.0.1:3625/v1/chat/completions")
        );
        assert_eq!(
            build_gateway_endpoint_url("127.0.0.1:3625", "anthropic", Some(&cat), None).as_deref(),
            Some("http://127.0.0.1:3625/v1/messages")
        );
        // Without catalog or endpoints, neutral fallback keeps URL None cleanly
        assert!(build_gateway_endpoint_url("127.0.0.1:3625", "openai", None, None).is_none());

        let mut caps_with_pass = builtin_caps();
        caps_with_pass.protocols.push("embeddings".into());
        let matrix = ProtocolMatrixModel::from_capabilities(Some(&caps_with_pass), Some(&cat));
        assert_eq!(
            matrix.protocols,
            vec!["openai_chat", "anthropic", "openai_responses", "gemini"]
        );
    }

    #[core::prelude::v1::test]
    fn resolves_engine_states_and_matrix_accurately() {
        let empty = ProtocolStatus::default();
        assert_eq!(
            resolve_engine_state(&empty, &[], false),
            ProtocolEngineState::Connecting
        );
        let ext_disabled = vec![sample_protocol_plugin(
            "protocol-custom",
            "接口协议转换",
            false,
        )];
        assert_eq!(
            resolve_engine_state(&empty, &ext_disabled, true),
            ProtocolEngineState::ExternalDisabled {
                installed_ids: vec!["protocol-custom".into()],
            }
        );

        let full = ProtocolMatrixModel::from_capabilities(Some(&builtin_caps()), None);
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
            "仅相同协议直接转发"
        );
    }

    #[core::prelude::v1::test]
    fn runtime_stats_and_provider_summary_use_plain_chinese() {
        let cat = sample_protocol_catalog();
        let idle = ProtocolStatus::default();
        assert!(format_runtime_stats(&idle, true).contains("相同协议直接转发"));
        assert!(format_runtime_stats(&idle, false).contains("暂无"));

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
        let active_protos = vec!["openai_chat".into(), "anthropic".into()];
        let summary = summarize_configured_provider_protocols(
            &caps,
            &pools,
            &active_protos,
            Some(&cat),
            None,
        );
        assert!(summary.contains("OpenAI Chat"));
        assert!(summary.contains("Claude"));
    }
}
