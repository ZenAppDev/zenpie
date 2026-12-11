//! 宿主侧 `models.dev` 推理能力目录缓存与多供应商模型档位富化。

mod keys;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_api::{ProviderModelItem, ProviderModelLimit};
use zenpie_x::{SingleFlight, now_unix_secs};

use self::keys::{
    build_vendor_catalog_keys, infer_maker_from_bare, maker_catalog_keys, normalize_maker_catalog,
};
use super::reasoning::{
    OfflineReasoningProfile, bare_model_id, capabilities_disables_reasoning,
    capabilities_has_reasoning, efforts_vec, is_pure_passthrough_protocols, normalize_effort_list,
    offline_reasoning_profile, reconcile_model_protocols,
};

/// TTL for the host-side `models.dev` catalog cache (6 hours).
const MODELS_DEV_TTL_SECS: u64 = 6 * 60 * 60;
/// Minimum interval between forced refreshes of `models.dev` once populated (5 minutes).
const MODELS_DEV_FORCE_MIN_INTERVAL_SECS: u64 = 5 * 60;
const MODELS_DEV_FETCH_TIMEOUT: Duration = Duration::from_secs(10);
const MODELS_DEV_URL: &str = "https://models.dev/api.json";
const MODELS_DEV_CACHE_SCHEMA_VERSION: u32 = 2;
const MODELS_DEV_CACHE_FILENAME: &str = "models-dev-efforts.json";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub(super) enum ModelsDevReasoning {
    Effort { values: Vec<String> },
    ToggleOnly,
    BudgetOnly { toggle: bool },
    Levelless,
    Disabled,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ModelsDevMatch {
    Reasoning { efforts: Vec<String> },
    Disabled,
}

impl ModelsDevReasoning {
    fn to_match(&self) -> ModelsDevMatch {
        match self {
            Self::Effort { values } => ModelsDevMatch::Reasoning {
                efforts: normalize_effort_list(values),
            },
            Self::ToggleOnly => ModelsDevMatch::Reasoning {
                efforts: efforts_vec(&["none", "high"]),
            },
            Self::BudgetOnly { toggle: true } => ModelsDevMatch::Reasoning {
                efforts: efforts_vec(&["none", "low", "medium", "high", "max"]),
            },
            Self::BudgetOnly { toggle: false } => ModelsDevMatch::Reasoning {
                efforts: efforts_vec(&["low", "medium", "high", "max"]),
            },
            Self::Levelless => ModelsDevMatch::Reasoning {
                efforts: Vec::new(),
            },
            Self::Disabled => ModelsDevMatch::Disabled,
        }
    }

    fn is_inheritable_kin(&self) -> bool {
        matches!(
            self,
            Self::Effort { .. } | Self::ToggleOnly | Self::BudgetOnly { .. }
        )
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct ModelsDevCacheFile {
    #[serde(default)]
    schema_version: u32,
    #[serde(default)]
    fetched_at: u64,
    #[serde(default)]
    providers: BTreeMap<String, BTreeMap<String, ModelsDevReasoning>>,
    #[serde(default)]
    limits: BTreeMap<String, BTreeMap<String, ProviderModelLimit>>,
}

#[derive(Debug, Clone, Default)]
pub(super) struct ParsedModelsDevCatalog {
    pub(super) providers: BTreeMap<String, BTreeMap<String, ModelsDevReasoning>>,
    pub(super) limits: BTreeMap<String, BTreeMap<String, ProviderModelLimit>>,
}

/// Host-side compact cache of `https://models.dev/api.json` reasoning & token limit metadata.
///
/// Enriches every provider (`zenmux`, `provider-std`, `copilot`, `glm`, `minimax`, `opendesign`,
/// custom relays) without inflating Wasm plugins or adding new sandbox network permissions.
#[derive(Debug)]
pub(super) struct ModelsDevCache {
    cache_path: PathBuf,
    data: Mutex<ModelsDevCacheFile>,
    flights: SingleFlight<()>,
}

fn parse_models_dev_limit(model_val: &Value) -> Option<ProviderModelLimit> {
    let lim = model_val.get("limit")?.as_object()?;
    let context = lim
        .get("context")
        .and_then(Value::as_u64)
        .filter(|&v| v > 0);
    let raw_out = lim.get("output").and_then(Value::as_u64).filter(|&v| v > 0);
    let output = raw_out.map(|o| context.map_or(o, |c| o.min(c)));
    (context.is_some() || output.is_some()).then_some(ProviderModelLimit { context, output })
}

pub(super) fn parse_models_dev_catalog(raw: &Value) -> ParsedModelsDevCatalog {
    let mut out = ParsedModelsDevCatalog::default();
    let Some(root) = raw.as_object() else {
        return out;
    };
    for (prov_key, prov_val) in root {
        let Some(models_obj) = prov_val.get("models").and_then(Value::as_object) else {
            continue;
        };
        let mut prov_models = BTreeMap::new();
        let mut prov_limits = BTreeMap::new();
        for (model_key, model_val) in models_obj {
            let key_lower = model_key.trim().to_ascii_lowercase();
            let id_lower = model_val
                .get("id")
                .and_then(Value::as_str)
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty());
            if let Some(lim) = parse_models_dev_limit(model_val) {
                if !key_lower.is_empty() {
                    prov_limits.insert(key_lower.clone(), lim.clone());
                }
                if let Some(ref id_l) = id_lower
                    && id_l != &key_lower
                {
                    prov_limits.insert(id_l.clone(), lim);
                }
            }
            let Some(reasoning) = model_val.get("reasoning").and_then(Value::as_bool) else {
                continue;
            };
            let entry = if !reasoning {
                ModelsDevReasoning::Disabled
            } else {
                let mut effort_values: Vec<String> = Vec::new();
                let mut has_toggle = false;
                let mut has_budget = false;
                if let Some(opts) = model_val.get("reasoning_options").and_then(Value::as_array) {
                    for opt in opts {
                        match opt.get("type").and_then(Value::as_str) {
                            Some("effort") => {
                                if let Some(vals) = opt.get("values").and_then(Value::as_array) {
                                    let raw_vals: Vec<String> = vals
                                        .iter()
                                        .filter_map(Value::as_str)
                                        .map(str::to_string)
                                        .collect();
                                    let norm = normalize_effort_list(&raw_vals);
                                    if !norm.is_empty() {
                                        effort_values = norm;
                                    }
                                }
                            }
                            Some("toggle") => has_toggle = true,
                            Some("budget") => has_budget = true,
                            _ => {}
                        }
                    }
                }
                if !effort_values.is_empty() {
                    ModelsDevReasoning::Effort {
                        values: effort_values,
                    }
                } else if has_budget {
                    ModelsDevReasoning::BudgetOnly { toggle: has_toggle }
                } else if has_toggle {
                    ModelsDevReasoning::ToggleOnly
                } else {
                    ModelsDevReasoning::Levelless
                }
            };
            if !key_lower.is_empty() {
                prov_models.insert(key_lower.clone(), entry.clone());
            }
            if let Some(id_l) = id_lower
                && id_l != key_lower
            {
                prov_models.insert(id_l, entry);
            }
        }
        let prov_norm = prov_key.trim().to_ascii_lowercase();
        if !prov_models.is_empty() {
            out.providers.insert(prov_norm.clone(), prov_models);
        }
        if !prov_limits.is_empty() {
            out.limits.insert(prov_norm, prov_limits);
        }
    }
    out
}

/// Normalize any `provider_id` into ordered `models.dev` catalog keys, stripping trailing
/// plan/region suffixes right-to-left (e.g. `zenmux-builder` -> `zenmux`,
/// `openrouter-enterprise` -> `openrouter`, `minimax-cn-coding-plan` -> `minimax-cn` -> `minimax`).
fn normalize_provider_catalog_key(provider_id: &str) -> Vec<String> {
    let lower = provider_id.trim().to_ascii_lowercase();
    let mut keys = Vec::new();
    if lower.is_empty() {
        return keys;
    }
    let push_uniq = |list: &mut Vec<String>, val: &str| {
        if !val.is_empty() && !list.iter().any(|existing| existing == val) {
            list.push(val.to_string());
        }
    };
    if lower == "copilot" || lower == "github-copilot" || lower.starts_with("copilot-") {
        push_uniq(&mut keys, "github-copilot");
    }
    if let Some(maker) = normalize_maker_catalog(&lower) {
        for &k in maker_catalog_keys(maker) {
            push_uniq(&mut keys, k);
        }
    }
    push_uniq(&mut keys, &lower);
    let mut cur = lower.as_str();
    while let Some((prefix, _)) = cur.rsplit_once('-') {
        if prefix.is_empty() {
            break;
        }
        push_uniq(&mut keys, prefix);
        if let Some(maker) = normalize_maker_catalog(prefix) {
            for &k in maker_catalog_keys(maker) {
                push_uniq(&mut keys, k);
            }
        }
        cur = prefix;
    }
    keys
}

/// Multi-vendor aggregator catalogs in `models.dev` (deprioritized behind direct maker
/// catalogs during Priority 4 cross-catalog fallback).
const AGGREGATOR_CATALOGS: &[&str] = &[
    "openrouter",
    "vercel",
    "cloudflare-ai-gateway",
    "opencode",
    "kilo",
    "nano-gpt",
    "zenmux",
    "github-copilot",
    "github-models",
    "requesty",
    "togetherai",
    "fireworks-ai",
    "siliconflow",
    "siliconflow-cn",
    "poe",
    "abacus",
    "302ai",
];

/// Mainstream aggregator catalogs inspected for `<any_vendor>/<cand>` entries as a last resort.
const MAJOR_AGGREGATOR_CATALOGS: &[&str] = &[
    "openrouter",
    "vercel",
    "cloudflare-ai-gateway",
    "opencode",
    "kilo",
    "nano-gpt",
];

/// Swap dot <-> hyphen between adjacent ASCII digits (e.g. `4.7` <-> `4-7`).
fn swap_version_sep(s: &str, from: u8, to: u8) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = bytes.to_vec();
    let mut changed = false;
    for i in 1..bytes.len().saturating_sub(1) {
        if bytes[i] == from && bytes[i - 1].is_ascii_digit() && bytes[i + 1].is_ascii_digit() {
            out[i] = to;
            changed = true;
        }
    }
    if changed {
        String::from_utf8(out).ok()
    } else {
        None
    }
}

fn strip_trailing_model_tags(bare: &str) -> String {
    let mut s = bare.to_string();
    if let Some((head, _)) = s.split_once('@')
        && !head.is_empty()
    {
        s = head.to_string();
    }
    for suffix in [":free", ":exacto", ":nitro", ":floor", ":thinking", "-v1:0"] {
        if let Some(head) = s.strip_suffix(suffix)
            && !head.is_empty()
        {
            s = head.to_string();
        }
    }
    for suffix in ["-latest", "-preview", "-exp"] {
        if let Some(head) = s.strip_suffix(suffix)
            && !head.is_empty()
        {
            s = head.to_string();
        }
    }
    // Strip trailing `-YYYYMMDD` or `-YYYY-MM-DD` date stamp
    let bytes = s.as_bytes();
    if bytes.len() > 9
        && bytes[bytes.len() - 9] == b'-'
        && bytes[bytes.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        s.truncate(bytes.len() - 9);
    } else if bytes.len() > 11
        && bytes[bytes.len() - 11] == b'-'
        && bytes[bytes.len() - 10..bytes.len() - 6]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 6] == b'-'
        && bytes[bytes.len() - 5..bytes.len() - 3]
            .iter()
            .all(u8::is_ascii_digit)
        && bytes[bytes.len() - 3] == b'-'
        && bytes[bytes.len() - 2..].iter().all(u8::is_ascii_digit)
    {
        s.truncate(bytes.len() - 11);
    }
    s
}

