use std::collections::{BTreeMap, BTreeSet, HashMap};

use zenpie_api::{
    KeyPoolSpec, PeerInfo, PluginUiDescribe, PoolKeyStatus, PoolStatus, ProviderCapabilityInfo,
    ProviderDescriptorInfo, ProviderModelsEntry, ProviderQuotaResponse,
};
use zenpie_decl::FieldKind;
use zenpie_x::json::Value;

pub use super::models_capabilities::{
    canonical_provider_protocol_key, push_unique_protocol, resolve_custom_instance_protocols,
};
pub use crate::agent_labels::{
    is_raw_ascii_slug, split_trailing_paren, strip_brand_affixes, strip_prefix_ci, strip_suffix_ci,
};
use crate::hub::{
    CustomProviderPresetsMeta, ProviderStdInstance, describe_supports_custom_instances,
    provider_std_instances,
};
use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
use crate::state::LiveMatrix;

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
            provider_std_instances(provider_std_settings)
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
            .filter(|e| e.node_id.is_none() && e.plugin_id == cap.plugin_id)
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

pub fn clean_brand_text(plugin_id: &str, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case(plugin_id)
        || strip_prefix_ci(trimmed, "provider-").is_some()
        || strip_prefix_ci(trimmed, "provider_").is_some()
        || trimmed.contains('/')
    {
        return None;
    }
    let s = strip_brand_affixes(trimmed);
    (!s.is_empty() && !s.eq_ignore_ascii_case(plugin_id) && !is_raw_ascii_slug(s))
        .then(|| s.to_string())
}

pub fn humanize_provider_slug(raw: &str) -> String {
    let mut stem = raw.trim().split('/').next().unwrap_or("").trim();
    for prefix in ["provider-", "provider_", "agent-", "agent_"] {
        if let Some(rest) = strip_prefix_ci(stem, prefix) {
            stem = rest.trim();
            break;
        }
    }
    let words: Vec<String> = stem
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| match w.to_ascii_lowercase().as_str() {
            "openai" => "OpenAI".into(),
            "minimax" => "MiniMax".into(),
            "opendesign" => "OpenDesign".into(),
            "openrouter" => "OpenRouter".into(),
            "deepseek" => "DeepSeek".into(),
            "mimo" => "MiMo".into(),
            "aihubmix" => "AIHubMix".into(),
            "302ai" => "302.AI".into(),
            "siliconflow" => "SiliconFlow".into(),
            "moonshot" => "Moonshot".into(),
            "github" => "GitHub".into(),
            "ai" => "AI".into(),
            _ => {
                let mut chars = w.chars();
                chars.next().map_or_else(String::new, |f| {
                    format!("{}{}", f.to_uppercase(), chars.as_str())
                })
            }
        })
        .collect();
    if words.is_empty() {
        raw.to_string()
    } else {
        words.join(" ")
    }
}

pub fn auth_supports_api_key(auth: &[String]) -> bool {
    auth.is_empty() || auth.iter().any(|m| m == "api_key")
}

pub fn login_methods(auth: &[String]) -> Vec<String> {
    auth.iter()
        .filter(|m| m.as_str() != "api_key")
        .cloned()
        .collect()
}

pub fn live_installed_plugins(live: &LiveMatrix) -> &[InstalledPluginRow] {
    live.local_plugins
        .as_ref()
        .map_or(&[], |lp| lp.installed.as_slice())
}

