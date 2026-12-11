//! Shared provider secret-pool discovery helpers (pure Rust) and Phase 0 CPUI modal stubs.
//!
//! Phase 1 (`cpui-models` / `cpui-matrix`) will restore the interactive key/MCP sheets from
//! `git show main:crates/zenpie-desktop/src/ui/key_sheet.rs`.

mod mcp_sheets;
pub(in crate::ui) mod secret_modal;

use std::collections::BTreeSet;

use serde_json::Value;
use zenpie_api::{
    KeyPoolSpec, PluginUiDescribe, PoolStatus, ProviderCapabilityInfo, ProviderDescriptorInfo,
    ProviderQuotaResponse,
};
use zenpie_decl::{DeclNode, FieldKind};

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

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn resolves_extra_pools_from_legacy_decl_nodes() {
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
    }
}
