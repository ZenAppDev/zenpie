//! Native configuration, multi-key pool, model selection, and routing sheets in Google Material 3 style.
//!
//! Covers:
//! - Unified provider keys management sheet (primary API key + arbitrary plugin-declared
//!   `extra_pools`, `quota_pool`, and `ui-decl` `FieldKind::Secret { pool }` pools with zero
//!   hardcoded plugin IDs, inline add/rotate/delete, rotation strategy, OAuth entry, and privacy masking)
//! - Per-provider model visibility selector sheet (`520px`, search, status filter, batch actions,
//!   context window & plugin reasoning effort summary, smart `all`/`allowlist` selection)
//! - Standalone add/edit key sheets (shared by MCP / Search flows with preserved signatures)
//! - Provider OAuth / Device-Code login sheet
//! - Remote MCP server edit & WebSearch source sheets (preserved signatures for `matrix.rs`)
//! - Custom OpenAI / Anthropic / Gemini upstream interface sheet (capability-driven plugin ID)
//! - Built-in router route & alias sheets (`RouterConfigDto` -> `Command::SaveRouterConfig`)

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::scroll::ScrollableElement;
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_api::{
    AddPoolKeyRequest, KeyPoolSpec, McpAuthHeaderInput, McpServerInfo, PluginUiDescribe,
    PoolKeyStatus, PoolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderFinishRequest, ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry,
    ProviderQuotaResponse, RouterCandidateDto, RouterConfigDto, RouterRouteDto,
    UpdateMcpServerRequest, UpdatePoolKeyRequest, UpdateProviderModelsSelectionRequest,
};
use zenpie_decl::{DeclNode, FieldKind};

use super::components::{
    bounded_scroll_box, c, dot, mask_account, mono, scaled_rem, section_divider, text,
    tonal_section, weight,
};
use super::motion::{animate_sheet_enter, state_layer_hover};
use super::*;
use crate::hub::{
    Request, Response, RouterCandidateDraft, RouterRouteDraft, SearchSourceDraft,
    apply_router_settings, default_search_base_url,
};
use crate::session::Command;

static SHEET_ANIM_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_sheet_anim_id(prefix: &str) -> SharedString {
    let seq = SHEET_ANIM_SEQ.fetch_add(1, Ordering::Relaxed);
    SharedString::from(format!("{prefix}-{seq}"))
}

fn send_hub_request<V: 'static>(
    tx: UnboundedSender<Command>,
    request: Request,
    window: &Window,
    cx: &mut Context<V>,
    on_done: impl FnOnce(&mut V, Result<Response, String>, &mut Window, &mut Context<V>) + 'static,
) -> Task<()> {
    cx.spawn_in(window, async move |this, cx| {
        let (reply, mut updates) = unbounded_channel();
        if tx
            .send(Command::Hub {
                request: Box::new(request),
                reply,
            })
            .is_ok()
        {
            while let Some((done, result)) = updates.recv().await {
                if done {
                    let _ = this.update_in(cx, |view, window, cx| {
                        on_done(view, result, window, cx);
                        cx.notify();
                    });
                    return;
                }
            }
        }
        let _ = this.update_in(cx, |view, window, cx| {
            on_done(view, Err("本地服务连接已断开".into()), window, cx);
            cx.notify();
        });
    })
}

fn field_label(label: impl Into<SharedString>, hint: Option<&str>, cx: &App) -> Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(
            div()
                .text_size(scaled_rem(13.))
                .font_weight(weight(500))
                .text_color(cx.theme().foreground)
                .child(label.into()),
        )
        .when_some(hint, |d, h| {
            d.child(
                div()
                    .text_size(scaled_rem(12.))
                    .text_color(cx.theme().muted_foreground)
                    .child(h.to_string()),
            )
        })
}

fn sheet_error_box(err: &str, cx: &App) -> Div {
    div()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(cx.theme().danger.opacity(0.10))
        .text_size(scaled_rem(13.))
        .text_color(cx.theme().danger)
        .child(err.to_string())
}

fn sheet_ok_box(msg: &str, cx: &App) -> Div {
    div()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(cx.theme().success.opacity(0.10))
        .text_size(scaled_rem(13.))
        .text_color(cx.theme().success)
        .child(msg.to_string())
}

fn sheet_info_bar(msg: impl Into<SharedString>, cx: &App) -> Div {
    div()
        .px(px(12.))
        .py(px(9.))
        .rounded(px(10.))
        .bg(cx.theme().muted)
        .text_size(scaled_rem(13.))
        .text_color(cx.theme().muted_foreground)
        .child(msg.into())
}

/// Build a compact Google Material 3 connected segmented selector for use inside sheets.
fn sheet_segmented<V: 'static>(
    p: &Palette,
    id_prefix: &str,
    options: &[&str],
    selected: usize,
    on_select: impl Fn(&mut V, usize, &mut Window, &mut Context<V>) + Clone + 'static,
    cx: &mut Context<V>,
) -> Div {
    let hover_bg = state_layer_hover(p, false);
    let mut track = div()
        .flex()
        .p(px(3.))
        .gap(px(2.))
        .rounded_full()
        .bg(c(p.surface_container_high()));
    for (idx, label) in options.iter().enumerate() {
        let active = idx == selected;
        let f = on_select.clone();
        let fg = if active {
            p.on_primary_container()
        } else {
            p.text_secondary
        };
        track = track.child(
            div()
                .id(SharedString::from(format!("{id_prefix}-{idx}")))
                .h(px(28.))
                .px(px(12.))
                .rounded_full()
                .cursor_pointer()
                .flex()
                .items_center()
                .when(active, |d| d.bg(c(p.primary_container())))
                .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                .child(
                    text(type_scale::SUB, fg, *label)
                        .font_weight(weight(if active { 600 } else { 500 }))
                        .whitespace_nowrap(),
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                    f(this, idx, window, cx);
                    cx.notify();
                })),
        );
    }
    div().flex().child(track)
}

// =========================================================================
// Shared formatting & generic multi-key-pool / model-selection pure helpers
// =========================================================================

/// Derive effective extra key pools for a provider without hardcoding any plugin ID.
///
/// Uses `cap.extra_pools` directly and only synthesizes a single legacy fallback when a
/// provider declares `quota_pool` (different from `provider_id`) without `extra_pools`.
pub(super) fn effective_extra_pools(cap: &ProviderCapabilityInfo) -> Vec<KeyPoolSpec> {
    let mut out: Vec<KeyPoolSpec> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    seen.insert(cap.provider_id.clone());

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

    if let Some(qp) = cap
        .quota_pool
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        && seen.insert(qp.to_string())
    {
        out.push(KeyPoolSpec {
            pool: qp.to_string(),
            label: "用量与配额密钥".to_string(),
            description: Some("用于查询账户余额与订阅用量，不影响正常模型调用".to_string()),
            purpose: Some("quota".to_string()),
            optional: true,
            prefixes: Vec::new(),
            console_url: None,
        });
    }
    out
}

fn infer_secret_pool_purpose(
    pool: &str,
    key: &str,
    label: &str,
    desc: Option<&str>,
) -> Option<String> {
    let hay = format!(
        "{} {} {} {}",
        pool.to_ascii_lowercase(),
        key.to_ascii_lowercase(),
        label.to_ascii_lowercase(),
        desc.unwrap_or_default().to_ascii_lowercase(),
    );
    if hay.contains("quota")
        || hay.contains("额度")
        || hay.contains("配额")
        || hay.contains("余额")
        || hay.contains("用量")
    {
        return Some("quota".to_string());
    }
    if hay.contains("billing") || hay.contains("账单") {
        return Some("billing".to_string());
    }
    if hay.contains("mgmt")
        || hay.contains("management")
        || hay.contains("mgr")
        || hay.contains("admin")
        || hay.contains("管理")
    {
        return Some("management".to_string());
    }
    None
}

/// Collect primary inference pool names owned by `plugin_id` (all declared `provider_id`s from
/// capabilities or legacy descriptors plus custom instance IDs when `supports_custom_instances`
/// is enabled) so extra-pool discovery never duplicates a sibling plan's primary inference pool.
pub(super) fn primary_pools_for_plugin(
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

/// Extract generic `<plugin_id>/<pool_name>` tokens from arbitrary declarative UI text.
///
/// Only accepts non-empty ASCII `[A-Za-z0-9._-]` pool names with a clean token boundary before
/// `<plugin_id>/` (skipping embedded URL path segments such as `https://.../provider-foo/bar`).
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
        Some("quota") => "用量与配额密钥".to_string(),
        Some("billing") => "账单与余额密钥".to_string(),
        Some("management") => "管理密钥".to_string(),
        _ => format!("附加密钥 ({pool_name})"),
    }
}

#[allow(clippy::too_many_arguments)]
fn record_decl_node_pool_token(
    plugin_id: &str,
    section_title: &str,
    pool_name: &str,
    label_hint: &str,
    value_text: &str,
    excluded: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<KeyPoolSpec>,
) {
    if pool_name.is_empty() || excluded.contains(pool_name) {
        return;
    }
    let purpose = infer_secret_pool_purpose(pool_name, label_hint, section_title, Some(value_text));
    let clean_label = label_hint.trim();
    let token = format!("{plugin_id}/{pool_name}");
    let label = if !clean_label.is_empty()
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
        } else if !section_title.trim().is_empty() {
            Some(section_title.trim().to_string())
        } else {
            None
        }
    };
    if seen.insert(pool_name.to_string()) {
        out.push(KeyPoolSpec {
            pool: pool_name.to_string(),
            label,
            description,
            purpose,
            optional: true,
            prefixes: Vec::new(),
            console_url: None,
        });
    } else if let Some(existing) = out.iter_mut().find(|s| s.pool == pool_name) {
        if existing.description.is_none() {
            existing.description = description;
        }
        if existing.purpose.is_none() {
            existing.purpose = purpose;
        }
    }
}

fn collect_decl_node_extra_pools(
    plugin_id: &str,
    nodes: &[DeclNode],
    section_title: &str,
    excluded: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    out: &mut Vec<KeyPoolSpec>,
) {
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
            DeclNode::KeyValue { label, value } => {
                for pool in extract_plugin_pool_tokens(plugin_id, value) {
                    record_decl_node_pool_token(
                        plugin_id,
                        section_title,
                        &pool,
                        label,
                        value,
                        excluded,
                        seen,
                        out,
                    );
                }
                for pool in extract_plugin_pool_tokens(plugin_id, label) {
                    record_decl_node_pool_token(
                        plugin_id,
                        section_title,
                        &pool,
                        section_title,
                        value,
                        excluded,
                        seen,
                        out,
                    );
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
                                plugin_id,
                                section_title,
                                &pool,
                                col_label,
                                &row_ctx,
                                excluded,
                                seen,
                                out,
                            );
                        }
                    }
                }
            }
            _ => {}
        }
    }
}

/// Resolve all extra/optional credential pools for a provider without hardcoding any plugin ID.
///
/// Merges, in priority order:
/// 1. `cap.extra_pools` from `provider#list-providers` (preserves prefixes & console URLs);
/// 2. `FieldKind::Secret { pool }` fields from `ui-decl#describe` (`PluginUiDescribe`);
/// 3. Legacy `<plugin_id>/<pool_name>` references in `plugin_ui.nodes` (`Section` / `KeyValue`);
/// 4. `cap.quota_pool` (when different from any sibling primary `provider_id`);
/// 5. `ProviderQuotaEntry.quota_pool` reported for `cap.plugin_id` in `provider_quotas`;
/// 6. Any existing non-empty non-primary pool in `keypools` under `cap.plugin_id`.
pub(super) fn resolve_extra_pools(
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

    // 1. Explicit `extra_pools` from `provider#list-providers`.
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

    // 2. `FieldKind::Secret { pool }` from `ui-decl#describe` (e.g., optional quota/management keys).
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
            let label = if field.label.trim().is_empty() {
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
                infer_secret_pool_purpose(pool_name, &field.key, &label, description.as_deref());
            if seen.insert(pool_name.to_string()) {
                out.push(KeyPoolSpec {
                    pool: pool_name.to_string(),
                    label,
                    description,
                    purpose: inferred_purpose,
                    optional: !field.required,
                    prefixes: Vec::new(),
                    console_url: None,
                });
            } else if let Some(existing) = out.iter_mut().find(|s| s.pool == pool_name) {
                if existing.description.is_none() {
                    existing.description = description;
                }
                if existing.purpose.is_none() {
                    existing.purpose = inferred_purpose;
                }
            }
        }
    }

    // 2b. Legacy `ui-decl` 1.0 read-only `nodes` fallback (e.g. `KeyValue` mentioning `<plugin_id>/<pool>`).
    if let Some(ui) = plugin_ui
        && !ui.nodes.is_empty()
    {
        collect_decl_node_extra_pools(
            &cap.plugin_id,
            &ui.nodes,
            "",
            &excluded,
            &mut seen,
            &mut out,
        );
    }

    // 3. Legacy `cap.quota_pool` hint.
    if let Some(qp) = cap
        .quota_pool
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
    {
        if seen.insert(qp.to_string()) {
            out.push(KeyPoolSpec {
                pool: qp.to_string(),
                label: "用量与配额密钥".to_string(),
                description: Some("用于查询账户余额与订阅用量，不影响正常模型调用".to_string()),
                purpose: Some("quota".to_string()),
                optional: true,
                prefixes: Vec::new(),
                console_url: None,
            });
        } else if let Some(existing) = out.iter_mut().find(|s| s.pool == qp)
            && existing.purpose.is_none()
        {
            existing.purpose = Some("quota".to_string());
        }
    }

    // 4. `quota_pool` surfaced by `/api/v1/providers/quota` for the same plugin.
    if let Some(quotas) = provider_quotas {
        for entry in &quotas.entries {
            if entry.plugin_id != cap.plugin_id {
                continue;
            }
            if let Some(qp) = entry
                .quota_pool
                .as_deref()
                .map(str::trim)
                .filter(|q| !q.is_empty())
            {
                if seen.insert(qp.to_string()) {
                    out.push(KeyPoolSpec {
                        pool: qp.to_string(),
                        label: "用量与配额密钥".to_string(),
                        description: Some(
                            "用于查询账户余额与订阅用量，不影响正常模型调用".to_string(),
                        ),
                        purpose: Some("quota".to_string()),
                        optional: true,
                        prefixes: Vec::new(),
                        console_url: None,
                    });
                } else if let Some(existing) = out.iter_mut().find(|s| s.pool == qp)
                    && existing.purpose.is_none()
                {
                    existing.purpose = Some("quota".to_string());
                }
            }
        }
    }

    // 5. Existing non-empty non-primary pools already stored under this plugin.
    for kp in keypools {
        if kp.plugin != cap.plugin_id || kp.keys.is_empty() {
            continue;
        }
        let pool_name = kp.pool.trim();
        if pool_name.is_empty() || !seen.insert(pool_name.to_string()) {
            continue;
        }
        let purpose = infer_secret_pool_purpose(pool_name, pool_name, pool_name, None);
        let label = if purpose.as_deref() == Some("quota") {
            "用量与配额密钥".to_string()
        } else if purpose.as_deref() == Some("management") {
            "管理密钥".to_string()
        } else {
            format!("附加密钥 ({pool_name})")
        };
        out.push(KeyPoolSpec {
            pool: pool_name.to_string(),
            label,
            description: Some("已保存的插件专用密钥池".to_string()),
            purpose,
            optional: true,
            prefixes: Vec::new(),
            console_url: None,
        });
    }

    out
}

pub(super) fn purpose_label_zh(purpose: &str) -> Option<&'static str> {
    match purpose.trim().to_ascii_lowercase().as_str() {
        "quota" => Some("用量/配额查询"),
        "billing" => Some("账单与余额"),
        "admin" | "management" => Some("管理接口"),
        _ => None,
    }
}

pub(super) fn format_extra_pool_subtitle(spec: &KeyPoolSpec) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if spec.optional {
        parts.push("可选".into());
    }
    if let Some(p) = spec.purpose.as_deref().and_then(purpose_label_zh) {
        parts.push(p.into());
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" · "))
    }
}

pub(super) fn format_context_tokens(tokens: u64) -> String {
    match tokens {
        1_048_576 | 1_000_000 => "1M".to_string(),
        2_097_152 | 2_000_000 => "2M".to_string(),
        524_288 | 512_000 => "512K".to_string(),
        262_144 | 256_000 => "256K".to_string(),
        200_000 => "200K".to_string(),
        131_072 | 128_000 => "128K".to_string(),
        65_536 | 64_000 => "64K".to_string(),
        32_768 | 32_000 => "32K".to_string(),
        16_384 | 16_000 => "16K".to_string(),
        8_192 | 8_000 => "8K".to_string(),
        v if v >= 1_000_000 => {
            if v.is_multiple_of(1_000_000) {
                format!("{}M", v / 1_000_000)
            } else {
                format!("{:.1}M", v as f64 / 1_000_000.0)
            }
        }
        v if v >= 1_000 => {
            if v.is_multiple_of(1_000) {
                format!("{}K", v / 1_000)
            } else {
                format!("{}K", (v + 500) / 1_000)
            }
        }
        v => v.to_string(),
    }
}

pub(super) fn effort_label_zh(effort: &str) -> Option<&'static str> {
    match effort.trim().to_ascii_lowercase().as_str() {
        "off" | "none" => Some("关闭"),
        "minimal" => Some("极低"),
        "low" => Some("低"),
        "medium" => Some("中"),
        "high" => Some("高"),
        "xhigh" => Some("极高"),
        "max" => Some("最高"),
        _ => None,
    }
}

/// Format plugin-declared reasoning effort list into concise everyday Chinese (omitted if empty).
pub(super) fn format_reasoning_summary(efforts: &[String]) -> Option<String> {
    let mut labels: Vec<&'static str> = Vec::new();
    for raw in efforts {
        if let Some(lbl) = effort_label_zh(raw)
            && !labels.contains(&lbl)
        {
            labels.push(lbl);
        }
    }
    if labels.is_empty() {
        None
    } else {
        Some(format!("思考强度: {}", labels.join("/")))
    }
}

pub(super) fn format_protocol_name(proto: &str) -> &'static str {
    match crate::agent_sync::normalize_protocol(proto).as_str() {
        "openai_chat" => "OpenAI",
        "openai_responses" => "OpenAI Responses",
        "anthropic" => "Anthropic",
        "gemini" => "Gemini",
        "embeddings" => "Embeddings",
        "rerank" => "Rerank",
        "systemone" => "SystemOne",
        _ => "兼容接口",
    }
}

pub(super) fn format_protocols_line(protocols: &[String]) -> String {
    let mut names: Vec<&'static str> = Vec::new();
    for p in protocols {
        let label = format_protocol_name(p);
        if !names.contains(&label) {
            names.push(label);
        }
    }
    if names.is_empty() {
        "OpenAI".to_string()
    } else {
        names.join(" · ")
    }
}