pub fn effective_provider_capabilities(live: &LiveMatrix) -> Vec<ProviderCapabilityInfo> {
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
    let mut base = if !live.provider_capabilities.is_empty() {
        live.provider_capabilities.clone()
    } else {
        live.providers
            .iter()
            .map(|d| {
                let mut protocols = Vec::new();
                if let Some(entry) = live
                    .provider_models
                    .providers
                    .iter()
                    .find(|e| e.plugin_id == d.plugin_id && e.provider_id == d.provider_id)
                {
                    for p in &entry.protocols {
                        push_unique_protocol(&mut protocols, p);
                    }
                }
                if let Some(pref) = d.preferred_protocol.as_deref()
                    && !pref.trim().eq_ignore_ascii_case("auto")
                {
                    push_unique_protocol(&mut protocols, pref);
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
                    protocols,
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
            let model_protos = live
                .provider_models
                .providers
                .iter()
                .find(|e| e.plugin_id == custom_pid && e.provider_id == inst.id)
                .map_or(&[][..], |e| e.protocols.as_slice());
            let resolved = resolve_custom_instance_protocols(
                &inst,
                &live.provider_std_settings,
                live.custom_provider_presets.as_ref(),
                model_protos,
            );
            if let Some(ex) = base
                .iter_mut()
                .find(|c| c.plugin_id == custom_pid && c.provider_id == inst.id)
            {
                for p in &resolved {
                    push_unique_protocol(&mut ex.protocols, p);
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
                    provider_id: inst.id,
                    name: inst.label,
                    auth: vec!["api_key".into()],
                    preferred_protocol,
                    protocols: resolved,
                    supports_custom_instances: true,
                    default_base_url: (!inst.base_url.is_empty()).then_some(inst.base_url),
                    ..ProviderCapabilityInfo::default()
                });
            }
        }
    }
    base
}

pub fn custom_std_instances(
    settings: &Value,
    caps: &[ProviderCapabilityInfo],
    presets: Option<&CustomProviderPresetsMeta>,
) -> Vec<ProviderStdInstance> {
    let builtins = presets.map_or(&[][..], |m| m.builtins.as_slice());
    provider_std_instances(settings)
        .into_iter()
        .filter(|inst| {
            !inst.is_builtin_default(builtins)
                && !caps.iter().any(|c| {
                    c.supports_custom_instances
                        && c.provider_id == inst.id
                        && c.default_base_url.as_deref().map(str::trim)
                            == Some(inst.base_url.trim())
                })
        })
        .collect()
}

pub fn custom_instances_plugin_id(
    caps: &[ProviderCapabilityInfo],
    _providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
    plugin_ui_cache: &BTreeMap<String, PluginUiDescribe>,
    presets_plugin_id: Option<&str>,
) -> Option<String> {
    if let Some(c) = caps.iter().find(|c| c.supports_custom_instances) {
        return Some(c.plugin_id.clone());
    }
    if let Some(pl) = installed.iter().find(|pl| {
        (pl.active || pl.enabled)
            && (pl
                .capabilities
                .get("supports_custom_instances")
                .and_then(Value::as_bool)
                == Some(true)
                || (pl.slots.iter().any(|s| s == "provider")
                    && plugin_ui_cache
                        .get(&pl.id)
                        .is_some_and(describe_supports_custom_instances)))
    }) {
        return Some(pl.id.clone());
    }
    presets_plugin_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .filter(|pid| {
            installed.is_empty()
                || installed
                    .iter()
                    .any(|pl| pl.id == *pid && (pl.active || pl.enabled))
        })
        .map(str::to_string)
}

pub fn is_model_provider_plugin(
    providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
    plugin_id: &str,
) -> bool {
    if ["mcp", "skills", "agent", "router", "protocol"]
        .iter()
        .any(|p| plugin_id.starts_with(p))
    {
        return false;
    }
    if providers.iter().any(|p| p.plugin_id == plugin_id) {
        return true;
    }
    installed
        .iter()
        .find(|p| p.id == plugin_id)
        .is_none_or(|r| r.slots.iter().any(|s| s == "provider"))
}

pub fn pool_health_status(keys: &[PoolKeyStatus]) -> (Status, usize) {
    let healthy = keys.iter().filter(|k| k.health == "healthy").count();
    let status = if keys.is_empty() {
        Status::Idle
    } else if healthy > 0 {
        Status::Ok
    } else if keys
        .iter()
        .any(|k| matches!(k.health.as_str(), "cooldown" | "half_open"))
    {
        Status::Warn
    } else {
        Status::Error
    };
    (status, healthy)
}

pub fn status_sort_rank(status: Status) -> u8 {
    match status {
        Status::Ok => 0,
        Status::Warn => 1,
        Status::Error => 2,
        Status::Idle => 3,
    }
}

#[derive(Debug, Clone)]
pub struct ProviderVariantRow {
    pub cap: ProviderCapabilityInfo,
    pub plan_title: String,
    pub region_badge: Option<String>,
    pub status: Status,
    pub key_count: usize,
    pub enabled_models: usize,
    pub total_models: usize,
}

#[derive(Debug, Clone)]
pub struct ProviderBrandGroup {
    pub key: String,
    pub plugin_id: String,
    pub title: String,
    pub is_custom_endpoint: bool,
    pub custom_instance: Option<ProviderStdInstance>,
    pub variants: Vec<ProviderVariantRow>,
    pub extra_pools: Vec<KeyPoolSpec>,
    pub connected_variants: usize,
    pub enabled_models: usize,
    pub total_models: usize,
    pub total_keys: usize,
    pub status: Status,
    pub matched_model_count: usize,
}

fn group_key(cap: &ProviderCapabilityInfo) -> String {
    if cap.supports_custom_instances {
        format!("{}::{}", cap.plugin_id, cap.provider_id)
    } else {
        cap.plugin_id.clone()
    }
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
            clean_brand_text(plugin_id, plugin_name)
                .unwrap_or_else(|| humanize_provider_slug(&cap.provider_id))
        } else {
            split_trailing_paren(raw).0.to_string()
        };
        return (display, None);
    }

    let cleaned = strip_brand_affixes(plugin_name);
    let cleaned =
        (!cleaned.is_empty() && !cleaned.eq_ignore_ascii_case(plugin_id)).then_some(cleaned);
    let curated = cleaned.filter(|s| !is_raw_ascii_slug(s));
    let bases: Vec<&str> = caps
        .iter()
        .map(|c| split_trailing_paren(c.name.trim()).0)
        .filter(|s| !s.is_empty())
        .collect();

    if bases.len() >= 2 {
        let tok: Vec<Vec<&str>> = bases
            .iter()
            .map(|b| b.split_whitespace().collect())
            .collect();
        if tok.iter().all(|w| w.len() >= 2)
            && tok[0][1].len() >= 2
            && tok.iter().all(|w| w[1].eq_ignore_ascii_case(tok[0][1]))
        {
            let shared = tok[0][1];
            let mut firsts: Vec<&str> = Vec::new();
            for w in &tok {
                if !firsts.iter().any(|e| e.eq_ignore_ascii_case(w[0])) {
                    firsts.push(w[0]);
                }
            }
            if (2..=3).contains(&firsts.len()) {
                let title = curated
                    .filter(|pl| pl.contains('/') || !pl.is_ascii())
                    .map_or_else(
                        || format!("{} {shared}", firsts.join(" / ")),
                        str::to_string,
                    );
                return (title, Some(shared.to_string()));
            }
        }
    }

    let prefix = if let Some((first, rest)) = bases.split_first() {
        let fw: Vec<&str> = first.split_whitespace().collect();
        let mut n = fw.len();
        for other in rest {
            let ow: Vec<&str> = other.split_whitespace().collect();
            n = fw[..n]
                .iter()
                .zip(&ow)
                .take_while(|(a, b)| a.eq_ignore_ascii_case(b))
                .count();
            if n == 0 {
                break;
            }
        }
        fw[..n].join(" ")
    } else {
        String::new()
    };

    if !prefix.is_empty() {
        let title = curated
            .filter(|pl| {
                (!pl.is_ascii() || pl.len() > prefix.len())
                    && pl
                        .to_ascii_lowercase()
                        .contains(&prefix.to_ascii_lowercase())
            })
            .map_or(prefix, str::to_string);
        return (title, None);
    }
    let fallback = curated
        .map(str::to_string)
        .or_else(|| cleaned.map(humanize_provider_slug))
        .unwrap_or_else(|| humanize_provider_slug(plugin_id));
    (fallback, None)
}

