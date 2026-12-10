//! Pure data models and helpers for `模型供应商` brand grouping, custom endpoints, model capability
//! classification, and `路由与转发` route/alias transforms.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use zenpie_api::{
    KeyPoolSpec, PluginUiDescribe, PoolKeyStatus, PoolStatus, ProviderCapabilityInfo,
    ProviderDescriptorInfo, ProviderModelItem, ProviderModelsEntry, ProviderQuotaResponse,
};

use crate::hub::{ProviderStdInstance, provider_std_instances};
use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
use crate::ui::key_sheet::{primary_pools_for_plugin, resolve_extra_pools};
use crate::ui::state::LiveMatrix;

pub(super) fn auth_supports_api_key(auth: &[String]) -> bool {
    auth.is_empty() || auth.iter().any(|m| m == "api_key")
}

pub(super) fn login_methods(auth: &[String]) -> Vec<String> {
    auth.iter()
        .filter(|m| m.as_str() != "api_key")
        .cloned()
        .collect()
}

pub(super) fn live_installed_plugins(live: &LiveMatrix) -> &[InstalledPluginRow] {
    live.local_plugins
        .as_ref()
        .map_or(&[], |lp| lp.installed.as_slice())
}

/// Resolve unified `ProviderCapabilityInfo` list including user-defined custom endpoints from
/// `provider-std` (or whichever active plugin declares `supports_custom_instances`).
pub(super) fn effective_provider_capabilities(live: &LiveMatrix) -> Vec<ProviderCapabilityInfo> {
    let mut base: Vec<ProviderCapabilityInfo> = if !live.provider_capabilities.is_empty() {
        live.provider_capabilities.clone()
    } else {
        live.providers
            .iter()
            .map(|d| ProviderCapabilityInfo {
                plugin_id: d.plugin_id.clone(),
                plugin_name: d.plugin_name.clone(),
                provider_id: d.provider_id.clone(),
                name: d.name.clone(),
                auth: d.auth.clone(),
                quota_supported: d.quota_supported,
                quota_pool: d.quota_pool.clone(),
                protocols: Vec::new(),
                supports_custom_instances: d.plugin_id == "provider-std",
                default_base_url: None,
                extra_pools: Vec::new(),
            })
            .collect()
    };

    if let Some(custom_pid) =
        custom_instances_plugin_id(&base, &live.providers, live_installed_plugins(live))
    {
        for inst in custom_std_instances(&live.provider_std_settings) {
            let already_listed = base
                .iter()
                .any(|c| c.plugin_id == custom_pid && c.provider_id == inst.id);
            if !already_listed {
                base.push(ProviderCapabilityInfo {
                    plugin_id: custom_pid.clone(),
                    plugin_name: "自定义接口".into(),
                    provider_id: inst.id.clone(),
                    name: inst.label.clone(),
                    auth: vec!["api_key".into()],
                    protocols: vec![inst.protocol.clone()],
                    supports_custom_instances: true,
                    default_base_url: (!inst.base_url.is_empty()).then_some(inst.base_url),
                    ..ProviderCapabilityInfo::default()
                });
            }
        }
    }
    base
}

/// Return non-builtin user-defined custom endpoints from `provider-std` settings.
pub(super) fn custom_std_instances(settings: &Value) -> Vec<ProviderStdInstance> {
    provider_std_instances(settings)
        .into_iter()
        .filter(|inst| !inst.is_builtin_default())
        .collect()
}

/// Resolve the plugin ID supporting user-defined custom endpoints via `supports_custom_instances`.
pub(super) fn custom_instances_plugin_id(
    caps: &[ProviderCapabilityInfo],
    providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
) -> Option<String> {
    if let Some(cap) = caps.iter().find(|c| c.supports_custom_instances) {
        return Some(cap.plugin_id.clone());
    }
    if caps.is_empty()
        && (providers.iter().any(|pr| pr.plugin_id == "provider-std")
            || installed
                .iter()
                .any(|pl| pl.id == "provider-std" && (pl.active || pl.enabled)))
    {
        return Some("provider-std".to_string());
    }
    None
}

