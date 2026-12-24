use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::{LazyLock, RwLock};

use serde_json::{Map, Value, json};
use zenpie_agent::{LocalHost, LocalState};
use zenpie_decl::AgentLaunchSpec;

use crate::plugins::{LocalPluginsSnapshot, RemoteCatalogSnapshot};
use crate::session::LiveAgentRow;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentLabelSource {
    Catalog = 1,
    BareId = 2,
    DisplayName = 3,
    ListAgents = 4,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAuthDelivery {
    pub kind: String,
    pub agent_key_id: String,
    pub notice: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AgentModelSupport {
    #[default]
    Sync,
    Manual,
    None,
}

impl AgentModelSupport {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "sync" => Some(Self::Sync),
            "manual" => Some(Self::Manual),
            "none" => Some(Self::None),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sync => "sync",
            Self::Manual => "manual",
            Self::None => "none",
        }
    }

    pub const fn supports_model_sync(self) -> bool {
        matches!(self, Self::Sync)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentCapabilities {
    pub model_support: AgentModelSupport,
    pub supports_mcp: bool,
    pub supports_reasoning_effort: bool,
    pub progressive_skills: bool,
    pub rules_paths: Vec<String>,
    pub skills_dir: Option<String>,
    pub launch: Option<AgentLaunchSpec>,
    pub auth_delivery: Option<AgentAuthDelivery>,
}

impl Default for AgentCapabilities {
    fn default() -> Self {
        Self {
            model_support: AgentModelSupport::Sync,
            supports_mcp: true,
            supports_reasoning_effort: true,
            progressive_skills: true,
            rules_paths: Vec::new(),
            skills_dir: None,
            launch: None,
            auth_delivery: None,
        }
    }
}

impl AgentCapabilities {
    pub const fn supports_model_sync(&self) -> bool {
        self.model_support.supports_model_sync()
    }

    pub const fn supports_model_config(&self) -> bool {
        !matches!(self.model_support, AgentModelSupport::None)
    }

    pub const fn supports_effort(&self) -> bool {
        self.supports_model_sync() && self.supports_reasoning_effort
    }

    pub const fn supports_launch(&self) -> bool {
        self.launch.is_some()
    }

    pub fn primary_rules_filename(&self) -> Option<&str> {
        self.rules_paths
            .iter()
            .find(|p| !p.starts_with("$WORKSPACE/"))
            .or_else(|| self.rules_paths.first())
            .and_then(|p| p.rsplit('/').next())
            .filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentLabelEntry {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub aliases: Vec<String>,
    pub skills_dir: Option<String>,
    pub auth_delivery: Option<AgentAuthDelivery>,
    pub launch: Option<AgentLaunchSpec>,
    pub binary: Option<String>,
    pub probe_paths: Vec<String>,
    pub progressive_skills: Option<bool>,
    pub rules_paths: Vec<String>,
    pub model_support: Option<AgentModelSupport>,
    pub supports_mcp: Option<bool>,
    pub supports_reasoning_effort: Option<bool>,
}

impl AgentLabelEntry {
    pub fn capabilities(&self) -> AgentCapabilities {
        let model_support = self.model_support.unwrap_or_else(|| {
            if self
                .auth_delivery
                .as_ref()
                .is_some_and(|a| a.kind == "manual_override")
            {
                AgentModelSupport::Manual
            } else {
                AgentModelSupport::Sync
            }
        });
        AgentCapabilities {
            model_support,
            supports_mcp: self.supports_mcp.unwrap_or(true),
            supports_reasoning_effort: self
                .supports_reasoning_effort
                .unwrap_or(model_support.supports_model_sync()),
            progressive_skills: self.progressive_skills.unwrap_or(true),
            rules_paths: self.rules_paths.clone(),
            skills_dir: self.skills_dir.clone(),
            launch: self.launch.clone(),
            auth_delivery: self.auth_delivery.clone(),
        }
    }

    fn merge_missing_from(&mut self, other: &Self) {
        merge_aliases(&mut self.aliases, other.aliases.iter().map(String::as_str));
        macro_rules! fill_opt {
            ($($f:ident),* $(,)?) => {
                $(if self.$f.is_none() { self.$f = other.$f.clone(); })*
            };
        }
        macro_rules! fill_vec {
            ($($f:ident),* $(,)?) => {
                $(if self.$f.is_empty() { self.$f = other.$f.clone(); })*
            };
        }
        fill_opt!(
            skills_dir,
            auth_delivery,
            launch,
            binary,
            progressive_skills,
            model_support,
            supports_mcp,
            supports_reasoning_effort
        );
        fill_vec!(probe_paths, rules_paths);
    }
}

fn merge_aliases<'a>(dst: &mut Vec<String>, src: impl IntoIterator<Item = &'a str>) {
    for raw in src {
        let a = raw.trim();
        if !a.is_empty() && !dst.iter().any(|x| x.eq_ignore_ascii_case(a)) {
            dst.push(a.to_string());
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct StoredEntry {
    entry: AgentLabelEntry,
    source: AgentLabelSource,
}

#[derive(Debug, Clone, Default)]
pub struct AgentLabelRegistry {
    entries: BTreeMap<String, StoredEntry>,
    exact_aliases: BTreeMap<String, String>,
    folded_aliases: BTreeMap<String, String>,
}

pub fn strip_agent_prefix(raw: &str) -> &str {
    let trimmed = raw.trim();
    for prefix in ["agent-", "agent_"] {
        if let Some(rest) = strip_prefix_ci(trimmed, prefix) {
            return rest.trim();
        }
    }
    trimmed
}

pub fn strip_adapter_suffix(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if s.eq_ignore_ascii_case("adapter") || s == "适配器" {
            return "";
        }
        let Some(prefix) = [" adapter", "-adapter", "_adapter", " 适配器", "适配器"]
            .into_iter()
            .find_map(|suffix| strip_suffix_ci(s, suffix))
        else {
            break;
        };
        s = prefix.trim_end();
    }
    s
}

pub fn format_fallback_label(raw: &str) -> String {
    let cleaned = strip_adapter_suffix(strip_agent_prefix(raw));
    if cleaned.is_empty() {
        return String::new();
    }
    if !cleaned.is_ascii() || cleaned.chars().any(char::is_uppercase) {
        return cleaned.to_string();
    }
    let words: Vec<String> = cleaned
        .split(|c: char| c == '-' || c == '_' || c.is_whitespace())
        .filter(|w| !w.is_empty())
        .map(title_case_word)
        .collect();
    if words.is_empty() {
        cleaned.to_string()
    } else {
        words.join(" ")
    }
}

pub fn read_manifest_ui_label(plugins_dir: &Path, plugin_id: &str) -> Option<String> {
    parse_manifest_ui_label(
        &std::fs::read_to_string(plugins_dir.join(plugin_id).join("plugin.toml")).ok()?,
    )
}

fn parse_manifest_ui_label(raw: &str) -> Option<String> {
    let mut in_ui = false;
    for line in raw.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_ui = line == "[ui]";
            continue;
        }
        if !in_ui {
            continue;
        }
        if let Some((key, val)) = line.split_once('=')
            && key.trim() == "label"
        {
            let unquoted = val
                .split('#')
                .next()
                .unwrap_or(val)
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim();
            if !unquoted.is_empty() {
                return Some(unquoted.to_string());
            }
        }
    }
    None
}

pub fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (s.len() >= n && s.is_char_boundary(n) && s[..n].eq_ignore_ascii_case(prefix)).then(|| &s[n..])
}

pub fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let n = suffix.len();
    (s.len() >= n
        && s.is_char_boundary(s.len() - n)
        && s[s.len() - n..].eq_ignore_ascii_case(suffix))
    .then(|| &s[..s.len() - n])
}

pub fn strip_brand_affixes(raw: &str) -> &str {
    let mut s = raw.trim();
    if let Some(rest) = strip_prefix_ci(s, "ZenPie ") {
        s = rest.trim();
    }
    for suffix in [" Provider", " Plugin", " 供应商", " 插件"] {
        if let Some(rest) = strip_suffix_ci(s, suffix) {
            s = rest.trim();
        }
    }
    s
}

pub fn split_trailing_paren(name: &str) -> (&str, Option<&str>) {
    let trimmed = name.trim();
    for (open, close) in [('(', ')'), ('（', '）')] {
        if let Some(rest) = trimmed.strip_suffix(close)
            && let Some((head, inner)) = rest.rsplit_once(open)
        {
            let (h, i) = (head.trim(), inner.trim());
            if !h.is_empty() && !i.is_empty() {
                return (h, Some(i));
            }
        }
    }
    (trimmed, None)
}

pub fn is_raw_ascii_slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

fn title_case_word(word: &str) -> String {
    let mut chars = word.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(word.len());
    out.extend(first.to_uppercase());
    out.push_str(chars.as_str());
    out
}

fn normalize_raw_key(raw: &str) -> String {
    strip_adapter_suffix(strip_agent_prefix(raw)).to_ascii_lowercase()
}

fn fold_separators(lower: &str) -> String {
    lower
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-' && *c != '_')
        .collect()
}

fn clean_display_name(raw: &str) -> String {
    strip_adapter_suffix(raw).trim().to_string()
}

fn str_field<'a>(obj: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn str_array_field(obj: &Map<String, Value>, key: &str) -> Vec<String> {
    obj.get(key)
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default()
}

