//! Slimmed shared single-key add/edit sheet & generic provider secret-pool / model-format helpers.
//!
//! Multi-thousand-line provider key/model and router modals have been retired in favor of inline
//! workspaces under `ui/models/*`, while preserving shared single-key & MCP/Search helpers called
//! across `ui/matrix*`, `ui/plugins*`, and `ui/usage*`.

mod mcp_sheets;
mod secret_modal;

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::Value;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_api::{
    KeyPoolSpec, PluginUiDescribe, PoolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderQuotaResponse,
};
use zenpie_decl::{DeclNode, FieldKind};

use super::components::{scaled_rem, weight};
use crate::hub::{Request, Response};
use crate::session::Command;

pub(in crate::ui) use mcp_sheets::{open_edit_mcp_server_sheet, open_search_source_sheet};
pub(in crate::ui) use secret_modal::{
    compute_model_selection_request, format_context_tokens, format_protocol_name,
    format_protocols_line, format_reasoning_summary, open_add_key_sheet, open_edit_key_sheet,
    secret_placeholder_for_prefixes,
};

static SHEET_ANIM_SEQ: AtomicU64 = AtomicU64::new(1);

pub(in crate::ui) fn next_sheet_anim_id(prefix: &str) -> SharedString {
    let seq = SHEET_ANIM_SEQ.fetch_add(1, Ordering::Relaxed);
    SharedString::from(format!("{prefix}-{seq}"))
}

pub(in crate::ui) fn send_hub_request<V: 'static>(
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

pub(in crate::ui) fn field_label(
    label: impl Into<SharedString>,
    hint: Option<&str>,
    cx: &App,
) -> Div {
    use gpui_kit::component::ActiveTheme;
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

pub(in crate::ui) fn sheet_error_box(err: &str, cx: &App) -> Div {
    use gpui_kit::component::ActiveTheme;
    div()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(cx.theme().danger.opacity(0.10))
        .text_size(scaled_rem(13.))
        .text_color(cx.theme().danger)
        .child(err.to_string())
}

pub(in crate::ui) fn sheet_ok_box(msg: &str, cx: &App) -> Div {
    use gpui_kit::component::ActiveTheme;
    div()
        .px(px(12.))
        .py(px(10.))
        .rounded(px(10.))
        .bg(cx.theme().success.opacity(0.10))
        .text_size(scaled_rem(13.))
        .text_color(cx.theme().success)
        .child(msg.to_string())
}

pub(in crate::ui) fn sheet_info_bar(msg: impl Into<SharedString>, cx: &App) -> Div {
    use gpui_kit::component::ActiveTheme;
    div()
        .px(px(12.))
        .py(px(9.))
        .rounded(px(10.))
        .bg(cx.theme().muted)
        .text_size(scaled_rem(13.))
        .text_color(cx.theme().muted_foreground)
        .child(msg.into())
}

// =========================================================================
// Generic provider secret-pool discovery & model formatting helpers
// =========================================================================

/// Derive effective extra secret pools for a provider without hardcoding any plugin ID.
pub(in crate::ui) fn effective_extra_pools(cap: &ProviderCapabilityInfo) -> Vec<KeyPoolSpec> {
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
            label: "用量与额度密钥".to_string(),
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
        } else if !ctx.section_title.trim().is_empty() {
            Some(ctx.section_title.trim().to_string())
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
            DeclNode::KeyValue { label, value } => {
                for pool in extract_plugin_pool_tokens(plugin_id, value) {
                    record_decl_node_pool_token(&ctx, &pool, label, value, seen, out);
                }
                for pool in extract_plugin_pool_tokens(plugin_id, label) {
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

    let mut merge_quota_pool = |qp_opt: Option<&str>| {
        if let Some(qp) = qp_opt.map(str::trim).filter(|q| !q.is_empty()) {
            if seen.insert(qp.to_string()) {
                out.push(KeyPoolSpec {
                    pool: qp.to_string(),
                    label: "用量与额度密钥".to_string(),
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
        let label = default_label_for_pool_purpose(purpose.as_deref(), pool_name);
        out.push(KeyPoolSpec {
            pool: pool_name.to_string(),
            label,
            description: Some("已保存的专用密钥".to_string()),
            purpose,
            optional: true,
            prefixes: Vec::new(),
            console_url: None,
        });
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
        let mut primary_pools = BTreeSet::new();
        primary_pools.insert("zenmux-builder".to_string());
        primary_pools.insert("zenmux-payg".to_string());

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
        let extras = resolve_extra_pools(&cap, &primary_pools, Some(&legacy_describe), None, &[]);
        assert_eq!(extras.len(), 1);
        assert_eq!(extras[0].pool, "zenmux-management");
        assert_eq!(extras[0].purpose.as_deref(), Some("quota"));

        assert_eq!(format_context_tokens(131_072), "128K");
        assert_eq!(format_context_tokens(1_048_576), "1M");
        assert_eq!(format_protocol_name("anthropic"), "Claude");

        let all: Vec<String> = (1..=10).map(|i| format!("m-{i}")).collect();
        let set_few: BTreeSet<String> = ["m-1".into(), "m-3".into()].into_iter().collect();
        let req = compute_model_selection_request("p", "prov", false, &all, &set_few);
        assert_eq!(req.mode, "allowlist");
        assert_eq!(req.enabled, vec!["m-1", "m-3"]);
    }
}