pub(super) fn is_model_provider_plugin(
    providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
    plugin_id: &str,
) -> bool {
    if plugin_id.starts_with("mcp")
        || plugin_id.starts_with("skills")
        || plugin_id.starts_with("agent")
        || plugin_id.starts_with("router")
        || plugin_id.starts_with("protocol")
    {
        return false;
    }
    if providers.iter().any(|p| p.plugin_id == plugin_id) {
        return true;
    }
    if let Some(row) = installed.iter().find(|p| p.id == plugin_id) {
        return row.slots.iter().any(|s| s == "provider");
    }
    true
}

pub(super) fn pool_health_status(keys: &[PoolKeyStatus]) -> (Status, usize) {
    let healthy = keys.iter().filter(|k| k.health == "healthy").count();
    let has_warn = keys
        .iter()
        .any(|k| matches!(k.health.as_str(), "cooldown" | "half_open"));
    let status = if keys.is_empty() {
        Status::Idle
    } else if healthy > 0 {
        Status::Ok
    } else if has_warn {
        Status::Warn
    } else {
        Status::Error
    };
    (status, healthy)
}

fn status_sort_rank(status: Status) -> u8 {
    match status {
        Status::Ok => 0,
        Status::Warn => 1,
        Status::Error => 2,
        Status::Idle => 3,
    }
}

/// Level-2 provider plan/region variant inside a [`ProviderBrandGroup`].
#[derive(Debug, Clone)]
pub(super) struct ProviderVariantRow {
    pub(super) cap: ProviderCapabilityInfo,
    pub(super) plan_title: String,
    pub(super) region_badge: Option<String>,
    pub(super) status: Status,
    pub(super) key_count: usize,
    pub(super) healthy_keys: usize,
    pub(super) enabled_models: usize,
    pub(super) total_models: usize,
}

/// Level-1 provider brand family aggregating related region/billing plan variants and extra keys.
#[derive(Debug, Clone)]
pub(super) struct ProviderBrandGroup {
    pub(super) key: String,
    pub(super) plugin_id: String,
    pub(super) title: String,
    pub(super) is_custom_endpoint: bool,
    pub(super) custom_instance: Option<ProviderStdInstance>,
    pub(super) variants: Vec<ProviderVariantRow>,
    pub(super) extra_pools: Vec<KeyPoolSpec>,
    pub(super) connected_variants: usize,
    pub(super) total_variants: usize,
    pub(super) enabled_models: usize,
    pub(super) total_models: usize,
    pub(super) healthy_keys: usize,
    pub(super) total_keys: usize,
    pub(super) status: Status,
    pub(super) matched_model_count: usize,
}

pub(super) fn provider_group_key(cap: &ProviderCapabilityInfo) -> String {
    if cap.supports_custom_instances || cap.plugin_id == "provider-std" {
        format!("{}::{}", cap.plugin_id, cap.provider_id)
    } else {
        cap.plugin_id.clone()
    }
}

fn split_trailing_paren(name: &str) -> (&str, Option<&str>) {
    let trimmed = name.trim();
    if let Some(rest) = trimmed.strip_suffix(')')
        && let Some((head, inner)) = rest.rsplit_once('(')
    {
        let h = head.trim();
        let i = inner.trim();
        if !h.is_empty() && !i.is_empty() {
            return (h, Some(i));
        }
    }
    if let Some(rest) = trimmed.strip_suffix('）')
        && let Some((head, inner)) = rest.rsplit_once('（')
    {
        let h = head.trim();
        let i = inner.trim();
        if !h.is_empty() && !i.is_empty() {
            return (h, Some(i));
        }
    }
    (trimmed, None)
}

fn is_raw_ascii_slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub(super) fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let head = s.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then(|| s.get(prefix.len()..))
        .flatten()
}

pub(super) fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let start = s.len().checked_sub(suffix.len())?;
    let tail = s.get(start..)?;
    tail.eq_ignore_ascii_case(suffix)
        .then(|| s.get(..start))
        .flatten()
}

