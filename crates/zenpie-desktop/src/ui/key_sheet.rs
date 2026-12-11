//! Shared single-key / MCP / WebSearch CPUI sheets, async `Hub` call helper, and pure provider
//! secret-pool discovery & model formatting utilities.

mod mcp_sheets;
pub(in crate::ui) mod secret_modal;

use std::collections::BTreeSet;
use std::fmt::Display;
use std::time::Duration;

use cpui::Ui;
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use zenpie_api::{
    KeyPoolSpec, PluginUiDescribe, PoolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderQuotaResponse, UpdateProviderModelsSelectionRequest,
};
use zenpie_decl::{DeclNode, FieldKind};

use crate::hub::{Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, c_alpha, label, weight};

pub(in crate::ui) use mcp_sheets::KeySheetHost;

/// Lightweight non-blocking handle for an in-flight `Command::Hub` round-trip.
///
/// Schedules a short `60ms` repaint strictly while in-flight (`0.0%` idle CPU once resolved).
pub(in crate::ui) struct PendingHubCall {
    rx: UnboundedReceiver<(bool, Result<Response, String>)>,
}

impl std::fmt::Debug for PendingHubCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingHubCall").finish_non_exhaustive()
    }
}

impl PendingHubCall {
    /// Dispatch `request` over `tx` and return a receiver handle for polling in CPUI frames.
    pub(in crate::ui) fn start(tx: &UnboundedSender<Command>, request: Request) -> Self {
        let (reply, rx) = unbounded_channel();
        if tx
            .send(Command::Hub {
                request: Box::new(request),
                reply,
            })
            .is_err()
        {
            let (err_tx, err_rx) = unbounded_channel();
            let _ = err_tx.send((true, Err("本地服务连接已断开".into())));
            return Self { rx: err_rx };
        }
        Self { rx }
    }

    /// Poll for completion; requests a repaint while still waiting so results display promptly.
    pub(in crate::ui) fn poll(&mut self, ui: &mut Ui<'_>) -> Option<Result<Response, String>> {
        loop {
            match self.rx.try_recv() {
                Ok((true, res)) => return Some(res),
                Ok((false, _)) => continue,
                Err(tokio::sync::mpsc::error::TryRecvError::Empty) => {
                    ui.request_repaint_after(Duration::from_millis(60));
                    return None;
                }
                Err(tokio::sync::mpsc::error::TryRecvError::Disconnected) => {
                    return Some(Err("本地服务连接已断开".into()));
                }
            }
        }
    }
}

/// Safely open an external `http://` or `https://` URL in the user's default browser.
pub(in crate::ui) fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    let cmd = "explorer.exe";
    #[cfg(target_os = "macos")]
    let cmd = "open";
    #[cfg(all(unix, not(target_os = "macos")))]
    let cmd = "xdg-open";
    let _ = std::process::Command::new(cmd).arg(trimmed).spawn();
}

/// Standard two-part form field label (`label` on left, optional muted `hint` on right).
pub(in crate::ui) fn field_label(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: impl Display,
    hint: Option<&str>,
) {
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .gap(8.0)
        .children(|ui| {
            label(ui, type_scale::SUB, p.text_primary, title).font_weight(weight(500));
            if let Some(h) = hint {
                label(ui, type_scale::CAPTION, p.text_secondary, h);
            }
        });
}

fn sheet_tinted_box(ui: &mut Ui<'_>, bg: u32, fg: u32, msg: &str) {
    ui.row()
        .w_fill()
        .px(12.0)
        .py(9.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(bg))
        .border(1.0, c_alpha(fg, 0.25))
        .children(|ui| {
            label(ui, type_scale::SUB, fg, msg);
        });
}

/// Soft-tinted error banner used inside sheets and inline editors.
pub(in crate::ui) fn sheet_error_box(ui: &mut Ui<'_>, p: &Palette, err: &str) {
    sheet_tinted_box(ui, p.error_soft, p.error, err);
}

/// Soft-tinted success notice banner used inside sheets and inline editors.
pub(in crate::ui) fn sheet_ok_box(ui: &mut Ui<'_>, p: &Palette, msg: &str) {
    sheet_tinted_box(ui, p.ok_soft, p.ok, msg);
}

/// Neutral informational strip used inside sheets and inline editors.
pub(in crate::ui) fn sheet_info_bar(ui: &mut Ui<'_>, p: &Palette, msg: impl Display) {
    ui.row()
        .w_fill()
        .px(12.0)
        .py(9.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.surface_container_high))
        .children(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, msg);
        });
}

// =========================================================================
// Generic provider secret-pool discovery & model formatting helpers
// =========================================================================