/// Compute smart `UpdateProviderModelsSelectionRequest` for saving a provider's model toggles.
///
/// Switches cleanly to `mode = "allowlist"` when `prefer_allowlist` is active (e.g. after the
/// user clicks `全部关闭` and cherry-picks a handful of models, or clicks `仅开启当前筛选结果`)
/// or when fewer than half of a large catalog (`>= 6` models) remain enabled, so future upstream
/// catalog refreshes won't flood the user's model list.
pub(super) fn compute_model_selection_request(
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

fn secret_placeholder_for_prefixes(prefixes: &[String], is_edit: bool) -> String {
    if is_edit {
        return "留空保留当前密钥，填入新值将替换并恢复正常状态".to_string();
    }
    if prefixes.is_empty() {
        "粘贴 API 密钥（本地加密保存）".to_string()
    } else {
        let sample = prefixes
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(" / ");
        format!("粘贴密钥（前缀如 {sample}…，本地加密保存）")
    }
}

// =========================================================================
// 0. Unified Provider Keys Management Sheet (Primary + Generic Extra Pools)
// =========================================================================

#[derive(Debug, Clone)]
enum InlinePoolForm {
    Add { pool: String },
    Edit { pool: String, key: PoolKeyStatus },
}

struct ProviderKeysSheetView {
    tx: UnboundedSender<Command>,
    shell: Entity<ShellView>,
    _shell_sub: Subscription,
    cap: ProviderCapabilityInfo,
    active_form: Option<InlinePoolForm>,
    show_advanced: bool,
    label_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    weight_input: Entity<InputState>,
    priority_input: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open unified Google Material 3 key management sheet for a provider.
///
/// Renders the provider's primary key section AND automatically iterates every extra pool
/// resolved from `cap.extra_pools`, `ui-decl` `FieldKind::Secret { pool }`, `cap.quota_pool`,
/// and `provider_quotas` with zero hardcoded plugin IDs.
pub(super) fn open_provider_keys_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    shell: Entity<ShellView>,
    cap: ProviderCapabilityInfo,
) {
    open_provider_keys_sheet_for_pool(window, cx, tx, shell, cap, None);
}

/// Open unified provider key management sheet, optionally focusing a specific extra/quota pool
/// (auto-opening its inline add form when empty so optional quota keys are 1-click configurable).
pub(super) fn open_provider_keys_sheet_for_pool(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    shell: Entity<ShellView>,
    cap: ProviderCapabilityInfo,
    initial_focus_pool: Option<String>,
) {
    let provider_label = if cap.name.trim().is_empty() {
        cap.provider_id.clone()
    } else {
        cap.name.clone()
    };
    let title = format!("管理密钥 · {provider_label}");

    let (need_ui_load, initial_extra_pools, target_pool_empty) = {
        let shell_ref = shell.read(cx);
        let live = shell_ref.live.as_ref();
        let need_ui_load = live.is_some_and(|l| {
            !l.plugin_ui_cache.contains_key(&cap.plugin_id)
                && !l.plugin_ui_loading.contains(&cap.plugin_id)
                && !l.plugin_ui_errors.contains_key(&cap.plugin_id)
        });
        let extras = live
            .map(|l| {
                let primary_pools = primary_pools_for_plugin(
                    &l.provider_capabilities,
                    &l.providers,
                    &l.provider_std_settings,
                    &cap.plugin_id,
                );
                resolve_extra_pools(
                    &cap,
                    &primary_pools,
                    l.plugin_ui_cache.get(&cap.plugin_id),
                    l.provider_quotas.as_ref(),
                    &l.keypools,
                )
            })
            .unwrap_or_else(|| effective_extra_pools(&cap));
        let focus_pool_name = initial_focus_pool
            .as_deref()
            .unwrap_or(cap.provider_id.as_str());
        let target_empty = live
            .map(|l| {
                !l.keypools.iter().any(|kp| {
                    kp.plugin == cap.plugin_id && kp.pool == focus_pool_name && !kp.keys.is_empty()
                })
            })
            .unwrap_or(true);
        (need_ui_load, extras, target_empty)
    };

    if need_ui_load {
        let _ = tx.send(Command::LoadPluginUi(cap.plugin_id.clone()));
    }

    let focus_prefixes: Vec<String> = initial_focus_pool
        .as_deref()
        .and_then(|pool| initial_extra_pools.iter().find(|s| s.pool == pool))
        .map(|s| s.prefixes.clone())
        .unwrap_or_default();
    let secret_placeholder = secret_placeholder_for_prefixes(&focus_prefixes, false);

    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：主力密钥 / 团队账号")
            .default_value("default")
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(secret_placeholder)
    });
    let weight_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
    let priority_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));

    // Auto-open inline add form for the focused pool (or primary pool when empty & API-key capable).
    let supports_api_key = cap.auth.is_empty() || cap.auth.iter().any(|m| m == "api_key");
    let active_form = match initial_focus_pool {
        Some(target_pool) if target_pool_empty => Some(InlinePoolForm::Add { pool: target_pool }),
        None if target_pool_empty && supports_api_key => Some(InlinePoolForm::Add {
            pool: cap.provider_id.clone(),
        }),
        _ => None,
    };
    let focus_target = active_form.as_ref().map(|_| secret_input.clone());
    let sheet_anim_id = next_sheet_anim_id("provider-keys-sheet");

    let view = cx.new(|cx| {
        let shell_sub = cx.observe(&shell, |_, _, cx| cx.notify());
        ProviderKeysSheetView {
            tx,
            shell,
            _shell_sub: shell_sub,
            cap,
            active_form,
            show_advanced: false,
            label_input,
            secret_input,
            weight_input,
            priority_input,
            busy: false,
            error: None,
            notice: None,
            sheet_anim_id,
            _task: None,
        }
    });

    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false)
            && let Some(target) = &focus_target
        {
            target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(540.))
            .overlay_closable(true)
            .title(title.clone())
            .child(view.clone())
    });
}

impl ProviderKeysSheetView {
    fn open_add_form(
        &mut self,
        pool: String,
        prefixes: &[String],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.notice = None;
        self.show_advanced = false;
        self.label_input.update(cx, |s, cx| {
            s.set_value("default".to_string(), window, cx);
        });
        let placeholder = secret_placeholder_for_prefixes(prefixes, false);
        self.secret_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        });
        self.weight_input.update(cx, |s, cx| {
            s.set_value("1".to_string(), window, cx);
        });
        self.priority_input.update(cx, |s, cx| {
            s.set_value("0".to_string(), window, cx);
        });
        self.active_form = Some(InlinePoolForm::Add { pool });
        self.secret_input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn open_edit_form(
        &mut self,
        pool: String,
        key: PoolKeyStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.error = None;
        self.notice = None;
        self.show_advanced = key.weight != 1 || key.priority != 0;
        self.label_input.update(cx, |s, cx| {
            s.set_value(key.label.clone(), window, cx);
        });
        let placeholder = secret_placeholder_for_prefixes(&[], true);
        self.secret_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder(placeholder)
        });
        self.weight_input.update(cx, |s, cx| {
            s.set_value(key.weight.to_string(), window, cx);
        });
        self.priority_input.update(cx, |s, cx| {
            s.set_value(key.priority.to_string(), window, cx);
        });
        self.active_form = Some(InlinePoolForm::Edit { pool, key });
        self.secret_input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    fn submit_inline_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(form) = self.active_form.clone() else {
            return;
        };
        let label = self.label_input.read(cx).value().trim().to_string();
        let secret = self.secret_input.read(cx).value().trim().to_string();
        let weight = self
            .weight_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(1)
            .max(1);
        let priority = self
            .priority_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(0);

        let request = match form {
            InlinePoolForm::Add { pool } => {
                if secret.is_empty() {
                    self.error = Some("请粘贴 API 密钥".into());
                    cx.notify();
                    return;
                }
                Request::AddPoolKey {
                    plugin: self.cap.plugin_id.clone(),
                    pool,
                    req: AddPoolKeyRequest {
                        label: if label.is_empty() {
                            "default".into()
                        } else {
                            label
                        },
                        secret,
                        weight,
                        priority,
                    },
                }
            }
            InlinePoolForm::Edit { pool, key } => Request::UpdatePoolKey {
                plugin: self.cap.plugin_id.clone(),
                pool,
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if label.is_empty() { key.label } else { label }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(weight),
                    priority: Some(priority),
                },
            },
        };

        self.busy = true;
        self.error = None;
        self.notice = None;
        self._task = Some(send_hub_request(
            self.tx.clone(),
            request,
            window,
            cx,
            |view, res, _, _| {
                view.busy = false;
                match res {
                    Ok(_) => {
                        view.active_form = None;
                        view.notice = Some("密钥已加密保存".into());
                    }
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    #[allow(clippy::too_many_arguments)]
    fn render_pool_section(
        &self,
        p: &Palette,
        hide_accounts: bool,
        section_idx: usize,
        pool_name: &str,
        title: String,
        subtitle_tag: Option<String>,
        description: Option<&str>,
        prefixes: &[String],
        console_url: Option<&str>,
        pool_status: Option<&PoolStatus>,
        can_add_key: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let keys: &[PoolKeyStatus] = pool_status.map_or(&[], |kp| kp.keys.as_slice());
        let hover_bg = state_layer_hover(p, false);
        let is_adding_here = matches!(
            &self.active_form,
            Some(InlinePoolForm::Add { pool }) if pool == pool_name
        );
        let editing_id_here = match &self.active_form {
            Some(InlinePoolForm::Edit { pool, key }) if pool == pool_name => Some(key.id),
            _ => None,
        };

        let mut header_left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, title))
                    .when_some(subtitle_tag, |d, tag| {
                        d.child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("（{tag}）"),
                        ))
                    }),
            );
        if let Some(desc) = description {
            header_left =
                header_left.child(text(type_scale::SUB, p.text_secondary, desc.to_string()));
        }

        let pool_for_add = pool_name.to_string();
        let prefixes_for_add = prefixes.to_vec();
        let mut header_right = div().flex_none().flex().items_center().gap(px(6.));
        if let Some(url) = console_url {
            let open_target = url.to_string();
            header_right = header_right.child(
                Button::new(SharedString::from(format!("pk-console-{section_idx}")))
                    .label("获取密钥")
                    .ghost()
                    .compact()
                    .on_click(move |_, _, cx| {
                        cx.open_url(&open_target);
                    }),
            );
        }
        if can_add_key {
            header_right = header_right.child(
                Button::new(SharedString::from(format!("pk-add-open-{section_idx}")))
                    .label(if is_adding_here {
                        "收起"
                    } else {
                        "添加密钥"
                    })
                    .icon(IconName::Plus)
                    .outline()
                    .compact()
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if matches!(
                            &this.active_form,
                            Some(InlinePoolForm::Add { pool }) if pool == &pool_for_add
                        ) {
                            this.active_form = None;
                            cx.notify();
                        } else {
                            this.open_add_form(pool_for_add.clone(), &prefixes_for_add, window, cx);
                        }
                    })),
            );
        }

        let mut section = div().flex().flex_col().gap(px(10.)).child(
            div()
                .flex()
                .items_start()
                .justify_between()
                .gap(px(12.))
                .child(header_left)
                .child(header_right),
        );

        // Show rotation strategy segmented control when 2+ keys exist in this pool.
        if let Some(kp) = pool_status
            && kp.keys.len() >= 2
        {
            let strategies = ["failover", "round_robin", "random"];
            let selected_idx = strategies
                .iter()
                .position(|s| *s == kp.strategy)
                .unwrap_or(0);
            let plugin_strat = self.cap.plugin_id.clone();
            let pool_strat = kp.pool.clone();
            let strat_ctrl = sheet_segmented(
                p,
                &format!("pk-strat-{section_idx}"),
                &["顺次备用", "轮询", "随机"],
                selected_idx,
                move |this, idx, _, _| {
                    let chosen = strategies.get(idx).copied().unwrap_or("failover");
                    let _ = this.tx.send(Command::SetPoolStrategy {
                        plugin: plugin_strat.clone(),
                        pool: pool_strat.clone(),
                        strategy: chosen.to_string(),
                    });
                },
                cx,
            );
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, "多密钥使用方式"))
                    .child(strat_ctrl),
            );
        }

        // Stacked tonal key rows
        if keys.is_empty() {
            if !is_adding_here {
                section = section.child(tonal_section(p).px(px(14.)).py(px(12.)).child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "尚未添加密钥。所有密钥均在本地加密保存。",
                )));
            }
        } else {
            let mut list_box = tonal_section(p).overflow_hidden();
            for (row_idx, k) in keys.iter().enumerate() {
                let st = match k.health.as_str() {
                    "healthy" => Status::Ok,
                    "cooldown" | "half_open" => Status::Warn,
                    _ => Status::Error,
                };
                let health_text = match (k.health.as_str(), k.cooldown_secs) {
                    ("healthy", _) => "正常".to_string(),
                    ("cooldown", Some(sec)) => format!("冷却 {sec}s"),
                    ("cooldown", None) => "冷却中".to_string(),
                    ("half_open", _) => "恢复检测中".to_string(),
                    _ => "密钥无效".to_string(),
                };
                let display_label = mask_account(&k.label, hide_accounts);
                let display_masked = mask_account(&k.masked, hide_accounts);
                let is_editing_row = editing_id_here == Some(k.id);
                let pool_edit = pool_name.to_string();
                let key_edit = k.clone();
                let plugin_rm = self.cap.plugin_id.clone();
                let pool_rm = pool_name.to_string();
                let key_id = k.id;
                let extra_meta = if k.weight != 1 || k.priority != 0 {
                    Some(format!("权重 {} · 优先级 {}", k.weight, k.priority))
                } else {
                    None
                };

                list_box = list_box.child(
                    div()
                        .min_h(px(52.))
                        .px(px(14.))
                        .py(px(8.))
                        .when(row_idx > 0, |d| {
                            d.border_t_1().border_color(c(p.outline_variant()))
                        })
                        .hover(move |d| d.bg(hover_bg))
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
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(dot(p, st))
                                        .child(
                                            text(type_scale::BODY, p.text_primary, display_label)
                                                .font_weight(weight(500))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        )
                                        .child(text(
                                            type_scale::SUB,
                                            status_color(p, st),
                                            health_text,
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .child(
                                            mono(p.text_secondary, display_masked, cx)
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        )
                                        .when_some(extra_meta, |d, m| {
                                            d.child(text(type_scale::SUB, p.text_tertiary(), m))
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .gap(px(4.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "pk-edit-{section_idx}-{key_id}"
                                    )))
                                    .label(if is_editing_row { "收起" } else { "修改" })
                                    .ghost()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        if matches!(
                                            &this.active_form,
                                            Some(InlinePoolForm::Edit { pool, key })
                                                if pool == &pool_edit && key.id == key_edit.id
                                        ) {
                                            this.active_form = None;
                                            cx.notify();
                                        } else {
                                            this.open_edit_form(
                                                pool_edit.clone(),
                                                key_edit.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "pk-rm-{section_idx}-{key_id}"
                                    )))
                                    .label("删除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.tx.send(Command::RemovePoolKey {
                                            plugin: plugin_rm.clone(),
                                            pool: pool_rm.clone(),
                                            key_id,
                                        });
                                        if matches!(
                                            &this.active_form,
                                            Some(InlinePoolForm::Edit { key, .. }) if key.id == key_id
                                        ) {
                                            this.active_form = None;
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            }
            section = section.child(list_box);
        }

        // Inline add / edit form when active for this pool
        if is_adding_here || editing_id_here.is_some() {
            let is_edit = editing_id_here.is_some();
            let mut form_box = tonal_section(p)
                .p(px(14.))
                .gap(px(10.))
                .child(field_label(
                    if is_edit {
                        "新密钥（留空保持不变）"
                    } else {
                        "API 密钥"
                    },
                    Some("点击右侧眼睛可查看输入内容"),
                    cx,
                ))
                .child(Input::new(&self.secret_input).mask_toggle())
                .child(field_label("备注名称", Some("用于区分多把密钥"), cx))
                .child(Input::new(&self.label_input));

            if self.show_advanced {
                form_box = form_box.child(
                    div()
                        .flex()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(field_label("权重", Some("默认 1"), cx))
                                .child(Input::new(&self.weight_input)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(field_label("优先级", Some("数字越小越先使用"), cx))
                                .child(Input::new(&self.priority_input)),
                        ),
                );
            }

            form_box = form_box.child(
                div()
                    .pt(px(2.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        Button::new(SharedString::from(format!("pk-adv-{section_idx}")))
                            .label(if self.show_advanced {
                                "收起高级选项"
                            } else {
                                "权重与优先级"
                            })
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_advanced = !this.show_advanced;
                                cx.notify();
                            })),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                Button::new(SharedString::from(format!("pk-cancel-{section_idx}")))
                                    .label("取消")
                                    .ghost()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.active_form = None;
                                        this.error = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("pk-save-{section_idx}")))
                                    .label(if is_edit {
                                        "保存修改"
                                    } else {
                                        "加密保存"
                                    })
                                    .primary()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.submit_inline_form(window, cx);
                                    })),
                            ),
                    ),
            );
            section = section.child(form_box);
        }

        section
    }
}

impl Render for ProviderKeysSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, hide_accounts, reduce_motion, pools_snapshot, extra_pools) = {
            let shell_ref = self.shell.read(cx);
            let p = *shell_ref.palette();
            let hide = shell_ref.hide_accounts();
            let rm = shell_ref.reduce_motion();
            let live = shell_ref.live.as_ref();
            let pools: Vec<PoolStatus> = live
                .map(|l| {
                    l.keypools
                        .iter()
                        .filter(|kp| kp.plugin == self.cap.plugin_id)
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let extra = live
                .map(|l| {
                    let primary_pools = primary_pools_for_plugin(
                        &l.provider_capabilities,
                        &l.providers,
                        &l.provider_std_settings,
                        &self.cap.plugin_id,
                    );
                    resolve_extra_pools(
                        &self.cap,
                        &primary_pools,
                        l.plugin_ui_cache.get(&self.cap.plugin_id),
                        l.provider_quotas.as_ref(),
                        &l.keypools,
                    )
                })
                .unwrap_or_else(|| effective_extra_pools(&self.cap));
            (p, hide, rm, pools, extra)
        };

        let supports_api_key =
            self.cap.auth.is_empty() || self.cap.auth.iter().any(|m| m == "api_key");
        let oauth_methods: Vec<String> = self
            .cap
            .auth
            .iter()
            .filter(|m| m.as_str() != "api_key")
            .cloned()
            .collect();

        let mut summary_parts = vec![format!(
            "支持协议：{}",
            format_protocols_line(&self.cap.protocols)
        )];
        if let Some(url) = self
            .cap
            .default_base_url
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            summary_parts.push(url.to_string());
        }

        let mut body = div().flex().flex_col().gap(px(16.)).pb(px(16.));

        // Top provider context strip + OAuth trigger when supported
        let mut top_bar = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(div().flex_1().min_w_0().child(text(
                type_scale::SUB,
                p.text_secondary,
                summary_parts.join(" · "),
            )));
        if !oauth_methods.is_empty() {
            let tx_login = self.tx.clone();
            let pl = self.cap.plugin_id.clone();
            let pr = self.cap.provider_id.clone();
            let name = if self.cap.name.trim().is_empty() {
                self.cap.provider_id.clone()
            } else {
                self.cap.name.clone()
            };
            top_bar = top_bar.child(
                Button::new("pk-open-oauth")
                    .label("账号登录")
                    .outline()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_provider_login_sheet(
                            window,
                            cx,
                            tx_login.clone(),
                            pl.clone(),
                            pr.clone(),
                            name.clone(),
                            oauth_methods.clone(),
                        );
                    }),
            );
        }
        body = body.child(top_bar);

        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.notice {
            body = body.child(sheet_ok_box(ok, cx));
        }

        // Section 1: Primary inference API Key
        let primary_pool = pools_snapshot
            .iter()
            .find(|kp| kp.pool == self.cap.provider_id);
        let primary_title = if extra_pools.is_empty() {
            "API 密钥".to_string()
        } else {
            "推理密钥".to_string()
        };
        let primary_desc = if supports_api_key {
            Some("用于模型对话与补全请求")
        } else {
            Some("该供应商通过上方「账号登录」自动写入授权凭据")
        };
        body = body.child(self.render_pool_section(
            &p,
            hide_accounts,
            0,
            &self.cap.provider_id,
            primary_title,
            None,
            primary_desc,
            &[],
            None,
            primary_pool,
            supports_api_key,
            cx,
        ));

        // Sections 2..N: Generic plugin-declared extra/quota pools (zero plugin-ID hardcoding!)
        for (idx, spec) in extra_pools.iter().enumerate() {
            let extra_status = pools_snapshot.iter().find(|kp| kp.pool == spec.pool);
            let sub_tag = format_extra_pool_subtitle(spec);
            body = body
                .child(section_divider(&p))
                .child(self.render_pool_section(
                    &p,
                    hide_accounts,
                    idx + 1,
                    &spec.pool,
                    spec.label.clone(),
                    sub_tag,
                    spec.description.as_deref(),
                    &spec.prefixes,
                    spec.console_url.as_deref(),
                    extra_status,
                    true,
                    cx,
                ));
        }

        body = body.child(section_divider(&p)).child(
            div().flex().justify_end().child(
                Button::new("pk-done-close")
                    .label("完成")
                    .outline()
                    .on_click(|_, window, cx| window.close_sheet(cx)),
            ),
        );

        animate_sheet_enter(body, self.sheet_anim_id.clone(), reduce_motion)
    }
}

// =========================================================================
// 0B. Per-Provider Model Enable / Disable Selector Sheet (`520px`)
// =========================================================================

struct ProviderModelsSheetView {
    tx: UnboundedSender<Command>,
    shell: Entity<ShellView>,
    _shell_sub: Subscription,
    plugin_id: String,
    provider_id: String,
    provider_name: String,
    models: Vec<ProviderModelItem>,
    enabled_set: BTreeSet<String>,
    initial_enabled: BTreeSet<String>,
    initial_mode: String,
    prefer_allowlist: bool,
    filter_tab: usize, // 0 = 全部, 1 = 已启用, 2 = 已停用
    search_input: Entity<InputState>,
    _search_sub: Subscription,
    sheet_anim_id: SharedString,
}

fn should_sync_provider_models_sheet(
    fresh: &ProviderModelsEntry,
    current_models: &[ProviderModelItem],
    current_mode: &str,
) -> bool {
    fresh.models != current_models || fresh.selection_mode != current_mode
}