fn bare_lookup_candidates(bare: &str) -> Vec<String> {
    let mut cands = Vec::new();
    let push_uniq = |list: &mut Vec<String>, val: String| {
        if !val.is_empty() && !list.iter().any(|x| x == &val) {
            list.push(val);
        }
    };
    push_uniq(&mut cands, bare.to_string());
    if let Some(v) = swap_version_sep(bare, b'.', b'-') {
        push_uniq(&mut cands, v);
    }
    if let Some(v) = swap_version_sep(bare, b'-', b'.') {
        push_uniq(&mut cands, v);
    }
    let stripped = strip_trailing_model_tags(bare);
    if stripped != bare {
        push_uniq(&mut cands, stripped.clone());
        if let Some(v) = swap_version_sep(&stripped, b'.', b'-') {
            push_uniq(&mut cands, v);
        }
        if let Some(v) = swap_version_sep(&stripped, b'-', b'.') {
            push_uniq(&mut cands, v);
        }
    }
    cands
}

/// Extract versionless family kin key + numeric version tuple for forward-compatible kin lookup.
/// Example: `"gpt-6.2-sol"` -> `("gpt-sol", vec![6, 2])`, `"claude-opus-4-7"` -> `("claude-opus", vec![4, 7])`.
fn versionless_kin_and_version(bare: &str) -> Option<(String, Vec<u32>)> {
    let cleaned = strip_trailing_model_tags(bare);
    let mut kin_parts: Vec<&str> = Vec::new();
    let mut version: Vec<u32> = Vec::new();
    for tok in cleaned.split(['-', '_', '.']).filter(|t| !t.is_empty()) {
        if tok.bytes().all(|b| b.is_ascii_digit()) {
            if tok.len() <= 3
                && let Ok(n) = tok.parse::<u32>()
            {
                version.push(n);
            }
        } else {
            kin_parts.push(tok);
        }
    }
    if kin_parts.is_empty() || version.is_empty() {
        return None;
    }
    Some((kin_parts.join("-"), version))
}