fn make_pool_spec(
    pool: &str,
    label: String,
    description: Option<String>,
    purpose: Option<String>,
    optional: bool,
) -> KeyPoolSpec {
    KeyPoolSpec {
        pool: pool.to_string(),
        label,
        description,
        purpose,
        optional,
        prefixes: Vec::new(),
        console_url: None,
    }
}

fn push_or_enrich_pool(seen: &mut BTreeSet<String>, out: &mut Vec<KeyPoolSpec>, spec: KeyPoolSpec) {
    if seen.insert(spec.pool.clone()) {
        out.push(spec);
    } else if let Some(existing) = out.iter_mut().find(|s| s.pool == spec.pool) {
        if existing.description.is_none() {
            existing.description = spec.description;
        }
        if existing.purpose.is_none() {
            existing.purpose = spec.purpose;
        }
    }
}

fn append_declared_extra_pools(
    cap: &ProviderCapabilityInfo,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<KeyPoolSpec>,
) {
    for spec in &cap.extra_pools {
        let pool = spec.pool.trim();
        if pool.is_empty() || !seen.insert(pool.to_string()) {
            continue;
        }
        let mut normalized = spec.clone();
        normalized.pool = pool.to_string();
        if normalized.label.trim().is_empty() {
            normalized.label = pool.to_string();
        }
        out.push(normalized);
    }
}

/// Derive effective extra secret pools for a provider without hardcoding any plugin ID.
pub(in crate::ui) fn effective_extra_pools(cap: &ProviderCapabilityInfo) -> Vec<KeyPoolSpec> {
    let mut out: Vec<KeyPoolSpec> = Vec::new();
    let mut seen: BTreeSet<String> = [cap.provider_id.clone()].into_iter().collect();
    append_declared_extra_pools(cap, &mut seen, &mut out);
    if let Some(qp) = cap
        .quota_pool
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        && seen.insert(qp.to_string())
    {
        out.push(make_pool_spec(
            qp,
            "用量与额度密钥".to_string(),
            Some("用于查询账户余额与订阅用量，不影响正常模型调用".to_string()),
            Some("quota".to_string()),
            true,
        ));
    }
    out
}

fn infer_secret_pool_purpose(
    pool: &str,
    key: &str,
    label_txt: &str,
    desc: Option<&str>,
) -> Option<String> {
    let hay = format!("{pool} {key} {label_txt} {}", desc.unwrap_or_default()).to_ascii_lowercase();
    if ["quota", "额度", "配额", "余额", "用量"]
        .iter()
        .any(|k| hay.contains(k))
    {
        Some("quota".to_string())
    } else if ["billing", "账单"].iter().any(|k| hay.contains(k)) {
        Some("billing".to_string())
    } else if ["mgmt", "management", "mgr", "admin", "管理"]
        .iter()
        .any(|k| hay.contains(k))
    {
        Some("management".to_string())
    } else {
        None
    }
}

/// Collect primary inference secret names owned by `plugin_id` so extra-key discovery never
/// duplicates a sibling plan's primary inference key.
pub(in crate::ui) fn primary_pools_for_plugin(
    caps: &[ProviderCapabilityInfo],
    providers: &[ProviderDescriptorInfo],
    provider_std_settings: &Value,
    plugin_id: &str,
) -> BTreeSet<String> {
    let mut pools = BTreeSet::new();
    let mut has_custom = plugin_id == "provider-std";
    for cap in caps {
        if cap.plugin_id == plugin_id {
            pools.insert(cap.provider_id.clone());
            if cap.supports_custom_instances {
                has_custom = true;
            }
        }
    }
    for desc in providers {
        if desc.plugin_id == plugin_id {
            pools.insert(desc.provider_id.clone());
        }
    }
    if has_custom {
        for inst in crate::hub::provider_std_instances(provider_std_settings) {
            pools.insert(inst.id);
        }
    }
    pools
}

