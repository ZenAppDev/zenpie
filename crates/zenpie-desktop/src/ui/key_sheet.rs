pub mod mcp_oauth_fields;
pub mod mcp_sheets;
pub mod pool_modal;

use crate::hub::{Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{ContainerDynExt, c, c_alpha, label, weight};
use cpui::Ui;
pub use mcp_sheets::KeySheetHost;
pub use pool_modal::PoolKeyModalState;
use serde_json::Value;
use std::collections::BTreeSet;
use std::fmt::Display;
use tokio::sync::mpsc::{
    UnboundedReceiver, UnboundedSender, error::TryRecvError, unbounded_channel,
};
use zenpie_api::{
    KeyPoolSpec, PluginUiDescribe, PoolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderQuotaResponse, UpdateProviderModelsSelectionRequest,
};
use zenpie_decl::FieldKind;

pub use super::hub_drawer::open_external_url;

pub struct PendingHubCall {
    pub rx: UnboundedReceiver<(bool, Result<Response, String>)>,
}

impl std::fmt::Debug for PendingHubCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingHubCall").finish_non_exhaustive()
    }
}

impl PendingHubCall {
    pub fn start(tx: &UnboundedSender<Command>, request: Request) -> Self {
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

    pub fn poll(&mut self, _ui: &mut Ui<'_>) -> Option<Result<Response, String>> {
        loop {
            match self.rx.try_recv() {
                Ok((true, res)) => return Some(res),
                Ok((false, _)) => continue,
                Err(TryRecvError::Empty) => return None,
                Err(TryRecvError::Disconnected) => return Some(Err("本地服务连接已断开".into())),
            }
        }
    }
}

pub fn field_label(ui: &mut Ui<'_>, p: &Palette, title: impl Display, hint: Option<&str>) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .show(|ui| {
            label(ui, type_scale::SUB, p.text_primary, title).font_weight(weight(500));
            if let Some(h) = hint {
                label(ui, type_scale::CAPTION, p.text_secondary, h);
            }
        });
}

#[inline(never)]
fn tinted_box_dyn(ui: &mut Ui<'_>, bg: u32, fg: u32, border: Option<u32>, msg: &dyn Display) {
    ui.row()
        .w_fill()
        .px(12.0)
        .py(9.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(bg))
        .when(border.is_some(), |r| {
            r.border(1.0, c_alpha(border.unwrap_or(fg), 0.25))
        })
        .show(|ui| {
            label(ui, type_scale::SUB, fg, msg).w_fill();
        });
}

pub fn sheet_error_box(ui: &mut Ui<'_>, p: &Palette, err: &str) {
    tinted_box_dyn(ui, p.error_soft, p.error, Some(p.error), &err);
}

pub fn sheet_ok_box(ui: &mut Ui<'_>, p: &Palette, msg: &str) {
    tinted_box_dyn(ui, p.ok_soft, p.ok, Some(p.ok), &msg);
}

pub fn sheet_info_bar(ui: &mut Ui<'_>, p: &Palette, msg: impl Display) {
    tinted_box_dyn(ui, p.surface_container_high, p.text_secondary, None, &msg);
}

pub fn labeled_input(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    hint: Option<&str>,
    val: &mut String,
    placeholder: &str,
) {
    field_label(ui, p, title, hint);
    ui.text_input(val).placeholder(placeholder).w_fill();
}

pub fn sheet_cancel_save(ui: &mut Ui<'_>, busy: bool, save_label: &str) -> (bool, bool) {
    let (mut cancel, mut save) = (false, false);
    ui.row().items_center().gap(8.0).show(|ui| {
        cancel = ui.button("取消").ghost().disabled(busy).clicked();
        save = ui.button(save_label).primary().loading(busy).clicked();
    });
    (cancel, save)
}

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