struct ResolvedLookupKeys {
    full_lower: String,
    bare: String,
    cands: Vec<String>,
    explicit_vendor: Option<String>,
    vendor_keys: Vec<String>,
}

impl ModelsDevCache {
    pub(super) fn open(cache_dir: &Path) -> Self {
        let cache_path = cache_dir.join(MODELS_DEV_CACHE_FILENAME);
        let data = std::fs::read(&cache_path)
            .ok()
            .and_then(|raw| serde_json::from_slice::<ModelsDevCacheFile>(&raw).ok())
            .filter(|parsed| parsed.schema_version == MODELS_DEV_CACHE_SCHEMA_VERSION)
            .unwrap_or_default();
        Self {
            cache_path,
            data: Mutex::new(data),
            flights: SingleFlight::default(),
        }
    }

    fn lock_data(&self) -> std::sync::MutexGuard<'_, ModelsDevCacheFile> {
        self.data.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn should_refresh(&self, now: u64, force: bool) -> bool {
        let guard = self.lock_data();
        if guard.providers.is_empty() || guard.fetched_at == 0 {
            return true;
        }
        let age = now.saturating_sub(guard.fetched_at);
        if force {
            age >= MODELS_DEV_FORCE_MIN_INTERVAL_SECS
        } else {
            age >= MODELS_DEV_TTL_SECS
        }
    }