fn extract_plugin_pool_tokens(plugin_id: &str, raw: &str) -> Vec<String> {
    let prefix_plugin = plugin_id.trim();
    if prefix_plugin.is_empty() || raw.is_empty() {
        return Vec::new();
    }
    let needle = format!("{prefix_plugin}/");
    let mut out = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = raw[offset..].find(&needle) {
        let start = offset + rel;
        let boundary_ok = if start == 0 {
            true
        } else {
            raw[..start].chars().next_back().is_none_or(|ch| {
                !ch.is_ascii_alphanumeric() && !matches!(ch, '-' | '_' | '.' | '/')
            })
        };
        let after = start + needle.len();
        if boundary_ok {
            let pool_raw: String = raw[after..]
                .chars()
                .take_while(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-'))
                .collect();
            let pool = pool_raw.trim_end_matches(['.', '-']);
            if !pool.is_empty()
                && pool
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
                && !out.iter().any(|existing| existing == pool)
            {
                out.push(pool.to_string());
            }
        }
        offset = after;
    }
    out
}

fn default_label_for_pool_purpose(purpose: Option<&str>, pool_name: &str) -> String {
    match purpose {
        Some("quota") => "用量与额度密钥".to_string(),
        Some("billing") => "账单与余额密钥".to_string(),
        Some("management") => "管理密钥".to_string(),
        _ => format!("附加密钥 ({pool_name})"),
    }
}

struct DeclPoolContext<'a> {
    plugin_id: &'a str,
    section_title: &'a str,
    excluded: &'a BTreeSet<String>,
}

fn record_decl_node_pool_token(
    ctx: &DeclPoolContext<'_>,
    pool_name: &str,
    label_hint: &str,
    value_text: &str,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<KeyPoolSpec>,
) {
    if pool_name.is_empty() || ctx.excluded.contains(pool_name) {
        return;
    }
    let purpose =
        infer_secret_pool_purpose(pool_name, label_hint, ctx.section_title, Some(value_text));
    let clean_label = label_hint.trim();
    let token = format!("{}/{pool_name}", ctx.plugin_id);
    let label_str = if !clean_label.is_empty()
        && clean_label.chars().count() <= 36
        && !clean_label.contains(&token)
    {
        clean_label.to_string()
    } else {
        default_label_for_pool_purpose(purpose.as_deref(), pool_name)
    };
    let description = {
        let trimmed_val = value_text.trim();
        if !trimmed_val.is_empty() {
            Some(trimmed_val.to_string())
        } else if !ctx.section_title.trim().is_empty() {
            Some(ctx.section_title.trim().to_string())
        } else {
            None
        }
    };
    push_or_enrich_pool(
        seen,
        out,
        make_pool_spec(pool_name, label_str, description, purpose, true),
    );
}