/// Open a calm 520px Google Material 3 sheet to search, filter, batch-toggle, and save enabled
/// models for a single provider (handles 200+ model catalogs cleanly).
pub(super) fn open_provider_models_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    shell: Entity<ShellView>,
    cap: ProviderCapabilityInfo,
    entry: Option<ProviderModelsEntry>,
) {
    let plugin_id = cap.plugin_id;
    let provider_id = cap.provider_id;
    let provider_name = if cap.name.trim().is_empty() {
        provider_id.clone()
    } else {
        cap.name
    };
    let title = format!("管理模型 · {provider_name}");
    let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索模型名称…"));
    let focus_target = search_input.clone();
    let initial_mode = entry
        .as_ref()
        .map(|e| e.selection_mode.clone())
        .unwrap_or_else(|| "all".to_string());
    let prefer_allowlist = initial_mode == "allowlist";
    let models = entry.map(|e| e.models).unwrap_or_default();
    let enabled_set: BTreeSet<String> = models
        .iter()
        .filter(|m| m.enabled)
        .map(|m| m.id.clone())
        .collect();
    let initial_enabled = enabled_set.clone();
    let sheet_anim_id = next_sheet_anim_id("provider-models-sheet");

    let view = cx.new(|cx| {
        let search_sub =
            cx.subscribe_in(&search_input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        let shell_sub = cx.observe(&shell, |this: &mut ProviderModelsSheetView, shell, cx| {
            // Sync fresh model catalog or persisted selection changes without discarding unsaved
            // toggles the user has already made while the sheet is open.
            let latest = shell.read(cx).live.as_ref().and_then(|l| {
                l.provider_models
                    .providers
                    .iter()
                    .find(|e| e.plugin_id == this.plugin_id && e.provider_id == this.provider_id)
                    .cloned()
            });
            if let Some(fresh) = latest
                && should_sync_provider_models_sheet(&fresh, &this.models, &this.initial_mode)
            {
                let dirty = this.enabled_set != this.initial_enabled
                    || (this.prefer_allowlist != (this.initial_mode == "allowlist"));
                if !dirty {
                    this.enabled_set = fresh
                        .models
                        .iter()
                        .filter(|m| m.enabled)
                        .map(|m| m.id.clone())
                        .collect();
                    this.initial_enabled = this.enabled_set.clone();
                    this.initial_mode = fresh.selection_mode.clone();
                    this.prefer_allowlist = fresh.selection_mode == "allowlist";
                }
                this.models = fresh.models;
            }
            cx.notify();
        });
        ProviderModelsSheetView {
            tx,
            shell,
            _shell_sub: shell_sub,
            plugin_id,
            provider_id,
            provider_name,
            models,
            enabled_set,
            initial_enabled,
            initial_mode,
            prefer_allowlist,
            filter_tab: 0,
            search_input,
            _search_sub: search_sub,
            sheet_anim_id,
        }
    });

    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title(title.clone())
            .child(view.clone())
    });
}

impl ProviderModelsSheetView {
    fn filtered_indices(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_ascii_lowercase();
        self.models
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                let is_on = self.enabled_set.contains(&m.id);
                let tab_ok = match self.filter_tab {
                    1 => is_on,
                    2 => !is_on,
                    _ => true,
                };
                if !tab_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                m.id.to_ascii_lowercase().contains(&q)
                    || m.name.to_ascii_lowercase().contains(&q)
                    || m.owned_by
                        .as_deref()
                        .is_some_and(|o| o.to_ascii_lowercase().contains(&q))
            })
            .map(|(idx, _)| idx)
            .collect()
    }

    fn save(&self, window: &mut Window, cx: &mut Context<Self>) {
        let all_ids: Vec<String> = self.models.iter().map(|m| m.id.clone()).collect();
        let req = compute_model_selection_request(
            &self.plugin_id,
            &self.provider_id,
            self.prefer_allowlist,
            &all_ids,
            &self.enabled_set,
        );
        let _ = self.tx.send(Command::UpdateProviderModelsSelection(req));
        window.close_sheet(cx);
    }
}

impl Render for ProviderModelsSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let (p, reduce_motion, refreshing, entry_error, entry_status) = {
            let shell_ref = self.shell.read(cx);
            let p = *shell_ref.palette();
            let rm = shell_ref.reduce_motion();
            let live = shell_ref.live.as_ref();
            let refreshing = live.is_some_and(|l| l.provider_models_refreshing);
            let entry = live.and_then(|l| {
                l.provider_models
                    .providers
                    .iter()
                    .find(|e| e.plugin_id == self.plugin_id && e.provider_id == self.provider_id)
            });
            (
                p,
                rm,
                refreshing,
                entry.and_then(|e| e.error.clone()),
                entry.map(|e| e.status),
            )
        };

        let query = self.search_input.read(cx).value().to_string();
        let filtered = self.filtered_indices(&query);
        let total = self.models.len();
        let enabled_count = self
            .models
            .iter()
            .filter(|m| self.enabled_set.contains(&m.id))
            .count();
        let dirty = self.enabled_set != self.initial_enabled
            || (self.prefer_allowlist != (self.initial_mode == "allowlist"));
        let hover_bg = state_layer_hover(&p, false);

        let preview_req = {
            let all_ids: Vec<String> = self.models.iter().map(|m| m.id.clone()).collect();
            compute_model_selection_request(
                &self.plugin_id,
                &self.provider_id,
                self.prefer_allowlist,
                &all_ids,
                &self.enabled_set,
            )
        };
        let mode_note = if preview_req.mode == "allowlist" {
            "白名单模式：仅显示已开启模型，后续新增模型默认关闭"
        } else {
            "自动收录模式：后续新增模型将自动开启"
        };

        let filter_ctrl = sheet_segmented(
            &p,
            "pm-filter",
            &["全部", "已启用", "已停用"],
            self.filter_tab,
            |this, idx, _, _| {
                this.filter_tab = idx;
            },
            cx,
        );

        let filtered_ids_for_batch: Vec<String> = filtered
            .iter()
            .filter_map(|&idx| self.models.get(idx).map(|m| m.id.clone()))
            .collect();
        let has_filtered = !filtered_ids_for_batch.is_empty();

        let pl_refresh = self.plugin_id.clone();
        let pr_refresh = self.provider_id.clone();
        let header_strip = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div().flex().items_center().gap(px(8.)).child(
                    text(
                        type_scale::BODY,
                        p.text_primary,
                        format!("已启用 {enabled_count} / 总计 {total}"),
                    )
                    .font_weight(weight(600)),
                ),
            )
            .child(
                Button::new("pm-refresh-one")
                    .label(if refreshing {
                        "刷新中…"
                    } else {
                        "刷新列表"
                    })
                    .icon(IconName::RefreshCw)
                    .ghost()
                    .compact()
                    .disabled(refreshing)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.tx.send(Command::RefreshProviderModels {
                            plugin_id: Some(pl_refresh.clone()),
                            provider_id: Some(pr_refresh.clone()),
                            sync_routes: true,
                        });
                        cx.notify();
                    })),
            );

        let controls_row = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(filter_ctrl)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new("pm-batch-all-on")
                            .label("全部开启")
                            .ghost()
                            .compact()
                            .disabled(total == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefer_allowlist = false;
                                this.enabled_set =
                                    this.models.iter().map(|m| m.id.clone()).collect();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pm-batch-all-off")
                            .label("全部关闭")
                            .ghost()
                            .compact()
                            .disabled(total == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefer_allowlist = true;
                                this.enabled_set.clear();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pm-batch-only-filtered")
                            .label("仅开启当前筛选结果")
                            .ghost()
                            .compact()
                            .disabled(!has_filtered)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.prefer_allowlist = true;
                                this.enabled_set = filtered_ids_for_batch.iter().cloned().collect();
                                cx.notify();
                            })),
                    ),
            );

        let mut list = div()
            .h(px(430.))
            .w_full()
            .min_h_0()
            .flex_shrink_0()
            .pr(px(10.))
            .flex()
            .flex_col()
            .overflow_y_scrollbar()
            .id("provider-models-sheet-scroll");

        if self.models.is_empty() {
            let empty_msg = match entry_status {
                Some(ProviderModelFetchStatus::Unconfigured) => {
                    format!(
                        "请先为 {} 添加 API 密钥或完成账号登录，之后即可自动获取模型列表。",
                        self.provider_name
                    )
                }
                Some(ProviderModelFetchStatus::Unsupported) => {
                    "该供应商未提供在线模型清单，可在「路由与限制」中手动添加模型名称。".to_string()
                }
                _ => "暂无模型数据，可点击上方「刷新列表」重新拉取。".to_string(),
            };
            list = list.child(tonal_section(&p).p(px(20.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                empty_msg,
            )));
        } else if filtered.is_empty() {
            list = list.child(tonal_section(&p).p(px(20.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "没有符合当前搜索或筛选条件的模型。",
            )));
        } else {
            let mut container = tonal_section(&p).flex_shrink_0().overflow_hidden();
            for (pos, idx) in filtered.into_iter().enumerate() {
                let Some(m) = self.models.get(idx) else {
                    continue;
                };
                let is_on = self.enabled_set.contains(&m.id);
                let model_id = m.id.clone();
                let mut meta_parts: Vec<String> = Vec::new();
                if let Some(ctx) = m.limit.as_ref().and_then(|l| l.context) {
                    meta_parts.push(format!("上下文 {}", format_context_tokens(ctx)));
                }
                if let Some(thinking) = format_reasoning_summary(&m.reasoning_efforts) {
                    meta_parts.push(thinking);
                }
                let title_color = if is_on {
                    p.text_primary
                } else {
                    p.text_secondary
                };
                let toggle_id = model_id.clone();
                container = container.child(
                    div()
                        .flex_shrink_0()
                        .min_h(px(48.))
                        .px(px(14.))
                        .py(px(8.))
                        .debug_selector(move || format!("provider-model-row-{pos}"))
                        .when(pos > 0, |d| {
                            d.border_t_1().border_color(c(p.outline_variant()))
                        })
                        .hover(move |d| d.bg(hover_bg))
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
                                .child(
                                    mono(title_color, model_id, cx)
                                        .font_weight(weight(if is_on { 500 } else { 400 }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                )
                                .when(!meta_parts.is_empty(), |d| {
                                    d.child(
                                        text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            meta_parts.join(" · "),
                                        )
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                    )
                                }),
                        )
                        .child(
                            Switch::new(SharedString::from(format!("pm-sw-{idx}")))
                                .checked(is_on)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if *checked {
                                        this.enabled_set.insert(toggle_id.clone());
                                    } else {
                                        this.enabled_set.remove(&toggle_id);
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            list = list.child(container);
        }

        let mut body = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .pb(px(12.))
            .child(header_strip)
            .child(Input::new(&self.search_input))
            .child(controls_row);

        if let Some(err) = entry_error {
            body = body.child(sheet_error_box(&err, cx));
        }

        body = body
            .child(list)
            .child(text(type_scale::SUB, p.text_tertiary(), mode_note))
            .child(section_divider(&p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(text(
                        type_scale::SUB,
                        if dirty {
                            p.accent_text()
                        } else {
                            p.text_secondary
                        },
                        if dirty {
                            "有未保存更改"
                        } else {
                            "当前无更改"
                        },
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(
                                Button::new("pm-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| window.close_sheet(cx)),
                            )
                            .child(
                                Button::new("pm-save")
                                    .label("保存更改")
                                    .primary()
                                    .disabled(total == 0)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save(window, cx);
                                    })),
                            ),
                    ),
            );

        animate_sheet_enter(body, self.sheet_anim_id.clone(), reduce_motion)
    }
}

// =========================================================================
// 1. Standalone Add / Edit Key Sheets (Preserved signatures for matrix.rs)
// =========================================================================

/// Selectable target pool for quick-add key flows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct KeyPoolOption {
    pub(super) plugin_id: String,
    pub(super) pool: String,
    pub(super) label: String,
    pub(super) key_count: usize,
    pub(super) is_quota_pool: bool,
}

#[allow(dead_code)]
fn default_keypool_option_index(options: &[KeyPoolOption]) -> Option<usize> {
    if options.is_empty() {
        return None;
    }
    options
        .iter()
        .position(|opt| !opt.is_quota_pool && opt.key_count == 0)
        .or(Some(0))
}

enum KeySheetMode {
    Add {
        plugin: String,
        pool: String,
    },
    Edit {
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    },
    #[allow(dead_code)]
    CustomPool,
}

struct KeyPoolSheetView {
    tx: UnboundedSender<Command>,
    mode: KeySheetMode,
    pool_options: Vec<KeyPoolOption>,
    selected_option: Option<usize>,
    manual_target: bool,
    plugin_input: Option<Entity<InputState>>,
    pool_input: Option<Entity<InputState>>,
    label_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    weight_input: Entity<InputState>,
    priority_input: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    done: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open add-key sheet (shared by MCP / WebSearch and standalone pools).
pub(super) fn open_add_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin: String,
    pool: String,
    title: impl Into<String>,
) {
    let title = title.into();
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：主力密钥 / 团队账号")
            .default_value("default")
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("粘贴 API 密钥或访问令牌（本地加密保存）")
    });
    let weight_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
    let priority_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
    let focus_target = secret_input.clone();
    let sheet_anim_id = next_sheet_anim_id("add-key-sheet");

    let view = cx.new(|_| KeyPoolSheetView {
        tx,
        mode: KeySheetMode::Add { plugin, pool },
        pool_options: Vec::new(),
        selected_option: None,
        manual_target: false,
        plugin_input: None,
        pool_input: None,
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        sheet_anim_id,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(480.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

/// Open edit/rotate-key sheet (shared by MCP / WebSearch and standalone pools).
pub(super) fn open_edit_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin: String,
    pool: String,
    key: PoolKeyStatus,
) {
    let title = format!("修改密钥 · {pool}");
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("备注名称")
            .default_value(key.label.clone())
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("留空保留原密钥，填入新值将立即替换并恢复正常")
    });
    let weight_input =
        cx.new(|cx| InputState::new(window, cx).default_value(key.weight.to_string()));
    let priority_input =
        cx.new(|cx| InputState::new(window, cx).default_value(key.priority.to_string()));
    let focus_target = secret_input.clone();
    let sheet_anim_id = next_sheet_anim_id("edit-key-sheet");

    let view = cx.new(|_| KeyPoolSheetView {
        tx,
        mode: KeySheetMode::Edit { plugin, pool, key },
        pool_options: Vec::new(),
        selected_option: None,
        manual_target: false,
        plugin_input: None,
        pool_input: None,
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        sheet_anim_id,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(480.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

/// Open quick add-key sheet allowing selection from installed providers or manual target entry.
#[allow(dead_code)]
pub(super) fn open_custom_pool_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    options: Vec<KeyPoolOption>,
) {
    let selected_option = default_keypool_option_index(&options);
    let manual_target = options.is_empty();
    let (default_plugin, default_pool) = selected_option
        .and_then(|idx| options.get(idx))
        .map(|opt| (opt.plugin_id.clone(), opt.pool.clone()))
        .unwrap_or_default();

    let plugin_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("所属插件标识")
            .default_value(default_plugin)
    });
    let pool_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("密钥分组名称")
            .default_value(default_pool)
    });
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("例如：主力密钥 / 团队账号")
            .default_value("default")
    });
    let secret_input = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("粘贴 API 密钥或访问令牌（本地加密保存）")
    });
    let weight_input = cx.new(|cx| InputState::new(window, cx).default_value("1"));
    let priority_input = cx.new(|cx| InputState::new(window, cx).default_value("0"));
    let focus_target = if manual_target {
        plugin_input.clone()
    } else {
        secret_input.clone()
    };
    let sheet_anim_id = next_sheet_anim_id("custom-pool-key-sheet");

    let view = cx.new(|_| KeyPoolSheetView {
        tx,
        mode: KeySheetMode::CustomPool,
        pool_options: options,
        selected_option,
        manual_target,
        plugin_input: Some(plugin_input),
        pool_input: Some(pool_input),
        label_input,
        secret_input,
        weight_input,
        priority_input,
        busy: false,
        error: None,
        done: None,
        sheet_anim_id,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title("添加 API 密钥")
            .child(view.clone())
    });
}

impl KeyPoolSheetView {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label_input.read(cx).value().trim().to_string();
        let secret = self.secret_input.read(cx).value().trim().to_string();
        let weight = self
            .weight_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(1)
            .max(1);
        let priority = self
            .priority_input
            .read(cx)
            .value()
            .trim()
            .parse::<u32>()
            .unwrap_or(0);