fn clean_plugin_brand_name(plugin_id: &str, plugin_name: &str) -> Option<String> {
    let mut s = plugin_name.trim();
    if s.is_empty() || s.eq_ignore_ascii_case(plugin_id) {
        return None;
    }
    if let Some(rest) = strip_prefix_ci(s, "ZenPie ") {
        s = rest.trim();
    }
    for suffix in [" Provider", " Plugin", " 供应商", " 插件"] {
        if let Some(rest) = strip_suffix_ci(s, suffix) {
            s = rest.trim();
        }
    }
    (!s.is_empty() && !s.eq_ignore_ascii_case(plugin_id)).then(|| s.to_string())
}

fn humanize_slug(raw: &str) -> String {
    let stem = raw
        .trim()
        .strip_prefix("provider-")
        .unwrap_or_else(|| raw.trim());
    let words: Vec<String> = stem
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| {
            let mut chars = w.chars();
            match chars.next() {
                Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
                None => String::new(),
            }
        })
        .collect();
    if words.is_empty() {
        raw.trim().to_string()
    } else {
        words.join(" ")
    }
}

fn longest_common_word_prefix(bases: &[&str]) -> String {
    let Some((first, rest)) = bases.split_first() else {
        return String::new();
    };
    let first_words: Vec<&str> = first.split_whitespace().collect();
    let mut matched = first_words.len();
    for other in rest {
        let other_words: Vec<&str> = other.split_whitespace().collect();
        let mut common = 0usize;
        while common < matched
            && common < other_words.len()
            && first_words[common].eq_ignore_ascii_case(other_words[common])
        {
            common += 1;
        }
        matched = common;
        if matched == 0 {
            break;
        }
    }
    first_words[..matched].join(" ")
}

fn shared_family_title(bases: &[&str]) -> Option<(String, String)> {
    if bases.len() < 2 {
        return None;
    }
    let tokenized: Vec<Vec<&str>> = bases
        .iter()
        .map(|b| b.split_whitespace().collect())
        .collect();
    if tokenized.iter().any(|w| w.len() < 2) {
        return None;
    }
    let shared = tokenized[0][1];
    if shared.len() < 2 || !tokenized.iter().all(|w| w[1].eq_ignore_ascii_case(shared)) {
        return None;
    }
    let mut distinct_firsts: Vec<&str> = Vec::new();
    for words in &tokenized {
        let first = words[0];
        if !distinct_firsts
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(first))
        {
            distinct_firsts.push(first);
        }
    }
    (2..=3).contains(&distinct_firsts.len()).then(|| {
        (
            format!("{} {shared}", distinct_firsts.join(" / ")),
            shared.to_string(),
        )
    })
}

fn derive_group_title(
    plugin_id: &str,
    plugin_name: &str,
    caps: &[&ProviderCapabilityInfo],
) -> (String, Option<String>) {
    if caps.len() == 1 {
        let cap = caps[0];
        let raw = cap.name.trim();
        let display = if raw.is_empty() {
            clean_plugin_brand_name(plugin_id, plugin_name)
                .filter(|s| !is_raw_ascii_slug(s))
                .unwrap_or_else(|| humanize_slug(&cap.provider_id))
        } else {
            split_trailing_paren(raw).0.to_string()
        };
        return (display, None);
    }

    let cleaned_plugin = clean_plugin_brand_name(plugin_id, plugin_name);
    let curated_plugin = cleaned_plugin.as_deref().filter(|s| !is_raw_ascii_slug(s));
    let bases: Vec<&str> = caps
        .iter()
        .map(|c| split_trailing_paren(c.name.trim()).0)
        .filter(|s| !s.is_empty())
        .collect();

    if let Some((combined, shared_tok)) = shared_family_title(&bases) {
        if let Some(pl) = curated_plugin
            && (pl.contains('/') || !pl.is_ascii())
        {
            return (pl.to_string(), Some(shared_tok));
        }
        return (combined, Some(shared_tok));
    }

    let common_prefix = longest_common_word_prefix(&bases);
    if !common_prefix.is_empty() {
        if let Some(pl) = curated_plugin
            && (!pl.is_ascii() || pl.len() > common_prefix.len())
            && pl
                .to_ascii_lowercase()
                .contains(&common_prefix.to_ascii_lowercase())
        {
            return (pl.to_string(), None);
        }
        return (common_prefix, None);
    }

    if let Some(pl) = curated_plugin {
        return (pl.to_string(), None);
    }
    if let Some(pl) = cleaned_plugin {
        return (humanize_slug(&pl), None);
    }
    (humanize_slug(plugin_id), None)
}