    pub(super) fn save_catalog(&self, parsed: ParsedModelsDevCatalog, now: u64) {
        if parsed.providers.is_empty() && parsed.limits.is_empty() {
            return;
        }
        let file = ModelsDevCacheFile {
            schema_version: MODELS_DEV_CACHE_SCHEMA_VERSION,
            fetched_at: now,
            providers: parsed.providers,
            limits: parsed.limits,
        };
        {
            let mut guard = self.lock_data();
            *guard = file.clone();
        }
        if let Ok(bytes) = serde_json::to_vec(&file) {
            let _ = zenpie_x::atomic_write(&self.cache_path, &bytes);
        }
    }

    pub(super) async fn refresh_if_stale(&self, client: &reqwest::Client, now: u64, force: bool) {
        if !self.should_refresh(now, force) {
            return;
        }
        let _ = self
            .flights
            .run_str("models_dev", async {
                let resp = client
                    .get(MODELS_DEV_URL)
                    .timeout(MODELS_DEV_FETCH_TIMEOUT)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?;
                if !resp.status().is_success() {
                    return Err(format!("models.dev HTTP {}", resp.status()));
                }
                let bytes = resp.bytes().await.map_err(|e| e.to_string())?;
                let raw: Value = serde_json::from_slice(&bytes).map_err(|e| e.to_string())?;
                let parsed = parse_models_dev_catalog(&raw);
                if parsed.providers.is_empty() && parsed.limits.is_empty() {
                    return Err("models.dev catalog empty".to_string());
                }
                self.save_catalog(parsed, now_unix_secs());
                Ok(())
            })
            .await
            .inspect_err(|err| {
                tracing::debug!(error = %err, "models.dev reasoning catalog refresh skipped/failed");
            });
    }