        let request = match &self.mode {
            KeySheetMode::Add { plugin, pool } => {
                if secret.is_empty() {
                    self.error = Some("请填写 API 密钥或访问令牌".into());
                    cx.notify();
                    return;
                }
                Request::AddPoolKey {
                    plugin: plugin.clone(),
                    pool: pool.clone(),
                    req: AddPoolKeyRequest {
                        label: if label.is_empty() {
                            "default".into()
                        } else {
                            label
                        },
                        secret,
                        weight,
                        priority,
                    },
                }
            }
            KeySheetMode::Edit { plugin, pool, key } => Request::UpdatePoolKey {
                plugin: plugin.clone(),
                pool: pool.clone(),
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if label.is_empty() {
                        key.label.clone()
                    } else {
                        label
                    }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(weight),
                    priority: Some(priority),
                },
            },
            KeySheetMode::CustomPool => {
                let (plugin, pool) = if !self.manual_target
                    && let Some(opt) = self
                        .selected_option
                        .and_then(|idx| self.pool_options.get(idx))
                {
                    (opt.plugin_id.clone(), opt.pool.clone())
                } else {
                    (
                        self.plugin_input
                            .as_ref()
                            .map(|e| e.read(cx).value().trim().to_string())
                            .unwrap_or_default(),
                        self.pool_input
                            .as_ref()
                            .map(|e| e.read(cx).value().trim().to_string())
                            .unwrap_or_default(),
                    )
                };
                if plugin.is_empty() || pool.is_empty() {
                    self.error = Some("请选择目标供应商，或填写所属插件与密钥分组名称".into());
                    cx.notify();
                    return;
                }
                if secret.is_empty() {
                    self.error = Some("请填写 API 密钥或访问令牌".into());
                    cx.notify();
                    return;
                }
                Request::AddPoolKey {
                    plugin,
                    pool,
                    req: AddPoolKeyRequest {
                        label: if label.is_empty() {
                            "default".into()
                        } else {
                            label
                        },
                        secret,
                        weight,
                        priority,
                    },
                }
            }
        };

        self.busy = true;
        self.error = None;
        self._task = Some(send_hub_request(
            self.tx.clone(),
            request,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::Added(msg)) => {
                        view.done = Some(msg);
                        window.close_sheet(cx);
                    }
                    Ok(_) => {
                        window.close_sheet(cx);
                    }
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for KeyPoolSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();

        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.done {
            body = body.child(sheet_ok_box(ok, cx));
        }

        match &self.mode {
            KeySheetMode::Add { plugin, pool } => {
                body = body.child(sheet_info_bar(format!("保存位置：{plugin} · {pool}"), cx));
            }
            KeySheetMode::Edit { plugin, pool, key } => {
                body = body.child(sheet_info_bar(
                    format!("当前密钥 {}（{} · {}）", key.masked, plugin, pool),
                    cx,
                ));
            }
            KeySheetMode::CustomPool => {
                if !self.pool_options.is_empty() {
                    body = body.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(div().text_sm().font_medium().child("选择模型供应商"))
                            .child(
                                Button::new("kp-toggle-manual-target")
                                    .label(if self.manual_target {
                                        "从列表选择"
                                    } else {
                                        "手动填写"
                                    })
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.manual_target = !this.manual_target;
                                        cx.notify();
                                    })),
                            ),
                    );
                    let mut chips = div().flex().flex_wrap().gap_2();
                    for (idx, opt) in self.pool_options.iter().enumerate() {
                        let is_sel = !self.manual_target && self.selected_option == Some(idx);
                        let pl = opt.plugin_id.clone();
                        let po = opt.pool.clone();
                        let chip_label = if opt.is_quota_pool {
                            format!("{}（配额）", opt.label)
                        } else if opt.key_count > 0 {
                            format!("{} · 已配 {}", opt.label, opt.key_count)
                        } else {
                            opt.label.clone()
                        };
                        chips = chips.child(
                            Button::new(SharedString::from(format!("kp-opt-{idx}")))
                                .label(chip_label)
                                .when(is_sel, |b| b.primary())
                                .when(!is_sel, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.selected_option = Some(idx);
                                    this.manual_target = false;
                                    if let Some(p_in) = &this.plugin_input {
                                        p_in.update(cx, |s, cx| {
                                            s.set_value(pl.clone(), window, cx);
                                        });
                                    }
                                    if let Some(pool_in) = &this.pool_input {
                                        pool_in.update(cx, |s, cx| {
                                            s.set_value(po.clone(), window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    body = body.child(chips);
                }
                if (self.manual_target || self.pool_options.is_empty())
                    && let (Some(p_in), Some(pool_in)) = (&self.plugin_input, &self.pool_input)
                {
                    body = body
                        .child(field_label("所属插件标识", None, cx))
                        .child(Input::new(p_in))
                        .child(field_label("密钥分组名", None, cx))
                        .child(Input::new(pool_in));
                }
            }
        }

        let secret_label = match &self.mode {
            KeySheetMode::Edit { .. } => "新密钥（留空保留原密钥）",
            _ => "API 密钥 / 访问令牌",
        };
        body = body
            .child(field_label("备注名称", Some("便于区分多把密钥"), cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                secret_label,
                Some("本地加密保存，点击右侧眼睛切换可见"),
                cx,
            ))
            .child(Input::new(&self.secret_input).mask_toggle())
            .child(
                div()
                    .flex()
                    .gap_3()
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("权重", Some(">= 1"), cx))
                            .child(Input::new(&self.weight_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(field_label("优先级", Some("数字越小越先使用"), cx))
                            .child(Input::new(&self.priority_input)),
                    ),
            )
            .child(
                div()
                    .pt_2()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("key-sheet-cancel")
                            .label("取消")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("key-sheet-submit")
                            .label(match &self.mode {
                                KeySheetMode::Edit { .. } => "保存修改",
                                _ => "加密保存",
                            })
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            );
        animate_sheet_enter(body, self.sheet_anim_id.clone(), false)
    }
}

// =========================================================================
// 2. Provider OAuth / Device-Code Login Sheet
// =========================================================================

struct AuthChallenge {
    auth_id: String,
    verification_uri: Option<String>,
    user_code: Option<String>,
    instructions: Option<String>,
    interval_secs: u64,
}

struct ProviderLoginSheetView {
    tx: UnboundedSender<Command>,
    plugin_id: String,
    provider_id: String,
    provider_name: String,
    methods: Vec<String>,
    selected_method: usize,
    label_input: Entity<InputState>,
    manual_input: Entity<InputState>,
    challenge: Option<AuthChallenge>,
    polling: bool,
    busy: bool,
    status_text: Option<String>,
    error: Option<String>,
    done: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
    _poll_task: Option<Task<()>>,
}

/// Open provider account login sheet (OAuth, device code, and plugin-defined login flows).
pub(super) fn open_provider_login_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin_id: String,
    provider_id: String,
    provider_name: String,
    methods: Vec<String>,
) {
    let title = format!("账号登录 · {provider_name}");
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("备注（例如：个人账号 / 团队订阅）")
            .default_value("subscription")
    });
    let manual_input =
        cx.new(|cx| InputState::new(window, cx).placeholder("仅当网页要求手工粘贴授权码时填写"));
    let sheet_anim_id = next_sheet_anim_id("provider-login-sheet");
    let view = cx.new(|cx| {
        let mut this = ProviderLoginSheetView {
            tx,
            plugin_id,
            provider_id,
            provider_name,
            methods: if methods.is_empty() {
                vec!["oauth".into()]
            } else {
                methods
            },
            selected_method: 0,
            label_input,
            manual_input,
            challenge: None,
            polling: false,
            busy: false,
            status_text: None,
            error: None,
            done: None,
            sheet_anim_id,
            _task: None,
            _poll_task: None,
        };
        if this.methods.len() == 1 {
            this.start_authorize(window, cx);
        }
        this
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

fn login_method_label(method: &str) -> String {
    match method {
        "device_code" => "设备码登录".into(),
        "oauth" => "浏览器账号登录".into(),
        "bigmodel" => "智谱 BigModel 账号".into(),
        "zai_cn" => "Z.ai 国内版账号".into(),
        "team" => "团队版登录".into(),
        other => other.to_string(),
    }
}

impl ProviderLoginSheetView {
    fn current_method(&self) -> String {
        self.methods
            .get(self.selected_method)
            .cloned()
            .unwrap_or_default()
    }

    fn start_authorize(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let method = self.current_method();
        self.busy = true;
        self.polling = false;
        self._poll_task = None;
        self.error = None;
        self.status_text = Some("正在向服务商申请登录会话…".into());
        let req = Request::ProviderAuthorize {
            plugin: self.plugin_id.clone(),
            provider: self.provider_id.clone(),
            method,
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::ProviderAuthorized(val)) => {
                        let auth_id = val
                            .get("auth_id")
                            .or_else(|| val.get("device_code"))
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        if auth_id.is_empty() {
                            view.error = Some(format!("服务商未返回登录编号：{val}"));
                            return;
                        }
                        let verification_uri = val
                            .get("verification_uri_complete")
                            .or_else(|| val.get("verification_uri"))
                            .or_else(|| val.get("url"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let user_code = val
                            .get("user_code")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let instructions = val
                            .get("instructions")
                            .or_else(|| val.get("message"))
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .map(str::to_string);
                        let interval_secs = val
                            .get("interval")
                            .and_then(Value::as_u64)
                            .unwrap_or(5)
                            .clamp(2, 15);
                        view.challenge = Some(AuthChallenge {
                            auth_id,
                            verification_uri,
                            user_code,
                            instructions,
                            interval_secs,
                        });
                        view.status_text =
                            Some("请在浏览器完成授权，完成后这里会自动保存登录状态…".into());
                        view.start_auto_poll(window, cx);
                    }
                    Ok(_) => view.error = Some("登录响应异常，请重试".into()),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    fn start_auto_poll(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(ch) = &self.challenge else { return };
        let auth_id = ch.auth_id.clone();
        let interval = ch.interval_secs;
        let plugin = self.plugin_id.clone();
        let provider = self.provider_id.clone();
        let tx = self.tx.clone();
        self.polling = true;

        self._poll_task = Some(cx.spawn_in(window, async move |this, cx| {
            for attempt in 1..=60u32 {
                cx.background_executor()
                    .timer(Duration::from_secs(interval))
                    .await;
                let params = this.read_with(cx, |view, cx| {
                    if !view.polling || view.done.is_some() {
                        return None;
                    }
                    Some((
                        view.label_input.read(cx).value().trim().to_string(),
                        view.manual_input.read(cx).value().trim().to_string(),
                    ))
                });
                let Ok(Some((label, input))) = params else {
                    return;
                };
                let (reply, mut updates) = unbounded_channel();
                if tx
                    .send(Command::Hub {
                        request: Box::new(Request::ProviderFinish {
                            plugin: plugin.clone(),
                            provider: provider.clone(),
                            req: ProviderFinishRequest {
                                auth_id: auth_id.clone(),
                                input,
                                label,
                            },
                        }),
                        reply,
                    })
                    .is_err()
                {
                    return;
                }
                let mut outcome = None;
                while let Some((done, res)) = updates.recv().await {
                    if done {
                        outcome = Some(res);
                        break;
                    }
                }
                let Some(res) = outcome else { return };
                match res {
                    Ok(Response::Added(msg)) => {
                        let _ = this.update_in(cx, |view, window, cx| {
                            view.polling = false;
                            view.done = Some(msg);
                            view.error = None;
                            view.status_text = Some("登录成功，访问凭据已本地加密保存。".into());
                            window.close_sheet(cx);
                            cx.notify();
                        });
                        return;
                    }
                    Ok(_) => return,
                    Err(e) => {
                        let lower = e.to_ascii_lowercase();
                        let still_pending = lower.contains("pending")
                            || lower.contains("refused")
                            || lower.contains("slow_down")
                            || e.contains("等待")
                            || e.contains("尚未完成")
                            || e.contains("授权未完成");
                        let _ = this.update_in(cx, |view, _, cx| {
                            if still_pending {
                                view.status_text = Some(format!(
                                    "等待浏览器确认授权…（第 {attempt} 次检测，每 {interval} 秒自动重试）"
                                ));
                            } else {
                                view.polling = false;
                                view.error = Some(e);
                            }
                            cx.notify();
                        });
                        if !still_pending {
                            return;
                        }
                    }
                }
            }
            let _ = this.update_in(cx, |view, _, cx| {
                view.polling = false;
                view.status_text = Some("自动检测超时，完成浏览器授权后可点击「立即验证登录」".into());
                cx.notify();
            });
        }));
    }

    fn finish_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ch) = &self.challenge else { return };
        let label = self.label_input.read(cx).value().trim().to_string();
        let input = self.manual_input.read(cx).value().trim().to_string();
        self.busy = true;
        self.error = None;
        let req = Request::ProviderFinish {
            plugin: self.plugin_id.clone(),
            provider: self.provider_id.clone(),
            req: ProviderFinishRequest {
                auth_id: ch.auth_id.clone(),
                input,
                label,
            },
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(Response::Added(msg)) => {
                        view.polling = false;
                        view.done = Some(msg);
                        window.close_sheet(cx);
                    }
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for ProviderLoginSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();

        body = body.child(sheet_info_bar(
            format!("登录服务商：{}", self.provider_name),
            cx,
        ));

        if self.methods.len() > 1 {
            let mut pills = div().flex().flex_wrap().gap_2();
            for (i, m) in self.methods.iter().enumerate() {
                pills = pills.child(
                    Button::new(SharedString::from(format!("login-method-{i}")))
                        .label(login_method_label(m))
                        .when(i == self.selected_method, |b| b.primary())
                        .when(i != self.selected_method, |b| b.outline())
                        .compact()
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.selected_method = i;
                            this.challenge = None;
                            this.start_authorize(window, cx);
                        })),
                );
            }
            body = body
                .child(field_label("选择登录方式", None, cx))
                .child(pills);
        }

        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.done {
            body = body.child(sheet_ok_box(ok, cx));
        }
        if let Some(st) = &self.status_text {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(st.clone()),
            );
        }

        if let Some(ch) = &self.challenge {
            if let Some(code) = &ch.user_code {
                let code_copy = code.clone();
                body = body.child(
                    div()
                        .p_3()
                        .rounded(px(12.))
                        .bg(cx.theme().muted)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_3()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("一次性设备验证码"),
                                )
                                .child(
                                    div()
                                        .text_lg()
                                        .font_semibold()
                                        .font_family(cx.theme().mono_font_family.clone())
                                        .child(code.clone()),
                                ),
                        )
                        .child(
                            Button::new("login-copy-code")
                                .label("复制验证码")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(
                                        code_copy.clone(),
                                    ));
                                    this.status_text = Some("已复制验证码到剪贴板".into());
                                    cx.notify();
                                })),
                        ),
                );
            }
            if let Some(uri) = &ch.verification_uri {
                let uri_open = uri.clone();
                let uri_copy = uri.clone();
                body = body.child(
                    div()
                        .p_3()
                        .rounded(px(12.))
                        .bg(cx.theme().muted)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child("授权验证地址"),
                        )
                        .child(
                            div()
                                .text_xs()
                                .font_family(cx.theme().mono_font_family.clone())
                                .child(uri.clone()),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("login-open-browser")
                                        .label("在浏览器中打开登录页")
                                        .primary()
                                        .compact()
                                        .on_click(move |_, _, cx| {
                                            cx.open_url(&uri_open);
                                        }),
                                )
                                .child(
                                    Button::new("login-copy-url")
                                        .label("复制链接")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                uri_copy.clone(),
                                            ));
                                            this.status_text = Some("已复制授权链接".into());
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            if let Some(inst) = &ch.instructions {
                body = body.child(div().text_sm().child(inst.clone()));
            }
            body = body
                .child(field_label("账号备注", Some("方便区分多个账号"), cx))
                .child(Input::new(&self.label_input))
                .child(field_label(
                    "可选回填码",
                    Some("仅当网页要求手工粘贴授权码时填写"),
                    cx,
                ))
                .child(Input::new(&self.manual_input));
        }

        let mut footer = div().pt_2().flex().justify_end().gap_2().child(
            Button::new("login-cancel")
                .label("关闭")
                .ghost()
                .on_click(|_, window, cx| window.close_sheet(cx)),
        );
        if self.challenge.is_none() {
            footer = footer.child(
                Button::new("login-start")
                    .label("开始登录")
                    .primary()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.start_authorize(window, cx);
                    })),
            );
        } else {
            footer = footer
                .child(
                    Button::new("login-restart")
                        .label("重新获取验证码")
                        .outline()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.start_authorize(window, cx);
                        })),
                )
                .child(
                    Button::new("login-finish-now")
                        .label("立即验证登录")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.finish_now(window, cx);
                        })),
                );
        }
        animate_sheet_enter(body.child(footer), self.sheet_anim_id.clone(), false)
    }
}

// =========================================================================
// 3. Remote MCP Server Edit Sheet (Preserved signature for matrix.rs)
// =========================================================================

struct HeaderRowDraft {
    name_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    bearer: bool,
    existing_pool: Option<String>,
    existing_mask: Option<String>,
}

struct McpServerEditSheetView {
    tx: UnboundedSender<Command>,
    server: McpServerInfo,
    label_input: Entity<InputState>,
    url_input: Entity<InputState>,
    headers: Vec<HeaderRowDraft>,
    confirm_delete: bool,
    busy: bool,
    error: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open remote MCP server edit sheet (preserves signature for `matrix.rs`).
pub(super) fn open_edit_mcp_server_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    server: McpServerInfo,
) {
    let title = format!("编辑 MCP 工具 · {}", server.label);
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("服务展示名")
            .default_value(server.label.clone())
    });
    let url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://mcp.example.com/mcp")
            .default_value(server.url.clone())
    });
    let headers: Vec<HeaderRowDraft> = server
        .auth_headers
        .iter()
        .map(|h| {
            let mask = h.keys.first().map(|k| k.masked.clone());
            HeaderRowDraft {
                name_input: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("请求头名称，例如 authorization / x-api-key")
                        .default_value(h.name.clone())
                }),
                secret_input: cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .placeholder(if let Some(m) = &mask {
                            format!("当前 {m}（留空保留原密钥，填入新值将立即替换）")
                        } else {
                            "填写访问密钥（本地加密保存）".into()
                        })
                }),
                bearer: h.bearer,
                existing_pool: Some(h.pool.clone()),
                existing_mask: mask,
            }
        })
        .collect();
    let sheet_anim_id = next_sheet_anim_id("mcp-edit-sheet");
    let view = cx.new(|_| McpServerEditSheetView {
        tx,
        server,
        label_input,
        url_input,
        headers,
        confirm_delete: false,
        busy: false,
        error: None,
        sheet_anim_id,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(540.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl McpServerEditSheetView {
    fn add_header_row(
        &mut self,
        default_name: &str,
        bearer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.headers.push(HeaderRowDraft {
            name_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("请求头名称，例如 authorization / x-api-key")
                    .default_value(default_name.to_string())
            }),
            secret_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("粘贴密钥（本地加密保存）")
            }),
            bearer,
            existing_pool: None,
            existing_mask: None,
        });
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label_input.read(cx).value().trim().to_string();
        let url = self.url_input.read(cx).value().trim().to_string();
        if label.is_empty() || url.is_empty() {
            self.error = Some("服务名称与接口地址均不能为空".into());
            cx.notify();
            return;
        }
        let mut auth_headers = Vec::new();
        for row in &self.headers {
            let name = row.name_input.read(cx).value().trim().to_string();
            let secret = row.secret_input.read(cx).value().trim().to_string();
            if name.is_empty() {
                self.error = Some("存在空白请求头名称，请填写或移除该行".into());
                cx.notify();
                return;
            }
            if secret.is_empty() && row.existing_pool.is_none() {
                self.error = Some(format!("新增请求头「{name}」时必须填写密钥"));
                cx.notify();
                return;
            }
            auth_headers.push(McpAuthHeaderInput {
                name: name.clone(),
                bearer: row.bearer,
                pool: row.existing_pool.clone(),
                secret: (!secret.is_empty()).then_some(secret),
                label: Some(name),
            });
        }

        self.busy = true;
        self.error = None;
        let req = Request::McpUpdateServer {
            id: self.server.id.clone(),
            req: UpdateMcpServerRequest {
                plugin_id: Some(self.server.plugin_id.clone()),
                label: Some(label),
                url: Some(url),
                auth_headers: Some(auth_headers),
            },
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    fn delete_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let req = Request::McpDeleteServer {
            id: self.server.id.clone(),
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for McpServerEditSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        body = body
            .child(field_label("服务名称", Some(&self.server.id), cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                "远程服务地址 (URL)",
                Some("修改域名时会自动放行网络访问"),
                cx,
            ))
            .child(Input::new(&self.url_input))
            .child(
                div()
                    .pt_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_medium().child("鉴权请求头与密钥"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("mcp-edit-add-bearer")
                                    .label("+ Bearer 令牌")
                                    .outline()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_header_row("authorization", true, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("mcp-edit-add-custom")
                                    .label("+ 自定义请求头")
                                    .outline()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_header_row("x-api-key", false, window, cx);
                                    })),
                            ),
                    ),
            );

        if self.headers.is_empty() {
            body = body.child(sheet_info_bar(
                "当前无需密钥（公开访问）。如需鉴权，可点击上方添加 Bearer 令牌或自定义请求头。",
                cx,
            ));
        } else {
            for (idx, row) in self.headers.iter().enumerate() {
                body = body.child(
                    div()
                        .p_3()
                        .rounded(px(12.))
                        .bg(cx.theme().muted)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().flex_1().child(Input::new(&row.name_input)))
                                .child(
                                    Checkbox::new(SharedString::from(format!(
                                        "mcp-edit-bearer-{idx}"
                                    )))
                                    .label("Bearer 前缀")
                                    .checked(row.bearer)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(h) = this.headers.get_mut(idx) {
                                            h.bearer = *checked;
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "mcp-edit-rm-hdr-{idx}"
                                    )))
                                    .label("移除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if idx < this.headers.len() {
                                            this.headers.remove(idx);
                                        }
                                        cx.notify();
                                    })),
                                ),
                        )
                        .child(Input::new(&row.secret_input).mask_toggle())
                        .when_some(row.existing_mask.clone(), |d, mask| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("已加密保存（当前 {mask}，留空保持不变）")),
                            )
                        }),
                );
            }
        }

        let delete_ctrl = if self.confirm_delete {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("mcp-edit-del-confirm")
                        .label("确认永久删除服务")
                        .danger()
                        .compact()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.delete_server(window, cx);
                        })),
                )
                .child(
                    Button::new("mcp-edit-del-abort")
                        .label("取消")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_delete = false;
                            cx.notify();
                        })),
                )
        } else {
            div().child(
                Button::new("mcp-edit-del")
                    .label("删除此 MCP 工具")
                    .danger()
                    .ghost()
                    .compact()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_delete = true;
                        cx.notify();
                    })),
            )
        };

        let content = body.child(
            div()
                .pt_2()
                .flex()
                .items_center()
                .justify_between()
                .child(delete_ctrl)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("mcp-edit-cancel")
                                .label("取消")
                                .ghost()
                                .disabled(self.busy)
                                .on_click(|_, window, cx| window.close_sheet(cx)),
                        )
                        .child(
                            Button::new("mcp-edit-save")
                                .label("保存配置")
                                .primary()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(window, cx);
                                })),
                        ),
                ),
        );
        animate_sheet_enter(content, self.sheet_anim_id.clone(), false)
    }
}

// =========================================================================
// 4. WebSearch Source Sheet (Preserved signature for matrix.rs)
// =========================================================================