fn strip_prefix_word_ci<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    let rest = strip_prefix_ci(text, prefix)?;
    (rest.is_empty()
        || rest.starts_with(char::is_whitespace)
        || rest.starts_with('-')
        || rest.starts_with('·')
        || rest.starts_with(':')
        || !prefix.is_ascii())
    .then_some(rest)
}

fn derive_variant_labels(
    cap: &ProviderCapabilityInfo,
    group_title: &str,
    shared_family_token: Option<&str>,
    is_single_variant: bool,
) -> (String, Option<String>) {
    let raw_name = if cap.name.trim().is_empty() {
        cap.provider_id.as_str()
    } else {
        cap.name.trim()
    };
    let (base, paren) = split_trailing_paren(raw_name);
    if is_single_variant {
        return (base.to_string(), paren.map(str::to_string));
    }

    if let Some(shared) = shared_family_token {
        let words: Vec<&str> = base.split_whitespace().collect();
        if words.len() >= 2 && words[1].eq_ignore_ascii_case(shared) {
            let sub_brand = words[0];
            let remainder = words[2..].join(" ");
            let region = match paren {
                Some(p) => {
                    if p.contains('·')
                        || p.to_ascii_lowercase()
                            .contains(&sub_brand.to_ascii_lowercase())
                    {
                        Some(p.to_string())
                    } else {
                        Some(format!("{p} · {sub_brand}"))
                    }
                }
                None => Some(sub_brand.to_string()),
            };
            if !remainder.is_empty() {
                return (remainder, region);
            }
            return (region.unwrap_or_else(|| base.to_string()), None);
        }
    }

    if let Some(rest) = strip_prefix_word_ci(base, group_title) {
        let remainder = rest
            .trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '-' | '·' | ':'))
            .trim();
        if !remainder.is_empty() {
            return (remainder.to_string(), paren.map(str::to_string));
        }
        if let Some(p) = paren {
            return (p.to_string(), None);
        }
    }

    (base.to_string(), paren.map(str::to_string))
}

pub(super) fn provider_matches_search(
    cap: &ProviderCapabilityInfo,
    models_entry: Option<&ProviderModelsEntry>,
    query: &str,
) -> (bool, Vec<String>) {
    let q = query.trim().to_ascii_lowercase();
    if q.is_empty() {
        return (true, Vec::new());
    }
    let meta_hit = cap.name.to_ascii_lowercase().contains(&q)
        || cap.provider_id.to_ascii_lowercase().contains(&q)
        || cap.plugin_id.to_ascii_lowercase().contains(&q)
        || cap.plugin_name.to_ascii_lowercase().contains(&q);
    let matched_models: Vec<String> = models_entry
        .map(|entry| {
            entry
                .models
                .iter()
                .filter(|m| {
                    m.id.to_ascii_lowercase().contains(&q)
                        || m.name.to_ascii_lowercase().contains(&q)
                })
                .map(|m| m.id.clone())
                .collect()
        })
        .unwrap_or_default();
    (meta_hit || !matched_models.is_empty(), matched_models)
}

/// Input view into live provider state for [`build_provider_groups`].
pub(super) struct ProviderGroupContext<'a> {
    pub(super) caps: &'a [ProviderCapabilityInfo],
    pub(super) keypools: &'a [PoolStatus],
    pub(super) provider_models: &'a [ProviderModelsEntry],
    pub(super) plugin_ui_cache: &'a BTreeMap<String, PluginUiDescribe>,
    pub(super) provider_quotas: Option<&'a ProviderQuotaResponse>,
    pub(super) provider_std_settings: &'a Value,
    pub(super) search_query: &'a str,
}