fn collect_decl_node_extra_pools(
    plugin_id: &str,
    nodes: &[DeclNode],
    section_title: &str,
    excluded: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<KeyPoolSpec>,
) {
    let ctx = DeclPoolContext {
        plugin_id,
        section_title,
        excluded,
    };
    for node in nodes {
        match node {
            DeclNode::Section { title, children } => {
                let next_title = if title.trim().is_empty() {
                    section_title
                } else {
                    title.trim()
                };
                collect_decl_node_extra_pools(plugin_id, children, next_title, excluded, seen, out);
            }
            DeclNode::Form { children } => {
                collect_decl_node_extra_pools(
                    plugin_id,
                    children,
                    section_title,
                    excluded,
                    seen,
                    out,
                );
            }
            DeclNode::KeyValue { label: lbl, value } => {
                for pool in extract_plugin_pool_tokens(plugin_id, value) {
                    record_decl_node_pool_token(&ctx, &pool, lbl, value, seen, out);
                }
                for pool in extract_plugin_pool_tokens(plugin_id, lbl) {
                    record_decl_node_pool_token(&ctx, &pool, section_title, value, seen, out);
                }
            }
            DeclNode::Table { columns, rows } => {
                for row in rows {
                    let row_ctx = row.join(" ");
                    for (col_idx, cell) in row.iter().enumerate() {
                        let col_label = columns
                            .get(col_idx)
                            .map(String::as_str)
                            .unwrap_or(section_title);
                        for pool in extract_plugin_pool_tokens(plugin_id, cell) {
                            record_decl_node_pool_token(
                                &ctx, &pool, col_label, &row_ctx, seen, out,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Resolve all extra/optional secret pools for a provider without hardcoding any plugin ID.
pub(in crate::ui) fn resolve_extra_pools(
    cap: &ProviderCapabilityInfo,
    sibling_primary_pools: &BTreeSet<String>,
    plugin_ui: Option<&PluginUiDescribe>,
    provider_quotas: Option<&ProviderQuotaResponse>,
    keypools: &[PoolStatus],
) -> Vec<KeyPoolSpec> {
    let mut out: Vec<KeyPoolSpec> = Vec::new();
    let mut excluded: BTreeSet<String> = sibling_primary_pools.clone();
    excluded.insert(cap.provider_id.clone());
    let mut seen: BTreeSet<String> = excluded.clone();

    append_declared_extra_pools(cap, &mut seen, &mut out);

    if let Some(schema) = plugin_ui.and_then(|d| d.config_schema.as_ref()) {
        for field in &schema.fields {
            let FieldKind::Secret { pool } = &field.kind else {
                continue;
            };
            let pool_name = if pool.trim().is_empty() {
                field.key.trim()
            } else {
                pool.trim()
            };
            if pool_name.is_empty() || excluded.contains(pool_name) {
                continue;
            }
            let lbl = if field.label.trim().is_empty() {
                pool_name.to_string()
            } else {
                field.label.trim().to_string()
            };
            let description = field
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let inferred_purpose =
                infer_secret_pool_purpose(pool_name, &field.key, &lbl, description.as_deref());
            push_or_enrich_pool(
                &mut seen,
                &mut out,
                make_pool_spec(
                    pool_name,
                    lbl,
                    description,
                    inferred_purpose,
                    !field.required,
                ),
            );
        }
    }

    if let Some(ui_desc) = plugin_ui
        && !ui_desc.nodes.is_empty()
    {
        collect_decl_node_extra_pools(
            &cap.plugin_id,
            &ui_desc.nodes,
            "",
            &excluded,
            &mut seen,
            &mut out,
        );
    }

    let mut merge_quota_pool = |qp_opt: Option<&str>| {
        if let Some(qp) = qp_opt.map(str::trim).filter(|q| !q.is_empty()) {
            push_or_enrich_pool(
                &mut seen,
                &mut out,
                make_pool_spec(
                    qp,
                    "用量与额度密钥".to_string(),
                    Some("用于查询账户余额与订阅用量，不影响正常模型调用".to_string()),
                    Some("quota".to_string()),
                    true,
                ),
            );
        }
    };

    merge_quota_pool(cap.quota_pool.as_deref());
    if let Some(quotas) = provider_quotas {
        for entry in &quotas.entries {
            if entry.plugin_id == cap.plugin_id {
                merge_quota_pool(entry.quota_pool.as_deref());
            }
        }
    }

    for kp in keypools {
        if kp.plugin != cap.plugin_id || kp.keys.is_empty() {
            continue;
        }
        let pool_name = kp.pool.trim();
        if pool_name.is_empty() || !seen.insert(pool_name.to_string()) {
            continue;
        }
        let purpose = infer_secret_pool_purpose(pool_name, pool_name, pool_name, None);
        let lbl = default_label_for_pool_purpose(purpose.as_deref(), pool_name);
        out.push(make_pool_spec(
            pool_name,
            lbl,
            Some("已保存的专用密钥".to_string()),
            purpose,
            true,
        ));
    }

    out
}

pub(in crate::ui) fn purpose_label_zh(purpose: &str) -> Option<&'static str> {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "quota" => Some("用量/额度查询"),
        "billing" => Some("账单与余额"),
        "admin" | "management" => Some("管理接口"),
        _ => None,
    }
}

pub(in crate::ui) fn format_extra_pool_subtitle(spec: &KeyPoolSpec) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if spec.optional {
        parts.push("选填".into());
    }
    if let Some(p) = spec.purpose.as_deref().and_then(purpose_label_zh) {
        parts.push(p.into());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub(in crate::ui) fn format_context_tokens(tokens: u64) -> String {
    match tokens {
        1_048_576 | 1_000_000 => "1M".into(),
        2_097_152 | 2_000_000 => "2M".into(),
        524_288 | 512_000 => "512K".into(),
        262_144 | 256_000 => "256K".into(),
        200_000 => "200K".into(),
        131_072 | 128_000 => "128K".into(),
        65_536 | 64_000 => "64K".into(),
        32_768 | 32_000 => "32K".into(),
        16_384 | 16_000 => "16K".into(),
        8_192 | 8_000 => "8K".into(),
        v if v >= 1_000_000 && v.is_multiple_of(1_000_000) => format!("{}M", v / 1_000_000),
        v if v >= 1_000_000 => format!("{:.1}M", v as f64 / 1_000_000.0),
        v if v >= 1_000 => format!("{}K", (v + 500) / 1_000),
        v => v.to_string(),
    }
}

pub(in crate::ui) fn effort_label_zh(effort: &str) -> Option<&'static str> {
    Some(match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => "off",
        "minimal" => "minimal",
        "low" => "low",
        "medium" => "medium",
        "high" => "high",
        "xhigh" => "xhigh",
        "max" => "max",
        _ => return None,
    })
}

pub(in crate::ui) fn format_reasoning_summary(efforts: &[String]) -> Option<String> {
    let mut labels: Vec<&'static str> = Vec::new();
    for raw in efforts {
        if let Some(lbl) = effort_label_zh(raw)
            && !labels.contains(&lbl)
        {
            labels.push(lbl);
        }
    }
    (!labels.is_empty()).then(|| format!("思考深度: {}", labels.join("/")))
}

pub(in crate::ui) fn format_protocol_name(proto: &str) -> &'static str {
    match crate::agent_sync::normalize_protocol(proto).as_str() {
        "openai_chat" => "OpenAI",
        "openai_responses" => "OpenAI Responses",
        "anthropic" => "Claude",
        "gemini" => "Gemini",
        "embeddings" => "Embeddings",
        "rerank" => "Rerank",
        "systemone" => "SystemOne",
        _ => "兼容接口",
    }
}

pub(in crate::ui) fn format_protocols_line(protocols: &[String]) -> String {
    let mut names: Vec<&'static str> = Vec::new();
    for proto in protocols {
        let lbl = format_protocol_name(proto);
        if !names.contains(&lbl) {
            names.push(lbl);
        }
    }
    if names.is_empty() {
        "OpenAI".to_string()
    } else {
        names.join(" · ")
    }
}

/// Compute smart `UpdateProviderModelsSelectionRequest` switching cleanly between `"all"` and
/// `"allowlist"` so cherry-picking models from large catalogs stays stable across refreshes.
pub(in crate::ui) fn compute_model_selection_request(
    plugin_id: &str,
    provider_id: &str,
    prefer_allowlist: bool,
    all_model_ids: &[String],
    enabled_set: &BTreeSet<String>,
) -> UpdateProviderModelsSelectionRequest {
    let total = all_model_ids.len();
    let enabled_in_catalog: Vec<String> = all_model_ids
        .iter()
        .filter(|id| enabled_set.contains(*id))
        .cloned()
        .collect();
    let disabled_in_catalog: Vec<String> = all_model_ids
        .iter()
        .filter(|id| !enabled_set.contains(*id))
        .cloned()
        .collect();

    if !prefer_allowlist && disabled_in_catalog.is_empty() {
        return UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "all".to_string(),
            enabled: Vec::new(),
            disabled: Vec::new(),
        };
    }

    let use_allowlist = prefer_allowlist || (total >= 6 && enabled_in_catalog.len() * 2 < total);
    if use_allowlist {
        UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "allowlist".to_string(),
            enabled: enabled_in_catalog,
            disabled: Vec::new(),
        }
    } else {
        UpdateProviderModelsSelectionRequest {
            plugin_id: plugin_id.to_string(),
            provider_id: provider_id.to_string(),
            mode: "all".to_string(),
            enabled: Vec::new(),
            disabled: disabled_in_catalog,
        }
    }
}

pub(in crate::ui) fn secret_placeholder_for_prefixes(prefixes: &[String], is_edit: bool) -> String {
    if is_edit {
        return "留空保留当前密钥，填入新值将立即替换并恢复可用状态".into();
    }
    if prefixes.is_empty() {
        return "粘贴 API 密钥（本地加密保存）".into();
    }
    let sample = prefixes
        .iter()
        .take(2)
        .cloned()
        .collect::<Vec<_>>()
        .join(" / ");
    format!("粘贴密钥（前缀如 {sample}…，本地加密保存）")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn extra_pools_and_selection_helpers_use_plain_chinese_and_smart_allowlist() {
        let cap = ProviderCapabilityInfo {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            name: "ZenMux Builder Plan".into(),
            ..ProviderCapabilityInfo::default()
        };
        let primary: BTreeSet<String> = ["zenmux-builder".into(), "zenmux-payg".into()].into();
        let legacy_describe = PluginUiDescribe {
            nodes: vec![DeclNode::Section {
                title: "额度与管理".into(),
                children: vec![DeclNode::KeyValue {
                    label: "管理密钥".into(),
                    value: "在密钥设置中添加 `provider-zenmux/zenmux-management` 后可查询余额"
                        .into(),
                }],
            }],
            ..PluginUiDescribe::default()
        };
        let extras = resolve_extra_pools(&cap, &primary, Some(&legacy_describe), None, &[]);
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].pool, "zenmux-management");
        assert_eq!(extras[0].purpose.as_deref(), Some("quota"));
        assert_eq!(format_context_tokens(131_072), "128K");
        assert_eq!(format_context_tokens(1_048_576), "1M");
        assert_eq!(format_protocol_name("anthropic"), "Claude");
        let all: Vec<String> = (1..=10).map(|i| format!("m-{i}")).collect();
        let set_few: BTreeSet<String> = ["m-1".into(), "m-3".into()].into();
        let req = compute_model_selection_request("p", "prov", false, &all, &set_few);
        assert_eq!(req.mode, "allowlist");
        assert_eq!(req.enabled, vec!["m-1", "m-3"]);
    }
}
