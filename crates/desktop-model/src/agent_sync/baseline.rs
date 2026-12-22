use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use zenpie_agent::{ChangeGroup, ChangeKind, FileChange, Preview, SKILL_MANIFEST};

use super::inspect::strip_jsonc_comments;
use super::is_rule_file_path;

const BASELINES_SUBDIR: &str = "agent-takeover-baselines";
const BASELINE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineFileEntry {
    pub path: String,

    pub real: PathBuf,

    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineMcpEntry {
    pub path: String,

    pub real: PathBuf,

    pub keys: Vec<String>,

    pub value: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverBaseline {
    pub schema_version: u32,
    pub plugin_id: String,
    #[serde(default)]
    pub captured_at: u64,

    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub files: BTreeMap<String, BaselineFileEntry>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_mcp_entries: Vec<BaselineMcpEntry>,

    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub removed_model_entries: Vec<BaselineMcpEntry>,
}

impl TakeoverBaseline {
    fn empty(plugin_id: &str) -> Self {
        Self {
            schema_version: BASELINE_SCHEMA_VERSION,
            plugin_id: plugin_id.to_string(),
            captured_at: zenpie_x::now_unix_secs(),
            files: BTreeMap::new(),
            removed_mcp_entries: Vec::new(),
            removed_model_entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
            && self.removed_mcp_entries.is_empty()
            && self.removed_model_entries.is_empty()
    }
}

fn baseline_path(data_dir: &Path, plugin_id: &str) -> Option<PathBuf> {
    if plugin_id.is_empty()
        || plugin_id.starts_with('.')
        || !plugin_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return None;
    }
    Some(
        data_dir
            .join(BASELINES_SUBDIR)
            .join(format!("{plugin_id}.json")),
    )
}

pub fn load_takeover_baseline(data_dir: &Path, plugin_id: &str) -> Option<TakeoverBaseline> {
    let path = baseline_path(data_dir, plugin_id)?;
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: TakeoverBaseline = zenpie_x::json::from_str(&raw).ok()?;
    (!parsed.is_empty()).then_some(parsed)
}

fn save_takeover_baseline(
    data_dir: &Path,
    plugin_id: &str,
    baseline: &TakeoverBaseline,
) -> Result<(), String> {
    let Some(path) = baseline_path(data_dir, plugin_id) else {
        return Err(format!("无效的插件标识：{plugin_id}"));
    };
    let bytes = zenpie_x::json::to_vec_pretty(baseline)
        .map_err(|e| format!("序列化覆盖前基线失败：{e}"))?;
    zenpie_x::atomic_write(&path, &bytes)
        .map_err(|e| format!("写入覆盖前基线 {} 失败：{e}", path.display()))
}

pub fn clear_takeover_baseline(data_dir: &Path, plugin_id: &str) {
    if let Some(path) = baseline_path(data_dir, plugin_id) {
        let _ = zenpie_x::remove_if_exists(&path);
    }
}

fn strip_zenpie_managed_blocks(doc: &str) -> Option<String> {
    let mut in_block = false;
    let mut kept = Vec::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("<!-- zenpie:begin") {
            in_block = true;
            continue;
        }
        if trimmed == "<!-- zenpie:end -->" {
            in_block = false;
            continue;
        }
        if !in_block {
            kept.push(line);
        }
    }
    let joined = kept.join("\n");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(format!("{trimmed}\n"))
    }
}

fn is_active_global_rules_path(virt: &str, declared_rules: &[String]) -> bool {
    if virt.starts_with("$WORKSPACE/") {
        return false;
    }
    if !declared_rules.is_empty() {
        return declared_rules.iter().any(|r| r == virt);
    }
    is_rule_file_path(virt)
}

