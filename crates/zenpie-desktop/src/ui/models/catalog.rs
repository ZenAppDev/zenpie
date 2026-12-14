//! Pure data models and helpers for `模型供应商` brand grouping, custom endpoints, model capability
//! classification, and `路由与转发` route/alias transforms.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;
use zenpie_api::{
    KeyPoolSpec, PluginUiDescribe, PoolKeyStatus, PoolStatus, ProviderCapabilityInfo,
    ProviderDescriptorInfo, ProviderModelsEntry, ProviderQuotaResponse,
};

pub(super) use super::capabilities::{
    canonical_provider_protocol_key, push_unique_protocol, resolve_custom_instance_protocols,
};
use crate::hub::{
    CustomProviderPresetsMeta, ProviderStdInstance, describe_supports_custom_instances,
    provider_std_instances,
};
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
/// whichever active plugin declares `supports_custom_instances`.
pub(super) fn effective_provider_capabilities(live: &LiveMatrix) -> Vec<ProviderCapabilityInfo> {
    let installed = live_installed_plugins(live);
    let supports_custom_for = |pid: &str| {
        installed.iter().any(|pl| {
            pl.id == pid
                && pl
                    .capabilities
                    .get("supports_custom_instances")
                    .and_then(Value::as_bool)
                    == Some(true)
        }) || live
            .plugin_ui_cache
            .get(pid)
            .is_some_and(describe_supports_custom_instances)
            || live.custom_provider_presets_plugin.as_deref() == Some(pid)
    };
    let mut base: Vec<ProviderCapabilityInfo> = if !live.provider_capabilities.is_empty() {
        live.provider_capabilities.clone()
    } else {
        live.providers
            .iter()
            .map(|d| {
                let mut fallback_protos = Vec::new();
                if let Some(entry) = live
                    .provider_models
                    .providers
                    .iter()
                    .find(|e| e.plugin_id == d.plugin_id && e.provider_id == d.provider_id)
                {
                    for p in &entry.protocols {
                        push_unique_protocol(&mut fallback_protos, p);
                    }
                }
                if let Some(pref) = d.preferred_protocol.as_deref()
                    && !pref.trim().eq_ignore_ascii_case("auto")
                {
                    push_unique_protocol(&mut fallback_protos, pref);
                }
                ProviderCapabilityInfo {
                    plugin_id: d.plugin_id.clone(),
                    plugin_name: d.plugin_name.clone(),
                    provider_id: d.provider_id.clone(),
                    name: d.name.clone(),
                    auth: d.auth.clone(),
                    quota_supported: d.quota_supported,
                    quota_pool: d.quota_pool.clone(),
                    kind: d.kind.clone(),
                    brand_label: d.brand_label.clone(),
                    short_label: d.short_label.clone(),
                    aliases: d.aliases.clone(),
                    region: d.region.clone(),
                    plan: d.plan.clone(),
                    plan_label: d.plan_label.clone(),
                    key_prefixes: d.key_prefixes.clone(),
                    console_url: d.console_url.clone(),
                    auth_methods: d.auth_methods.clone(),
                    extra_pools: d.extra_pools.clone(),
                    supports_custom_endpoints: d.supports_custom_endpoints,
                    quota_exhausted_markers: d.quota_exhausted_markers.clone(),
                    preferred_protocol: d.preferred_protocol.clone(),
                    protocols: fallback_protos,
                    supports_custom_instances: supports_custom_for(&d.plugin_id),
                    default_base_url: None,
                }
            })
            .collect()
    };

    if let Some(custom_pid) = custom_instances_plugin_id(
        &base,
        &live.providers,
        installed,
        &live.plugin_ui_cache,
        live.custom_provider_presets_plugin.as_deref(),
    ) {
        let builtins = live
            .custom_provider_presets
            .as_ref()
            .map_or(&[][..], |m| m.builtins.as_slice());
        for inst in provider_std_instances(&live.provider_std_settings)
            .into_iter()
            .filter(|inst| !inst.is_builtin_default(builtins))
        {
            let models_protocols = live
                .provider_models
                .providers
                .iter()
                .find(|e| e.plugin_id == custom_pid && e.provider_id == inst.id)
                .map_or(&[][..], |e| e.protocols.as_slice());
            let resolved_protocols = resolve_custom_instance_protocols(
                &inst,
                &live.provider_std_settings,
                live.custom_provider_presets.as_ref(),
                models_protocols,
            );
            if let Some(existing) = base
                .iter_mut()
                .find(|c| c.plugin_id == custom_pid && c.provider_id == inst.id)
            {
                for p in &resolved_protocols {
                    push_unique_protocol(&mut existing.protocols, p);
                }
            } else {
                let preferred_protocol = live
                    .providers
                    .iter()
                    .find(|d| d.plugin_id == custom_pid && d.provider_id == inst.id)
                    .and_then(|d| d.preferred_protocol.clone());
                base.push(ProviderCapabilityInfo {
                    plugin_id: custom_pid.clone(),
                    plugin_name: "自定义接口".into(),
                    provider_id: inst.id.clone(),
                    name: inst.label.clone(),
                    auth: vec!["api_key".into()],
                    preferred_protocol,
                    protocols: resolved_protocols,
                    supports_custom_instances: true,
                    default_base_url: (!inst.base_url.is_empty()).then_some(inst.base_url),
                    ..ProviderCapabilityInfo::default()
                });
            }
        }
    }
    base
}