/// Build sorted two-level [`ProviderBrandGroup`] entries from live capabilities, saved keys,
/// model catalogs, `zenpie-decl` schemas, and custom endpoints.
pub(super) fn build_provider_groups(ctx: &ProviderGroupContext<'_>) -> Vec<ProviderBrandGroup> {
    let q = ctx.search_query.trim().to_ascii_lowercase();
    let custom_map: BTreeMap<String, ProviderStdInstance> =
        custom_std_instances(ctx.provider_std_settings)
            .into_iter()
            .map(|inst| (inst.id.clone(), inst))
            .collect();

    let mut bucket_order: Vec<String> = Vec::new();
    let mut buckets: BTreeMap<String, Vec<&ProviderCapabilityInfo>> = BTreeMap::new();
    for cap in ctx.caps {
        let key = provider_group_key(cap);
        if !buckets.contains_key(&key) {
            bucket_order.push(key.clone());
        }
        buckets.entry(key).or_default().push(cap);
    }

    let mut groups: Vec<ProviderBrandGroup> = Vec::new();
    for key in bucket_order {
        let Some(raw_caps) = buckets.get(&key) else {
            continue;
        };
        let Some(first_cap) = raw_caps.first() else {
            continue;
        };
        let plugin_id = first_cap.plugin_id.clone();
        let custom_instance = if first_cap.supports_custom_instances || plugin_id == "provider-std"
        {
            custom_map.get(&first_cap.provider_id).cloned()
        } else {
            None
        };
        let is_custom_endpoint = custom_instance.is_some();

        let (title, shared_token) = if let Some(inst) = &custom_instance {
            (inst.label.clone(), None)
        } else {
            derive_group_title(&plugin_id, &first_cap.plugin_name, raw_caps)
        };
        let is_single = raw_caps.len() == 1;

        let primary_pools =
            primary_pools_for_plugin(ctx.caps, &[], ctx.provider_std_settings, &plugin_id);
        let plugin_ui = ctx.plugin_ui_cache.get(&plugin_id);
        let mut extra_pools: Vec<KeyPoolSpec> = Vec::new();
        let mut seen_extra: BTreeSet<String> = BTreeSet::new();
        if !is_custom_endpoint {
            for cap in raw_caps {
                for spec in resolve_extra_pools(
                    cap,
                    &primary_pools,
                    plugin_ui,
                    ctx.provider_quotas,
                    ctx.keypools,
                ) {
                    if seen_extra.insert(spec.pool.clone()) {
                        extra_pools.push(spec);
                    }
                }
            }
        }

        let group_meta_hit = !q.is_empty()
            && (title.to_ascii_lowercase().contains(&q)
                || plugin_id.to_ascii_lowercase().contains(&q)
                || custom_instance
                    .as_ref()
                    .is_some_and(|i| i.base_url.to_ascii_lowercase().contains(&q))
                || extra_pools.iter().any(|ep| {
                    ep.pool.to_ascii_lowercase().contains(&q)
                        || ep.label.to_ascii_lowercase().contains(&q)
                }));

        let mut variants: Vec<ProviderVariantRow> = Vec::new();
        let mut matched_models_union: BTreeSet<String> = BTreeSet::new();
        for cap in raw_caps {
            let entry = ctx
                .provider_models
                .iter()
                .find(|e| e.plugin_id == cap.plugin_id && e.provider_id == cap.provider_id);
            let (plan_title, region_badge) =
                derive_variant_labels(cap, &title, shared_token.as_deref(), is_single);
            let (base_hit, hit_models) = provider_matches_search(cap, entry, ctx.search_query);
            let label_hit = !q.is_empty()
                && (plan_title.to_ascii_lowercase().contains(&q)
                    || region_badge
                        .as_deref()
                        .is_some_and(|r| r.to_ascii_lowercase().contains(&q)));
            if !q.is_empty() && !group_meta_hit && !base_hit && !label_hit {
                continue;
            }
            for mid in &hit_models {
                matched_models_union.insert(mid.clone());
            }

            let keys: &[PoolKeyStatus] = ctx
                .keypools
                .iter()
                .find(|kp| kp.plugin == cap.plugin_id && kp.pool == cap.provider_id)
                .map_or(&[], |kp| kp.keys.as_slice());
            let (status, healthy_keys) = pool_health_status(keys);
            let total_models = entry.map_or(0, |e| e.models.len());
            let enabled_models = entry.map_or(0, |e| e.models.iter().filter(|m| m.enabled).count());

            variants.push(ProviderVariantRow {
                cap: (*cap).clone(),
                plan_title,
                region_badge,
                status,
                key_count: keys.len(),
                healthy_keys,
                enabled_models,
                total_models,
            });
        }

        if variants.is_empty() {
            continue;
        }

        variants.sort_by(|a, b| {
            (a.key_count == 0)
                .cmp(&(b.key_count == 0))
                .then_with(|| status_sort_rank(a.status).cmp(&status_sort_rank(b.status)))
                .then_with(|| a.region_badge.cmp(&b.region_badge))
                .then_with(|| {
                    a.plan_title
                        .to_ascii_lowercase()
                        .cmp(&b.plan_title.to_ascii_lowercase())
                })
                .then_with(|| a.cap.provider_id.cmp(&b.cap.provider_id))
        });

        let connected_variants = variants.iter().filter(|v| v.key_count > 0).count();
        let total_variants = variants.len();
        let enabled_models: usize = variants.iter().map(|v| v.enabled_models).sum();
        let total_models: usize = variants.iter().map(|v| v.total_models).sum();
        let healthy_keys: usize = variants.iter().map(|v| v.healthy_keys).sum();
        let total_keys: usize = variants.iter().map(|v| v.key_count).sum();

        let status = if connected_variants == 0 {
            Status::Idle
        } else if variants.iter().any(|v| v.status == Status::Ok) {
            Status::Ok
        } else if variants.iter().any(|v| v.status == Status::Warn) {
            Status::Warn
        } else {
            Status::Error
        };

        groups.push(ProviderBrandGroup {
            key,
            plugin_id,
            title,
            is_custom_endpoint,
            custom_instance,
            variants,
            extra_pools,
            connected_variants,
            total_variants,
            enabled_models,
            total_models,
            healthy_keys,
            total_keys,
            status,
            matched_model_count: matched_models_union.len(),
        });
    }

    groups.sort_by(|a, b| {
        (a.connected_variants == 0)
            .cmp(&(b.connected_variants == 0))
            .then_with(|| status_sort_rank(a.status).cmp(&status_sort_rank(b.status)))
            .then_with(|| a.is_custom_endpoint.cmp(&b.is_custom_endpoint))
            .then_with(|| {
                a.title
                    .to_ascii_lowercase()
                    .cmp(&b.title.to_ascii_lowercase())
            })
            .then_with(|| a.key.cmp(&b.key))
    });

    groups
}