impl AgentLabelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn register_entry(&mut self, mut entry: AgentLabelEntry, source: AgentLabelSource) {
        let id = normalize_raw_key(&entry.id);
        if id.is_empty() {
            return;
        }
        entry.id = id.clone();
        let cleaned_label = clean_display_name(&entry.label);
        entry.label = if cleaned_label.is_empty() {
            format_fallback_label(&id)
        } else {
            cleaned_label
        };
        let cleaned_short = entry.short_label.trim();
        entry.short_label = if cleaned_short.is_empty() {
            entry.label.clone()
        } else {
            cleaned_short.to_string()
        };
        entry.skills_dir = entry
            .skills_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut aliases = Vec::new();
        merge_aliases(&mut aliases, entry.aliases.iter().map(String::as_str));
        entry.aliases = aliases;

        let should_replace = self
            .entries
            .get(&id)
            .is_none_or(|existing| source >= existing.source);

        self.index_alias(&id, &id);
        self.index_alias(&format!("agent-{id}"), &id);
        self.index_alias(&entry.label, &id);
        self.index_alias(&entry.short_label, &id);
        for alias in &entry.aliases {
            self.index_alias(alias, &id);
        }

        if should_replace {
            if source != AgentLabelSource::ListAgents
                && let Some(existing) = self.entries.get(&id)
            {
                entry.merge_missing_from(&existing.entry);
            }
            self.entries.insert(id, StoredEntry { entry, source });
        } else if let Some(existing) = self.entries.get_mut(&id) {
            existing.entry.merge_missing_from(&entry);
        }
    }

    pub fn remove_plugin(&mut self, plugin_id: &str) {
        let key = self.canonical_key(plugin_id);
        if !key.is_empty() && self.entries.remove(&key).is_some() {
            self.exact_aliases.retain(|_, v| v != &key);
            self.folded_aliases.retain(|_, v| v != &key);
        }
    }

    pub fn register_plugin_name(
        &mut self,
        plugin_id: &str,
        display_name: &str,
        source: AgentLabelSource,
    ) {
        let id = normalize_raw_key(plugin_id);
        if id.is_empty() {
            return;
        }
        let cleaned = clean_display_name(display_name);
        let cleaned_no_prefix = strip_agent_prefix(&cleaned);
        let is_bare_id = cleaned_no_prefix.is_empty()
            || cleaned_no_prefix.eq_ignore_ascii_case(&id)
            || cleaned.eq_ignore_ascii_case(plugin_id.trim());
        let effective_source = if is_bare_id && source == AgentLabelSource::DisplayName {
            AgentLabelSource::BareId
        } else {
            source
        };
        let label = if cleaned.is_empty() || is_bare_id {
            format_fallback_label(&id)
        } else {
            cleaned
        };
        self.register_entry(
            AgentLabelEntry {
                id,
                short_label: label.clone(),
                label,
                aliases: Vec::new(),
                skills_dir: None,
                auth_delivery: None,
                launch: None,
                binary: None,
                probe_paths: Vec::new(),
                progressive_skills: None,
                rules_paths: Vec::new(),
                model_support: None,
                supports_mcp: None,
                supports_reasoning_effort: None,
            },
            effective_source,
        );
    }

    pub fn register_from_list_agents_json(
        &mut self,
        value: &Value,
        fallback_plugin_id: Option<&str>,
    ) -> usize {
        let items: Vec<&Value> = if let Some(arr) = value.as_array() {
            arr.iter().collect()
        } else if let Some(arr) = value.get("agents").and_then(Value::as_array) {
            arr.iter().collect()
        } else if value.is_object() {
            vec![value]
        } else {
            return 0;
        };

        let mut count = 0usize;
        for item in items {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(raw_id) = str_field(obj, "id")
                .or_else(|| str_field(obj, "tool"))
                .or(fallback_plugin_id)
            else {
                continue;
            };
            let canonical_id = normalize_raw_key(raw_id);
            if canonical_id.is_empty() {
                continue;
            }
            let label = str_field(obj, "label")
                .or_else(|| str_field(obj, "name"))
                .map(clean_display_name)
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| format_fallback_label(&canonical_id));
            let short_label = str_field(obj, "short_label")
                .map(str::to_string)
                .unwrap_or_else(|| label.clone());
            let mut aliases = str_array_field(obj, "aliases");
            for extra in [fallback_plugin_id, str_field(obj, "tool")]
                .into_iter()
                .flatten()
            {
                let norm = normalize_raw_key(extra);
                if !norm.is_empty() && norm != canonical_id {
                    aliases.push(norm);
                }
            }
            let auth_delivery = obj
                .get("auth_delivery")
                .and_then(Value::as_object)
                .map(|ad| AgentAuthDelivery {
                    kind: str_field(ad, "kind")
                        .unwrap_or("desktop_key_store")
                        .to_string(),
                    agent_key_id: str_field(ad, "agent_key_id")
                        .unwrap_or(&canonical_id)
                        .to_string(),
                    notice: str_field(ad, "notice").unwrap_or_default().to_string(),
                });
            let launch = obj
                .get("launch")
                .filter(|v| !v.is_null())
                .and_then(|v| zenpie_x::json::from_value::<AgentLaunchSpec>(v.clone()).ok())
                .filter(|spec| spec.validate().is_ok());
            self.register_entry(
                AgentLabelEntry {
                    id: canonical_id,
                    label,
                    short_label,
                    aliases,
                    skills_dir: str_field(obj, "skills_dir").map(str::to_string),
                    auth_delivery,
                    launch,
                    binary: str_field(obj, "binary").map(str::to_string),
                    probe_paths: str_array_field(obj, "probe_paths"),
                    progressive_skills: obj.get("progressive_skills").and_then(Value::as_bool),
                    rules_paths: str_array_field(obj, "rules_paths"),
                    model_support: str_field(obj, "model_support")
                        .and_then(AgentModelSupport::parse),
                    supports_mcp: obj.get("supports_mcp").and_then(Value::as_bool),
                    supports_reasoning_effort: obj
                        .get("supports_reasoning_effort")
                        .and_then(Value::as_bool),
                },
                AgentLabelSource::ListAgents,
            );
            count += 1;
        }
        count
    }

    pub fn register_live_agent_rows(&mut self, rows: &[LiveAgentRow]) {
        for row in rows {
            self.register_plugin_name(&row.plugin_id, &row.name, AgentLabelSource::DisplayName);
        }
    }

    pub fn register_local_plugins(&mut self, snap: &LocalPluginsSnapshot) {
        for row in &snap.installed {
            if row.slots.iter().any(|s| s == "agent") {
                self.register_plugin_name(&row.id, &row.name, AgentLabelSource::DisplayName);
            }
        }
    }

    pub fn register_remote_catalog(&mut self, snap: &RemoteCatalogSnapshot) {
        for row in &snap.catalog {
            if row.entry.slots.iter().any(|s| s.slot == "agent") {
                self.register_plugin_name(
                    &row.entry.id,
                    &row.entry.name,
                    AgentLabelSource::Catalog,
                );
            }
        }
    }

    pub fn entry(&self, raw: &str) -> Option<&AgentLabelEntry> {
        let key = self.canonical_key(raw);
        (!key.is_empty())
            .then(|| self.entries.get(&key).map(|s| &s.entry))
            .flatten()
    }

    pub fn canonical_key(&self, raw: &str) -> String {
        let lower = normalize_raw_key(raw);
        if lower.is_empty() {
            return String::new();
        }
        if let Some(canonical) = self.exact_aliases.get(&lower) {
            return canonical.clone();
        }
        let folded = fold_separators(&lower);
        if !folded.is_empty()
            && let Some(canonical) = self.folded_aliases.get(&folded)
        {
            return canonical.clone();
        }
        lower
    }

    fn resolve_field(&self, raw: &str, short: bool) -> String {
        let key = self.canonical_key(raw);
        if key.is_empty() {
            return String::new();
        }
        self.entries
            .get(&key)
            .map(|s| {
                if short {
                    &s.entry.short_label
                } else {
                    &s.entry.label
                }
            })
            .cloned()
            .unwrap_or_else(|| format_fallback_label(raw))
    }

    fn resolve_entry_with_fallback(
        &self,
        plugin_id: &str,
        fallback_name: &str,
    ) -> Option<&AgentLabelEntry> {
        let key = self.canonical_key(plugin_id);
        (!key.is_empty())
            .then(|| self.entries.get(&key))
            .flatten()
            .filter(|s| {
                s.source >= AgentLabelSource::DisplayName
                    || clean_display_name(fallback_name).is_empty()
            })
            .map(|s| &s.entry)
    }

    pub fn resolve_label(&self, raw: &str) -> String {
        self.resolve_field(raw, false)
    }

    pub fn resolve_label_with_fallback(&self, plugin_id: &str, fallback_name: &str) -> String {
        if let Some(entry) = self.resolve_entry_with_fallback(plugin_id, fallback_name) {
            return entry.label.clone();
        }
        let fallback_cleaned = format_fallback_label(fallback_name);
        if !fallback_cleaned.is_empty() {
            return fallback_cleaned;
        }
        self.entry(plugin_id)
            .map(|e| e.label.clone())
            .unwrap_or_else(|| format_fallback_label(plugin_id))
    }

    pub fn resolve_short_label(&self, raw: &str) -> String {
        self.resolve_field(raw, true)
    }

    pub fn resolve_short_label_with_fallback(
        &self,
        plugin_id: &str,
        fallback_name: &str,
    ) -> String {
        self.resolve_entry_with_fallback(plugin_id, fallback_name)
            .map(|e| e.short_label.clone())
            .unwrap_or_else(|| self.resolve_label_with_fallback(plugin_id, fallback_name))
    }

    fn index_alias(&mut self, raw_alias: &str, canonical_id: &str) {
        let lower = normalize_raw_key(raw_alias);
        if lower.is_empty() {
            return;
        }
        self.exact_aliases
            .entry(lower.clone())
            .or_insert_with(|| canonical_id.to_string());
        let folded = fold_separators(&lower);
        if !folded.is_empty() {
            self.folded_aliases
                .entry(folded)
                .or_insert_with(|| canonical_id.to_string());
        }
    }
}