/// Return non-builtin user-defined custom endpoints from custom-instance provider settings.
pub(super) fn custom_std_instances(
    settings: &Value,
    caps: &[ProviderCapabilityInfo],
    presets: Option<&CustomProviderPresetsMeta>,
) -> Vec<ProviderStdInstance> {
    let builtins = presets.map(|m| m.builtins.as_slice()).unwrap_or(&[]);
    provider_std_instances(settings)
        .into_iter()
        .filter(|inst| {
            let is_cap_builtin = caps.iter().any(|c| {
                c.supports_custom_instances
                    && c.provider_id == inst.id
                    && c.default_base_url.as_deref().map(str::trim) == Some(inst.base_url.trim())
            });
            !is_cap_builtin && !inst.is_builtin_default(builtins)
        })
        .collect()
}

/// Resolve the plugin ID supporting user-defined custom endpoints via `supports_custom_instances`
/// or the `ui-decl#describe` `list_presets` action contract (needed when a custom-provider plugin
/// is active with zero configured endpoints so `list-providers` returns `[]`).
pub(super) fn custom_instances_plugin_id(
    caps: &[ProviderCapabilityInfo],
    _providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
    plugin_ui_cache: &BTreeMap<String, PluginUiDescribe>,
    presets_plugin_id: Option<&str>,
) -> Option<String> {
    if let Some(cap) = caps.iter().find(|c| c.supports_custom_instances) {
        return Some(cap.plugin_id.clone());
    }
    if let Some(pl) = installed.iter().find(|pl| {
        (pl.active || pl.enabled)
            && pl
                .capabilities
                .get("supports_custom_instances")
                .and_then(Value::as_bool)
                == Some(true)
    }) {
        return Some(pl.id.clone());
    }
    if let Some(pl) = installed.iter().find(|pl| {
        (pl.active || pl.enabled)
            && pl.slots.iter().any(|s| s == "provider")
            && plugin_ui_cache
                .get(&pl.id)
                .is_some_and(describe_supports_custom_instances)
    }) {
        return Some(pl.id.clone());
    }
    if let Some(pid) = presets_plugin_id.map(str::trim).filter(|s| !s.is_empty())
        && (installed.is_empty()
            || installed
                .iter()
                .any(|pl| pl.id == pid && (pl.active || pl.enabled)))
    {
        return Some(pid.to_string());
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
    pub(super) enabled_models: usize,
    pub(super) total_models: usize,
    pub(super) total_keys: usize,
    pub(super) status: Status,
    pub(super) matched_model_count: usize,
}

pub(super) fn provider_group_key(cap: &ProviderCapabilityInfo) -> String {
    if cap.supports_custom_instances {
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
    pub(super) custom_provider_presets: Option<&'a CustomProviderPresetsMeta>,
    pub(super) search_query: &'a str,
}

/// Build sorted two-level [`ProviderBrandGroup`] entries from live capabilities, saved keys,
/// model catalogs, `zenpie-decl` schemas, and custom endpoints.
pub(super) fn build_provider_groups(ctx: &ProviderGroupContext<'_>) -> Vec<ProviderBrandGroup> {
    let q = ctx.search_query.trim().to_ascii_lowercase();
    let custom_map: BTreeMap<String, ProviderStdInstance> = custom_std_instances(
        ctx.provider_std_settings,
        ctx.caps,
        ctx.custom_provider_presets,
    )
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
        let custom_instance = if first_cap.supports_custom_instances {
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
            let (status, _) = pool_health_status(keys);
            let total_models = entry.map_or(0, |e| e.models.len());
            let enabled_models = entry.map_or(0, |e| e.models.iter().filter(|m| m.enabled).count());

            variants.push(ProviderVariantRow {
                cap: (*cap).clone(),
                plan_title,
                region_badge,
                status,
                key_count: keys.len(),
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
        let enabled_models: usize = variants.iter().map(|v| v.enabled_models).sum();
        let total_models: usize = variants.iter().map(|v| v.total_models).sum();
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
            enabled_models,
            total_models,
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

pub(super) fn resolve_active_workspace_key(
    saved_sel: Option<&str>,
    loc_filter: usize,
    groups: &[ProviderBrandGroup],
    peers: &[zenpie_api::PeerInfo],
    inactive_plugins: &[InstalledPluginRow],
) -> String {
    let fallback = || {
        resolve_selected_group_key(None, groups)
            .map(str::to_string)
            .or_else(|| peers.first().map(|pr| format!("peer::{}", pr.id)))
            .or_else(|| {
                inactive_plugins
                    .first()
                    .map(|pl| format!("inactive::{}", pl.id))
            })
            .unwrap_or_default()
    };
    if let Some(sel) = saved_sel
        && sel.starts_with("peer::")
        && peers.iter().any(|pr| format!("peer::{}", pr.id) == sel)
    {
        return sel.to_string();
    }
    if let Some(sel) = saved_sel
        && let Some(pid) = sel.strip_prefix("inactive::")
    {
        if inactive_plugins.iter().any(|pl| pl.id == pid) {
            return sel.to_string();
        }
        if let Some(g) = groups.iter().find(|g| g.key == pid || g.plugin_id == pid) {
            return g.key.clone();
        }
        return fallback();
    }
    if loc_filter == 2 && !peers.is_empty() {
        return format!("peer::{}", peers[0].id);
    }
    if let Some(sel) = saved_sel
        && !groups.iter().any(|g| g.key == sel)
        && inactive_plugins.iter().any(|pl| pl.id == sel)
    {
        return format!("inactive::{sel}");
    }
    resolve_selected_group_key(saved_sel, groups)
        .map(str::to_string)
        .or_else(|| peers.first().map(|pr| format!("peer::{}", pr.id)))
        .or_else(|| {
            inactive_plugins
                .first()
                .map(|pl| format!("inactive::{}", pl.id))
        })
        .unwrap_or_default()
}