fn derive_variant_labels(
    cap: &ProviderCapabilityInfo,
    group_title: &str,
    shared_token: Option<&str>,
    is_single: bool,
) -> (String, Option<String>) {
    let raw = if cap.name.trim().is_empty() {
        cap.provider_id.as_str()
    } else {
        cap.name.trim()
    };
    let (base, paren) = split_trailing_paren(raw);
    if is_single {
        return (base.to_string(), paren.map(str::to_string));
    }
    if let Some(shared) = shared_token {
        let words: Vec<&str> = base.split_whitespace().collect();
        if words.len() >= 2 && words[1].eq_ignore_ascii_case(shared) {
            let sub = words[0];
            let rem = words[2..].join(" ");
            let reg = match paren {
                Some(p)
                    if p.contains('·')
                        || p.to_ascii_lowercase().contains(&sub.to_ascii_lowercase()) =>
                {
                    Some(p.to_string())
                }
                Some(p) => Some(format!("{p} · {sub}")),
                None => Some(sub.to_string()),
            };
            return if !rem.is_empty() {
                (rem, reg)
            } else {
                (reg.unwrap_or_else(|| base.to_string()), None)
            };
        }
    }
    if let Some(rest) = strip_prefix_ci(base, group_title).filter(|r| {
        r.is_empty()
            || r.starts_with(char::is_whitespace)
            || r.starts_with(['-', '·', ':'])
            || !group_title.is_ascii()
    }) {
        let rem = rest
            .trim_matches(|ch: char| ch.is_whitespace() || matches!(ch, '-' | '·' | ':'))
            .trim();
        if !rem.is_empty() {
            return (rem.to_string(), paren.map(str::to_string));
        }
        if let Some(p) = paren {
            return (p.to_string(), None);
        }
    }
    (base.to_string(), paren.map(str::to_string))
}