struct SearchSourceSheetView {
    tx: UnboundedSender<Command>,
    plugin_id: String,
    existing: Vec<SearchSourceDraft>,
    edit_index: Option<usize>,
    kind_idx: usize,
    id_input: Entity<InputState>,
    base_url_input: Entity<InputState>,
    pool_input: Entity<InputState>,
    api_key_input: Option<Entity<InputState>>,
    enabled: bool,
    busy: bool,
    error: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open add/edit WebSearch source sheet (preserves signature for `matrix.rs`).
pub(super) fn open_search_source_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin_id: String,
    existing: Vec<SearchSourceDraft>,
    edit_index: Option<usize>,
    preset_kind: Option<&str>,
) {
    let specs = &crate::hub::SEARCH_KIND_SPECS;
    let cur = edit_index.and_then(|i| existing.get(i)).cloned();
    let kind_idx = cur
        .as_ref()
        .and_then(|c| {
            specs
                .iter()
                .position(|s| s.kind.eq_ignore_ascii_case(&c.kind))
        })
        .unwrap_or_else(|| crate::hub::default_add_search_kind_index(&existing, preset_kind));
    let default_kind = specs[kind_idx].kind;
    let id_default = cur
        .as_ref()
        .map(|c| c.id.clone())
        .unwrap_or_else(|| crate::hub::next_unique_search_source_id(&existing, default_kind));
    let base_default = cur
        .as_ref()
        .map(|c| c.base_url.clone())
        .unwrap_or_else(|| default_search_base_url(default_kind).to_string());
    let pool_default = cur
        .as_ref()
        .map(|c| c.pool.clone().unwrap_or_default())
        .unwrap_or_else(|| crate::hub::default_search_pool_for(default_kind, &id_default));
    let enabled = cur.as_ref().is_none_or(|c| c.enabled);

    let title = if edit_index.is_some() {
        format!("编辑搜索源 · {id_default}")
    } else {
        "添加联网搜索源".to_string()
    };
    let id_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("搜索源唯一名称，如 tavily / searxng-2")
            .default_value(id_default)
    });
    let base_url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://api.tavily.com 或自建 SearXNG 地址")
            .default_value(base_default)
    });
    let pool_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("留空表示免密钥访问（仅 AnySearch / SearXNG 支持）")
            .default_value(pool_default)
    });
    let api_key_input = edit_index.is_none().then(|| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("可选，立即绑定一把 API 密钥（留空可保存后在卡片内填写）")
        })
    });
    let sheet_anim_id = next_sheet_anim_id("search-source-sheet");

    let view = cx.new(|_| SearchSourceSheetView {
        tx,
        plugin_id,
        existing,
        edit_index,
        kind_idx,
        id_input,
        base_url_input,
        pool_input,
        api_key_input,
        enabled,
        busy: false,
        error: None,
        sheet_anim_id,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl SearchSourceSheetView {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let spec = crate::hub::SEARCH_KIND_SPECS[self.kind_idx];
        let id = self.id_input.read(cx).value().to_string();
        let base_url = self.base_url_input.read(cx).value().to_string();
        let pool_raw = self.pool_input.read(cx).value().to_string();
        let draft = match crate::hub::validate_and_build_search_source(
            &self.existing,
            self.edit_index,
            spec.kind,
            &id,
            &base_url,
            &pool_raw,
            self.enabled,
        ) {
            Ok(d) => d,
            Err(msg) => {
                self.error = Some(msg);
                cx.notify();
                return;
            }
        };

        let raw_secret = self
            .api_key_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string());
        let (draft, initial_api_key) = crate::hub::prepare_search_source_with_initial_key(
            draft,
            self.edit_index.is_none(),
            raw_secret.as_deref(),
        );

        let mut next = self.existing.clone();
        if let Some(idx) = self.edit_index {
            if idx < next.len() {
                next[idx] = draft;
            }
        } else {
            next.push(draft);
        }

        self.busy = true;
        self.error = None;
        let req = Request::SaveSearchSources {
            plugin_id: self.plugin_id.clone(),
            sources: next,
            initial_api_key,
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for SearchSourceSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let specs = &crate::hub::SEARCH_KIND_SPECS;
        let is_edit = self.edit_index.is_some();
        let active_spec = specs[self.kind_idx];
        let selectable = crate::hub::selectable_search_kinds(&self.existing, self.edit_index);
        let added_cloud_names =
            crate::hub::already_added_single_instance_names(&self.existing, self.edit_index);
        let has_existing_searxng =
            crate::hub::is_search_kind_added(&self.existing, "searxng", self.edit_index);

        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        let mut presets = div().flex().flex_wrap().gap_2();
        for (i, spec) in specs.iter().enumerate() {
            let is_selectable = selectable.contains(&i);
            // In Add mode, hide already-added single-instance cloud engines so users only see
            // genuinely addable engines (plus multi-instance SearXNG).
            if !is_edit && !is_selectable {
                continue;
            }
            let chip_label: String = if !is_selectable {
                format!("{}（已添加）", spec.display_name)
            } else if spec.kind == "searxng" && !is_edit && has_existing_searxng {
                "SearXNG（新增自建实例）".to_string()
            } else {
                spec.option_label.to_string()
            };
            let new_kind = spec.kind.to_string();
            let new_default_url = spec.default_base_url.to_string();
            let new_allows_anon = spec.allows_anonymous;

            presets = presets.child(
                Button::new(SharedString::from(format!("search-kind-{i}")))
                    .label(chip_label)
                    .when(i == self.kind_idx, |b| b.primary())
                    .when(i != self.kind_idx, |b| b.outline())
                    .disabled(!is_selectable || self.busy)
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let prev_kind = crate::hub::SEARCH_KIND_SPECS[this.kind_idx].kind;
                        this.kind_idx = i;
                        this.error = None;
                        if this.edit_index.is_none() {
                            let next_id =
                                crate::hub::next_unique_search_source_id(&this.existing, &new_kind);
                            let next_pool =
                                crate::hub::default_search_pool_for(&new_kind, &next_id);
                            this.id_input.update(cx, |s, cx| {
                                s.set_value(next_id, window, cx);
                            });
                            this.base_url_input.update(cx, |s, cx| {
                                s.set_value(new_default_url.clone(), window, cx);
                            });
                            this.pool_input.update(cx, |s, cx| {
                                s.set_value(next_pool, window, cx);
                            });
                        } else {
                            // In Edit mode, keep custom URLs intact, but update if the URL was empty
                            // or still matched the previous engine's official default endpoint.
                            let prev_default_url = default_search_base_url(prev_kind);
                            let cur_url = this.base_url_input.read(cx).value().trim().to_string();
                            if cur_url.is_empty()
                                || (!prev_default_url.is_empty() && cur_url == prev_default_url)
                            {
                                this.base_url_input.update(cx, |s, cx| {
                                    s.set_value(new_default_url.clone(), window, cx);
                                });
                            }
                            let cur_pool = this.pool_input.read(cx).value().trim().to_string();
                            let cur_id = this.id_input.read(cx).value().trim().to_string();
                            if (cur_pool.is_empty() && !new_allows_anon)
                                || cur_pool.eq_ignore_ascii_case(prev_kind)
                            {
                                let next_pool = crate::hub::default_search_pool_for(
                                    &new_kind,
                                    if cur_id.is_empty() {
                                        &new_kind
                                    } else {
                                        &cur_id
                                    },
                                );
                                this.pool_input.update(cx, |s, cx| {
                                    s.set_value(next_pool, window, cx);
                                });
                            }
                        }
                        cx.notify();
                    })),
            );
        }

        let already_added_note = (!is_edit && !added_cloud_names.is_empty()).then(|| {
            let all_cloud_added = added_cloud_names.len()
                == specs.iter().filter(|s| !s.multi_instance).count();
            if all_cloud_added {
                format!(
                    "内置云端引擎已全部添加（{}），可继续添加自建 SearXNG 实例，或在列表中点击「编辑」修改已有配置。",
                    added_cloud_names.join("、")
                )
            } else {
                format!(
                    "已添加的内置引擎：{}（如需调整请在列表中点击「编辑」）",
                    added_cloud_names.join("、")
                )
            }
        });

        let url_hint = if active_spec.kind == "searxng" {
            "必填，填写自建实例地址（如 https://searx.example.com）"
        } else {
            "默认使用官方地址，也可改为自建代理"
        };
        let pool_hint = match active_spec.kind {
            "searxng" => "可选，留空表示免密钥访问",
            "anysearch" => "可留空免密钥使用，填分组名可在卡片内添加密钥提升额度",
            _ => "用于绑定该引擎的 API 密钥分组（留空默认同标识）",
        };
        let show_api_key_field = !is_edit && active_spec.kind != "searxng";

        let content = body
            .child(field_label("搜索引擎类型", None, cx))
            .child(presets)
            .when_some(already_added_note, |d, note| {
                d.child(sheet_info_bar(note, cx))
            })
            .child(field_label(
                "搜索源标识",
                Some("唯一名称，不可与已有源重复"),
                cx,
            ))
            .child(Input::new(&self.id_input))
            .child(field_label("接口地址", Some(url_hint), cx))
            .child(Input::new(&self.base_url_input))
            .child(field_label("关联密钥分组名", Some(pool_hint), cx))
            .child(Input::new(&self.pool_input))
            .when(show_api_key_field, |d| {
                d.when_some(self.api_key_input.as_ref(), |d, key_input| {
                    d.child(field_label(
                        "API 密钥",
                        Some("可选，留空可保存后在卡片内随时添加或管理多把密钥"),
                        cx,
                    ))
                    .child(Input::new(key_input))
                })
            })
            .child(
                Switch::new("search-source-enabled")
                    .cursor_pointer()
                    .label("启用此搜索源")
                    .checked(self.enabled)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.enabled = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .pt_2()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("search-src-cancel")
                            .label("取消")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("search-src-save")
                            .label("保存搜索源")
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(window, cx);
                            })),
                    ),
            );
        animate_sheet_enter(content, self.sheet_anim_id.clone(), false)
    }
}

// =========================================================================
// 5. Custom Upstream Interface Sheet (Capability-driven plugin ID)
// =========================================================================

struct StdInstancePreset {
    label: &'static str,
    id: &'static str,
    protocol_idx: usize,
    base_url: &'static str,
}

const STD_PRESETS: [StdInstancePreset; 4] = [
    StdInstancePreset {
        label: "DeepSeek",
        id: "deepseek",
        protocol_idx: 0,
        base_url: "https://api.deepseek.com",
    },
    StdInstancePreset {
        label: "OpenRouter",
        id: "openrouter",
        protocol_idx: 0,
        base_url: "https://openrouter.ai/api",
    },
    StdInstancePreset {
        label: "SiliconFlow",
        id: "siliconflow",
        protocol_idx: 0,
        base_url: "https://api.siliconflow.cn",
    },
    StdInstancePreset {
        label: "Ollama (本机)",
        id: "ollama",
        protocol_idx: 0,
        base_url: "http://127.0.0.1:11434",
    },
];

fn slugify_ascii_id(input: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in input.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace() || lower == '.')
            && !out.is_empty()
            && !prev_dash
        {
            out.push(if lower == '_' { '_' } else { '-' });
            prev_dash = true;
        }
    }
    out.trim_matches(['-', '_']).to_string()
}

/// Automatically derive a clean lowercase instance ID from explicit ID, display name, or URL host.
fn derive_std_instance_id(raw_id: &str, label: &str, base_url: &str) -> String {
    let explicit = raw_id.trim().to_ascii_lowercase();
    if !explicit.is_empty() {
        return explicit;
    }
    let from_label = slugify_ascii_id(label);
    if !from_label.is_empty() {
        return from_label;
    }
    let trimmed = base_url.trim();
    let rest = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed);
    let host = rest
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .rsplit('@')
        .next()
        .unwrap_or_default()
        .split(':')
        .next()
        .unwrap_or_default();
    let host = host.strip_prefix("api.").unwrap_or(host);
    let primary_label = host.split('.').next().unwrap_or_default();
    slugify_ascii_id(primary_label)
}

struct ProviderStdInstanceSheetView {
    tx: UnboundedSender<Command>,
    target_plugin_id: String,
    palette: Palette,
    reduce_motion: bool,
    is_new: bool,
    id_input: Entity<InputState>,
    label_input: Entity<InputState>,
    base_url_input: Entity<InputState>,
    secret_input: Option<Entity<InputState>>,
    protocol_idx: usize,
    busy: bool,
    error: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

const STD_PROTOCOLS: [&str; 3] = ["openai", "anthropic", "gemini"];
const STD_PROTOCOL_LABELS: [&str; 3] = ["OpenAI 兼容", "Anthropic", "Gemini"];

/// Open custom OpenAI / Anthropic / Gemini upstream interface sheet.
pub(super) fn open_provider_std_instance_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    target_plugin_id: String,
    palette: Palette,
    reduce_motion: bool,
    existing: Option<(String, String, String, String)>,
) {
    let is_new = existing.is_none();
    let (id, label, proto, url) = existing.unwrap_or_else(|| {
        (
            String::new(),
            String::new(),
            "openai".to_string(),
            String::new(),
        )
    });
    let protocol_idx = STD_PROTOCOLS.iter().position(|p| *p == proto).unwrap_or(0);
    let title = if is_new {
        "添加自定义接口".to_string()
    } else {
        format!("编辑自定义接口 · {id}")
    };
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("名称，例如 DeepSeek / 公司内网模型")
            .default_value(label)
    });
    let base_url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://api.deepseek.com")
            .default_value(url)
    });
    let id_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("留空自动根据名称或域名生成")
            .default_value(id)
    });
    let secret_input = is_new.then(|| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("选填：填写后创建完成即自动加密保存")
        })
    });
    let focus_target = label_input.clone();
    let sheet_anim_id = next_sheet_anim_id("custom-iface-sheet");
    let view = cx.new(|_| ProviderStdInstanceSheetView {
        tx,
        target_plugin_id,
        palette,
        reduce_motion,
        is_new,
        id_input,
        label_input,
        base_url_input,
        secret_input,
        protocol_idx,
        busy: false,
        error: None,
        sheet_anim_id,
        _task: None,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl Render for ProviderStdInstanceSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut body = div().flex().flex_col().gap(px(12.)).pb(px(16.));
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        if self.is_new {
            let cur_id = self.id_input.read(cx).value().trim().to_ascii_lowercase();
            let mut presets = div().flex().flex_wrap().gap(px(6.));
            for (idx, preset) in STD_PRESETS.iter().enumerate() {
                let active = cur_id == preset.id;
                let hover_bg = state_layer_hover(&p, active);
                presets = presets.child(
                    div()
                        .id(SharedString::from(format!("std-preset-{idx}")))
                        .h(px(30.))
                        .px(px(12.))
                        .rounded_full()
                        .cursor_pointer()
                        .bg(if active {
                            c(p.primary_container())
                        } else {
                            c(p.surface_container_high())
                        })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .child(
                            text(
                                type_scale::SUB,
                                if active {
                                    p.on_primary_container()
                                } else {
                                    p.text_primary
                                },
                                preset.label,
                            )
                            .font_weight(weight(if active {
                                600
                            } else {
                                500
                            })),
                        )
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.protocol_idx = preset.protocol_idx;
                            this.label_input.update(cx, |s, cx| {
                                s.set_value(preset.label.to_string(), window, cx);
                            });
                            this.id_input.update(cx, |s, cx| {
                                s.set_value(preset.id.to_string(), window, cx);
                            });
                            this.base_url_input.update(cx, |s, cx| {
                                s.set_value(preset.base_url.to_string(), window, cx);
                            });
                            cx.notify();
                        })),
                );
            }
            body = body
                .child(field_label("常用接口模板（点击填充）", None, cx))
                .child(presets);
        }

        let proto_seg = sheet_segmented(
            &p,
            "std-proto",
            &STD_PROTOCOL_LABELS,
            self.protocol_idx,
            |this, idx, _, _| {
                this.protocol_idx = idx;
            },
            cx,
        );

        let raw_id = self.id_input.read(cx).value().to_string();
        let raw_label = self.label_input.read(cx).value().to_string();
        let raw_url = self.base_url_input.read(cx).value().to_string();
        let derived_id = derive_std_instance_id(&raw_id, &raw_label, &raw_url);
        let id_preview = if derived_id.is_empty() {
            "填写名称或接口地址后自动生成唯一标识".to_string()
        } else {
            format!("接口标识：{derived_id}")
        };

        body = body
            .child(field_label("接口格式", None, cx))
            .child(proto_seg)
            .child(field_label("展示名称", None, cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                "接口地址 (Base URL)",
                Some("保存时自动放行该域名访问"),
                cx,
            ))
            .child(Input::new(&self.base_url_input))
            .child(field_label(
                "自定义标识（选填）",
                Some("仅支持小写字母、数字、-、_"),
                cx,
            ))
            .child(Input::new(&self.id_input))
            .child(sheet_info_bar(id_preview, cx));

        if let Some(secret_in) = &self.secret_input {
            body = body
                .child(field_label(
                    "初始 API 密钥（选填）",
                    Some("保存接口后自动本地加密保存"),
                    cx,
                ))
                .child(Input::new(secret_in).mask_toggle());
        }

        let content = body.child(
            div()
                .pt(px(4.))
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("std-inst-cancel")
                        .label("取消")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .child(
                    Button::new("std-inst-save")
                        .label("保存接口")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let raw_id = this.id_input.read(cx).value().to_string();
                            let label = this.label_input.read(cx).value().trim().to_string();
                            let base_url = this.base_url_input.read(cx).value().trim().to_string();
                            let id = derive_std_instance_id(&raw_id, &label, &base_url);
                            if id.is_empty() {
                                this.error = Some("请填写展示名称、接口地址或英文标识".into());
                                cx.notify();
                                return;
                            }
                            let protocol = STD_PROTOCOLS[this.protocol_idx].to_string();
                            let init_secret = this
                                .secret_input
                                .as_ref()
                                .map(|s| s.read(cx).value().trim().to_string())
                                .filter(|s| !s.is_empty());
                            let pool_for_key = id.clone();
                            let plugin_for_key = this.target_plugin_id.clone();
                            let tx_key = this.tx.clone();
                            this.busy = true;
                            this.error = None;
                            this._task = Some(send_hub_request(
                                this.tx.clone(),
                                Request::SaveProviderStdInstance {
                                    id,
                                    label,
                                    protocol,
                                    base_url,
                                },
                                window,
                                cx,
                                move |view, res, window, cx| match res {
                                    Ok(_) => {
                                        if let Some(secret) = init_secret {
                                            view._task = Some(send_hub_request(
                                                tx_key,
                                                Request::AddPoolKey {
                                                    plugin: plugin_for_key,
                                                    pool: pool_for_key,
                                                    req: AddPoolKeyRequest {
                                                        label: "default".into(),
                                                        secret,
                                                        weight: 1,
                                                        priority: 0,
                                                    },
                                                },
                                                window,
                                                cx,
                                                |view, res, window, cx| {
                                                    view.busy = false;
                                                    match res {
                                                        Ok(_) => window.close_sheet(cx),
                                                        Err(e) => {
                                                            view.error = Some(format!(
                                                                "接口已保存，但密钥保存失败：{e}"
                                                            ))
                                                        }
                                                    }
                                                },
                                            ));
                                        } else {
                                            view.busy = false;
                                            window.close_sheet(cx);
                                        }
                                    }
                                    Err(e) => {
                                        view.busy = false;
                                        view.error = Some(e);
                                    }
                                },
                            ));
                            cx.notify();
                        })),
                ),
        );
        animate_sheet_enter(content, self.sheet_anim_id.clone(), self.reduce_motion)
    }
}

// =========================================================================
// 6. Built-in Router Route & Alias Sheets (`RouterConfigDto` -> `SaveRouterConfig`)
// =========================================================================

/// Discovered upstream model entry for route selection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RouteModelOption {
    pub(super) id: String,
    pub(super) protocols: Vec<String>,
}

/// Installed provider option for route candidate picking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RouteProviderOption {
    pub(super) plugin_id: String,
    pub(super) provider_id: String,
    pub(super) name: String,
    pub(super) default_pool: String,
    pub(super) pools: Vec<String>,
    pub(super) default_protocols: Vec<String>,
    pub(super) models: Vec<RouteModelOption>,
    pub(super) has_keys: bool,
}

/// Federated remote peer option for route candidate picking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct RoutePeerOption {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) model_count: usize,
}

/// Combined local provider + peer catalog for the route editor.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct RouteCatalog {
    pub(super) providers: Vec<RouteProviderOption>,
    pub(super) peers: Vec<RoutePeerOption>,
}

impl RouteCatalog {
    fn find_provider(&self, plugin: &str, provider: &str) -> Option<&RouteProviderOption> {
        self.providers
            .iter()
            .find(|p| p.plugin_id == plugin && p.provider_id == provider)
    }

    fn model_belongs_to_any_other(&self, model: &str, plugin: &str, provider: &str) -> bool {
        self.providers.iter().any(|p| {
            (p.plugin_id != plugin || p.provider_id != provider)
                && p.models.iter().any(|m| m.id == model)
        })
    }

    fn default_candidate_dto(&self) -> RouterCandidateDto {
        if let Some(opt) = self.providers.first() {
            let first_model = opt.models.first();
            let protocols = first_model
                .filter(|m| !m.protocols.is_empty())
                .map(|m| m.protocols.clone())
                .unwrap_or_else(|| opt.default_protocols.clone());
            RouterCandidateDto {
                id: None,
                description: None,
                supports_images: None,
                target: Some("provider".to_string()),
                plugin: Some(opt.plugin_id.clone()),
                provider: Some(opt.provider_id.clone()),
                pool: (opt.default_pool != opt.provider_id).then(|| opt.default_pool.clone()),
                peer_id: None,
                model: first_model.map(|m| m.id.clone()).unwrap_or_default(),
                protocol: (protocols.len() == 1).then(|| protocols[0].clone()),
                protocols: if protocols.len() > 1 {
                    protocols
                } else {
                    Vec::new()
                },
                allow_cross_zone_fallback: None,
                allow_protocol_translation: None,
            }
        } else {
            RouterCandidateDto::default()
        }
    }
}

pub(super) const ROUTE_CANDIDATE_PROTOCOLS: [&str; 7] = [
    "openai",
    "openai_responses",
    "anthropic",
    "gemini",
    "embeddings",
    "rerank",
    "systemone",
];

pub(super) const ROUTE_PROTOCOL_PLACEHOLDER: &str =
    "openai,openai_responses,anthropic,gemini,embeddings,rerank,systemone";

fn parse_protocol_csv(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}