pub(super) fn resolve_selected_group_key<'a>(
    selected: Option<&'a str>,
    groups: &'a [ProviderBrandGroup],
) -> Option<&'a str> {
    if let Some(sel) = selected {
        if let Some(g) = groups.iter().find(|g| g.key == sel) {
            return Some(g.key.as_str());
        }
        if let Some(g) = groups.iter().find(|g| {
            g.plugin_id == sel
                || g.variants
                    .iter()
                    .any(|v| v.cap.provider_id == sel || v.cap.plugin_id == sel)
        }) {
            return Some(g.key.as_str());
        }
    }
    groups.first().map(|g| g.key.as_str())
}

// =========================================================================
// Model capability classification (`全部 | 已启用 | 深度思考 | 视觉理解 | 联网搜索`)
// =========================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ModelCapabilityFilter {
    #[default]
    All,
    Enabled,
    Reasoning,
    Vision,
    WebSearch,
}

impl ModelCapabilityFilter {
    pub(super) const ALL: [Self; 5] = [
        Self::All,
        Self::Enabled,
        Self::Reasoning,
        Self::Vision,
        Self::WebSearch,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Enabled => "已启用",
            Self::Reasoning => "深度思考",
            Self::Vision => "视觉理解",
            Self::WebSearch => "联网搜索",
        }
    }
}