    fn resolve_keys(provider_id: &str, model_id: &str) -> Option<ResolvedLookupKeys> {
        let full_lower = model_id.trim().to_ascii_lowercase();
        let bare = bare_model_id(model_id);
        if bare.is_empty() {
            return None;
        }
        let cands = bare_lookup_candidates(&bare);
        let mut raw_clean = full_lower.as_str();
        if raw_clean.starts_with('[')
            && let Some(end) = raw_clean.find(']')
        {
            let tail = raw_clean[end + 1..].trim();
            if !tail.is_empty() {
                raw_clean = tail;
            }
        }
        let segments: Vec<&str> = raw_clean.split('/').filter(|s| !s.is_empty()).collect();
        let explicit_vendor =
            (segments.len() >= 2).then(|| segments[segments.len() - 2].to_string());
        let mut makers: Vec<&'static str> = Vec::new();
        for m in [
            explicit_vendor.as_deref().and_then(normalize_maker_catalog),
            infer_maker_from_bare(&bare),
            normalize_maker_catalog(provider_id),
        ]
        .into_iter()
        .flatten()
        {
            if !makers.contains(&m) {
                makers.push(m);
            }
        }
        let vendor_keys = build_vendor_catalog_keys(explicit_vendor.as_deref(), &makers);
        Some(ResolvedLookupKeys {
            full_lower,
            bare,
            cands,
            explicit_vendor,
            vendor_keys,
        })
    }

    pub(super) fn lookup_limit(
        &self,
        provider_id: &str,
        model_id: &str,
    ) -> Option<ProviderModelLimit> {
        let guard = self.lock_data();
        if guard.limits.is_empty() {
            return None;
        }
        let ResolvedLookupKeys {
            full_lower,
            bare: _,
            cands,
            explicit_vendor,
            vendor_keys,
        } = Self::resolve_keys(provider_id, model_id)?;
        let ev = explicit_vendor.as_deref();
        for cat_key in &vendor_keys {
            if let Some(models) = guard.limits.get(cat_key) {
                for cand in &cands {
                    if let Some(found) = models.get(cand) {
                        return Some(found.clone());
                    }
                    if let Some(v) = ev
                        && let Some(found) = models.get(&format!("{v}/{cand}"))
                    {
                        return Some(found.clone());
                    }
                }
            }
        }
        for prov_key in normalize_provider_catalog_key(provider_id) {
            if let Some(models) = guard.limits.get(&prov_key) {
                if let Some(found) = models.get(&full_lower) {
                    return Some(found.clone());
                }
                if let Some(v) = ev {
                    for cand in &cands {
                        if let Some(found) = models.get(&format!("{v}/{cand}")) {
                            return Some(found.clone());
                        }
                    }
                }
                for cand in &cands {
                    if let Some(found) = models.get(cand) {
                        return Some(found.clone());
                    }
                }
            }
        }
        let mut fallback: Option<&ProviderModelLimit> = None;
        for (prov_key, models) in &guard.limits {
            let is_maker = !AGGREGATOR_CATALOGS.contains(&prov_key.as_str());
            for cand in &cands {
                if let Some(found) = models.get(cand) {
                    if is_maker {
                        return Some(found.clone());
                    }
                    if fallback.is_none() {
                        fallback = Some(found);
                    }
                }
            }
        }
        fallback.cloned()
    }