fn toggle_protocol_csv(raw: &str, proto: &str) -> String {
    let mut list = parse_protocol_csv(raw);
    let target_norm = crate::agent_sync::normalize_protocol(proto);
    if let Some(pos) = list
        .iter()
        .position(|p| crate::agent_sync::normalize_protocol(p) == target_norm)
    {
        if list.len() > 1 {
            list.remove(pos);
        }
    } else {
        list.push(proto.to_string());
    }
    list.join(",")
}

const ROUTE_STRATEGIES: [(&str, &str); 3] = [
    ("failover", "顺次备用"),
    ("round_robin", "轮询"),
    ("random", "随机"),
];

fn candidate_protocols_csv(c: &RouterCandidateDto) -> String {
    if !c.protocols.is_empty() {
        c.protocols.join(",")
    } else if let Some(p) = &c.protocol {
        p.clone()
    } else {
        "openai".to_string()
    }
}

struct CandidateRowInputs {
    id: Option<String>,
    description: Option<String>,
    supports_images: Option<bool>,
    allow_cross_zone_fallback: Option<bool>,
    allow_protocol_translation: Option<bool>,
    is_peer: bool,
    manual_override: bool,
    plugin: Entity<InputState>,
    provider: Entity<InputState>,
    pool: Entity<InputState>,
    peer_id: Entity<InputState>,
    model: Entity<InputState>,
    _model_sub: Subscription,
    protocols: Entity<InputState>,
}

/// Filter a provider's available models live by the candidate model input text.
///
/// When the input is empty or already an exact match to a known model ID, returns all models so
/// users can still browse and switch to any model in the catalog without clearing the box first.
fn filter_route_candidate_models<'a>(
    models: &'a [RouteModelOption],
    query: &str,
) -> Vec<(usize, &'a RouteModelOption)> {
    let q = query.trim();
    if q.is_empty() || models.iter().any(|m| m.id.eq_ignore_ascii_case(q)) {
        return models.iter().enumerate().collect();
    }
    let q_lower = q.to_ascii_lowercase();
    models
        .iter()
        .enumerate()
        .filter(|(_, m)| m.id.to_ascii_lowercase().contains(&q_lower))
        .collect()
}

/// Filter available route names live by the alias target input text (shows all on empty or exact match).
fn filter_alias_route_names<'a>(route_names: &'a [String], query: &str) -> Vec<(usize, &'a str)> {
    let q = query.trim();
    if q.is_empty() || route_names.iter().any(|r| r.eq_ignore_ascii_case(q)) {
        return route_names
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.as_str()))
            .collect();
    }
    let q_lower = q.to_ascii_lowercase();
    route_names
        .iter()
        .enumerate()
        .filter(|(_, r)| r.to_ascii_lowercase().contains(&q_lower))
        .map(|(i, s)| (i, s.as_str()))
        .collect()
}

fn assemble_saved_route_dto(
    name: String,
    strategy: String,
    allow_cross_zone_fallback: bool,
    allow_protocol_translation: bool,
    decision: Option<Value>,
    candidates: Vec<RouterCandidateDto>,
) -> RouterRouteDto {
    RouterRouteDto {
        name,
        strategy,
        allow_cross_zone_fallback,
        allow_protocol_translation,
        auto_discovered: false,
        decision,
        candidates,
    }
}

pub(super) fn router_config_to_legacy_settings(
    base_settings: &Value,
    cfg: &RouterConfigDto,
) -> Value {
    let routes: Vec<RouterRouteDraft> = cfg
        .routes
        .iter()
        .map(|r| RouterRouteDraft {
            name: r.name.clone(),
            strategy: r.strategy.clone(),
            allow_cross_zone_fallback: r.allow_cross_zone_fallback,
            auto_discovered: r.auto_discovered,
            decision: r.decision.clone(),
            candidates: r
                .candidates
                .iter()
                .map(|c| {
                    let is_peer = c.target.as_deref() == Some("peer")
                        || c.peer_id.as_deref().is_some_and(|s| !s.is_empty());
                    let protocols = if !c.protocols.is_empty() {
                        c.protocols.clone()
                    } else if let Some(p) = &c.protocol {
                        vec![p.clone()]
                    } else {
                        Vec::new()
                    };
                    RouterCandidateDraft {
                        id: c.id.clone(),
                        description: c.description.clone(),
                        supports_images: c.supports_images,
                        is_peer,
                        plugin: c.plugin.clone().unwrap_or_default(),
                        provider: c.provider.clone().unwrap_or_default(),
                        pool: c.pool.clone().unwrap_or_default(),
                        peer_id: c.peer_id.clone().unwrap_or_default(),
                        model: c.model.clone(),
                        protocols,
                    }
                })
                .collect(),
        })
        .collect();
    apply_router_settings(
        base_settings,
        &routes,
        cfg.default_route.as_deref(),
        &cfg.aliases,
    )
}

struct RouterRouteSheetView {
    tx: UnboundedSender<Command>,
    palette: Palette,
    reduce_motion: bool,
    router_config: RouterConfigDto,
    legacy_settings: Option<Value>,
    original_name: Option<String>,
    decision: Option<Value>,
    allow_protocol_translation: bool,
    name_input: Entity<InputState>,
    strategy_idx: usize,
    allow_cross_zone: bool,
    candidates: Vec<CandidateRowInputs>,
    catalog: RouteCatalog,
    busy: bool,
    error: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open built-in model route add/edit sheet (`RouterConfigDto` -> `Command::SaveRouterConfig`,
/// with optional legacy `router-core` fallback when connected to an older daemon).
#[allow(clippy::too_many_arguments)]
pub(super) fn open_router_route_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    palette: Palette,
    reduce_motion: bool,
    router_config: RouterConfigDto,
    legacy_settings: Option<Value>,
    edit_route_name: Option<String>,
    prefill: Option<RouterRouteDto>,
    catalog: RouteCatalog,
) {
    let existing = edit_route_name
        .as_deref()
        .and_then(|name| router_config.routes.iter().find(|r| r.name == name))
        .cloned()
        .or(prefill);
    let title = match &edit_route_name {
        Some(n) => format!("编辑路线 · {n}"),
        None => "添加模型路线".to_string(),
    };
    let name_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("对外模型名称，例如 claude-sonnet-4 / smart-code")
            .default_value(
                existing
                    .as_ref()
                    .map(|r| r.name.clone())
                    .unwrap_or_default(),
            )
    });
    let strategy_idx = existing
        .as_ref()
        .and_then(|r| {
            ROUTE_STRATEGIES
                .iter()
                .position(|(k, _)| *k == r.strategy.as_str())
        })
        .unwrap_or(0);
    let allow_cross_zone = existing
        .as_ref()
        .is_some_and(|r| r.allow_cross_zone_fallback);
    let decision = existing.as_ref().and_then(|r| r.decision.clone());
    let allow_protocol_translation = existing
        .as_ref()
        .is_none_or(|r| r.allow_protocol_translation);
    let initial_cands: Vec<RouterCandidateDto> = existing
        .map(|r| r.candidates)
        .filter(|c| !c.is_empty())
        .unwrap_or_else(|| vec![catalog.default_candidate_dto()]);

    let sheet_anim_id = next_sheet_anim_id("router-route-sheet");
    let view = cx.new(|cx| {
        let candidates: Vec<CandidateRowInputs> = initial_cands
            .into_iter()
            .map(|c| {
                let is_peer = c.target.as_deref() == Some("peer")
                    || c.plugin.as_deref() == Some("peer")
                    || c.peer_id.as_deref().is_some_and(|s| !s.is_empty());
                let plugin_str = c.plugin.clone().unwrap_or_default();
                let provider_str = c.provider.clone().unwrap_or_default();
                let pool_str = c.pool.clone().unwrap_or_default();
                let peer_str = c
                    .peer_id
                    .clone()
                    .or_else(|| is_peer.then(|| provider_str.clone()))
                    .unwrap_or_default();
                let protos_csv = candidate_protocols_csv(&c);
                let manual_override = if is_peer {
                    false
                } else {
                    catalog.providers.is_empty()
                        || catalog.find_provider(&plugin_str, &provider_str).is_none()
                };
                let model = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("输入关键词筛选或填写模型名")
                        .default_value(c.model)
                });
                let _model_sub =
                    cx.subscribe_in(&model, window, |_, _, event: &InputEvent, _, cx| {
                        if matches!(event, InputEvent::Change) {
                            cx.notify();
                        }
                    });
                CandidateRowInputs {
                    id: c.id,
                    description: c.description,
                    supports_images: c.supports_images,
                    allow_cross_zone_fallback: c.allow_cross_zone_fallback,
                    allow_protocol_translation: c.allow_protocol_translation,
                    is_peer,
                    manual_override,
                    plugin: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("供应商插件标识")
                            .default_value(plugin_str)
                    }),
                    provider: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("供应商标识")
                            .default_value(provider_str)
                    }),
                    pool: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("留空默认使用主密钥")
                            .default_value(pool_str)
                    }),
                    peer_id: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder("远端节点标识")
                            .default_value(peer_str)
                    }),
                    model,
                    _model_sub,
                    protocols: cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(ROUTE_PROTOCOL_PLACEHOLDER)
                            .default_value(protos_csv)
                    }),
                }
            })
            .collect();
        RouterRouteSheetView {
            tx,
            palette,
            reduce_motion,
            router_config,
            legacy_settings,
            original_name: edit_route_name,
            decision,
            allow_protocol_translation,
            name_input,
            strategy_idx,
            allow_cross_zone,
            candidates,
            catalog,
            busy: false,
            error: None,
            sheet_anim_id,
            _task: None,
        }
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(560.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl RouterRouteSheetView {
    fn push_candidate(
        &mut self,
        c: RouterCandidateDto,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let is_peer = c.target.as_deref() == Some("peer")
            || c.peer_id.as_deref().is_some_and(|s| !s.is_empty());
        let plugin_str = c.plugin.clone().unwrap_or_default();
        let provider_str = c.provider.clone().unwrap_or_default();
        let pool_str = c.pool.clone().unwrap_or_default();
        let peer_str = c.peer_id.clone().unwrap_or_default();
        let protos_csv = candidate_protocols_csv(&c);
        let manual_override = if is_peer {
            false
        } else {
            self.catalog.providers.is_empty()
                || self
                    .catalog
                    .find_provider(&plugin_str, &provider_str)
                    .is_none()
        };
        let model = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入关键词筛选或填写模型名")
                .default_value(c.model)
        });
        let _model_sub = cx.subscribe_in(&model, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        self.candidates.push(CandidateRowInputs {
            id: c.id,
            description: c.description,
            supports_images: c.supports_images,
            allow_cross_zone_fallback: c.allow_cross_zone_fallback,
            allow_protocol_translation: c.allow_protocol_translation,
            is_peer,
            manual_override,
            plugin: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("供应商插件标识")
                    .default_value(plugin_str)
            }),
            provider: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("供应商标识")
                    .default_value(provider_str)
            }),
            pool: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("留空默认使用主密钥")
                    .default_value(pool_str)
            }),
            peer_id: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("远端节点标识")
                    .default_value(peer_str)
            }),
            model,
            _model_sub,
            protocols: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(ROUTE_PROTOCOL_PLACEHOLDER)
                    .default_value(protos_csv)
            }),
        });
        cx.notify();
    }

    fn apply_provider_choice(
        &mut self,
        cand_idx: usize,
        opt_idx: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(opt) = self.catalog.providers.get(opt_idx).cloned() else {
            return;
        };
        let Some(cand) = self.candidates.get_mut(cand_idx) else {
            return;
        };
        let cur_model = cand.model.read(cx).value().trim().to_string();
        let should_swap_model = cur_model.is_empty()
            || self.catalog.model_belongs_to_any_other(
                &cur_model,
                &opt.plugin_id,
                &opt.provider_id,
            );

        cand.manual_override = false;
        cand.plugin.update(cx, |s, cx| {
            s.set_value(opt.plugin_id.clone(), window, cx);
        });
        cand.provider.update(cx, |s, cx| {
            s.set_value(opt.provider_id.clone(), window, cx);
        });
        let pool_val = if opt.default_pool == opt.provider_id {
            String::new()
        } else {
            opt.default_pool.clone()
        };
        cand.pool.update(cx, |s, cx| {
            s.set_value(pool_val, window, cx);
        });
        let next_protos = if should_swap_model {
            if let Some(first_model) = opt.models.first() {
                cand.model.update(cx, |s, cx| {
                    s.set_value(first_model.id.clone(), window, cx);
                });
                if self.name_input.read(cx).value().trim().is_empty() {
                    self.name_input.update(cx, |s, cx| {
                        s.set_value(first_model.id.clone(), window, cx);
                    });
                }
                if first_model.protocols.is_empty() {
                    opt.default_protocols.clone()
                } else {
                    first_model.protocols.clone()
                }
            } else {
                if !cur_model.is_empty() {
                    cand.model.update(cx, |s, cx| {
                        s.set_value(String::new(), window, cx);
                    });
                }
                opt.default_protocols.clone()
            }
        } else {
            opt.default_protocols.clone()
        };
        cand.protocols.update(cx, |s, cx| {
            s.set_value(next_protos.join(","), window, cx);
        });
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name_input.read(cx).value().trim().to_string();
        if name.is_empty() {
            self.error = Some("请填写对外模型名称".into());
            cx.notify();
            return;
        }
        let mut cands = Vec::new();
        for c in &self.candidates {
            let model = c.model.read(cx).value().trim().to_string();
            if c.is_peer {
                let peer_id = c.peer_id.read(cx).value().trim().to_string();
                if peer_id.is_empty() {
                    self.error = Some("请选择或填写远端节点标识".into());
                    cx.notify();
                    return;
                }
                cands.push(RouterCandidateDto {
                    id: c.id.clone(),
                    description: c.description.clone(),
                    supports_images: c.supports_images,
                    target: Some("peer".to_string()),
                    peer_id: Some(peer_id),
                    model,
                    allow_cross_zone_fallback: c.allow_cross_zone_fallback,
                    allow_protocol_translation: c.allow_protocol_translation,
                    ..RouterCandidateDto::default()
                });
            } else {
                let plugin = c.plugin.read(cx).value().trim().to_string();
                let provider = c.provider.read(cx).value().trim().to_string();
                let pool = c.pool.read(cx).value().trim().to_string();
                let protocols = parse_protocol_csv(c.protocols.read(cx).value().as_ref());
                if plugin.is_empty() || provider.is_empty() {
                    self.error = Some("请为每个目标选择本机供应商".into());
                    cx.notify();
                    return;
                }
                cands.push(RouterCandidateDto {
                    id: c.id.clone(),
                    description: c.description.clone(),
                    supports_images: c.supports_images,
                    target: Some("provider".to_string()),
                    plugin: Some(plugin),
                    provider: Some(provider.clone()),
                    pool: (!pool.is_empty() && pool != provider).then_some(pool),
                    peer_id: None,
                    model,
                    protocol: (protocols.len() == 1).then(|| protocols[0].clone()),
                    protocols: if protocols.len() > 1 {
                        protocols
                    } else {
                        Vec::new()
                    },
                    allow_cross_zone_fallback: c.allow_cross_zone_fallback,
                    allow_protocol_translation: c.allow_protocol_translation,
                });
            }
        }
        if cands.is_empty() {
            self.error = Some("至少需要配置 1 个模型目标".into());
            cx.notify();
            return;
        }

        let mut next = self.router_config.clone();
        let strategy = ROUTE_STRATEGIES
            .get(self.strategy_idx)
            .map(|(k, _)| (*k).to_string())
            .unwrap_or_else(|| "failover".to_string());
        let new_route = assemble_saved_route_dto(
            name.clone(),
            strategy,
            self.allow_cross_zone,
            self.allow_protocol_translation,
            self.decision.clone(),
            cands,
        );
        if let Some(orig) = &self.original_name {
            if let Some(slot) = next.routes.iter_mut().find(|r| r.name == *orig) {
                *slot = new_route;
            } else {
                next.routes.push(new_route);
            }
            if next.default_route.as_deref() == Some(orig.as_str()) {
                next.default_route = Some(name);
            }
        } else {
            if next.routes.iter().any(|r| r.name == name) {
                self.error = Some(format!("路线名称「{name}」已存在"));
                cx.notify();
                return;
            }
            next.routes.push(new_route);
        }
        if let Some(legacy_base) = &self.legacy_settings {
            let legacy_val = router_config_to_legacy_settings(legacy_base, &next);
            self.busy = true;
            self.error = None;
            self._task = Some(send_hub_request(
                self.tx.clone(),
                Request::SaveRouterSettings(legacy_val),
                window,
                cx,
                |view, res, window, cx| {
                    view.busy = false;
                    match res {
                        Ok(_) => window.close_sheet(cx),
                        Err(e) => view.error = Some(e),
                    }
                },
            ));
            cx.notify();
        } else {
            let _ = self.tx.send(Command::SaveRouterConfig(next));
            window.close_sheet(cx);
        }
    }
}