pub struct ProviderGroupContext<'a> {
    pub caps: &'a [ProviderCapabilityInfo],
    pub keypools: &'a [PoolStatus],
    pub provider_models: &'a [ProviderModelsEntry],
    pub plugin_ui_cache: &'a BTreeMap<String, PluginUiDescribe>,
    pub provider_quotas: Option<&'a ProviderQuotaResponse>,
    pub provider_std_settings: &'a Value,
    pub custom_provider_presets: Option<&'a CustomProviderPresetsMeta>,
    pub search_query: &'a str,
}

fn cmp_ascii_icase(a: &str, b: &str) -> std::cmp::Ordering {
    a.bytes()
        .map(|x| x.to_ascii_lowercase())
        .cmp(b.bytes().map(|x| x.to_ascii_lowercase()))
}

pub fn build_provider_groups(ctx: &ProviderGroupContext<'_>) -> Vec<ProviderBrandGroup> {
    let q = ctx.search_query.trim().to_ascii_lowercase();
    let pm_by_key: HashMap<(&str, &str), &ProviderModelsEntry> = ctx
        .provider_models
        .iter()
        .map(|e| ((e.plugin_id.as_str(), e.provider_id.as_str()), e))
        .collect();
    let kp_by_key: HashMap<(&str, &str), &[PoolKeyStatus]> = ctx
        .keypools
        .iter()
        .map(|kp| ((kp.plugin.as_str(), kp.pool.as_str()), kp.keys.as_slice()))
        .collect();
    let custom_map: BTreeMap<String, ProviderStdInstance> = custom_std_instances(
        ctx.provider_std_settings,
        ctx.caps,
        ctx.custom_provider_presets,
    )
    .into_iter()
    .map(|inst| (inst.id.clone(), inst))
    .collect();

    let mut buckets: BTreeMap<String, Vec<&ProviderCapabilityInfo>> = BTreeMap::new();
    for cap in ctx.caps {
        buckets.entry(group_key(cap)).or_default().push(cap);
    }

    let mut groups = Vec::new();
    for (key, raw_caps) in buckets {
        let Some(first) = raw_caps.first() else {
            continue;
        };
        let plugin_id = first.plugin_id.clone();
        let custom_instance = first
            .supports_custom_instances
            .then(|| custom_map.get(&first.provider_id).cloned())
            .flatten();
        let is_custom_endpoint = custom_instance.is_some();
        let (title, shared_token) = if let Some(inst) = &custom_instance {
            (inst.label.clone(), None)
        } else {
            derive_group_title(&plugin_id, &first.plugin_name, &raw_caps)
        };

        let mut extra_pools = Vec::new();
        if !is_custom_endpoint {
            let primary =
                primary_pools_for_plugin(ctx.caps, &[], ctx.provider_std_settings, &plugin_id);
            let pui = ctx.plugin_ui_cache.get(&plugin_id);
            let mut seen = BTreeSet::new();
            for cap in &raw_caps {
                for spec in
                    resolve_extra_pools(cap, &primary, pui, ctx.provider_quotas, ctx.keypools)
                {
                    if seen.insert(spec.pool.clone()) {
                        extra_pools.push(spec);
                    }
                }
            }
        }

        let group_hit = !q.is_empty()
            && (title.to_ascii_lowercase().contains(&q)
                || plugin_id.to_ascii_lowercase().contains(&q)
                || custom_instance
                    .as_ref()
                    .is_some_and(|i| i.base_url.to_ascii_lowercase().contains(&q))
                || extra_pools.iter().any(|ep| {
                    ep.pool.to_ascii_lowercase().contains(&q)
                        || ep.label.to_ascii_lowercase().contains(&q)
                }));

        let mut variants = Vec::new();
        let mut matched_models = BTreeSet::new();
        for cap in &raw_caps {
            let entry = pm_by_key
                .get(&(cap.plugin_id.as_str(), cap.provider_id.as_str()))
                .copied();
            let (plan_title, region_badge) =
                derive_variant_labels(cap, &title, shared_token.as_deref(), raw_caps.len() == 1);
            let hit_models: Vec<String> = if q.is_empty() {
                Vec::new()
            } else {
                entry
                    .map(|e| {
                        e.models
                            .iter()
                            .filter(|m| crate::model_names::matches_search(m, &q))
                            .map(|m| m.id.clone())
                            .collect()
                    })
                    .unwrap_or_default()
            };
            let meta_hit = q.is_empty()
                || group_hit
                || !hit_models.is_empty()
                || [
                    cap.name.as_str(),
                    cap.provider_id.as_str(),
                    cap.plugin_id.as_str(),
                    cap.plugin_name.as_str(),
                    plan_title.as_str(),
                ]
                .iter()
                .any(|s| s.to_ascii_lowercase().contains(&q))
                || region_badge
                    .as_deref()
                    .is_some_and(|r| r.to_ascii_lowercase().contains(&q));
            if !meta_hit {
                continue;
            }
            matched_models.extend(hit_models);

            let keys = kp_by_key
                .get(&(cap.plugin_id.as_str(), cap.provider_id.as_str()))
                .copied()
                .unwrap_or(&[]);
            let (status, _) = pool_health_status(keys);
            variants.push(ProviderVariantRow {
                cap: (**cap).clone(),
                plan_title,
                region_badge,
                status,
                key_count: keys.len(),
                enabled_models: entry.map_or(0, |e| e.models.iter().filter(|m| m.enabled).count()),
                total_models: entry.map_or(0, |e| e.models.len()),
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
                .then_with(|| cmp_ascii_icase(&a.plan_title, &b.plan_title))
                .then_with(|| a.cap.provider_id.cmp(&b.cap.provider_id))
        });

        let connected_variants = variants.iter().filter(|v| v.key_count > 0).count();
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
            enabled_models: variants.iter().map(|v| v.enabled_models).sum(),
            total_models: variants.iter().map(|v| v.total_models).sum(),
            total_keys: variants.iter().map(|v| v.key_count).sum(),
            variants,
            extra_pools,
            connected_variants,
            status,
            matched_model_count: matched_models.len(),
        });
    }

    groups.sort_by(|a, b| {
        (a.connected_variants == 0)
            .cmp(&(b.connected_variants == 0))
            .then_with(|| status_sort_rank(a.status).cmp(&status_sort_rank(b.status)))
            .then_with(|| a.is_custom_endpoint.cmp(&b.is_custom_endpoint))
            .then_with(|| cmp_ascii_icase(&a.title, &b.title))
            .then_with(|| a.key.cmp(&b.key))
    });
    groups
}