fn cap_bool(caps: Option<&Value>, keys: &[&str]) -> Option<bool> {
    let obj = caps?.as_object()?;
    for &k in keys {
        if let Some(v) = obj.get(k).and_then(Value::as_bool) {
            return Some(v);
        }
    }
    None
}

fn cap_array_contains(caps: Option<&Value>, array_keys: &[&str], needle: &str) -> bool {
    let Some(obj) = caps.and_then(Value::as_object) else {
        return false;
    };
    for &ak in array_keys {
        if let Some(arr) = obj.get(ak).and_then(Value::as_array)
            && arr.iter().any(|v| {
                v.as_str()
                    .is_some_and(|s| s.to_ascii_lowercase().contains(needle))
            })
        {
            return true;
        }
    }
    false
}

pub(super) fn model_has_reasoning(m: &ProviderModelItem) -> bool {
    if !m.reasoning_efforts.is_empty() {
        return true;
    }
    if let Some(v) = cap_bool(m.capabilities.as_ref(), &["reasoning", "thinking"]) {
        return v;
    }
    let id = m.id.to_ascii_lowercase();
    id.contains("reasoner")
        || id.contains("thinking")
        || id.contains("-r1")
        || id.starts_with("o1")
        || id.starts_with("o3")
        || id.starts_with("o4")
        || id.contains("/o1")
        || id.contains("/o3")
        || id.contains("/o4")
        || id.contains("qwq")
}

pub(super) fn model_has_vision(m: &ProviderModelItem) -> bool {
    if let Some(v) = cap_bool(
        m.capabilities.as_ref(),
        &["vision", "images", "image", "multimodal"],
    ) {
        return v;
    }
    if cap_array_contains(
        m.capabilities.as_ref(),
        &["input_modalities", "modalities"],
        "image",
    ) {
        return true;
    }
    let id = m.id.to_ascii_lowercase();
    id.contains("vision")
        || id.contains("-vl")
        || id.contains("4v")
        || id.contains("gpt-4o")
        || id.contains("gpt-4.1")
        || id.contains("gpt-5")
        || id.contains("claude-3")
        || id.contains("claude-sonnet-4")
        || id.contains("claude-opus-4")
        || id.contains("gemini-")
        || id.contains("pixtral")
        || id.contains("qvq")
}

pub(super) fn model_has_web_search(m: &ProviderModelItem) -> bool {
    if let Some(v) = cap_bool(
        m.capabilities.as_ref(),
        &["web_search", "search", "grounding"],
    ) {
        return v;
    }
    let id = m.id.to_ascii_lowercase();
    id.contains("search") || id.contains("sonar") || id.contains("perplexity")
}

/// Pick recommended flagship / non-snapshot chat models when user clicks `仅推荐`.
pub(super) fn recommended_model_ids(models: &[ProviderModelItem]) -> BTreeSet<String> {
    let is_non_chat = |m: &ProviderModelItem| {
        let id = m.id.to_ascii_lowercase();
        id.contains("embed")
            || id.contains("rerank")
            || id.contains("whisper")
            || id.contains("tts")
            || id.contains("moderation")
            || (!m.protocols.is_empty()
                && m.protocols.iter().all(|p| {
                    matches!(
                        p.as_str(),
                        "embeddings" | "rerank" | "systemone" | "openai_embeddings"
                    )
                }))
    };
    let is_dated_snapshot = |id: &str| {
        let lower = id.to_ascii_lowercase();
        lower.contains("-2023")
            || lower.contains("-2024")
            || lower.contains("-0314")
            || lower.contains("-0613")
            || lower.contains("-1106")
            || lower.contains("-0125")
    };

    let chat_candidates: Vec<&ProviderModelItem> =
        models.iter().filter(|m| !is_non_chat(m)).collect();
    let clean: Vec<String> = chat_candidates
        .iter()
        .filter(|m| !is_dated_snapshot(&m.id))
        .take(24)
        .map(|m| m.id.clone())
        .collect();
    if !clean.is_empty() {
        clean.into_iter().collect()
    } else {
        chat_candidates
            .into_iter()
            .take(16)
            .map(|m| m.id.clone())
            .collect()
    }
}