    fn lookup(&self, provider_id: &str, model_id: &str) -> Option<ModelsDevMatch> {
        let guard = self.lock_data();
        if guard.providers.is_empty() {
            return None;
        }
        let ResolvedLookupKeys {
            full_lower,
            bare,
            cands,
            explicit_vendor: explicit_vendor_owned,
            vendor_keys,
        } = Self::resolve_keys(provider_id, model_id)?;
        let explicit_vendor = explicit_vendor_owned.as_deref();

        // Priority 1: Maker / dynamic explicit-vendor catalog(s) — always wins over lagging
        // aggregator catalogs like `zenmux` or `openrouter`.
        for cat_key in &vendor_keys {
            let Some(models) = guard.providers.get(cat_key) else {
                continue;
            };
            for cand in &cands {
                if let Some(found) = models.get(cand) {
                    return Some(found.to_match());
                }
                if let Some(ev) = explicit_vendor {
                    let qualified = format!("{ev}/{cand}");
                    if let Some(found) = models.get(&qualified) {
                        return Some(found.to_match());
                    }
                }
            }
        }

        // Priority 2: Provider-specific catalog (with right-to-left suffix stripping, e.g.
        // `zenmux-builder` -> `zenmux`, `openrouter-enterprise` -> `openrouter`).
        for prov_key in normalize_provider_catalog_key(provider_id) {
            let Some(models) = guard.providers.get(&prov_key) else {
                continue;
            };
            if let Some(found) = models.get(&full_lower) {
                return Some(found.to_match());
            }
            if let Some(ev) = explicit_vendor {
                for cand in &cands {
                    let qualified = format!("{ev}/{cand}");
                    if let Some(found) = models.get(&qualified) {
                        return Some(found.to_match());
                    }
                }
            }
            for cand in &cands {
                if let Some(found) = models.get(cand) {
                    return Some(found.to_match());
                }
            }
        }

        let is_known_non_reasoning = matches!(
            offline_reasoning_profile(&bare),
            Some(OfflineReasoningProfile::NonReasoning)
        );

        // Priority 3: Versionless kin inheritance inside maker / dynamic vendor catalog
        // (only from version <= query version, never for known non-reasoning models).
        if !is_known_non_reasoning
            && let Some((want_kin, want_ver)) = versionless_kin_and_version(&bare)
        {
            let mut best: Option<(Vec<u32>, &ModelsDevReasoning)> = None;
            for cat_key in &vendor_keys {
                let Some(models) = guard.providers.get(cat_key) else {
                    continue;
                };
                for (k, entry) in models {
                    if !entry.is_inheritable_kin() {
                        continue;
                    }
                    let k_bare = bare_model_id(k);
                    let Some((cand_kin, cand_ver)) = versionless_kin_and_version(&k_bare) else {
                        continue;
                    };
                    if cand_kin != want_kin || cand_ver > want_ver {
                        continue;
                    }
                    if best
                        .as_ref()
                        .is_none_or(|(best_ver, _)| cand_ver > *best_ver)
                    {
                        best = Some((cand_ver, entry));
                    }
                }
            }
            if let Some((_, entry)) = best {
                return Some(entry.to_match());
            }
        }

        // Priority 4: Cross-catalog global fallback for unprefixed models on custom relays
        // (`provider-std`, `opendesign`, self-hosted proxies) when neither vendor nor provider
        // catalog matched directly.
        if !is_known_non_reasoning {
            // 4a: Exact bare model key in any catalog; prefer direct maker catalogs over
            // aggregators, and richer explicit `Effort` ladders over narrower ones.
            let mut best_bare: Option<((bool, usize), &ModelsDevReasoning)> = None;
            for (prov_key, models) in &guard.providers {
                let is_maker_catalog = !AGGREGATOR_CATALOGS.contains(&prov_key.as_str());
                for cand in &cands {
                    if let Some(entry @ ModelsDevReasoning::Effort { values }) = models.get(cand)
                        && !values.is_empty()
                    {
                        let rank = (is_maker_catalog, values.len());
                        if best_bare
                            .as_ref()
                            .is_none_or(|(best_rank, _)| rank > *best_rank)
                        {
                            best_bare = Some((rank, entry));
                        }
                    }
                }
            }
            if let Some((_, entry)) = best_bare {
                return Some(entry.to_match());
            }

            // 4b: `<any_vendor>/<cand>` inside mainstream aggregator catalogs, prioritizing exact
            // explicit_vendor matches over cross-vendor entries even if another vendor has more levels.
            let mut best_agg: Option<((bool, usize), &ModelsDevReasoning)> = None;
            for &agg_key in MAJOR_AGGREGATOR_CATALOGS {
                let Some(models) = guard.providers.get(agg_key) else {
                    continue;
                };
                for (k, entry) in models {
                    let ModelsDevReasoning::Effort { values } = entry else {
                        continue;
                    };
                    if values.is_empty() {
                        continue;
                    }
                    if let Some((head, tail)) = k.rsplit_once('/')
                        && cands.iter().any(|c| c == tail)
                    {
                        let vendor_match = explicit_vendor.is_some_and(|ev| head == ev);
                        let rank = (vendor_match, values.len());
                        if best_agg
                            .as_ref()
                            .is_none_or(|(best_rank, _)| rank > *best_rank)
                        {
                            best_agg = Some((rank, entry));
                        }
                    }
                }
            }
            if let Some((_, entry)) = best_agg {
                return Some(entry.to_match());
            }
        }

        None
    }
}