fn quota_pool_spec(pool: &str) -> KeyPoolSpec {
    make_pool_spec(
        pool,
        "用量与额度密钥".into(),
        Some("用于查询账户余额与订阅用量，不影响正常模型调用".into()),
        Some("quota".into()),
        true,
    )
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

pub fn effective_extra_pools(cap: &ProviderCapabilityInfo) -> Vec<KeyPoolSpec> {
    let mut out = Vec::new();
    let mut seen: BTreeSet<String> = [cap.provider_id.clone()].into_iter().collect();
    append_declared_extra_pools(cap, &mut seen, &mut out);
    if let Some(qp) = cap
        .quota_pool
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        && seen.insert(qp.to_string())
    {
        out.push(quota_pool_spec(qp));
    }
    out
}

fn infer_secret_pool_purpose(
    pool: &str,
    key: &str,
    label_txt: &str,
    desc: Option<&str>,
) -> Option<String> {
    const RULES: &[(&str, &[&str])] = &[
        ("quota", &["quota", "额度", "配额", "余额", "用量"]),
        ("billing", &["billing", "账单"]),
        (
            "management",
            &["mgmt", "management", "mgr", "admin", "管理"],
        ),
    ];
    let hay = format!("{pool} {key} {label_txt} {}", desc.unwrap_or_default()).to_ascii_lowercase();
    RULES
        .iter()
        .find(|(_, kws)| kws.iter().any(|k| hay.contains(k)))
        .map(|&(purpose, _)| purpose.to_string())
}

pub fn primary_pools_for_plugin(
    caps: &[ProviderCapabilityInfo],
    providers: &[ProviderDescriptorInfo],
    provider_std_settings: &Value,
    plugin_id: &str,
) -> BTreeSet<String> {
    let mut pools = BTreeSet::new();
    let mut has_custom = false;
    for cap in caps.iter().filter(|c| c.plugin_id == plugin_id) {
        pools.insert(cap.provider_id.clone());
        has_custom |= cap.supports_custom_instances;
    }
    for desc in providers.iter().filter(|d| d.plugin_id == plugin_id) {
        pools.insert(desc.provider_id.clone());
    }
    if has_custom {
        pools.extend(
            crate::hub::provider_std_instances(provider_std_settings)
                .into_iter()
                .map(|i| i.id),
        );
    }
    pools
}

pub fn resolve_extra_pools(
    cap: &ProviderCapabilityInfo,
    sibling_primary_pools: &BTreeSet<String>,
    plugin_ui: Option<&PluginUiDescribe>,
    provider_quotas: Option<&ProviderQuotaResponse>,
    keypools: &[PoolStatus],
) -> Vec<KeyPoolSpec> {
    let mut out = Vec::new();
    let mut excluded = sibling_primary_pools.clone();
    excluded.insert(cap.provider_id.clone());
    let mut seen = excluded.clone();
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
                pool_name
            } else {
                field.label.trim()
            };
            let desc = field
                .description
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let purpose = infer_secret_pool_purpose(pool_name, &field.key, lbl, desc.as_deref());
            push_or_enrich_pool(
                &mut seen,
                &mut out,
                make_pool_spec(pool_name, lbl.into(), desc, purpose, !field.required),
            );
        }
    }

    let mut merge_quota = |qp: Option<&str>| {
        if let Some(q) = qp.map(str::trim).filter(|q| !q.is_empty()) {
            push_or_enrich_pool(&mut seen, &mut out, quota_pool_spec(q));
        }
    };
    merge_quota(cap.quota_pool.as_deref());
    if let Some(quotas) = provider_quotas {
        for entry in quotas
            .entries
            .iter()
            .filter(|e| e.plugin_id == cap.plugin_id)
        {
            merge_quota(entry.quota_pool.as_deref());
        }
    }
    for kp in keypools
        .iter()
        .filter(|kp| kp.plugin == cap.plugin_id && !kp.keys.is_empty())
    {
        let name = kp.pool.trim();
        if name.is_empty() || !seen.insert(name.to_string()) {
            continue;
        }
        let purpose = infer_secret_pool_purpose(name, name, name, None);
        let lbl = match purpose.as_deref() {
            Some("quota") => "用量与额度密钥".into(),
            Some("billing") => "账单与余额密钥".into(),
            Some("management") => "管理密钥".into(),
            _ => format!("附加密钥 ({name})"),
        };
        out.push(make_pool_spec(
            name,
            lbl,
            Some("已保存的专用密钥".into()),
            purpose,
            true,
        ));
    }
    out
}