fn is_private_pruned_file(ch: &FileChange, skills_dir: Option<&str>) -> bool {
    if ch.kind() != ChangeKind::Delete || !matches!(ch.group, ChangeGroup::Config) || ch.is_binary {
        return false;
    }
    if ch.path.starts_with("$WORKSPACE/")
        || ch.path.ends_with(SKILL_MANIFEST)
        || ch.path.ends_with(".zenpie-bak")
        || ch.path.contains("/zenpie-skills/")
    {
        return false;
    }
    let under_skills = match skills_dir {
        Some(dir) if !dir.trim().is_empty() => {
            let prefix = format!("{}/", dir.trim_end_matches('/'));
            ch.path.starts_with(&prefix)
        }
        _ => ch.path.contains("/skills/") || ch.path.contains("/prompts/"),
    };
    if !under_skills {
        return false;
    }

    let mut ancestor = ch.real.parent();
    for _ in 0..4 {
        let Some(dir) = ancestor else { break };
        if dir.join(SKILL_MANIFEST).is_file() {
            return false;
        }
        ancestor = dir.parent();
    }
    true
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ContainerKind {
    Mcp,
    Model,
}

#[derive(Clone, Copy)]
struct ContainerSpec {
    kind: ContainerKind,
    prefix: &'static [&'static str],
    skip_keys: &'static [&'static str],
    skip_prefix: Option<&'static str>,
}

