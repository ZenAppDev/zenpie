use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{LazyLock, RwLock};

use serde_json::{Value, json};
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
        let mut stripped_any = false;
        for suffix in [" adapter", "-adapter", "_adapter", " 适配器", "适配器"] {
            if let Some(prefix) = strip_suffix_ci(s, suffix) {
                s = prefix.trim_end();
                stripped_any = true;
                break;
            }
        }
        if !stripped_any {
            break;
        }
    }
    s
}

pub fn format_fallback_label(raw: &str) -> String {
    let cleaned = strip_adapter_suffix(strip_agent_prefix(raw));
    if cleaned.is_empty() {
        return String::new();
    }
    let has_upper = cleaned.chars().any(char::is_uppercase);
    let has_non_ascii = !cleaned.is_ascii();
    if has_upper || has_non_ascii {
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
    let manifest_path = plugins_dir.join(plugin_id).join("plugin.toml");
    let raw = std::fs::read_to_string(manifest_path).ok()?;
    parse_manifest_ui_label(&raw)
}

fn parse_manifest_ui_label(raw: &str) -> Option<String> {
    let mut in_ui_section = false;
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            in_ui_section = trimmed == "[ui]";
            continue;
        }
        if !in_ui_section {
            continue;
        }
        let Some((key, val)) = trimmed.split_once('=') else {
            continue;
        };
        if key.trim() == "label" {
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
    if s.len() >= n && s.is_char_boundary(n) && s[..n].eq_ignore_ascii_case(prefix) {
        Some(&s[n..])
    } else {
        None
    }
}

pub fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let n = suffix.len();
    if s.len() >= n
        && s.is_char_boundary(s.len() - n)
        && s[s.len() - n..].eq_ignore_ascii_case(suffix)
    {
        Some(&s[..s.len() - n])
    } else {
        None
    }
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
    match chars.next() {
        Some(first) => {
            let mut out = String::with_capacity(word.len());
            out.extend(first.to_uppercase());
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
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
        let cleaned_short = entry.short_label.trim().to_string();
        entry.short_label = if cleaned_short.is_empty() {
            entry.label.clone()
        } else {
            cleaned_short
        };
        entry.skills_dir = entry
            .skills_dir
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string);

        let mut normalized_aliases: Vec<String> = Vec::new();
        for alias in entry.aliases {
            let a = alias.trim();
            if !a.is_empty() && !normalized_aliases.iter().any(|x| x.eq_ignore_ascii_case(a)) {
                normalized_aliases.push(a.to_string());
            }
        }
        entry.aliases = normalized_aliases;

        let should_replace = match self.entries.get(&id) {
            Some(existing) => source >= existing.source,
            None => true,
        };

        self.index_alias(&id, &id);
        self.index_alias(&format!("agent-{id}"), &id);
        self.index_alias(&entry.label, &id);
        self.index_alias(&entry.short_label, &id);
        for alias in &entry.aliases {
            self.index_alias(alias, &id);
        }

        if should_replace {
            let merged_aliases = match self.entries.get(&id) {
                Some(existing) => {
                    let mut combined = entry.aliases.clone();
                    for a in &existing.entry.aliases {
                        if !combined.iter().any(|x| x.eq_ignore_ascii_case(a)) {
                            combined.push(a.clone());
                        }
                    }
                    combined
                }
                None => entry.aliases.clone(),
            };
            let merged_skills_dir = entry.skills_dir.clone().or_else(|| {
                self.entries
                    .get(&id)
                    .and_then(|e| e.entry.skills_dir.clone())
            });
            let merged_auth_delivery = entry.auth_delivery.clone().or_else(|| {
                self.entries
                    .get(&id)
                    .and_then(|e| e.entry.auth_delivery.clone())
            });
            let merged_launch = entry
                .launch
                .clone()
                .or_else(|| self.entries.get(&id).and_then(|e| e.entry.launch.clone()));
            let merged_binary = entry
                .binary
                .clone()
                .or_else(|| self.entries.get(&id).and_then(|e| e.entry.binary.clone()));
            let merged_probe_paths = if !entry.probe_paths.is_empty() {
                entry.probe_paths.clone()
            } else {
                self.entries
                    .get(&id)
                    .map(|e| e.entry.probe_paths.clone())
                    .unwrap_or_default()
            };
            entry.aliases = merged_aliases;
            entry.skills_dir = merged_skills_dir;
            entry.auth_delivery = merged_auth_delivery;
            entry.launch = merged_launch;
            entry.binary = merged_binary;
            entry.probe_paths = merged_probe_paths;
            entry.progressive_skills = entry.progressive_skills.or_else(|| {
                self.entries
                    .get(&id)
                    .and_then(|e| e.entry.progressive_skills)
            });
            self.entries.insert(id, StoredEntry { entry, source });
        } else if let Some(existing) = self.entries.get_mut(&id) {
            for a in entry.aliases {
                if !existing
                    .entry
                    .aliases
                    .iter()
                    .any(|x| x.eq_ignore_ascii_case(&a))
                {
                    existing.entry.aliases.push(a);
                }
            }
            if existing.entry.skills_dir.is_none() && entry.skills_dir.is_some() {
                existing.entry.skills_dir = entry.skills_dir;
            }
            if existing.entry.auth_delivery.is_none() && entry.auth_delivery.is_some() {
                existing.entry.auth_delivery = entry.auth_delivery;
            }
            if existing.entry.launch.is_none() && entry.launch.is_some() {
                existing.entry.launch = entry.launch;
            }
            if existing.entry.binary.is_none() && entry.binary.is_some() {
                existing.entry.binary = entry.binary;
            }
            if existing.entry.probe_paths.is_empty() && !entry.probe_paths.is_empty() {
                existing.entry.probe_paths = entry.probe_paths;
            }
            if existing.entry.progressive_skills.is_none() && entry.progressive_skills.is_some() {
                existing.entry.progressive_skills = entry.progressive_skills;
            }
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
            let raw_id = str_field(obj, "id")
                .or_else(|| str_field(obj, "tool"))
                .or(fallback_plugin_id);
            let Some(raw_id) = raw_id else {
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
            let mut aliases: Vec<String> = obj
                .get("aliases")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(pid) = fallback_plugin_id {
                let norm_pid = normalize_raw_key(pid);
                if !norm_pid.is_empty() && norm_pid != canonical_id {
                    aliases.push(norm_pid);
                }
            }
            if let Some(tool) = str_field(obj, "tool") {
                let norm_tool = normalize_raw_key(tool);
                if !norm_tool.is_empty() && norm_tool != canonical_id {
                    aliases.push(norm_tool);
                }
            }
            let skills_dir = str_field(obj, "skills_dir").map(str::to_string);
            let auth_delivery = obj
                .get("auth_delivery")
                .and_then(Value::as_object)
                .map(|ad| {
                    let kind = str_field(ad, "kind")
                        .unwrap_or("desktop_key_store")
                        .to_string();
                    let agent_key_id = str_field(ad, "agent_key_id")
                        .unwrap_or(&canonical_id)
                        .to_string();
                    let notice = str_field(ad, "notice").unwrap_or_default().to_string();
                    AgentAuthDelivery {
                        kind,
                        agent_key_id,
                        notice,
                    }
                });
            let launch = obj
                .get("launch")
                .filter(|v| !v.is_null())
                .and_then(|v| serde_json::from_value::<AgentLaunchSpec>(v.clone()).ok())
                .filter(|spec| spec.validate().is_ok());
            let binary = str_field(obj, "binary").map(str::to_string);
            let probe_paths: Vec<String> = obj
                .get("probe_paths")
                .and_then(Value::as_array)
                .map(|arr| {
                    arr.iter()
                        .filter_map(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let progressive_skills = obj.get("progressive_skills").and_then(Value::as_bool);
            self.register_entry(
                AgentLabelEntry {
                    id: canonical_id,
                    label,
                    short_label,
                    aliases,
                    skills_dir,
                    auth_delivery,
                    launch,
                    binary,
                    probe_paths,
                    progressive_skills,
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
        if key.is_empty() {
            return None;
        }
        self.entries.get(&key).map(|s| &s.entry)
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

    pub fn resolve_label(&self, raw: &str) -> String {
        let key = self.canonical_key(raw);
        if key.is_empty() {
            return String::new();
        }
        if let Some(stored) = self.entries.get(&key) {
            return stored.entry.label.clone();
        }
        format_fallback_label(raw)
    }

    pub fn resolve_label_with_fallback(&self, plugin_id: &str, fallback_name: &str) -> String {
        let key = self.canonical_key(plugin_id);
        if !key.is_empty()
            && let Some(stored) = self.entries.get(&key)
            && (stored.source >= AgentLabelSource::DisplayName
                || clean_display_name(fallback_name).is_empty())
        {
            return stored.entry.label.clone();
        }
        let fallback_cleaned = format_fallback_label(fallback_name);
        if !fallback_cleaned.is_empty() {
            return fallback_cleaned;
        }
        if !key.is_empty()
            && let Some(stored) = self.entries.get(&key)
        {
            return stored.entry.label.clone();
        }
        format_fallback_label(plugin_id)
    }

    pub fn resolve_short_label(&self, raw: &str) -> String {
        let key = self.canonical_key(raw);
        if key.is_empty() {
            return String::new();
        }
        if let Some(stored) = self.entries.get(&key) {
            return stored.entry.short_label.clone();
        }
        format_fallback_label(raw)
    }

    pub fn resolve_short_label_with_fallback(
        &self,
        plugin_id: &str,
        fallback_name: &str,
    ) -> String {
        let key = self.canonical_key(plugin_id);
        if !key.is_empty()
            && let Some(stored) = self.entries.get(&key)
            && (stored.source >= AgentLabelSource::DisplayName
                || clean_display_name(fallback_name).is_empty())
        {
            return stored.entry.short_label.clone();
        }
        self.resolve_label_with_fallback(plugin_id, fallback_name)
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

fn str_field<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

#[derive(Default)]
struct GlobalAgentLabelState {
    registry: AgentLabelRegistry,

    queried_wasm_plugins: BTreeMap<String, Option<String>>,
}

static GLOBAL_AGENT_LABELS: LazyLock<RwLock<GlobalAgentLabelState>> =
    LazyLock::new(|| RwLock::new(GlobalAgentLabelState::default()));

fn read_global<R>(f: impl FnOnce(&AgentLabelRegistry) -> R) -> R {
    let guard = GLOBAL_AGENT_LABELS
        .read()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&guard.registry)
}

fn write_global<R>(f: impl FnOnce(&mut GlobalAgentLabelState) -> R) -> R {
    let mut guard = GLOBAL_AGENT_LABELS
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    f(&mut guard)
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

pub fn supports_progressive_skills(raw: &str) -> bool {
    read_global(|reg| {
        reg.entry(raw)
            .and_then(|e| e.progressive_skills)
            .unwrap_or(true)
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
    write_global(|state| {
        state.registry.register_live_agent_rows(rows);
    });
}

pub fn sync_from_local_plugins(snap: &LocalPluginsSnapshot) {
    write_global(|state| {
        state.registry.register_local_plugins(snap);
    });
}

pub fn sync_from_remote_catalog(snap: &RemoteCatalogSnapshot) {
    write_global(|state| {
        state.registry.register_remote_catalog(snap);
    });
}

pub fn sync_from_local_host(host: &LocalHost) {
    let plugins = host.plugins();
    write_global(|state| {
        for p in &plugins {
            if !p.slots.iter().any(|s| s == "agent") {
                continue;
            }
            let display = p.ui_label.as_deref().unwrap_or(&p.name);
            state
                .registry
                .register_plugin_name(&p.id, display, AgentLabelSource::DisplayName);
        }
    });
}

pub async fn refresh_from_local_host_async(host: &LocalHost) {
    sync_from_local_host(host);
    let candidates: Vec<(String, Option<String>)> = {
        let plugins = host.plugins();
        let guard = GLOBAL_AGENT_LABELS
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        plugins
            .into_iter()
            .filter(|p| {
                p.state == LocalState::Active
                    && p.kind == "wasm"
                    && p.slots.iter().any(|s| s == "agent")
                    && guard.queried_wasm_plugins.get(&p.id) != Some(&p.sha256)
            })
            .map(|p| (p.id, p.sha256))
            .collect()
    };

    for (plugin_id, sha256) in candidates {
        match host.call_agent(&plugin_id, "list-agents", json!({})).await {
            Ok(payload) => {
                write_global(|state| {
                    state
                        .registry
                        .register_from_list_agents_json(&payload, Some(&plugin_id));
                    state.queried_wasm_plugins.insert(plugin_id, sha256);
                });
            }
            Err(_) => {
                write_global(|state| {
                    state.queried_wasm_plugins.insert(plugin_id, sha256);
                });
            }
        }
    }
}

#[cfg(test)]
mod tests;