#[derive(Default)]
struct GlobalAgentLabelState {
    registry: AgentLabelRegistry,
    queried_wasm_plugins: BTreeMap<String, Option<String>>,
}

static GLOBAL_AGENT_LABELS: LazyLock<RwLock<GlobalAgentLabelState>> =
    LazyLock::new(|| RwLock::new(GlobalAgentLabelState::default()));

fn read_global<R>(f: impl FnOnce(&AgentLabelRegistry) -> R) -> R {
    f(&GLOBAL_AGENT_LABELS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .registry)
}

fn write_global<R>(f: impl FnOnce(&mut GlobalAgentLabelState) -> R) -> R {
    f(&mut GLOBAL_AGENT_LABELS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner))
}

pub fn snapshot_registry() -> AgentLabelRegistry {
    read_global(Clone::clone)
}

pub fn canonical_agent_key(raw: &str) -> String {
    read_global(|reg| reg.canonical_key(raw))
}

pub fn resolve_agent_label(raw: &str) -> String {
    read_global(|reg| reg.resolve_label(raw))
}

pub fn resolve_agent_label_with_fallback(plugin_id: &str, fallback_name: &str) -> String {
    read_global(|reg| reg.resolve_label_with_fallback(plugin_id, fallback_name))
}

pub fn auth_delivery_for(raw: &str) -> Option<AgentAuthDelivery> {
    read_global(|reg| reg.entry(raw).and_then(|e| e.auth_delivery.clone()))
}