impl Render for RouterRouteSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let mut body = div().flex().flex_col().gap(px(12.)).pb(px(16.));
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        let strat_ctrl = sheet_segmented(
            &p,
            "rt-strat",
            &["顺次备用", "轮询", "随机"],
            self.strategy_idx,
            |this, idx, _, _| {
                this.strategy_idx = idx;
            },
            cx,
        );

        body = body
            .child(field_label(
                "对外模型名称",
                Some("AI 工具请求时填写的模型名"),
                cx,
            ))
            .child(Input::new(&self.name_input))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(type_scale::SUB, p.text_secondary, "多目标策略"))
                            .child(strat_ctrl),
                    )
                    .child(
                        Switch::new("rt-cross-zone")
                            .label("允许跨网络区域备用")
                            .checked(self.allow_cross_zone)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.allow_cross_zone = *checked;
                                cx.notify();
                            })),
                    ),
            );

        body = body.child(
            div()
                .pt(px(4.))
                .flex()
                .items_center()
                .justify_between()
                .child(text(type_scale::GROUP, p.text_primary, "主用与备用目标"))
                .child(
                    div()
                        .flex()
                        .gap(px(6.))
                        .child(
                            Button::new("rt-add-provider-cand")
                                .label("+ 本机供应商")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let draft = this.catalog.default_candidate_dto();
                                    this.push_candidate(draft, window, cx);
                                })),
                        )
                        .when(!self.catalog.peers.is_empty(), |d| {
                            d.child(
                                Button::new("rt-add-peer-cand")
                                    .label("+ 远端节点")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let peer_id =
                                            this.catalog.peers.first().map(|pr| pr.id.clone());
                                        this.push_candidate(
                                            RouterCandidateDto {
                                                target: Some("peer".into()),
                                                peer_id,
                                                ..RouterCandidateDto::default()
                                            },
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                        }),
                ),
        );

        for (idx, cand) in self.candidates.iter().enumerate() {
            let mut header_actions = div().flex().items_center().gap(px(4.));
            if !cand.is_peer && !self.catalog.providers.is_empty() {
                let is_manual = cand.manual_override;
                header_actions = header_actions.child(
                    Button::new(SharedString::from(format!("rt-cand-manual-{idx}")))
                        .label(if is_manual {
                            "收起手动"
                        } else {
                            "手动填写"
                        })
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(row) = this.candidates.get_mut(idx) {
                                row.manual_override = !row.manual_override;
                            }
                            cx.notify();
                        })),
                );
            }
            header_actions = header_actions.child(
                Button::new(SharedString::from(format!("rt-del-cand-{idx}")))
                    .label("移除")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if idx < this.candidates.len() {
                            this.candidates.remove(idx);
                        }
                        cx.notify();
                    })),
            );

            let role_label = if idx == 0 {
                "主用目标"
            } else {
                "备用目标"
            };
            let mut card = tonal_section(&p).p(px(14.)).gap(px(10.)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        text(
                            type_scale::SUB,
                            p.text_primary,
                            format!(
                                "{} #{} · {}",
                                role_label,
                                idx + 1,
                                if cand.is_peer {
                                    "远端节点"
                                } else {
                                    "本机供应商"
                                }
                            ),
                        )
                        .font_weight(weight(600)),
                    )
                    .child(header_actions),
            );

            if cand.is_peer {
                let cur_peer = cand.peer_id.read(cx).value().trim().to_string();
                if !self.catalog.peers.is_empty() {
                    let mut peer_chips = div().flex().flex_wrap().gap(px(6.));
                    for (p_idx, pr) in self.catalog.peers.iter().enumerate() {
                        let active = cur_peer == pr.id;
                        let pid = pr.id.clone();
                        peer_chips = peer_chips.child(
                            Button::new(SharedString::from(format!("rt-peer-{idx}-{p_idx}")))
                                .label(format!("{} ({} 个模型)", pr.name, pr.model_count))
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(row) = this.candidates.get(idx) {
                                        row.peer_id.update(cx, |s, cx| {
                                            s.set_value(pid.clone(), window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    card = card
                        .child(field_label("选择远端节点", None, cx))
                        .child(peer_chips);
                }
                card = card
                    .child(field_label("远端节点标识", None, cx))
                    .child(Input::new(&cand.peer_id))
                    .child(field_label("远端模型名", None, cx))
                    .child(Input::new(&cand.model));
            } else {
                let cur_plugin = cand.plugin.read(cx).value().trim().to_string();
                let cur_provider = cand.provider.read(cx).value().trim().to_string();
                let cur_pool = cand.pool.read(cx).value().trim().to_string();
                let cur_model = cand.model.read(cx).value().trim().to_string();
                let cur_protos_raw = cand.protocols.read(cx).value().to_string();
                let cur_protos = parse_protocol_csv(&cur_protos_raw);

                if !self.catalog.providers.is_empty() {
                    let mut prov_chips = div().flex().flex_wrap().gap(px(6.));
                    for (opt_idx, opt) in self.catalog.providers.iter().enumerate() {
                        let active = cur_plugin == opt.plugin_id && cur_provider == opt.provider_id;
                        let label = if opt.has_keys {
                            opt.name.clone()
                        } else {
                            format!("{}（未配密钥）", opt.name)
                        };
                        prov_chips = prov_chips.child(
                            Button::new(SharedString::from(format!("rt-prov-{idx}-{opt_idx}")))
                                .label(label)
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.apply_provider_choice(idx, opt_idx, window, cx);
                                })),
                        );
                    }
                    card = card
                        .child(field_label("选择模型供应商", None, cx))
                        .child(prov_chips);
                }

                let matched_opt = self.catalog.find_provider(&cur_plugin, &cur_provider);
                if let Some(opt) = matched_opt
                    && !opt.models.is_empty()
                {
                    let filtered_models = filter_route_candidate_models(&opt.models, &cur_model);
                    let hover_bg = state_layer_hover(&p, false);
                    let model_hint = if filtered_models.len() == opt.models.len() {
                        format!("共 {} 个可用模型，可输入筛选或滚动点选", opt.models.len())
                    } else {
                        format!(
                            "匹配 {} / {} 个模型",
                            filtered_models.len(),
                            opt.models.len()
                        )
                    };

                    card = card
                        .child(field_label("目标模型", Some(&model_hint), cx))
                        .child(Input::new(&cand.model));

                    if filtered_models.is_empty() {
                        card = card.child(text(
                            type_scale::SUB,
                            p.text_tertiary(),
                            "无匹配的预设模型，保存时将直接使用上方输入的模型名。",
                        ));
                    } else {
                        let mut model_rows = div()
                            .flex_shrink_0()
                            .w_full()
                            .rounded(px(8.))
                            .bg(c(p.surface_container_high()))
                            .p(px(4.))
                            .flex()
                            .flex_col()
                            .gap(px(2.));
                        for (m_idx, m) in filtered_models {
                            let active = cur_model == m.id;
                            let mid = m.id.clone();
                            let mprotos = if m.protocols.is_empty() {
                                opt.default_protocols.join(",")
                            } else {
                                m.protocols.join(",")
                            };
                            model_rows = model_rows.child(
                                div()
                                    .id(SharedString::from(format!("rt-mod-{idx}-{m_idx}")))
                                    .flex_shrink_0()
                                    .min_h(px(30.))
                                    .px(px(10.))
                                    .py(px(5.))
                                    .rounded(px(6.))
                                    .cursor_pointer()
                                    .when(active, |d| d.bg(c(p.primary_container())))
                                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        mono(
                                            if active {
                                                p.on_primary_container()
                                            } else {
                                                p.text_primary
                                            },
                                            m.id.clone(),
                                            cx,
                                        )
                                        .font_weight(weight(if active { 600 } else { 400 }))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                    )
                                    .when(active, |d| {
                                        d.child(
                                            Icon::new(IconName::Check)
                                                .size(px(13.))
                                                .text_color(c(p.on_primary_container())),
                                        )
                                    })
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, window, cx| {
                                            if let Some(row) = this.candidates.get(idx) {
                                                row.model.update(cx, |s, cx| {
                                                    s.set_value(mid.clone(), window, cx);
                                                });
                                                if !mprotos.is_empty() {
                                                    row.protocols.update(cx, |s, cx| {
                                                        s.set_value(mprotos.clone(), window, cx);
                                                    });
                                                }
                                            }
                                            if this.original_name.is_none()
                                                && this
                                                    .name_input
                                                    .read(cx)
                                                    .value()
                                                    .trim()
                                                    .is_empty()
                                            {
                                                this.name_input.update(cx, |s, cx| {
                                                    s.set_value(mid.clone(), window, cx);
                                                });
                                            }
                                            cx.notify();
                                        },
                                    )),
                            );
                        }
                        let picker_scroll = bounded_scroll_box(
                            SharedString::from(format!("rt-mod-scroll-{idx}")),
                            180.,
                        )
                        .child(model_rows);
                        card = card.child(picker_scroll);
                    }
                } else {
                    card = card
                        .child(field_label("目标模型名称", None, cx))
                        .child(Input::new(&cand.model));
                }

                if cand.manual_override {
                    let mut proto_chips = div().flex().flex_wrap().gap(px(6.));
                    for (pt_idx, proto) in ROUTE_CANDIDATE_PROTOCOLS.iter().enumerate() {
                        let proto_norm = crate::agent_sync::normalize_protocol(proto);
                        let active = cur_protos
                            .iter()
                            .any(|pr| crate::agent_sync::normalize_protocol(pr) == proto_norm);
                        let p_str = (*proto).to_string();
                        proto_chips = proto_chips.child(
                            Button::new(SharedString::from(format!("rt-proto-{idx}-{pt_idx}")))
                                .label(format_protocol_name(proto))
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    if let Some(row) = this.candidates.get(idx) {
                                        let updated = toggle_protocol_csv(
                                            row.protocols.read(cx).value().as_ref(),
                                            &p_str,
                                        );
                                        row.protocols.update(cx, |s, cx| {
                                            s.set_value(updated, window, cx);
                                        });
                                    }
                                    cx.notify();
                                })),
                        );
                    }
                    card = card
                        .child(
                            div()
                                .flex()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(field_label("插件标识", None, cx))
                                        .child(Input::new(&cand.plugin)),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(field_label("供应商标识", None, cx))
                                        .child(Input::new(&cand.provider)),
                                ),
                        )
                        .child(field_label("指定密钥分组（选填）", None, cx))
                        .child(Input::new(&cand.pool))
                        .child(field_label("支持接口格式", None, cx))
                        .child(proto_chips)
                        .child(Input::new(&cand.protocols));
                } else {
                    let eff_protos = format_protocols_line(&cur_protos);
                    let prov_label = matched_opt
                        .map(|o| o.name.as_str())
                        .unwrap_or(cur_provider.as_str());
                    let pool_suffix = if cur_pool.is_empty() || cur_pool == cur_provider {
                        String::new()
                    } else {
                        format!(" · 密钥分组 {cur_pool}")
                    };
                    card = card.child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("将通过 {prov_label} 调用（支持 {eff_protos}{pool_suffix}）"),
                    ));
                }
            }
            body = body.child(card);
        }

        let content = body.child(
            div()
                .pt(px(4.))
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("rt-cancel")
                        .label("取消")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .child(
                    Button::new("rt-save")
                        .label("保存路线")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.save(window, cx);
                        })),
                ),
        );
        animate_sheet_enter(content, self.sheet_anim_id.clone(), self.reduce_motion)
    }
}

