pub mod copy;
pub mod detail_view;
pub mod matrix_view;
pub mod snippets;

pub use crate::protocol_meta::*;

use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
pub use copy::{
    canonical_chat_protocol_label, normalize_status_item_label, normalize_status_item_value,
    normalize_status_summary,
};
pub use detail_view::{render_compat_policy_controls, render_target_mapping_chip};
use std::collections::BTreeSet;
use zenpie_api::{PoolStatus, ProtocolCapabilities, ProtocolStatus, ProviderCapabilityInfo};

pub use matrix_view::{PROTOCOL_ENDPOINT_COPY_COL_W, PROTOCOL_ENDPOINT_LEFT_COL_W};
pub use matrix_view::{
    ProtocolAction, ProtocolWorkspaceState, endpoint_list_protocols, passthrough_list_protocols,
    render_protocol_engine_drawer_body,
};
pub use snippets::PROTOCOL_MATRIX_ROW_LABEL_W;
pub use snippets::expand_snippet_base_url;

pub const BUILTIN_PROTOCOL_ID: &str = "builtin";

pub fn normalize_protocol_id(raw: &str) -> String {
    crate::agent_sync::normalize_protocol(raw)
}

pub fn normalize_gateway_base_url(raw: &str) -> String {
    crate::federation::normalize_http_url(raw)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProtocolSpec {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub endpoint_path: Option<String>,
    pub method_path: String,
    pub typical_clients: String,
    pub usage_note: String,
}

pub fn default_protocol_display_label(id: &str) -> String {
    if let Some(canon) = canonical_chat_protocol_label(id) {
        return canon.to_string();
    }
    match id {
        "" => "未知协议".into(),
        other => other.to_string(),
    }
}

pub fn protocol_spec(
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

pub fn build_gateway_endpoint_url(
    base_url: &str,
    protocol_id: &str,
    catalog: Option<&ProtocolCatalogMeta>,
    caps: Option<&ProtocolCapabilities>,
) -> Option<String> {
    let spec = protocol_spec(protocol_id, catalog, caps);
    let base = normalize_gateway_base_url(base_url);
    spec.endpoint_path.map(|path| format!("{base}{path}"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtocolEngineState {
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
    pub fn status(&self) -> Status {
        match self {
            Self::BuiltinActive | Self::PluginActive { .. } => Status::Ok,
            Self::ExternalDisabled { .. } => Status::Warn,
            Self::Inactive | Self::Connecting => Status::Idle,
        }
    }

    pub fn pill_label(&self) -> &'static str {
        match self {
            Self::BuiltinActive => "内置引擎运行中",
            Self::PluginActive { .. } => "组件运行中",
            Self::ExternalDisabled { .. } => "已停用（仅同协议直转）",
            Self::Inactive => "仅同协议直接转发",
            Self::Connecting => "读取中",
        }
    }

    pub fn engine_title(&self) -> String {
        match self {
            Self::BuiltinActive => "内置接口协议转换引擎".into(),
            Self::PluginActive { display_name, .. } => format!("协议转换组件 · {display_name}"),
            Self::ExternalDisabled { .. } => "协议转换组件已停用".into(),
            Self::Inactive => "未启用跨协议转换组件".into(),
            Self::Connecting => "正在连接本地服务".into(),
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self, Self::BuiltinActive | Self::PluginActive { .. })
    }
}

pub fn installed_protocol_plugins(installed: &[InstalledPluginRow]) -> Vec<&InstalledPluginRow> {
    installed
        .iter()
        .filter(|row| row.slots.iter().any(|s| s == "protocol"))
        .collect()
}

pub fn resolve_engine_state(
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MatrixCell {
    Passthrough,
    TranslateStreaming,
    TranslateSyncOnly,
    Unsupported,
}

impl MatrixCell {
    pub fn label(self) -> &'static str {
        match self {
            Self::Passthrough => "直接转发",
            Self::TranslateStreaming => "流式互转",
            Self::TranslateSyncOnly => "非流式转换",
            Self::Unsupported => "—",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProtocolMatrixModel {
    pub protocols: Vec<String>,
    pub directed_pairs: Vec<(String, String, bool)>,
    pub supports_strict: bool,
}

impl ProtocolMatrixModel {
    pub fn from_capabilities(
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

    pub fn directed_pair_count(&self) -> usize {
        self.directed_pairs.len()
    }

    pub fn streaming_pair_count(&self) -> usize {
        self.directed_pairs.iter().filter(|(_, _, s)| *s).count()
    }

    pub fn cell(&self, from: &str, to: &str) -> MatrixCell {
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

pub fn format_capability_summary(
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

pub fn format_protocol_row_badge(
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

pub fn summarize_configured_provider_protocols(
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