pub fn launch_spec_for(raw: &str) -> Option<AgentLaunchSpec> {
    read_global(|reg| reg.entry(raw).and_then(|e| e.launch.clone()))
}

pub fn binary_for(raw: &str) -> Option<String> {
    read_global(|reg| reg.entry(raw).and_then(|e| e.binary.clone()))
}

pub fn capabilities_for(raw: &str) -> AgentCapabilities {
    read_global(|reg| {
        reg.entry(raw)
            .map(AgentLabelEntry::capabilities)
            .unwrap_or_default()
    })
}

pub fn register_list_agents_json(value: &Value, fallback_plugin_id: Option<&str>) -> usize {
    write_global(|state| {
        state
            .registry
            .register_from_list_agents_json(value, fallback_plugin_id)
    })
}

pub fn sync_from_live_agent_rows(rows: &[LiveAgentRow]) {
    write_global(|state| state.registry.register_live_agent_rows(rows));
}

pub fn sync_from_local_plugins(snap: &LocalPluginsSnapshot) {
    write_global(|state| state.registry.register_local_plugins(snap));
}

pub fn sync_from_remote_catalog(snap: &RemoteCatalogSnapshot) {
    write_global(|state| state.registry.register_remote_catalog(snap));
}

pub fn sync_from_local_host(host: &LocalHost) {
    let plugins = host.plugins();
    write_global(|state| {
        for p in plugins
            .iter()
            .filter(|p| p.slots.iter().any(|s| s == "agent"))
        {
            let display = p.ui_label.as_deref().unwrap_or(&p.name);
            state
                .registry
                .register_plugin_name(&p.id, display, AgentLabelSource::DisplayName);
        }
    });
}