struct RouterAliasSheetView {
    tx: UnboundedSender<Command>,
    reduce_motion: bool,
    router_config: RouterConfigDto,
    legacy_settings: Option<Value>,
    original_alias: Option<String>,
    alias_input: Entity<InputState>,
    target_input: Entity<InputState>,
    _target_sub: Subscription,
    route_names: Vec<String>,
    busy: bool,
    error: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open built-in model alias add/edit sheet (`RouterConfigDto` -> `Command::SaveRouterConfig`,
/// with optional legacy `router-core` fallback when connected to an older daemon).
#[allow(clippy::too_many_arguments)]
pub(super) fn open_router_alias_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    reduce_motion: bool,
    router_config: RouterConfigDto,
    legacy_settings: Option<Value>,
    initial: Option<(String, String)>,
    route_names: Vec<String>,
) {
    let original_alias = initial.as_ref().map(|(a, _)| a.clone());
    let (a, t) = initial.unwrap_or_default();
    let title = if a.is_empty() {
        "添加模型别名".to_string()
    } else {
        format!("编辑模型别名 · {a}")
    };
    let alias_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("别名，例如 smart / fast / claude-default")
            .default_value(a)
    });
    let target_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("目标模型或路线名称")
            .default_value(t)
    });
    let sheet_anim_id = next_sheet_anim_id("router-alias-sheet");
    let view = cx.new(|cx| {
        let _target_sub =
            cx.subscribe_in(&target_input, window, |_, _, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            });
        RouterAliasSheetView {
            tx,
            reduce_motion,
            router_config,
            legacy_settings,
            original_alias,
            alias_input,
            target_input,
            _target_sub,
            route_names,
            busy: false,
            error: None,
            sheet_anim_id,
            _task: None,
        }
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(460.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl Render for RouterAliasSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap(px(12.)).pb(px(16.));
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        body = body
            .child(field_label("别名名称", Some("AI 工具中填写的简短名称"), cx))
            .child(Input::new(&self.alias_input))
            .child(field_label("指向的目标模型或路线", None, cx))
            .child(Input::new(&self.target_input));

        if !self.route_names.is_empty() {
            let cur_target = self.target_input.read(cx).value().trim().to_string();
            let filtered = filter_alias_route_names(&self.route_names, &cur_target);
            let hint = if filtered.len() == self.route_names.len() {
                format!("共 {} 条可选路线", self.route_names.len())
            } else {
                format!(
                    "匹配 {} / {} 条路线",
                    filtered.len(),
                    self.route_names.len()
                )
            };
            body = body.child(field_label("快速选择已有路线", Some(&hint), cx));
            if filtered.is_empty() {
                body = body.child(
                    div()
                        .text_size(scaled_rem(12.))
                        .text_color(cx.theme().muted_foreground)
                        .child("无匹配的已有路线，保存时将直接指向输入的目标名称。"),
                );
            } else if self.route_names.len() > 12 {
                let mut rows = div()
                    .flex_shrink_0()
                    .w_full()
                    .rounded(px(8.))
                    .bg(cx.theme().muted)
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(2.));
                for (i, rn) in filtered {
                    let target = rn.to_string();
                    let active = cur_target == rn;
                    rows = rows.child(
                        div()
                            .id(SharedString::from(format!("alias-pick-{i}")))
                            .flex_shrink_0()
                            .min_h(px(30.))
                            .px(px(10.))
                            .py(px(5.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .when(active, |d| d.bg(cx.theme().primary.opacity(0.14)))
                            .when(!active, |d| d.hover(|h| h.bg(cx.theme().accent)))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .font_family(cx.theme().mono_font_family.clone())
                                    .text_size(scaled_rem(12.5))
                                    .font_weight(weight(if active { 600 } else { 400 }))
                                    .text_color(if active {
                                        cx.theme().primary
                                    } else {
                                        cx.theme().foreground
                                    })
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(target.clone()),
                            )
                            .when(active, |d| {
                                d.child(
                                    Icon::new(IconName::Check)
                                        .size(px(13.))
                                        .text_color(cx.theme().primary),
                                )
                            })
                            .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                                this.target_input.update(cx, |s, cx| {
                                    s.set_value(target.clone(), window, cx);
                                });
                                cx.notify();
                            })),
                    );
                }
                body =
                    body.child(bounded_scroll_box("alias-route-picker-scroll", 180.).child(rows));
            } else {
                let mut pills = div().flex_shrink_0().flex().flex_wrap().gap(px(6.));
                for (i, rn) in filtered {
                    let target = rn.to_string();
                    let active = cur_target == rn;
                    pills = pills.child(
                        Button::new(SharedString::from(format!("alias-pick-{i}")))
                            .label(target.clone())
                            .when(active, |b| b.primary())
                            .when(!active, |b| b.outline())
                            .compact()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.target_input.update(cx, |s, cx| {
                                    s.set_value(target.clone(), window, cx);
                                });
                                cx.notify();
                            })),
                    );
                }
                body = body.child(pills);
            }
        }

        let content = body.child(
            div()
                .pt(px(4.))
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("alias-cancel")
                        .label("取消")
                        .ghost()
                        .disabled(self.busy)
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                )
                .child(
                    Button::new("alias-save")
                        .label("保存别名")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let alias = this.alias_input.read(cx).value().trim().to_string();
                            let target = this.target_input.read(cx).value().trim().to_string();
                            if alias.is_empty() || target.is_empty() {
                                this.error = Some("别名与目标均不能为空".into());
                                cx.notify();
                                return;
                            }
                            let mut next = this.router_config.clone();
                            if let Some(orig) = &this.original_alias
                                && orig != &alias
                            {
                                next.aliases.remove(orig);
                            }
                            next.aliases.insert(alias, target);
                            if let Some(legacy_base) = &this.legacy_settings {
                                let legacy_val =
                                    router_config_to_legacy_settings(legacy_base, &next);
                                this.busy = true;
                                this.error = None;
                                this._task = Some(send_hub_request(
                                    this.tx.clone(),
                                    Request::SaveRouterSettings(legacy_val),
                                    window,
                                    cx,
                                    |view, res, window, cx| {
                                        view.busy = false;
                                        match res {
                                            Ok(_) => window.close_sheet(cx),
                                            Err(e) => view.error = Some(e),
                                        }
                                    },
                                ));
                                cx.notify();
                            } else {
                                let _ = this.tx.send(Command::SaveRouterConfig(next));
                                window.close_sheet(cx);
                            }
                        })),
                ),
        );
        animate_sheet_enter(content, self.sheet_anim_id.clone(), self.reduce_motion)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn derive_std_instance_id_uses_explicit_then_label_then_host() {
        assert_eq!(
            derive_std_instance_id("My-Custom", "DeepSeek", "https://api.deepseek.com"),
            "my-custom"
        );
        assert_eq!(
            derive_std_instance_id("", "Company vLLM", "https://llm.corp.local"),
            "company-vllm"
        );
        assert_eq!(
            derive_std_instance_id("", "公司内网模型", "https://api.deepseek.com/v1"),
            "deepseek"
        );
        assert_eq!(derive_std_instance_id("", "", ""), "");
    }

    #[core::prelude::v1::test]
    fn toggle_protocol_csv_adds_removes_and_keeps_last() {
        assert_eq!(
            toggle_protocol_csv("openai", "anthropic"),
            "openai,anthropic"
        );
        assert_eq!(
            toggle_protocol_csv("openai,anthropic", "anthropic"),
            "openai"
        );
        assert_eq!(toggle_protocol_csv("openai", "openai"), "openai");
        assert_eq!(
            toggle_protocol_csv("openai_chat,embeddings", "openai"),
            "embeddings"
        );
        assert_eq!(
            toggle_protocol_csv("embeddings", "rerank"),
            "embeddings,rerank"
        );
    }

    #[core::prelude::v1::test]
    fn format_protocol_name_and_route_placeholder_cover_passthrough_protocols() {
        assert_eq!(format_protocol_name("openai"), "OpenAI");
        assert_eq!(format_protocol_name("openai-chat"), "OpenAI");
        assert_eq!(format_protocol_name("responses"), "OpenAI Responses");
        assert_eq!(format_protocol_name("claude"), "Anthropic");
        assert_eq!(format_protocol_name("google"), "Gemini");
        assert_eq!(format_protocol_name("embeddings"), "Embeddings");
        assert_eq!(format_protocol_name("openai-embeddings"), "Embeddings");
        assert_eq!(format_protocol_name("rerank"), "Rerank");
        assert_eq!(format_protocol_name("cohere_rerank"), "Rerank");
        assert_eq!(format_protocol_name("systemone"), "SystemOne");
        assert_eq!(format_protocol_name("decisions"), "SystemOne");
        assert_eq!(format_protocol_name("jev"), "SystemOne");
        assert_eq!(format_protocol_name("unknown_custom"), "兼容接口");

        assert_eq!(
            format_protocols_line(&[
                "openai".into(),
                "openai_embeddings".into(),
                "embeddings".into(),
                "rerank".into(),
                "systemone".into(),
            ]),
            "OpenAI · Embeddings · Rerank · SystemOne"
        );
        assert!(ROUTE_PROTOCOL_PLACEHOLDER.contains("embeddings"));
        assert!(ROUTE_PROTOCOL_PLACEHOLDER.contains("rerank"));
        assert!(ROUTE_PROTOCOL_PLACEHOLDER.contains("systemone"));
        assert_eq!(
            ROUTE_CANDIDATE_PROTOCOLS,
            [
                "openai",
                "openai_responses",
                "anthropic",
                "gemini",
                "embeddings",
                "rerank",
                "systemone",
            ]
        );
    }

    #[core::prelude::v1::test]
    fn default_keypool_option_prefers_first_unconfigured_provider() {
        let opts = vec![
            KeyPoolOption {
                plugin_id: "provider-glm".into(),
                pool: "glm".into(),
                label: "GLM".into(),
                key_count: 1,
                is_quota_pool: false,
            },
            KeyPoolOption {
                plugin_id: "provider-zenmux".into(),
                pool: "zenmux-management".into(),
                label: "ZenMux".into(),
                key_count: 0,
                is_quota_pool: true,
            },
            KeyPoolOption {
                plugin_id: "provider-zenmux".into(),
                pool: "zenmux".into(),
                label: "ZenMux".into(),
                key_count: 0,
                is_quota_pool: false,
            },
        ];
        assert_eq!(default_keypool_option_index(&opts), Some(2));
        assert_eq!(default_keypool_option_index(&[]), None);
    }

    #[core::prelude::v1::test]
    fn effective_extra_pools_renders_arbitrary_plugin_declared_pools_without_hardcoding() {
        let cap = ProviderCapabilityInfo {
            plugin_id: "provider-acme".into(),
            provider_id: "acme".into(),
            name: "Acme AI".into(),
            extra_pools: vec![
                KeyPoolSpec {
                    pool: "acme".into(), // duplicate of primary pool -> filtered out
                    label: "Primary".into(),
                    ..KeyPoolSpec::default()
                },
                KeyPoolSpec {
                    pool: "acme-mgmt".into(),
                    label: "Management Key".into(),
                    description: Some("Query billing and quota".into()),
                    purpose: Some("quota".into()),
                    optional: true,
                    prefixes: vec!["sk-mg-".into()],
                    console_url: Some("https://acme.example/keys".into()),
                },
                KeyPoolSpec {
                    pool: "acme-audit".into(),
                    label: "Audit Key".into(),
                    optional: true,
                    ..KeyPoolSpec::default()
                },
            ],
            ..ProviderCapabilityInfo::default()
        };
        let pools = effective_extra_pools(&cap);
        assert_eq!(pools.len(), 2);
        assert_eq!(pools[0].pool, "acme-mgmt");
        assert_eq!(pools[0].label, "Management Key");
        assert_eq!(pools[1].pool, "acme-audit");

        // Legacy quota_pool fallback when extra_pools is empty
        let legacy = ProviderCapabilityInfo {
            plugin_id: "provider-legacy".into(),
            provider_id: "legacy".into(),
            quota_pool: Some("legacy-quota".into()),
            ..ProviderCapabilityInfo::default()
        };
        let legacy_pools = effective_extra_pools(&legacy);
        assert_eq!(legacy_pools.len(), 1);
        assert_eq!(legacy_pools[0].pool, "legacy-quota");
        assert!(legacy_pools[0].optional);
    }

    #[core::prelude::v1::test]
    fn resolve_extra_pools_merges_ui_decl_secrets_quota_pool_and_excludes_sibling_primaries() {
        use zenpie_api::ProviderQuotaEntry;
        use zenpie_decl::{ConfigSchema, FieldSpec};

        let builder = ProviderCapabilityInfo {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            name: "ZenMux Builder Plan".into(),
            quota_supported: Some(true),
            quota_pool: Some("mgr".into()),
            ..ProviderCapabilityInfo::default()
        };
        let payg = ProviderCapabilityInfo {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-payg".into(),
            name: "ZenMux Pay As You Go".into(),
            ..ProviderCapabilityInfo::default()
        };
        let primary_pools = primary_pools_for_plugin(
            &[builder.clone(), payg],
            &[],
            &Value::Null,
            "provider-zenmux",
        );
        assert!(primary_pools.contains("zenmux-builder"));
        assert!(primary_pools.contains("zenmux-payg"));

        let describe = PluginUiDescribe {
            config_schema: Some(ConfigSchema {
                fields: vec![
                    FieldSpec {
                        key: "payg_key".into(),
                        label: "PayG Key".into(),
                        kind: FieldKind::Secret {
                            pool: "zenmux-payg".into(),
                        },
                        ..FieldSpec::default()
                    },
                    FieldSpec {
                        key: "management_key".into(),
                        label: "管理密钥（可选，用于额度查询）".into(),
                        description: Some("用于在用量页查看剩余套餐和账户余额".into()),
                        kind: FieldKind::Secret { pool: "mgr".into() },
                        required: false,
                        ..FieldSpec::default()
                    },
                ],
                ..ConfigSchema::default()
            }),
            ..PluginUiDescribe::default()
        };

        let quotas = ProviderQuotaResponse {
            fetched_at: 1,
            entries: vec![ProviderQuotaEntry {
                plugin_id: "provider-zenmux".into(),
                provider_id: "zenmux-builder".into(),
                quota_pool: Some("mgr".into()),
                ..ProviderQuotaEntry::default()
            }],
        };

        let extras = resolve_extra_pools(
            &builder,
            &primary_pools,
            Some(&describe),
            Some(&quotas),
            &[],
        );
        // Sibling primary pool (`zenmux-payg`) excluded; `mgr` deduplicated with richer ui-decl metadata.
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].pool, "mgr");
        assert_eq!(extras[0].label, "管理密钥（可选，用于额度查询）");
        assert_eq!(
            extras[0].description.as_deref(),
            Some("用于在用量页查看剩余套餐和账户余额")
        );
        assert_eq!(extras[0].purpose.as_deref(), Some("quota"));
        assert!(extras[0].optional);

        // Even when `list-providers` has no `extra_pools` or `quota_pool` at all, `ui-decl` Secret is discovered.
        let bare = ProviderCapabilityInfo {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            ..ProviderCapabilityInfo::default()
        };
        let from_decl_only = resolve_extra_pools(&bare, &primary_pools, Some(&describe), None, &[]);
        assert_eq!(from_decl_only.len(), 1);
        assert_eq!(from_decl_only[0].pool, "mgr");
        assert_eq!(from_decl_only[0].purpose.as_deref(), Some("quota"));

        // `provider-std` custom instances and legacy descriptors are excluded from extra pools.
        let std_settings = serde_json::json!({
            "instances": [{"id": "corp-gw", "label": "Corp Gateway"}]
        });
        let legacy_desc = vec![ProviderDescriptorInfo {
            plugin_id: "provider-std".into(),
            provider_id: "openai".into(),
            ..ProviderDescriptorInfo::default()
        }];
        let std_primary =
            primary_pools_for_plugin(&[], &legacy_desc, &std_settings, "provider-std");
        assert!(std_primary.contains("openai"));
        assert!(std_primary.contains("corp-gw"));

        // The plugin's canonical object form resolves to the same pools.
        let object_settings = serde_json::json!({
            "instances": {"corp-gw": {"kind": "openai", "base_url": "https://gw.example.com"}}
        });
        let object_primary =
            primary_pools_for_plugin(&[], &legacy_desc, &object_settings, "provider-std");
        assert!(object_primary.contains("corp-gw"));
    }

    #[core::prelude::v1::test]
    fn provider_models_sheet_sync_detects_toggle_and_mode_changes_with_equal_length() {
        let base_models = vec![ProviderModelItem {
            id: "glm-5.4".into(),
            name: "GLM-5.4".into(),
            enabled: true,
            ..ProviderModelItem::default()
        }];
        let unchanged = ProviderModelsEntry {
            models: base_models.clone(),
            selection_mode: "all".into(),
            ..ProviderModelsEntry::default()
        };
        assert!(!should_sync_provider_models_sheet(
            &unchanged,
            &base_models,
            "all"
        ));

        let mut toggled_models = base_models.clone();
        toggled_models[0].enabled = false;
        let toggled = ProviderModelsEntry {
            models: toggled_models,
            selection_mode: "all".into(),
            ..ProviderModelsEntry::default()
        };
        assert!(should_sync_provider_models_sheet(
            &toggled,
            &base_models,
            "all"
        ));

        let mode_changed = ProviderModelsEntry {
            models: base_models.clone(),
            selection_mode: "allowlist".into(),
            ..ProviderModelsEntry::default()
        };
        assert!(should_sync_provider_models_sheet(
            &mode_changed,
            &base_models,
            "all"
        ));
    }

    #[core::prelude::v1::test]
    fn compute_model_selection_smartly_switches_between_all_and_allowlist() {
        let all: Vec<String> = (1..=10).map(|i| format!("m-{i}")).collect();

        // 1. All enabled without allowlist preference -> mode = "all", empty lists
        let set_all: BTreeSet<String> = all.iter().cloned().collect();
        let req_all = compute_model_selection_request("p", "prov", false, &all, &set_all);
        assert_eq!(req_all.mode, "all");
        assert!(req_all.enabled.is_empty());
        assert!(req_all.disabled.is_empty());

        // 2. Disable 2 out of 10 -> stays mode = "all", disabled = [m-9, m-10]
        let mut set_most = set_all.clone();
        set_most.remove("m-9");
        set_most.remove("m-10");
        let req_most = compute_model_selection_request("p", "prov", false, &all, &set_most);
        assert_eq!(req_most.mode, "all");
        assert_eq!(req_most.disabled, vec!["m-9", "m-10"]);

        // 3. Disable all then cherry-pick 2 -> prefer_allowlist = true -> mode = "allowlist"
        let set_few: BTreeSet<String> = ["m-1".into(), "m-3".into()].into_iter().collect();
        let req_cherry = compute_model_selection_request("p", "prov", true, &all, &set_few);
        assert_eq!(req_cherry.mode, "allowlist");
        assert_eq!(req_cherry.enabled, vec!["m-1", "m-3"]);
        assert!(req_cherry.disabled.is_empty());

        // 4. Even without prefer_allowlist, keeping < 50% of >=6 models switches to allowlist
        let req_auto = compute_model_selection_request("p", "prov", false, &all, &set_few);
        assert_eq!(req_auto.mode, "allowlist");
        assert_eq!(req_auto.enabled, vec!["m-1", "m-3"]);
    }

    #[core::prelude::v1::test]
    fn format_context_and_reasoning_summary_match_everyday_chinese() {
        assert_eq!(format_context_tokens(131_072), "128K");
        assert_eq!(format_context_tokens(200_000), "200K");
        assert_eq!(format_context_tokens(524_288), "512K");
        assert_eq!(format_context_tokens(1_048_576), "1M");
        assert_eq!(effort_label_zh("off"), Some("关闭"));
        assert_eq!(effort_label_zh("minimal"), Some("极低"));
        assert_eq!(effort_label_zh("low"), Some("低"));
        assert_eq!(effort_label_zh("medium"), Some("中"));
        assert_eq!(effort_label_zh("high"), Some("高"));
        assert_eq!(effort_label_zh("xhigh"), Some("极高"));
        assert_eq!(effort_label_zh("max"), Some("最高"));
        assert_eq!(format_reasoning_summary(&[]), None);
        assert_eq!(
            format_reasoning_summary(&[
                "low".into(),
                "medium".into(),
                "high".into(),
                "xhigh".into(),
                "max".into(),
            ]),
            Some("思考强度: 低/中/高/极高/最高".to_string())
        );
    }

    #[core::prelude::v1::test]
    fn resolve_extra_pools_discovers_legacy_decl_node_pool_tokens_without_hardcoding() {
        let cap = ProviderCapabilityInfo {
            plugin_id: "provider-zenmux".into(),
            provider_id: "zenmux-builder".into(),
            name: "ZenMux Builder Plan".into(),
            ..ProviderCapabilityInfo::default()
        };
        let mut primary_pools = BTreeSet::new();
        primary_pools.insert("zenmux-builder".to_string());
        primary_pools.insert("zenmux-payg".to_string());

        let legacy_describe = PluginUiDescribe {
            nodes: vec![DeclNode::Section {
                title: "额度与管理".into(),
                children: vec![
                    DeclNode::KeyValue {
                        label: "管理密钥".into(),
                        value: "在凭据池中添加 `provider-zenmux/zenmux-management` 后可查询订阅余额与配额".into(),
                    },
                    DeclNode::KeyValue {
                        label: "参考文档".into(),
                        value: "详见 https://docs.example.com/provider-zenmux/ignored-url-segment 以及主池 provider-zenmux/zenmux-payg".into(),
                    },
                ],
            }],
            ..PluginUiDescribe::default()
        };

        let extras = resolve_extra_pools(&cap, &primary_pools, Some(&legacy_describe), None, &[]);
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].pool, "zenmux-management");
        assert_eq!(extras[0].label, "管理密钥");
        assert_eq!(extras[0].purpose.as_deref(), Some("quota"));
        assert!(extras[0].optional);

        // Works generically for arbitrary third-party plugins with billing/management pools too.
        let third_party = ProviderCapabilityInfo {
            plugin_id: "provider-acme".into(),
            provider_id: "acme-main".into(),
            ..ProviderCapabilityInfo::default()
        };
        let third_describe = PluginUiDescribe {
            nodes: vec![DeclNode::KeyValue {
                label: "账单接口".into(),
                value: "Configure provider-acme/acme_billing.v1 for monthly billing sync.".into(),
            }],
            ..PluginUiDescribe::default()
        };
        let tp_extras = resolve_extra_pools(
            &third_party,
            &BTreeSet::new(),
            Some(&third_describe),
            None,
            &[],
        );
        assert_eq!(tp_extras.len(), 1);
        assert_eq!(tp_extras[0].pool, "acme_billing.v1");
        assert_eq!(tp_extras[0].purpose.as_deref(), Some("billing"));
    }

    #[core::prelude::v1::test]
    fn route_and_alias_model_filters_remove_truncation_and_filter_live() {
        let models: Vec<RouteModelOption> = (0..184)
            .map(|i| RouteModelOption {
                id: format!("vendor/model-{i:03}"),
                protocols: vec!["openai".into()],
            })
            .collect();
        // Empty query returns all 184 models (no .take(12) cap).
        assert_eq!(filter_route_candidate_models(&models, "").len(), 184);
        // Exact match also keeps all 184 models browsable so user can switch models.
        assert_eq!(
            filter_route_candidate_models(&models, "vendor/model-183").len(),
            184
        );
        // Partial query filters live.
        let narrowed = filter_route_candidate_models(&models, "model-18");
        assert_eq!(narrowed.len(), 4);
        assert_eq!(narrowed[3].1.id, "vendor/model-183");

        let route_names: Vec<String> = (0..40).map(|i| format!("route-{i:02}")).collect();
        // Empty or exact match returns all 40 routes (no .take(16) cap).
        assert_eq!(filter_alias_route_names(&route_names, "").len(), 40);
        assert_eq!(filter_alias_route_names(&route_names, "route-39").len(), 40);
        assert_eq!(filter_alias_route_names(&route_names, "route-3").len(), 10);
    }

    #[core::prelude::v1::test]
    fn route_sheet_save_and_legacy_conversion_preserve_decision_and_candidate_metadata() {
        let decision_cfg = serde_json::json!({
            "enabled": true,
            "kind": "systemone",
            "base_url": "https://decision.example.com/v1",
            "model": "jev-latest",
            "pool": "jev-main",
            "min_confidence": 0.6
        });
        let saved = assemble_saved_route_dto(
            "smart-coding".into(),
            "failover".into(),
            false,
            true,
            Some(decision_cfg.clone()),
            vec![RouterCandidateDto {
                id: Some("sonnet-default".into()),
                description: Some("General coding".into()),
                supports_images: Some(false),
                target: Some("provider".into()),
                plugin: Some("provider-std".into()),
                provider: Some("anthropic".into()),
                model: "claude-sonnet-4-5".into(),
                protocol: Some("anthropic".into()),
                ..RouterCandidateDto::default()
            }],
        );
        assert!(!saved.auto_discovered);
        assert_eq!(saved.decision.as_ref(), Some(&decision_cfg));
        assert_eq!(saved.candidates[0].id.as_deref(), Some("sonnet-default"));
        assert_eq!(
            saved.candidates[0].description.as_deref(),
            Some("General coding")
        );
        assert_eq!(saved.candidates[0].supports_images, Some(false));

        let auto_route = RouterRouteDto {
            name: "baidu/ernie-5.5-flash-preview".into(),
            strategy: "failover".into(),
            auto_discovered: true,
            candidates: vec![RouterCandidateDto {
                target: Some("provider".into()),
                plugin: Some("provider-zenmux".into()),
                provider: Some("zenmux-builder".into()),
                model: "baidu/ernie-5.5-flash-preview".into(),
                ..RouterCandidateDto::default()
            }],
            ..RouterRouteDto::default()
        };
        let cfg = RouterConfigDto {
            routes: vec![saved, auto_route],
            ..RouterConfigDto::default()
        };
        let legacy = router_config_to_legacy_settings(&serde_json::json!({}), &cfg);
        assert_eq!(legacy["routes"][0]["decision"], decision_cfg);
        assert!(legacy["routes"][0].get("auto_discovered").is_none());
        assert_eq!(legacy["routes"][1]["auto_discovered"], true);
        assert_eq!(legacy["routes"][0]["candidates"][0]["id"], "sonnet-default");
        assert_eq!(
            legacy["routes"][0]["candidates"][0]["description"],
            "General coding"
        );
        assert_eq!(
            legacy["routes"][0]["candidates"][0]["supports_images"],
            false
        );
        assert!(
            legacy["routes"][1]["candidates"][0]
                .get("supports_images")
                .is_none()
        );
        let parsed = crate::hub::router_routes_from_settings(&legacy);
        assert_eq!(parsed[0].candidates[0].supports_images, Some(false));
        assert_eq!(parsed[1].candidates[0].supports_images, None);
    }
}

#[cfg(test)]
mod visual_tests {
    use super::*;
    use gpui_kit::{ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px};

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn scroll(cx: &mut VisualTestContext, x: f32, y: f32, dy: f32) {
        cx.simulate_event(ScrollEvent {
            position: point(px(x), px(y)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        draw(cx);
    }

    struct SheetHostHarness {
        inner: Entity<ProviderModelsSheetView>,
    }

    impl Render for SheetHostHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            // Mirrors `gpui_component::Sheet` body wrapper (`520px` wide scrollable panel).
            div()
                .w(px(520.))
                .h_full()
                .min_h_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(
                    div()
                        .flex_1()
                        .min_h_0()
                        .w_full()
                        .flex()
                        .flex_col()
                        .overflow_y_scrollbar()
                        .id("test-sheet-outer-body")
                        .p(px(16.))
                        .child(self.inner.clone()),
                )
        }
    }

    /// Regression test for the 100+ ZenMux models scroll-collapse bug:
    /// `ProviderModelsSheetView` with 120 models must scroll on `ScrollEvent` all the way to row #119.
    #[core::prelude::v1::test]
    fn visual_provider_models_sheet_scrolls_120_models_to_row_119() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let (tx, _rx) = unbounded_channel();
                let shell = cx.new(|_| ShellView::new(PageId::Providers, ThemeMode::Light, false));
                let models: Vec<ProviderModelItem> = (0..120)
                    .map(|i| ProviderModelItem {
                        id: format!("zenmux/model-{i:03}"),
                        name: format!("ZenMux Model {i:03}"),
                        enabled: true,
                        ..ProviderModelItem::default()
                    })
                    .collect();
                let enabled_set: BTreeSet<String> = models.iter().map(|m| m.id.clone()).collect();
                let initial_enabled = enabled_set.clone();

                let (_, cx) = cx.add_window_view(move |window, cx| {
                    let search_input =
                        cx.new(|cx| InputState::new(window, cx).placeholder("搜索模型名称…"));
                    let inner = cx.new(|cx| {
                        let search_sub = cx.subscribe_in(
                            &search_input,
                            window,
                            |_, _, event: &InputEvent, _, cx| {
                                if matches!(event, InputEvent::Change) {
                                    cx.notify();
                                }
                            },
                        );
                        let shell_sub = cx.observe(&shell, |_, _, cx| cx.notify());
                        ProviderModelsSheetView {
                            tx,
                            shell,
                            _shell_sub: shell_sub,
                            plugin_id: "provider-zenmux".into(),
                            provider_id: "zenmux-builder".into(),
                            provider_name: "ZenMux Builder Plan".into(),
                            models,
                            enabled_set,
                            initial_enabled,
                            initial_mode: "all".into(),
                            prefer_allowlist: false,
                            filter_tab: 0,
                            search_input,
                            _search_sub: search_sub,
                            sheet_anim_id: SharedString::from("test-pm-sheet-120"),
                        }
                    });
                    SheetHostHarness { inner }
                });
                let cx: &mut VisualTestContext = cx;
                draw(cx);

                let row0_before = cx
                    .debug_bounds("provider-model-row-0")
                    .expect("provider-model-row-0 must be laid out");
                let row119_before = cx
                    .debug_bounds("provider-model-row-119")
                    .expect("provider-model-row-119 must be laid out");
                assert!(
                    row119_before.origin.y > row0_before.origin.y + px(4000.),
                    "120 model rows must not shrink-collapse: row0={row0_before:?} row119={row119_before:?}"
                );

                // Pointer inside the 430px model scroll viewport (away from right scrollbar overlay).
                let sx: f32 = (row0_before.origin.x + px(120.)).into();
                let sy: f32 = (row0_before.origin.y + px(120.)).into();
                scroll(cx, sx, sy, -300.);

                let row0_after_step = cx
                    .debug_bounds("provider-model-row-0")
                    .expect("provider-model-row-0 after scroll");
                assert!(
                    row0_after_step.origin.y < row0_before.origin.y,
                    "ProviderModelsSheetView must scroll on ScrollEvent: before={:?} after={:?}",
                    row0_before.origin.y,
                    row0_after_step.origin.y
                );

                // Scroll down to reach row #119 inside the 430px viewport.
                for _ in 0..20 {
                    scroll(cx, sx, sy, -400.);
                }
                let row119_after = cx
                    .debug_bounds("provider-model-row-119")
                    .expect("provider-model-row-119 after scrolling to bottom");
                let viewport_bottom = row0_before.origin.y + px(430.);
                assert!(
                    row119_after.origin.y < viewport_bottom
                        && row119_after.origin.y >= row0_before.origin.y,
                    "row #119 must scroll cleanly into the 430px viewport: row119={row119_after:?} viewport=[{:?}, {:?}]",
                    row0_before.origin.y,
                    viewport_bottom
                );

                drop(exec);
            },
            None,
        );
    }

    /// Verify `bounded_scroll_box` caps tall model lists (184 items) at `max_h` and scrolls to the last item.
    #[core::prelude::v1::test]
    fn visual_bounded_scroll_box_caps_and_scrolls_184_items() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                struct BoundedProbe;
                impl Render for BoundedProbe {
                    fn render(
                        &mut self,
                        _window: &mut Window,
                        _cx: &mut Context<Self>,
                    ) -> impl IntoElement {
                        let mut rows = div().flex_shrink_0().w_full().flex().flex_col().gap(px(2.));
                        for ix in 0..184 {
                            rows = rows.child(
                                div()
                                    .flex_shrink_0()
                                    .h(px(30.))
                                    .debug_selector(move || format!("bounded-item-{ix}")),
                            );
                        }
                        div()
                            .size_full()
                            .p(px(16.))
                            .flex()
                            .flex_col()
                            .gap(px(10.))
                            .child(div().h(px(36.)).flex_shrink_0())
                            .child(bounded_scroll_box("test-bounded-184", 180.).child(rows))
                    }
                }

                let (_, cx) = cx.add_window_view(|_, _| BoundedProbe);
                let cx: &mut VisualTestContext = cx;
                draw(cx);

                let first = cx
                    .debug_bounds("bounded-item-0")
                    .expect("bounded-item-0 present");
                let last_before = cx
                    .debug_bounds("bounded-item-183")
                    .expect("bounded-item-183 present");
                assert!(
                    last_before.origin.y > first.origin.y + px(4000.),
                    "184 items must keep full natural height inside bounded_scroll_box"
                );

                let sx: f32 = (first.origin.x + px(80.)).into();
                let sy: f32 = (first.origin.y + px(60.)).into();
                for _ in 0..25 {
                    scroll(cx, sx, sy, -300.);
                }
                let first_after = cx
                    .debug_bounds("bounded-item-0")
                    .expect("bounded-item-0 after scroll");
                let last_after = cx
                    .debug_bounds("bounded-item-183")
                    .expect("bounded-item-183 after scroll");
                assert!(
                    first_after.origin.y < first.origin.y,
                    "bounded_scroll_box must scroll upward on ScrollEvent: before={first:?} after={first_after:?}"
                );
                assert!(
                    last_after.origin.y < first.origin.y + px(185.)
                        && last_after.origin.y >= first.origin.y,
                    "bounded_scroll_box must scroll down to item #183: last={last_after:?} top={:?}",
                    first.origin.y
                );

                drop(exec);
            },
            None,
        );
    }
}