const JSONC_CONTAINERS: &[ContainerSpec] = &[
    ContainerSpec {
        kind: ContainerKind::Mcp,
        prefix: &["mcp", "servers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Mcp,
        prefix: &["mcpServers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Mcp,
        prefix: &["context_servers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Mcp,
        prefix: &["mcp"],
        skip_keys: &["zenpie", "servers", "$schema"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Model,
        prefix: &["providers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Model,
        prefix: &["provider"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Model,
        prefix: &["language_models", "openai_compatible"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
];

const TOML_CONTAINERS: &[ContainerSpec] = &[
    ContainerSpec {
        kind: ContainerKind::Mcp,
        prefix: &["mcp_servers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Mcp,
        prefix: &["mcp", "servers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Model,
        prefix: &["providers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Model,
        prefix: &["models"],
        skip_keys: &[],
        skip_prefix: Some("zenpie/"),
    },
];

const YAML_CONTAINERS: &[ContainerSpec] = &[
    ContainerSpec {
        kind: ContainerKind::Mcp,
        prefix: &["extensions"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Model,
        prefix: &["providers"],
        skip_keys: &["zenpie"],
        skip_prefix: None,
    },
    ContainerSpec {
        kind: ContainerKind::Model,
        prefix: &["modelRoles"],
        skip_keys: &[],
        skip_prefix: None,
    },
];

fn value_at_path<'a>(doc: &'a Value, prefix: &[&str]) -> Option<&'a Map<String, Value>> {
    let mut cur = doc;
    for seg in prefix {
        cur = cur.as_object()?.get(*seg)?;
    }
    cur.as_object()
}

fn split_toml_path(header: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    let mut escaped = false;
    let mut had_token = false;
    for ch in header.chars() {
        if let Some(q) = quote {
            if q == '"' && escaped {
                cur.push(ch);
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '"' | '\'' => {
                quote = Some(ch);
                had_token = true;
            }
            '.' => {
                let seg = cur.trim().to_string();
                if had_token || !seg.is_empty() {
                    out.push(seg);
                }
                cur.clear();
                had_token = false;
            }
            _ => cur.push(ch),
        }
    }
    let seg = cur.trim().to_string();
    if had_token || !seg.is_empty() {
        out.push(seg);
    }
    out
}

fn strip_toml_inline_comment(raw: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if let Some(q) = quote {
            if q == '"' && escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '#' => return raw[..idx].trim(),
            _ => {}
        }
    }
    raw.trim()
}

fn split_top_level_csv(raw: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0usize;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (idx, ch) in raw.char_indices() {
        if let Some(q) = quote {
            if q == '"' && escaped {
                escaped = false;
            } else if q == '"' && ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '[' | '{' => depth += 1,
            ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                let seg = raw[start..idx].trim();
                if !seg.is_empty() {
                    parts.push(seg);
                }
                start = idx + 1;
            }
            _ => {}
        }
    }
    let tail = raw[start..].trim();
    if !tail.is_empty() {
        parts.push(tail);
    }
    parts
}

fn parse_scalar_or_inline(raw: &str) -> Option<Value> {
    let s = strip_toml_inline_comment(raw);
    if s.is_empty() {
        return None;
    }
    if s == "true" {
        return Some(Value::Bool(true));
    }
    if s == "false" {
        return Some(Value::Bool(false));
    }
    if s.starts_with('"') && s.ends_with('"') && s.len() >= 2 {
        return zenpie_x::json::from_str::<Value>(s).ok();
    }
    if s.starts_with('\'') && s.ends_with('\'') && s.len() >= 2 {
        return Some(Value::String(s[1..s.len() - 1].to_string()));
    }
    if s.starts_with('[') && s.ends_with(']') && s.len() >= 2 {
        let inner = &s[1..s.len() - 1];
        let mut items = Vec::new();
        for part in split_top_level_csv(inner) {
            items.push(parse_scalar_or_inline(part)?);
        }
        return Some(Value::Array(items));
    }
    if s.starts_with('{') && s.ends_with('}') && s.len() >= 2 {
        let inner = &s[1..s.len() - 1];
        let mut map = Map::new();
        for part in split_top_level_csv(inner) {
            let (k, v) = part.split_once('=').or_else(|| part.split_once(':'))?;
            let key = k.trim().trim_matches('"').trim_matches('\'').to_string();
            map.insert(key, parse_scalar_or_inline(v)?);
        }
        return Some(Value::Object(map));
    }
    if let Ok(n) = s.replace('_', "").parse::<i64>() {
        return Some(Value::from(n));
    }
    if let Ok(f) = s.replace('_', "").parse::<f64>()
        && f.is_finite()
    {
        return serde_json::Number::from_f64(f).map(Value::Number);
    }
    Some(Value::String(s.to_string()))
}

fn insert_nested_value(root: &mut Map<String, Value>, path: &[String], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        return;
    };
    let mut cur = root;
    for seg in parents {
        cur = cur
            .entry(seg.clone())
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .expect("nested object");
    }
    cur.insert(last.clone(), value);
}

fn ensure_nested_table(root: &mut Map<String, Value>, path: &[String]) {
    let mut cur = root;
    for seg in path {
        let entry = cur
            .entry(seg.clone())
            .or_insert_with(|| Value::Object(Map::new()));
        if !entry.is_object() {
            *entry = Value::Object(Map::new());
        }
        cur = entry.as_object_mut().expect("object");
    }
}

fn parse_toml_object(raw: &str) -> Option<Value> {
    let content = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut root = Map::new();
    let mut cur_table: Vec<String> = Vec::new();
    for line in content.lines() {
        let trimmed = strip_toml_inline_comment(line.trim());
        if trimmed.is_empty() {
            continue;
        }
        if trimmed.starts_with('[') && !trimmed.starts_with("[[") && trimmed.ends_with(']') {
            cur_table = split_toml_path(&trimmed[1..trimmed.len() - 1]);
            ensure_nested_table(&mut root, &cur_table);
            continue;
        }
        if let Some((lhs, rhs)) = trimmed.split_once('=') {
            let mut full = cur_table.clone();
            full.extend(split_toml_path(lhs));
            if let Some(val) = parse_scalar_or_inline(rhs) {
                insert_nested_value(&mut root, &full, val);
            }
        }
    }
    Some(Value::Object(root))
}

fn parse_yaml_mapping_block(lines: &[&str], idx: &mut usize, min_indent: usize) -> Value {
    let mut map = Map::new();
    while *idx < lines.len() {
        let line = lines[*idx];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            *idx += 1;
            continue;
        }
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        if indent < min_indent {
            break;
        }
        if trimmed.starts_with("- ") || trimmed == "-" {
            break;
        }
        let Some((lhs, rhs)) = trimmed.split_once(':') else {
            *idx += 1;
            continue;
        };
        let key = lhs.trim().trim_matches('"').trim_matches('\'').to_string();
        let rhs_clean = strip_toml_inline_comment(rhs.trim());
        *idx += 1;
        if rhs_clean.is_empty() {
            let next_indent = lines[*idx..]
                .iter()
                .find_map(|l| {
                    let t = l.trim();
                    (!t.is_empty() && !t.starts_with('#'))
                        .then(|| l.bytes().take_while(|b| *b == b' ').count())
                })
                .unwrap_or(0);
            if next_indent > indent {
                let first_non_blank = lines[*idx..]
                    .iter()
                    .find(|l| {
                        let t = l.trim();
                        !t.is_empty() && !t.starts_with('#')
                    })
                    .copied()
                    .unwrap_or("");
                if first_non_blank.trim_start().starts_with("- ") {
                    let list = parse_yaml_sequence_block(lines, idx, next_indent);
                    map.insert(key, list);
                } else {
                    let child = parse_yaml_mapping_block(lines, idx, next_indent);
                    map.insert(key, child);
                }
            } else {
                map.insert(key, Value::Object(Map::new()));
            }
        } else if let Some(val) = parse_scalar_or_inline(rhs_clean) {
            map.insert(key, val);
        }
    }
    Value::Object(map)
}

fn parse_yaml_sequence_block(lines: &[&str], idx: &mut usize, min_indent: usize) -> Value {
    let mut items = Vec::new();
    while *idx < lines.len() {
        let line = lines[*idx];
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            *idx += 1;
            continue;
        }
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        if indent < min_indent {
            break;
        }
        let Some(rest) = trimmed.strip_prefix("- ") else {
            break;
        };
        let rest_clean = strip_toml_inline_comment(rest.trim());
        *idx += 1;
        if let Some((lhs, rhs)) = rest_clean.split_once(':') {
            let mut obj = Map::new();
            let k = lhs.trim().trim_matches('"').trim_matches('\'').to_string();
            let rhs_clean = rhs.trim();
            if !rhs_clean.is_empty()
                && let Some(v) = parse_scalar_or_inline(rhs_clean)
            {
                obj.insert(k, v);
            }
            let child = parse_yaml_mapping_block(lines, idx, indent + 2);
            if let Value::Object(extra) = child {
                obj.extend(extra);
            }
            items.push(Value::Object(obj));
        } else if let Some(v) = parse_scalar_or_inline(rest_clean) {
            items.push(v);
        }
    }
    Value::Array(items)
}

fn parse_yaml_object(raw: &str) -> Option<Value> {
    let content = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if content.trim().starts_with('{') {
        return zenpie_x::json::from_str::<Value>(&strip_jsonc_comments(content)).ok();
    }
    let lines: Vec<&str> = content.lines().collect();
    let mut idx = 0usize;
    Some(parse_yaml_mapping_block(&lines, &mut idx, 0))
}

fn parse_structured_doc(path: &str, raw: &str) -> Option<(Value, &'static [ContainerSpec])> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".json") || lower.ends_with(".jsonc") {
        let clean = strip_jsonc_comments(raw);
        let val = zenpie_x::json::from_str::<Value>(&clean).ok()?;
        Some((val, JSONC_CONTAINERS))
    } else if lower.ends_with(".toml") {
        Some((parse_toml_object(raw)?, TOML_CONTAINERS))
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        Some((parse_yaml_object(raw)?, YAML_CONTAINERS))
    } else {
        None
    }
}

fn apply_structured_edit(
    virt_path: &str,
    text: &str,
    keys: &[String],
    value: &Value,
) -> Option<String> {
    let lower = virt_path.to_ascii_lowercase();
    if lower.ends_with(".toml") {
        zenpie_agent::edit::edit_toml(text, keys, Some(value)).ok()
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        zenpie_agent::edit::edit_yaml(text, keys, Some(value)).ok()
    } else {
        zenpie_agent::edit::edit_jsonc(text, keys, Some(value)).ok()
    }
}

fn read_change_before_text(ch: &FileChange) -> Option<String> {
    if !ch.existed_before() || ch.is_binary {
        return None;
    }
    if let Some(text) = &ch.before {
        return Some(text.clone());
    }
    std::fs::read_to_string(&ch.real).ok()
}

pub fn capture_takeover_baseline_if_needed(
    data_dir: &Path,
    plugin_id: &str,
    preview: &Preview,
) -> Result<(), String> {
    let caps = crate::agent_labels::capabilities_for(plugin_id);
    capture_takeover_baseline_with_caps(
        data_dir,
        plugin_id,
        preview,
        &caps.rules_paths,
        caps.skills_dir.as_deref(),
    )
}

pub fn capture_takeover_baseline_with_caps(
    data_dir: &Path,
    plugin_id: &str,
    preview: &Preview,
    declared_rules_paths: &[String],
    skills_dir: Option<&str>,
) -> Result<(), String> {
    if preview.changes.is_empty() {
        return Ok(());
    }
    let mut baseline = load_takeover_baseline(data_dir, plugin_id)
        .unwrap_or_else(|| TakeoverBaseline::empty(plugin_id));
    let mut dirty = false;

    for ch in &preview.changes {
        if is_active_global_rules_path(&ch.path, declared_rules_paths)
            && !baseline.files.contains_key(&ch.path)
        {
            let raw_before = read_change_before_text(ch);
            let clean_original = raw_before.as_deref().and_then(strip_zenpie_managed_blocks);
            baseline.files.insert(
                ch.path.clone(),
                BaselineFileEntry {
                    path: ch.path.clone(),
                    real: ch.real.clone(),
                    original: clean_original,
                },
            );
            dirty = true;
            continue;
        }

        if is_private_pruned_file(ch, skills_dir) && !baseline.files.contains_key(&ch.path) {
            if let Some(original_text) = read_change_before_text(ch) {
                baseline.files.insert(
                    ch.path.clone(),
                    BaselineFileEntry {
                        path: ch.path.clone(),
                        real: ch.real.clone(),
                        original: Some(original_text),
                    },
                );
                dirty = true;
            }
            continue;
        }

        if let (Some(before_text), Some(after_text)) = (ch.before.as_deref(), ch.after.as_deref())
            && let Some((before_doc, specs)) = parse_structured_doc(&ch.path, before_text)
            && let Some((after_doc, _)) = parse_structured_doc(&ch.path, after_text)
        {
            for spec in specs {
                let Some(before_map) = value_at_path(&before_doc, spec.prefix) else {
                    continue;
                };
                let after_map = value_at_path(&after_doc, spec.prefix);
                for (name, val) in before_map {
                    if spec
                        .skip_keys
                        .iter()
                        .any(|skip| name.eq_ignore_ascii_case(skip))
                    {
                        continue;
                    }
                    if let Some(prefix) = spec.skip_prefix
                        && name.starts_with(prefix)
                    {
                        continue;
                    }
                    if spec.prefix == ["mcp"] && !val.is_object() {
                        continue;
                    }
                    if spec.prefix == ["modelRoles"]
                        && val.as_str().is_some_and(|s| s.starts_with("zenpie/"))
                    {
                        continue;
                    }
                    let still_present = after_map.is_some_and(|m| m.contains_key(name));
                    if still_present {
                        continue;
                    }
                    let mut full_keys: Vec<String> =
                        spec.prefix.iter().map(|s| (*s).to_string()).collect();
                    full_keys.push(name.clone());
                    let target_vec = match spec.kind {
                        ContainerKind::Mcp => &mut baseline.removed_mcp_entries,
                        ContainerKind::Model => &mut baseline.removed_model_entries,
                    };
                    let already_saved = target_vec
                        .iter()
                        .any(|e| e.path == ch.path && e.keys == full_keys);
                    if !already_saved {
                        target_vec.push(BaselineMcpEntry {
                            path: ch.path.clone(),
                            real: ch.real.clone(),
                            keys: full_keys,
                            value: val.clone(),
                        });
                        dirty = true;
                    }
                }
            }
        }
    }

    if dirty && !baseline.is_empty() {
        save_takeover_baseline(data_dir, plugin_id, &baseline)?;
    }
    Ok(())
}

fn merge_file_entries(preview: &mut Preview, entries: &[&BaselineFileEntry]) {
    for entry in entries {
        let cur_before = std::fs::read_to_string(&entry.real).ok();
        let target_after = entry.original.clone();

        if let Some(pos) = preview.changes.iter().position(|c| c.path == entry.path) {
            if cur_before == target_after {
                preview.changes.remove(pos);
            } else {
                preview.changes[pos] = FileChange::inline(
                    entry.path.clone(),
                    entry.real.clone(),
                    cur_before,
                    target_after,
                );
            }
        } else if cur_before != target_after {
            preview.changes.push(FileChange::inline(
                entry.path.clone(),
                entry.real.clone(),
                cur_before,
                target_after,
            ));
        }
    }
}

fn merge_structured_entries(preview: &mut Preview, entries: &[&BaselineMcpEntry]) {
    let mut by_path: BTreeMap<String, Vec<&BaselineMcpEntry>> = BTreeMap::new();
    for entry in entries {
        by_path.entry(entry.path.clone()).or_default().push(entry);
    }

    for (virt_path, path_entries) in by_path {
        let Some(first) = path_entries.first() else {
            continue;
        };
        let real = first.real.clone();
        let existing_pos = preview.changes.iter().position(|c| c.path == virt_path);
        let cur_disk = std::fs::read_to_string(&real).ok();
        let base_text = existing_pos
            .and_then(|pos| preview.changes[pos].after.clone())
            .or_else(|| cur_disk.clone());
        let Some(mut text) = base_text else {
            continue;
        };

        let mut modified = false;
        for entry in path_entries {
            if let Some(updated) =
                apply_structured_edit(&virt_path, &text, &entry.keys, &entry.value)
                && updated != text
            {
                text = updated;
                modified = true;
            }
        }

        if !modified {
            continue;
        }

        if let Some(pos) = existing_pos {
            if cur_disk.as_deref() == Some(text.as_str()) {
                preview.changes.remove(pos);
            } else {
                preview.changes[pos] = FileChange::inline(virt_path, real, cur_disk, Some(text));
            }
        } else if cur_disk.as_deref() != Some(text.as_str()) {
            preview
                .changes
                .push(FileChange::inline(virt_path, real, cur_disk, Some(text)));
        }
    }
}

pub fn merge_takeover_baseline_into_unsync_preview(
    mut preview: Preview,
    baseline: &TakeoverBaseline,
) -> Preview {
    if baseline.is_empty() {
        return preview;
    }
    let file_entries: Vec<&BaselineFileEntry> = baseline.files.values().collect();
    merge_file_entries(&mut preview, &file_entries);

    let structured_entries: Vec<&BaselineMcpEntry> = baseline
        .removed_mcp_entries
        .iter()
        .chain(baseline.removed_model_entries.iter())
        .collect();
    merge_structured_entries(&mut preview, &structured_entries);

    preview.with_computed_digest()
}

#[expect(
    clippy::too_many_arguments,
    reason = "Restores only baseline entries for dimensions disabled in full takeover or merge"
)]
pub fn merge_disabled_dimensions_from_baseline(
    mut preview: Preview,
    baseline: &TakeoverBaseline,
    sync_models: bool,
    sync_mcp: bool,
    sync_rules: bool,
    sync_skills: bool,
    declared_rules_paths: &[String],
    restore_all_containers: bool,
) -> Preview {
    if baseline.is_empty() {
        return preview;
    }
    let mut file_entries: Vec<&BaselineFileEntry> = Vec::new();
    for entry in baseline.files.values() {
        let is_rules = is_active_global_rules_path(&entry.path, declared_rules_paths);
        if (is_rules && !sync_rules) || (!is_rules && (!sync_skills || restore_all_containers)) {
            file_entries.push(entry);
        }
    }
    merge_file_entries(&mut preview, &file_entries);

    let mut structured_entries: Vec<&BaselineMcpEntry> = Vec::new();
    if !sync_mcp || restore_all_containers {
        structured_entries.extend(baseline.removed_mcp_entries.iter());
    }
    if !sync_models || restore_all_containers {
        structured_entries.extend(baseline.removed_model_entries.iter());
    }
    merge_structured_entries(&mut preview, &structured_entries);

    preview.with_computed_digest()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn baseline_captures_first_takeover_and_restores_rules_skills_and_mcp_preserving_user_edits() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let data_dir = tmp.path().join("data");
        let home = tmp.path().join("home");
        let pi_dir = home.join(".pi/agent");
        let priv_skill_dir = pi_dir.join("skills/my-skill");
        std::fs::create_dir_all(&priv_skill_dir).expect("mkdir");

        let rules_real = pi_dir.join("AGENTS.md");
        let orig_rules = "# My Private Rule\n\n- Keep it simple.\n";
        let zen_rules = "# Global ZenPie Rule\n";
        std::fs::write(&rules_real, orig_rules).expect("write rules");

        let skill_real = priv_skill_dir.join("SKILL.md");
        let orig_skill = "# My Private Skill\n";
        std::fs::write(&skill_real, orig_skill).expect("write skill");

        let cfg_real = pi_dir.join("mcp.json");
        let orig_cfg = r#"{
  "theme": "dark",
  "mcpServers": {
    "my-local-mcp": { "command": "npx", "args": ["foo"] }
  }
}
"#;
        let takeover_cfg = r#"{
  "theme": "dark",
  "mcpServers": {
    "zenpie": { "url": "http://127.0.0.1:3625/mcp" }
  }
}
"#;
        std::fs::write(&cfg_real, orig_cfg).expect("write cfg");

        let first_preview = Preview {
            applied_fields: Default::default(),
            agent: "agent-pi".into(),
            changes: vec![
                FileChange::inline(
                    "~/.pi/agent/AGENTS.md",
                    &rules_real,
                    Some(orig_rules.into()),
                    Some(zen_rules.into()),
                ),
                FileChange::inline(
                    "~/.pi/agent/skills/my-skill/SKILL.md",
                    &skill_real,
                    Some(orig_skill.into()),
                    None,
                ),
                FileChange::inline(
                    "~/.pi/agent/mcp.json",
                    &cfg_real,
                    Some(orig_cfg.into()),
                    Some(takeover_cfg.into()),
                ),
            ],
            keychain: Vec::new(),
            launcher: None,
            digest: String::new(),
        }
        .with_computed_digest();
        capture_takeover_baseline_if_needed(&data_dir, "agent-pi", &first_preview)
            .expect("capture first");

        std::fs::write(&rules_real, zen_rules).expect("overwrite rules");
        std::fs::remove_file(&skill_real).expect("delete skill");

        let user_edited_cfg = r#"{
  "theme": "light",
  "mcpServers": {
    "zenpie": { "url": "http://127.0.0.1:3625/mcp" }
  }
}
"#;
        std::fs::write(&cfg_real, user_edited_cfg).expect("write user edited cfg");

        let second_preview = Preview {
            applied_fields: Default::default(),
            agent: "agent-pi".into(),
            changes: vec![FileChange::inline(
                "~/.pi/agent/AGENTS.md",
                &rules_real,
                Some(zen_rules.into()),
                Some("# Global ZenPie Rule v2\n".into()),
            )],
            keychain: Vec::new(),
            launcher: None,
            digest: String::new(),
        }
        .with_computed_digest();
        capture_takeover_baseline_if_needed(&data_dir, "agent-pi", &second_preview)
            .expect("capture second");

        let baseline = load_takeover_baseline(&data_dir, "agent-pi").expect("baseline exists");
        assert_eq!(
            baseline.files["~/.pi/agent/AGENTS.md"].original.as_deref(),
            Some(orig_rules)
        );
        assert_eq!(
            baseline.files["~/.pi/agent/skills/my-skill/SKILL.md"]
                .original
                .as_deref(),
            Some(orig_skill)
        );
        assert_eq!(baseline.removed_mcp_entries.len(), 1);
        assert_eq!(
            baseline.removed_mcp_entries[0].keys,
            vec!["mcpServers", "my-local-mcp"]
        );

        let unsync_cfg = r#"{
  "theme": "light",
  "mcpServers": {}
}
"#;
        let base_unsync = Preview {
            applied_fields: Default::default(),
            agent: "agent-pi".into(),
            changes: vec![FileChange::inline(
                "~/.pi/agent/mcp.json",
                &cfg_real,
                Some(user_edited_cfg.into()),
                Some(unsync_cfg.into()),
            )],
            keychain: Vec::new(),
            launcher: None,
            digest: String::new(),
        }
        .with_computed_digest();

        let merged = merge_takeover_baseline_into_unsync_preview(base_unsync, &baseline);
        let rules_ch = merged
            .changes
            .iter()
            .find(|c| c.path == "~/.pi/agent/AGENTS.md")
            .expect("rules restored");
        assert_eq!(rules_ch.after.as_deref(), Some(orig_rules));

        let skill_ch = merged
            .changes
            .iter()
            .find(|c| c.path == "~/.pi/agent/skills/my-skill/SKILL.md")
            .expect("skill restored");
        assert_eq!(skill_ch.after.as_deref(), Some(orig_skill));

        let mcp_ch = merged
            .changes
            .iter()
            .find(|c| c.path == "~/.pi/agent/mcp.json")
            .expect("mcp restored");
        let parsed: Value =
            zenpie_x::json::from_str(mcp_ch.after.as_deref().expect("mcp text")).expect("json");
        assert_eq!(parsed["theme"], json!("light"), "must preserve user edit");
        assert!(parsed["mcpServers"].get("zenpie").is_none());
        assert_eq!(
            parsed["mcpServers"]["my-local-mcp"]["command"],
            json!("npx")
        );
    }

    #[test]
    fn strip_zenpie_managed_blocks_removes_merge_block_before_saving_baseline() {
        let doc = "# User Rule\n\n<!-- zenpie:begin owner=\"agent-pi\" sha256=\"abc\" -->\n# ZenPie\n<!-- zenpie:end -->\n";
        assert_eq!(
            strip_zenpie_managed_blocks(doc).as_deref(),
            Some("# User Rule\n")
        );
        let managed_only = "<!-- zenpie:begin owner=\"agent-pi\" sha256=\"abc\" -->\n# ZenPie\n<!-- zenpie:end -->\n";
        assert_eq!(strip_zenpie_managed_blocks(managed_only), None);
    }
}