pub fn format_extra_pool_subtitle(spec: &KeyPoolSpec) -> Option<String> {
    let mut parts = Vec::new();
    if spec.optional {
        parts.push("选填");
    }
    if let Some(p) = spec.purpose.as_deref() {
        let label = match p.trim().to_ascii_lowercase().as_str() {
            "quota" => Some("用量/额度查询"),
            "billing" => Some("账单与余额"),
            "admin" | "management" => Some("管理接口"),
            _ => None,
        };
        if let Some(l) = label {
            parts.push(l);
        }
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

pub fn format_context_tokens(tokens: u64) -> String {
    const EXACT: &[(u64, &str)] = &[
        (2_097_152, "2M"),
        (2_000_000, "2M"),
        (1_048_576, "1M"),
        (1_000_000, "1M"),
        (524_288, "512K"),
        (512_000, "512K"),
        (262_144, "256K"),
        (256_000, "256K"),
        (200_000, "200K"),
        (131_072, "128K"),
        (128_000, "128K"),
        (65_536, "64K"),
        (64_000, "64K"),
        (32_768, "32K"),
        (32_000, "32K"),
        (16_384, "16K"),
        (16_000, "16K"),
        (8_192, "8K"),
        (8_000, "8K"),
    ];
    if let Some(&(_, label)) = EXACT.iter().find(|&&(v, _)| v == tokens) {
        return label.into();
    }
    match tokens {
        v if v >= 1_000_000 && v.is_multiple_of(1_000_000) => format!("{}M", v / 1_000_000),
        v if v >= 1_000_000 => format!("{:.1}M", v as f64 / 1_000_000.0),
        v if v >= 1_000 => format!("{}K", (v + 500) / 1_000),
        v => v.to_string(),
    }
}

pub fn format_protocol_name(proto: &str) -> &'static str {
    match crate::agent_sync::normalize_protocol(proto).as_str() {
        "openai_chat" => "OpenAI Chat",
        "openai_responses" => "OpenAI Responses",
        "anthropic" => "Anthropic Messages",
        "gemini" => "Google Gemini",
        "embeddings" => "Embeddings",
        "rerank" => "Rerank",
        "systemone" => "SystemOne",
        _ => "兼容接口",
    }
}

pub fn format_protocols_line(protocols: &[String]) -> String {
    let mut names = Vec::new();
    for proto in protocols {
        let lbl = format_protocol_name(proto);
        if !names.contains(&lbl) {
            names.push(lbl);
        }
    }
    if names.is_empty() {
        "OpenAI Chat".into()
    } else {
        names.join(" · ")
    }
}

pub fn compute_model_selection_request(
    plugin_id: &str,
    provider_id: &str,
    prefer_allowlist: bool,
    all_model_ids: &[String],
    enabled_set: &BTreeSet<String>,
) -> UpdateProviderModelsSelectionRequest {
    let (enabled, disabled): (Vec<String>, Vec<String>) = all_model_ids
        .iter()
        .cloned()
        .partition(|id| enabled_set.contains(id));
    let total = all_model_ids.len();
    let use_allowlist = (prefer_allowlist || (total >= 6 && enabled.len() * 2 < total))
        && (prefer_allowlist || !disabled.is_empty());
    UpdateProviderModelsSelectionRequest {
        plugin_id: plugin_id.into(),
        provider_id: provider_id.into(),
        mode: if use_allowlist { "allowlist" } else { "all" }.into(),
        enabled: if use_allowlist { enabled } else { Vec::new() },
        disabled: if use_allowlist { Vec::new() } else { disabled },
    }
}

pub fn secret_placeholder_for_prefixes(prefixes: &[String], is_edit: bool) -> String {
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