pub async fn refresh_from_local_host_async(host: &LocalHost) {
    sync_from_local_host(host);
    let installed_agents: Vec<_> = host
        .plugins()
        .into_iter()
        .filter(|p| p.slots.iter().any(|s| s == "agent"))
        .collect();
    let installed_ids: BTreeSet<String> = installed_agents.iter().map(|p| p.id.clone()).collect();
    let active_wasm_ids: BTreeSet<String> = installed_agents
        .iter()
        .filter(|p| p.state == LocalState::Active && p.kind == "wasm")
        .map(|p| p.id.clone())
        .collect();
    write_global(|state| {
        let removed: Vec<String> = state
            .queried_wasm_plugins
            .keys()
            .filter(|id| !installed_ids.contains(*id))
            .cloned()
            .collect();
        for pid in &removed {
            state.registry.remove_plugin(pid);
        }
        state
            .queried_wasm_plugins
            .retain(|id, _| active_wasm_ids.contains(id));
    });

    let candidates: Vec<(String, Option<String>)> = {
        let guard = GLOBAL_AGENT_LABELS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        installed_agents
            .into_iter()
            .filter(|p| {
                p.state == LocalState::Active
                    && p.kind == "wasm"
                    && guard.queried_wasm_plugins.get(&p.id) != Some(&p.sha256)
            })
            .map(|p| (p.id, p.sha256))
            .collect()
    };

    for (plugin_id, sha256) in candidates {
        let payload = host
            .call_agent(&plugin_id, "list-agents", json!({}))
            .await
            .ok();
        write_global(|state| {
            if let Some(p) = payload {
                state
                    .registry
                    .register_from_list_agents_json(&p, Some(&plugin_id));
            }
            state.queried_wasm_plugins.insert(plugin_id, sha256);
        });
    }
}