pub(super) fn ensure_capabilities_reasoning(capabilities: &mut Option<Value>, enabled: bool) {
    match capabilities {
        Some(Value::Object(map)) => {
            map.insert("reasoning".to_string(), Value::Bool(enabled));
        }
        None if enabled => {
            *capabilities = Some(json!({"reasoning": true}));
        }
        _ => {}
    }
}

#[cfg(test)]
pub(super) fn ensure_item_reasoning_efforts(
    item: &mut ProviderModelItem,
    fallback_protocols: &[String],
) {
    enrich_item_reasoning(item, "", "", fallback_protocols, None);
}

pub(super) fn enrich_item_reasoning(
    item: &mut ProviderModelItem,
    plugin_id: &str,
    provider_id: &str,
    fallback_protocols: &[String],
    models_dev: Option<&ModelsDevCache>,
) {
    reconcile_model_protocols(
        &mut item.protocols,
        &item.supported_apis,
        fallback_protocols,
    );
    let protos = if item.protocols.is_empty() {
        fallback_protocols
    } else {
        &item.protocols
    };
    if is_pure_passthrough_protocols(protos) {
        item.reasoning_efforts.clear();
        item.default_reasoning_effort = None;
        return;
    }

    let provider_lower = provider_id.trim().to_ascii_lowercase();
    let is_catalog_aggregator = matches!(
        plugin_id,
        "provider-zenmux"
            | "provider-openrouter"
            | "provider-std"
            | "provider-copilot"
            | "provider-minimax"
    ) || provider_lower == "zenmux"
        || provider_lower.starts_with("zenmux-")
        || provider_lower == "openrouter"
        || provider_lower.starts_with("openrouter-")
        || provider_lower == "copilot"
        || provider_lower == "github-copilot";
    let existing = normalize_effort_list(&item.reasoning_efforts);
    let is_generic_fallback = existing.len() == 3
        && existing[0] == "low"
        && existing[1] == "medium"
        && existing[2] == "high";

    // 1. Live `models.dev` enrichment (universal across all providers; overrides static fallbacks
    //    on multi-vendor aggregator / built-in catalog providers and upgrades stale generic
    //    `["low", "medium", "high"]` cached entries on every provider).
    if let Some(md_match) = models_dev.and_then(|cache| cache.lookup(provider_id, &item.id)) {
        match md_match {
            ModelsDevMatch::Reasoning { efforts } => {
                ensure_capabilities_reasoning(&mut item.capabilities, true);
                if existing.is_empty()
                    || is_catalog_aggregator
                    || (is_generic_fallback && !efforts.is_empty())
                {
                    item.reasoning_efforts = efforts;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
            ModelsDevMatch::Disabled => {
                if is_catalog_aggregator
                    || capabilities_disables_reasoning(&item.capabilities)
                    || existing.is_empty()
                {
                    item.reasoning_efforts.clear();
                    item.default_reasoning_effort = None;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
        }
        if item.reasoning_efforts.is_empty() {
            item.default_reasoning_effort = None;
        }
        return;
    }

    // 2. Offline maker-aligned matrix + explicit capabilities guard.
    if capabilities_disables_reasoning(&item.capabilities) {
        if is_catalog_aggregator
            && let Some(OfflineReasoningProfile::Reasoning(efforts)) =
                offline_reasoning_profile(&item.id)
        {
            ensure_capabilities_reasoning(&mut item.capabilities, true);
            item.reasoning_efforts = efforts;
            if item.reasoning_efforts.is_empty() {
                item.default_reasoning_effort = None;
            }
            return;
        }
        item.reasoning_efforts.clear();
        item.default_reasoning_effort = None;
        return;
    }

    if existing.is_empty() || is_catalog_aggregator || is_generic_fallback {
        match offline_reasoning_profile(&item.id) {
            Some(OfflineReasoningProfile::Reasoning(efforts)) => {
                ensure_capabilities_reasoning(&mut item.capabilities, true);
                if existing.is_empty() || is_catalog_aggregator || !efforts.is_empty() {
                    item.reasoning_efforts = efforts;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
            Some(OfflineReasoningProfile::NonReasoning) => {
                if existing.is_empty() || is_catalog_aggregator {
                    item.reasoning_efforts.clear();
                    item.default_reasoning_effort = None;
                } else {
                    item.reasoning_efforts = existing;
                }
            }
            None => {
                if existing.is_empty() {
                    if capabilities_has_reasoning(&item.capabilities) {
                        item.reasoning_efforts = efforts_vec(&["low", "medium", "high"]);
                    } else {
                        item.reasoning_efforts.clear();
                    }
                } else {
                    item.reasoning_efforts = existing;
                }
            }
        }
    } else {
        item.reasoning_efforts = existing;
    }

    if item.reasoning_efforts.is_empty() {
        item.default_reasoning_effort = None;
    }
}

/// Fill missing `limit.context`/`limit.output` from `models.dev` and universally enforce
/// `output <= context` ("谁小为准", never inflating a smaller provider-reported limit).
pub(super) fn enrich_item_limit(
    item: &mut ProviderModelItem,
    provider_id: &str,
    models_dev: Option<&ModelsDevCache>,
) {
    let mut ctx = item
        .limit
        .as_ref()
        .and_then(|l| l.context)
        .filter(|&v| v > 0);
    let mut out = item
        .limit
        .as_ref()
        .and_then(|l| l.output)
        .filter(|&v| v > 0);
    if (ctx.is_none() || out.is_none())
        && let Some(md_lim) = models_dev.and_then(|c| c.lookup_limit(provider_id, &item.id))
    {
        if ctx.is_none() {
            ctx = md_lim.context.filter(|&v| v > 0);
        }
        if out.is_none() {
            out = md_lim.output.filter(|&v| v > 0);
        }
    }
    if let (Some(c), Some(o)) = (ctx, out)
        && o > c
    {
        out = Some(c);
    }
    if ctx.is_some() || out.is_some() {
        item.limit = Some(ProviderModelLimit {
            context: ctx,
            output: out,
        });
    }
}