pub fn resolve_active_workspace_key(
    saved_sel: Option<&str>,
    loc_filter: usize,
    groups: &[ProviderBrandGroup],
    peers: &[PeerInfo],
    inactive_plugins: &[InstalledPluginRow],
) -> String {
    let fallback = || {
        groups
            .first()
            .map(|g| g.key.clone())
            .or_else(|| peers.first().map(|pr| format!("peer::{}", pr.id)))
            .or_else(|| {
                inactive_plugins
                    .first()
                    .map(|pl| format!("inactive::{}", pl.id))
            })
            .unwrap_or_default()
    };
    if let Some(sel) = saved_sel {
        if sel.starts_with("peer::") && peers.iter().any(|pr| format!("peer::{}", pr.id) == sel) {
            return sel.to_string();
        }
        if let Some(pid) = sel.strip_prefix("inactive::") {
            if inactive_plugins.iter().any(|pl| pl.id == pid) {
                return sel.to_string();
            }
            return groups
                .iter()
                .find(|g| g.key == pid || g.plugin_id == pid)
                .map_or_else(fallback, |g| g.key.clone());
        }
    }
    if loc_filter == 2 && !peers.is_empty() {
        return format!("peer::{}", peers[0].id);
    }
    if let Some(sel) = saved_sel {
        if let Some(g) = groups.iter().find(|g| g.key == sel) {
            return g.key.clone();
        }
        if inactive_plugins.iter().any(|pl| pl.id == sel) {
            return format!("inactive::{sel}");
        }
        if let Some(g) = groups.iter().find(|g| {
            g.plugin_id == sel
                || g.variants
                    .iter()
                    .any(|v| v.cap.provider_id == sel || v.cap.plugin_id == sel)
        }) {
            return g.key.clone();
        }
    }
    fallback()
}

#[cfg(test)]
mod tests {
    use super::*;
    use zenpie_api::ProviderQuotaEntry;

    #[test]
    fn resolve_extra_pools_ignores_remote_quota_entries() {
        let cap = ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            provider_id: "openai".into(),
            ..Default::default()
        };
        let quotas = ProviderQuotaResponse {
            fetched_at: 100,
            entries: vec![
                ProviderQuotaEntry {
                    plugin_id: "provider-openai".into(),
                    provider_id: "openai".into(),
                    quota_pool: Some("local_quota_pool".into()),
                    node_id: None,
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-openai".into(),
                    provider_id: "openai".into(),
                    quota_pool: Some("remote_quota_pool".into()),
                    node_id: Some("hk".into()),
                    node_name: Some("HK".into()),
                    ..Default::default()
                },
            ],
            remote_nodes: Vec::new(),
        };

        let pools = resolve_extra_pools(&cap, &BTreeSet::new(), None, Some(&quotas), &[]);
        let names: Vec<&str> = pools.iter().map(|p| p.pool.as_str()).collect();
        assert_eq!(names, vec!["local_quota_pool"]);
    }
}
