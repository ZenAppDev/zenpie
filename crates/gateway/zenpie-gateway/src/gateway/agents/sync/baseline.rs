use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use deser::{Deserialize, Serialize};
use zenpie_agent::{ChangeGroup, ChangeKind, FileChange, Preview, SKILL_MANIFEST};
use zenpie_x::json::{Map, Number, Value};

use super::inspect::strip_jsonc_comments;
use super::is_rule_file_path;

const BASELINES_SUBDIR: &str = "agent-takeover-baselines";
const BASELINE_SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineFileEntry {
    pub path: String,
    pub real: PathBuf,
    #[deser(default, skip_serializing_if = Option::is_none)]
    pub original: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BaselineMcpEntry {
    pub path: String,
    pub real: PathBuf,
    pub keys: Vec<String>,
    pub value: Value,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[deser(deserialize_as = deser::adapters::FromInto<Value>)]
enum PresentValue {
    #[default]
    Absent,
    Present(Value),
}

impl From<Value> for PresentValue {
    fn from(value: Value) -> Self {
        Self::Present(value)
    }
}

#[derive(Deserialize)]
struct BaselineStructuredEntryWire {
    path: String,
    real: PathBuf,
    keys: Vec<String>,
    #[deser(default)]
    original: PresentValue,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[deser(deserialize_as = deser::adapters::FromInto<BaselineStructuredEntryWire>)]
pub struct BaselineStructuredEntry {
    pub path: String,
    pub real: PathBuf,
    pub keys: Vec<String>,
    #[deser(skip_serializing_if = Option::is_none)]
    pub original: Option<Value>,
}

impl From<BaselineStructuredEntryWire> for BaselineStructuredEntry {
    fn from(wire: BaselineStructuredEntryWire) -> Self {
        Self {
            path: wire.path,
            real: wire.real,
            keys: wire.keys,
            original: match wire.original {
                PresentValue::Absent => None,
                PresentValue::Present(v) => Some(v),
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TakeoverBaseline {
    pub schema_version: u32,
    pub plugin_id: String,
    #[deser(default)]
    pub captured_at: u64,
    #[deser(default, skip_serializing_if = BTreeMap::is_empty)]
    pub files: BTreeMap<String, BaselineFileEntry>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub removed_mcp_entries: Vec<BaselineMcpEntry>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub removed_model_entries: Vec<BaselineMcpEntry>,
    #[deser(default, skip_serializing_if = Vec::is_empty)]
    pub structured_entries: Vec<BaselineStructuredEntry>,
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
            structured_entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
            && self.removed_mcp_entries.is_empty()
            && self.removed_model_entries.is_empty()
            && self.structured_entries.is_empty()
    }
}

fn baseline_path(data_dir: &Path, plugin_id: &str) -> Option<PathBuf> {
    (!plugin_id.is_empty()
        && !plugin_id.starts_with('.')
        && plugin_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')))
    .then(|| {
        data_dir
            .join(BASELINES_SUBDIR)
            .join(format!("{plugin_id}.json"))
    })
}

pub fn load_takeover_baseline(data_dir: &Path, plugin_id: &str) -> Option<TakeoverBaseline> {
    let raw = std::fs::read_to_string(baseline_path(data_dir, plugin_id)?).ok()?;
    let parsed: TakeoverBaseline = zenpie_x::json::from_str(&raw).ok()?;
    (!parsed.is_empty()).then_some(parsed)
}

fn save_takeover_baseline(
    data_dir: &Path,
    plugin_id: &str,
    baseline: &TakeoverBaseline,
) -> Result<(), String> {
    let path =
        baseline_path(data_dir, plugin_id).ok_or_else(|| format!("无效的插件标识：{plugin_id}"))?;
    let bytes = zenpie_x::json::to_vec_pretty(baseline)
        .map_err(|e| format!("序列化覆盖前基线失败：{e}"))?;
    zenpie_x::atomic_write_restricted(&path, &bytes)
        .map_err(|e| format!("写入覆盖前基线 {} 失败：{e}", path.display()))
}

pub fn clear_takeover_baseline(data_dir: &Path, plugin_id: &str) {
    if let Some(path) = baseline_path(data_dir, plugin_id) {
        let _ = zenpie_x::remove_if_exists(&path);
    }
}

fn strip_zenpie_managed_blocks(doc: &str) -> Option<String> {
    let mut in_block = false;
    let kept: Vec<&str> = doc
        .lines()
        .filter(|line| {
            let t = line.trim();
            if t.starts_with("<!-- zenpie:begin") {
                in_block = true;
                return false;
            }
            if t == "<!-- zenpie:end -->" {
                in_block = false;
                return false;
            }
            !in_block
        })
        .collect();
    let trimmed = kept.join("\n");
    let trimmed = trimmed.trim();
    (!trimmed.is_empty()).then(|| format!("{trimmed}\n"))
}

fn is_active_global_rules_path(virt: &str, declared_rules: &[String]) -> bool {
    if virt.starts_with("$WORKSPACE/") {
        return false;
    }
    if !declared_rules.is_empty() {
        declared_rules.iter().any(|r| r == virt)
    } else {
        is_rule_file_path(virt)
    }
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
    let under_skills = match skills_dir.map(str::trim).filter(|s| !s.is_empty()) {
        Some(dir) => ch
            .path
            .starts_with(&format!("{}/", dir.trim_end_matches('/'))),
        None => ch.path.contains("/skills/") || ch.path.contains("/prompts/"),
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

macro_rules! cspec {
    ($kind:ident, [$($p:expr),*], [$($sk:expr),*], $sp:expr) => {
        ContainerSpec {
            kind: ContainerKind::$kind,
            prefix: &[$($p),*],
            skip_keys: &[$($sk),*],
            skip_prefix: $sp,
        }
    };
}

const JSONC_CONTAINERS: &[ContainerSpec] = &[
    cspec!(Mcp, ["mcp", "servers"], ["zenpie"], None),
    cspec!(Mcp, ["mcpServers"], ["zenpie"], None),
    cspec!(Mcp, ["mcp_servers"], ["zenpie"], None),
    cspec!(Mcp, ["context_servers"], ["zenpie"], None),
    cspec!(Mcp, ["mcp"], ["zenpie", "servers", "$schema"], None),
    cspec!(Model, ["providers"], ["zenpie"], None),
    cspec!(Model, ["provider"], ["zenpie"], None),
    cspec!(Model, ["connections"], ["zenpie"], None),
    cspec!(
        Model,
        ["language_models", "openai_compatible"],
        ["zenpie"],
        None
    ),
];

const TOML_CONTAINERS: &[ContainerSpec] = &[
    cspec!(Mcp, ["mcp_servers"], ["zenpie"], None),
    cspec!(Mcp, ["mcp", "servers"], ["zenpie"], None),
    cspec!(Model, ["providers"], ["zenpie"], None),
    cspec!(Model, ["models"], [], Some("zenpie/")),
];

const YAML_CONTAINERS: &[ContainerSpec] = &[
    cspec!(Mcp, ["extensions"], ["zenpie"], None),
    cspec!(Model, ["providers"], ["zenpie"], None),
    cspec!(Model, ["modelRoles"], [], None),
];

fn value_at_path<'a>(doc: &'a Value, prefix: &[&str]) -> Option<&'a Map<String, Value>> {
    prefix
        .iter()
        .try_fold(doc, |cur, seg| cur.as_object()?.get(*seg))?
        .as_object()
}

fn step_quote(ch: char, quote: &mut Option<char>, escaped: &mut bool) -> bool {
    if let Some(q) = *quote {
        if q == '"' && *escaped {
            *escaped = false;
        } else if q == '"' && ch == '\\' {
            *escaped = true;
        } else if ch == q {
            *quote = None;
        }
        return true;
    }
    if matches!(ch, '"' | '\'') {
        *quote = Some(ch);
        return true;
    }
    false
}

fn strip_yaml_inline_comment(raw: &str) -> &str {
    let (mut quote, mut escaped) = (None, false);
    for (idx, ch) in raw.char_indices() {
        if step_quote(ch, &mut quote, &mut escaped) {
            continue;
        }
        if ch == '#' && (idx == 0 || raw[..idx].ends_with(char::is_whitespace)) {
            return raw[..idx].trim();
        }
    }
    raw.trim()
}

fn split_yaml_mapping_entry(raw: &str) -> Option<(&str, &str)> {
    let (mut quote, mut escaped) = (None, false);
    for (idx, ch) in raw.char_indices() {
        if step_quote(ch, &mut quote, &mut escaped) {
            continue;
        }
        if ch == ':' {
            let rest = &raw[idx + 1..];
            if rest.is_empty() || rest.starts_with(char::is_whitespace) {
                return Some((&raw[..idx], rest));
            }
        }
    }
    None
}

fn yaml_flow_bracket_delta(raw: &str) -> i32 {
    let (mut delta, mut quote, mut escaped) = (0i32, None, false);
    for ch in raw.chars() {
        if step_quote(ch, &mut quote, &mut escaped) {
            continue;
        }
        match ch {
            '[' | '{' => delta += 1,
            ']' | '}' => delta -= 1,
            _ => {}
        }
    }
    delta
}

fn split_top_level_csv(raw: &str) -> Vec<&str> {
    let (mut parts, mut start, mut depth, mut quote, mut escaped) =
        (Vec::new(), 0, 0i32, None, false);
    for (idx, ch) in raw.char_indices() {
        if step_quote(ch, &mut quote, &mut escaped) {
            continue;
        }
        match ch {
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
    let s = strip_yaml_inline_comment(raw);
    match s {
        "" => return None,
        "true" => return Some(Value::Bool(true)),
        "false" => return Some(Value::Bool(false)),
        _ => {}
    }
    if s.len() >= 2 {
        if s.starts_with('"') && s.ends_with('"') {
            return zenpie_x::json::from_str::<Value>(s).ok();
        }
        if s.starts_with('\'') && s.ends_with('\'') {
            return Some(Value::String(s[1..s.len() - 1].replace("''", "'")));
        }
        if s.starts_with('[') && s.ends_with(']') {
            let items: Option<Vec<Value>> = split_top_level_csv(&s[1..s.len() - 1])
                .into_iter()
                .map(parse_scalar_or_inline)
                .collect();
            return items.map(Value::Array);
        }
        if s.starts_with('{') && s.ends_with('}') {
            let mut map = Map::new();
            for part in split_top_level_csv(&s[1..s.len() - 1]) {
                let (k, v) = split_yaml_mapping_entry(part).or_else(|| part.split_once('='))?;
                map.insert(unquote_key(k), parse_scalar_or_inline(v)?);
            }
            return Some(Value::Object(map));
        }
    }
    let clean = s.replace('_', "");
    if let Ok(n) = clean.parse::<i64>() {
        return Some(Value::from(n));
    }
    if let Ok(f) = clean.parse::<f64>()
        && f.is_finite()
    {
        return Number::from_f64(f).map(Value::Number);
    }
    Some(Value::String(s.to_string()))
}

fn unquote_key(k: &str) -> String {
    let t = k.trim();
    if t.len() >= 2 && t.starts_with('"') && t.ends_with('"') {
        zenpie_x::json::from_str::<String>(t).unwrap_or_else(|_| t[1..t.len() - 1].to_string())
    } else if t.len() >= 2 && t.starts_with('\'') && t.ends_with('\'') {
        t[1..t.len() - 1].replace("''", "'")
    } else {
        t.to_string()
    }
}

fn toml_value_to_json(val: &toml_edit::Value) -> Option<Value> {
    match val {
        toml_edit::Value::String(s) => Some(Value::String(s.value().clone())),
        toml_edit::Value::Integer(i) => Some(Value::from(*i.value())),
        toml_edit::Value::Float(f) => {
            let v = *f.value();
            if v.is_finite() {
                Number::from_f64(v).map(Value::Number)
            } else {
                Some(Value::String(v.to_string()))
            }
        }
        toml_edit::Value::Boolean(b) => Some(Value::Bool(*b.value())),
        toml_edit::Value::Datetime(dt) => Some(Value::String(dt.value().to_string())),
        toml_edit::Value::Array(arr) => {
            let items = arr.iter().filter_map(toml_value_to_json).collect();
            Some(Value::Array(items))
        }
        toml_edit::Value::InlineTable(tbl) => {
            let mut map = Map::new();
            for (k, v) in tbl.iter() {
                if let Some(json_v) = toml_value_to_json(v) {
                    map.insert(k.to_string(), json_v);
                }
            }
            Some(Value::Object(map))
        }
    }
}

fn toml_table_to_json(tbl: &toml_edit::Table) -> Value {
    let mut map = Map::new();
    for (k, item) in tbl.iter() {
        if let Some(json_v) = toml_item_to_json(item) {
            map.insert(k.to_string(), json_v);
        }
    }
    Value::Object(map)
}

fn toml_item_to_json(item: &toml_edit::Item) -> Option<Value> {
    match item {
        toml_edit::Item::None => None,
        toml_edit::Item::Value(v) => toml_value_to_json(v),
        toml_edit::Item::Table(t) => Some(toml_table_to_json(t)),
        toml_edit::Item::ArrayOfTables(arr) => {
            let items = arr.iter().map(toml_table_to_json).collect();
            Some(Value::Array(items))
        }
    }
}

fn parse_toml_object(raw: &str) -> Option<Value> {
    let content = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let doc = toml_edit::Document::parse(content).ok()?;
    Some(toml_table_to_json(doc.as_table()))
}

fn skip_yaml_blanks(lines: &[&str], idx: &mut usize) -> Option<usize> {
    while *idx < lines.len() {
        let t = lines[*idx].trim();
        if !t.is_empty() && !t.starts_with('#') {
            return Some(lines[*idx].bytes().take_while(|b| *b == b' ').count());
        }
        *idx += 1;
    }
    None
}

fn parse_yaml_block_scalar(
    lines: &[&str],
    idx: &mut usize,
    parent_indent: usize,
    header: &str,
) -> Value {
    let folded = header.starts_with('>');
    let chomp_strip = header.ends_with('-');
    let chomp_keep = header.ends_with('+');
    let mut block_indent: Option<usize> = None;
    let mut collected: Vec<String> = Vec::new();
    while *idx < lines.len() {
        let line = lines[*idx];
        if line.trim().is_empty() {
            collected.push(String::new());
            *idx += 1;
            continue;
        }
        let indent = line.bytes().take_while(|b| *b == b' ').count();
        if indent <= parent_indent {
            break;
        }
        let base = *block_indent.get_or_insert(indent);
        let cut = base.min(indent);
        collected.push(line[cut..].to_string());
        *idx += 1;
    }
    let mut trailing_empty = 0usize;
    while collected.last().is_some_and(String::is_empty) {
        collected.pop();
        trailing_empty += 1;
    }
    let mut text = if folded {
        collected.join(" ")
    } else {
        collected.join("\n")
    };
    if chomp_keep {
        for _ in 0..=trailing_empty {
            text.push('\n');
        }
    } else if !chomp_strip && !text.is_empty() {
        text.push('\n');
    }
    Value::String(text)
}

fn collect_yaml_flow_value(first: &str, lines: &[&str], idx: &mut usize) -> String {
    let mut combined = first.to_string();
    let mut balance = yaml_flow_bracket_delta(first);
    while balance > 0 && *idx < lines.len() {
        let next = strip_yaml_inline_comment(lines[*idx].trim());
        *idx += 1;
        if !next.is_empty() {
            combined.push(' ');
            combined.push_str(next);
            balance += yaml_flow_bracket_delta(next);
        }
    }
    combined
}

fn parse_yaml_mapping_block(lines: &[&str], idx: &mut usize, min_indent: usize) -> Value {
    let mut map = Map::new();
    while let Some(indent) = skip_yaml_blanks(lines, idx) {
        let trimmed = lines[*idx].trim();
        if indent < min_indent || trimmed.starts_with("- ") || trimmed == "-" {
            break;
        }
        let Some((lhs, rhs)) = split_yaml_mapping_entry(trimmed) else {
            *idx += 1;
            continue;
        };
        let key = unquote_key(lhs);
        let rhs_clean = strip_yaml_inline_comment(rhs.trim());
        *idx += 1;
        if rhs_clean.is_empty() {
            let child = if let Some(next_indent) = skip_yaml_blanks(lines, idx) {
                let next_trimmed = lines[*idx].trim_start();
                if next_indent >= indent && (next_trimmed.starts_with("- ") || next_trimmed == "-")
                {
                    parse_yaml_sequence_block(lines, idx, next_indent)
                } else if next_indent > indent {
                    parse_yaml_mapping_block(lines, idx, next_indent)
                } else {
                    Value::Object(Map::new())
                }
            } else {
                Value::Object(Map::new())
            };
            map.insert(key, child);
        } else if matches!(rhs_clean, "|" | "|-" | "|+" | ">" | ">-" | ">+") {
            map.insert(key, parse_yaml_block_scalar(lines, idx, indent, rhs_clean));
        } else if (rhs_clean.starts_with('[') || rhs_clean.starts_with('{'))
            && yaml_flow_bracket_delta(rhs_clean) > 0
        {
            let combined = collect_yaml_flow_value(rhs_clean, lines, idx);
            if let Some(val) = parse_scalar_or_inline(&combined) {
                map.insert(key, val);
            }
        } else if let Some(val) = parse_scalar_or_inline(rhs_clean) {
            map.insert(key, val);
        }
    }
    Value::Object(map)
}

fn parse_yaml_sequence_block(lines: &[&str], idx: &mut usize, min_indent: usize) -> Value {
    let mut items = Vec::new();
    while let Some(indent) = skip_yaml_blanks(lines, idx) {
        let trimmed = lines[*idx].trim();
        if indent < min_indent {
            break;
        }
        let Some(rest) = trimmed.strip_prefix("- ") else {
            break;
        };
        let rest_clean = strip_yaml_inline_comment(rest.trim());
        *idx += 1;
        if let Some((lhs, rhs)) = split_yaml_mapping_entry(rest_clean) {
            let mut obj = Map::new();
            let rhs_clean = rhs.trim();
            if !rhs_clean.is_empty()
                && let Some(v) = parse_scalar_or_inline(rhs_clean)
            {
                obj.insert(unquote_key(lhs), v);
            }
            if let Value::Object(extra) = parse_yaml_mapping_block(lines, idx, indent + 2) {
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
    let mut idx = 0;
    Some(parse_yaml_mapping_block(&lines, &mut idx, 0))
}

fn parse_structured_doc(path: &str, raw: &str) -> Option<(Value, &'static [ContainerSpec])> {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".json") || lower.ends_with(".jsonc") {
        Some((
            zenpie_x::json::from_str(&strip_jsonc_comments(raw)).ok()?,
            JSONC_CONTAINERS,
        ))
    } else if lower.ends_with(".toml") {
        Some((parse_toml_object(raw)?, TOML_CONTAINERS))
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        Some((parse_yaml_object(raw)?, YAML_CONTAINERS))
    } else {
        None
    }
}

fn is_key_prefix(prefix: &[String], full: &[String]) -> bool {
    !prefix.is_empty() && full.len() >= prefix.len() && full[..prefix.len()] == *prefix
}

fn keys_overlap(a: &[String], b: &[String]) -> bool {
    is_key_prefix(a, b) || is_key_prefix(b, a)
}

fn collect_structured_diffs(
    before: Option<&Value>,
    after: Option<&Value>,
    prefix: &mut Vec<String>,
    skip_prefixes: &[&[String]],
    out: &mut Vec<(Vec<String>, Option<Value>)>,
) {
    if !prefix.is_empty() && skip_prefixes.iter().any(|p| is_key_prefix(p, prefix)) {
        return;
    }
    if before == after {
        return;
    }
    match (before, after) {
        (Some(Value::Object(b_map)), Some(Value::Object(a_map))) => {
            let keys: BTreeSet<&str> = b_map
                .keys()
                .chain(a_map.keys())
                .map(String::as_str)
                .collect();
            for key in keys {
                prefix.push(key.to_string());
                collect_structured_diffs(
                    b_map.get(key),
                    a_map.get(key),
                    prefix,
                    skip_prefixes,
                    out,
                );
                prefix.pop();
            }
        }
        (None, Some(Value::Object(a_map))) => {
            if a_map.is_empty() {
                if !prefix.is_empty() {
                    out.push((prefix.clone(), None));
                }
                return;
            }
            let keys: BTreeSet<&str> = a_map.keys().map(String::as_str).collect();
            for key in keys {
                prefix.push(key.to_string());
                collect_structured_diffs(None, a_map.get(key), prefix, skip_prefixes, out);
                prefix.pop();
            }
        }
        (before_val, _) => {
            if !prefix.is_empty() {
                out.push((prefix.clone(), before_val.cloned()));
            }
        }
    }
}

fn prune_empty_ancestors(virt_path: &str, mut text: String, keys: &[String]) -> String {
    let lower = virt_path.to_ascii_lowercase();
    for depth in (1..keys.len()).rev() {
        let parent = &keys[..depth];
        let is_empty = parse_structured_doc(virt_path, &text)
            .and_then(|(doc, _)| {
                let segs: Vec<&str> = parent.iter().map(String::as_str).collect();
                value_at_path(&doc, &segs).map(Map::is_empty)
            })
            .unwrap_or(false);
        if !is_empty {
            break;
        }
        let next = if lower.ends_with(".toml") {
            zenpie_agent::edit::edit_toml(&text, parent, None).ok()
        } else {
            zenpie_agent::edit::edit_yaml(&text, parent, None).ok()
        };
        match next {
            Some(updated) if updated != text => text = updated,
            _ => break,
        }
    }
    text
}

fn apply_structured_edit(
    virt_path: &str,
    text: &str,
    keys: &[String],
    value: Option<&Value>,
) -> Option<String> {
    let lower = virt_path.to_ascii_lowercase();
    if lower.ends_with(".toml") {
        let mut updated = zenpie_agent::edit::edit_toml(text, keys, value).ok()?;
        if value.is_none() {
            updated = prune_empty_ancestors(virt_path, updated, keys);
        }
        Some(updated)
    } else if lower.ends_with(".yaml") || lower.ends_with(".yml") {
        let mut updated = zenpie_agent::edit::edit_yaml(text, keys, value).ok()?;
        if value.is_none() {
            updated = prune_empty_ancestors(virt_path, updated, keys);
        }
        Some(updated)
    } else {
        zenpie_agent::edit::edit_jsonc(text, keys, value).ok()
    }
}

fn read_change_before_text(ch: &FileChange) -> Option<String> {
    if !ch.existed_before() || ch.is_binary {
        return None;
    }
    ch.before
        .clone()
        .or_else(|| std::fs::read_to_string(&ch.real).ok())
}

pub fn capture_takeover_baseline_if_needed(
    data_dir: &Path,
    plugin_id: &str,
    preview: &Preview,
) -> Result<(), String> {
    let caps = super::super::labels::capabilities_for(plugin_id);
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
            let original = read_change_before_text(ch)
                .as_deref()
                .and_then(strip_zenpie_managed_blocks);
            baseline.files.insert(
                ch.path.clone(),
                BaselineFileEntry {
                    path: ch.path.clone(),
                    real: ch.real.clone(),
                    original,
                },
            );
            dirty = true;
            continue;
        }
        if is_private_pruned_file(ch, skills_dir) && !baseline.files.contains_key(&ch.path) {
            if let Some(original) = read_change_before_text(ch) {
                baseline.files.insert(
                    ch.path.clone(),
                    BaselineFileEntry {
                        path: ch.path.clone(),
                        real: ch.real.clone(),
                        original: Some(original),
                    },
                );
                dirty = true;
            }
            continue;
        }
        if matches!(ch.group, ChangeGroup::Config)
            && !ch.is_binary
            && !ch.path.ends_with(SKILL_MANIFEST)
            && let Some(after_text) = ch.after.as_deref()
            && let Some((after_doc, specs)) = parse_structured_doc(&ch.path, after_text)
        {
            let before_doc = match ch.before.as_deref() {
                Some(before_text) if !before_text.trim().is_empty() => {
                    match parse_structured_doc(&ch.path, before_text) {
                        Some((doc, _)) => doc,
                        None => continue,
                    }
                }
                _ => Value::Object(Map::new()),
            };
            for spec in specs {
                let Some(before_map) = value_at_path(&before_doc, spec.prefix) else {
                    continue;
                };
                let after_map = value_at_path(&after_doc, spec.prefix);
                for (name, val) in before_map {
                    if spec.skip_keys.iter().any(|s| name.eq_ignore_ascii_case(s))
                        || spec.skip_prefix.is_some_and(|p| name.starts_with(p))
                        || (spec.prefix == ["mcp"] && !val.is_object())
                        || (spec.prefix == ["modelRoles"]
                            && val.as_str().is_some_and(|s| s.starts_with("zenpie/")))
                        || after_map.is_some_and(|m| m.contains_key(name))
                    {
                        continue;
                    }
                    let mut full_keys: Vec<String> =
                        spec.prefix.iter().map(|s| (*s).to_string()).collect();
                    full_keys.push(name.clone());
                    let target = match spec.kind {
                        ContainerKind::Mcp => &mut baseline.removed_mcp_entries,
                        ContainerKind::Model => &mut baseline.removed_model_entries,
                    };
                    if !target
                        .iter()
                        .any(|e| e.path == ch.path && e.keys == full_keys)
                    {
                        target.push(BaselineMcpEntry {
                            path: ch.path.clone(),
                            real: ch.real.clone(),
                            keys: full_keys,
                            value: val.clone(),
                        });
                        dirty = true;
                    }
                }
            }
            let skip_prefixes: Vec<&[String]> = baseline
                .removed_mcp_entries
                .iter()
                .chain(baseline.removed_model_entries.iter())
                .filter(|e| e.path == ch.path)
                .map(|e| e.keys.as_slice())
                .collect();
            let mut diffs = Vec::new();
            collect_structured_diffs(
                Some(&before_doc),
                Some(&after_doc),
                &mut Vec::new(),
                &skip_prefixes,
                &mut diffs,
            );
            for (keys, original) in diffs {
                let covered = baseline
                    .structured_entries
                    .iter()
                    .any(|e| e.path == ch.path && is_key_prefix(&e.keys, &keys));
                if !covered {
                    baseline.structured_entries.push(BaselineStructuredEntry {
                        path: ch.path.clone(),
                        real: ch.real.clone(),
                        keys,
                        original,
                    });
                    dirty = true;
                }
            }
        }
    }

    if dirty && !baseline.is_empty() {
        save_takeover_baseline(data_dir, plugin_id, &baseline)?;
    }
    Ok(())
}

fn upsert_preview_change(
    preview: &mut Preview,
    pos: Option<usize>,
    path: String,
    real: PathBuf,
    cur_before: Option<String>,
    target_after: Option<String>,
) {
    if let Some(i) = pos {
        if cur_before == target_after {
            preview.changes.remove(i);
        } else {
            preview.changes[i] = FileChange::inline(path, real, cur_before, target_after);
        }
    } else if cur_before != target_after {
        preview
            .changes
            .push(FileChange::inline(path, real, cur_before, target_after));
    }
}

fn merge_file_entries(preview: &mut Preview, entries: &[&BaselineFileEntry]) {
    for entry in entries {
        let pos = preview.changes.iter().position(|c| c.path == entry.path);
        let cur_before = std::fs::read_to_string(&entry.real).ok();
        upsert_preview_change(
            preview,
            pos,
            entry.path.clone(),
            entry.real.clone(),
            cur_before,
            entry.original.clone(),
        );
    }
}

fn apply_structured_entry_list(
    virt_path: &str,
    mut text: String,
    structured: &[&BaselineStructuredEntry],
    removed: &[&BaselineMcpEntry],
) -> (String, bool) {
    let mut modified = false;
    let mut apply = |keys: &[String], value: Option<&Value>| {
        if let Some(updated) = apply_structured_edit(virt_path, &text, keys, value)
            && updated != text
        {
            text = updated;
            modified = true;
        }
    };
    for entry in structured.iter().filter(|e| e.original.is_some()) {
        apply(&entry.keys, entry.original.as_ref());
    }
    let mut deletions: Vec<&BaselineStructuredEntry> = structured
        .iter()
        .copied()
        .filter(|e| e.original.is_none())
        .collect();
    deletions.sort_by_key(|a| std::cmp::Reverse(a.keys.len()));
    for entry in deletions {
        apply(&entry.keys, None);
    }
    for entry in removed {
        apply(&entry.keys, Some(&entry.value));
    }
    (text, modified)
}

fn apply_untracked_plugin_unsync_edits(
    virt_path: &str,
    mut text: String,
    disk_doc: &Value,
    unsync_doc: &Value,
    structured: &[&BaselineStructuredEntry],
    removed: &[&BaselineMcpEntry],
) -> String {
    let mut plugin_diffs = Vec::new();
    collect_structured_diffs(
        Some(unsync_doc),
        Some(disk_doc),
        &mut Vec::new(),
        &[],
        &mut plugin_diffs,
    );
    let mut plugin_deletions = Vec::new();
    for (keys, target) in plugin_diffs {
        let covered = structured.iter().any(|e| keys_overlap(&e.keys, &keys))
            || removed.iter().any(|e| keys_overlap(&e.keys, &keys));
        if covered {
            continue;
        }
        match target {
            Some(val) => {
                if let Some(updated) = apply_structured_edit(virt_path, &text, &keys, Some(&val)) {
                    text = updated;
                }
            }
            None => plugin_deletions.push(keys),
        }
    }
    plugin_deletions.sort_by_key(|a| std::cmp::Reverse(a.len()));
    for keys in plugin_deletions {
        if let Some(updated) = apply_structured_edit(virt_path, &text, &keys, None) {
            text = updated;
        }
    }
    text
}

fn merge_structured_baseline(
    preview: &mut Preview,
    structured_entries: &[BaselineStructuredEntry],
    removed_entries: &[&BaselineMcpEntry],
) {
    type PathEntries<'a> = (
        PathBuf,
        Vec<&'a BaselineStructuredEntry>,
        Vec<&'a BaselineMcpEntry>,
    );
    let mut by_path: BTreeMap<&str, PathEntries<'_>> = BTreeMap::new();
    for entry in structured_entries {
        by_path
            .entry(entry.path.as_str())
            .or_insert_with(|| (entry.real.clone(), Vec::new(), Vec::new()))
            .1
            .push(entry);
    }
    for entry in removed_entries {
        by_path
            .entry(entry.path.as_str())
            .or_insert_with(|| (entry.real.clone(), Vec::new(), Vec::new()))
            .2
            .push(entry);
    }

    for (virt_path, (real, structured, removed)) in by_path {
        let pos = preview.changes.iter().position(|c| c.path == virt_path);
        let cur_disk = std::fs::read_to_string(&real).ok();
        let unsync_after = pos.and_then(|i| preview.changes[i].after.clone());

        if !structured.is_empty()
            && pos.is_some()
            && unsync_after.is_none()
            && removed.is_empty()
            && structured.iter().all(|e| e.original.is_none())
        {
            continue;
        }

        if !structured.is_empty()
            && let Some(disk_text) = cur_disk.as_deref()
            && let Some((disk_doc, _)) = parse_structured_doc(virt_path, disk_text)
        {
            let mut text = disk_text.to_string();
            if let Some(after_text) = unsync_after.as_deref()
                && let Some((unsync_doc, _)) = parse_structured_doc(virt_path, after_text)
            {
                text = apply_untracked_plugin_unsync_edits(
                    virt_path,
                    text,
                    &disk_doc,
                    &unsync_doc,
                    &structured,
                    &removed,
                );
            }
            let (text, _) = apply_structured_entry_list(virt_path, text, &structured, &removed);
            upsert_preview_change(
                preview,
                pos,
                virt_path.to_string(),
                real,
                cur_disk,
                Some(text),
            );
            continue;
        }

        let Some(text) = unsync_after.or_else(|| cur_disk.clone()) else {
            continue;
        };
        let (text, modified) = apply_structured_entry_list(virt_path, text, &structured, &removed);
        if modified {
            upsert_preview_change(
                preview,
                pos,
                virt_path.to_string(),
                real,
                cur_disk,
                Some(text),
            );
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
    let files: Vec<_> = baseline.files.values().collect();
    let removed: Vec<_> = baseline
        .removed_mcp_entries
        .iter()
        .chain(baseline.removed_model_entries.iter())
        .collect();
    merge_file_entries(&mut preview, &files);
    merge_structured_baseline(&mut preview, &baseline.structured_entries, &removed);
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
    let files: Vec<_> = baseline
        .files
        .values()
        .filter(|e| {
            let is_rules = is_active_global_rules_path(&e.path, declared_rules_paths);
            (is_rules && !sync_rules) || (!is_rules && (!sync_skills || restore_all_containers))
        })
        .collect();
    merge_file_entries(&mut preview, &files);
    let mut removed = Vec::new();
    if !sync_mcp || restore_all_containers {
        removed.extend(baseline.removed_mcp_entries.iter());
    }
    if !sync_models || restore_all_containers {
        removed.extend(baseline.removed_model_entries.iter());
    }
    merge_structured_baseline(&mut preview, &[], &removed);
    preview.with_computed_digest()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn structured_entry_roundtrips_json_null_distinct_from_omitted_and_legacy_baseline() {
        let entry_null = BaselineStructuredEntry {
            path: "~/.claude/settings.json".into(),
            real: PathBuf::from("/tmp/settings.json"),
            keys: vec!["env".into(), "FOO".into()],
            original: Some(Value::Null),
        };
        let entry_absent = BaselineStructuredEntry {
            path: "~/.claude/settings.json".into(),
            real: PathBuf::from("/tmp/settings.json"),
            keys: vec!["env".into(), "BAR".into()],
            original: None,
        };
        let entry_str = BaselineStructuredEntry {
            path: "~/.claude/settings.json".into(),
            real: PathBuf::from("/tmp/settings.json"),
            keys: vec!["model".into()],
            original: Some(Value::String("claude-sonnet".into())),
        };

        let null_json = zenpie_x::json::to_string(&entry_null).expect("serialize null");
        assert!(
            null_json.contains("\"original\":null"),
            "Some(Value::Null) must serialize explicit null, got {null_json}"
        );
        let parsed_null: BaselineStructuredEntry =
            zenpie_x::json::from_str(&null_json).expect("deserialize null");
        assert_eq!(parsed_null.original, Some(Value::Null));

        let absent_json = zenpie_x::json::to_string(&entry_absent).expect("serialize absent");
        assert!(
            !absent_json.contains("\"original\""),
            "None must omit original field, got {absent_json}"
        );
        let parsed_absent: BaselineStructuredEntry =
            zenpie_x::json::from_str(&absent_json).expect("deserialize absent");
        assert_eq!(parsed_absent.original, None);

        let str_json = zenpie_x::json::to_string(&entry_str).expect("serialize str");
        let parsed_str: BaselineStructuredEntry =
            zenpie_x::json::from_str(&str_json).expect("deserialize str");
        assert_eq!(
            parsed_str.original,
            Some(Value::String("claude-sonnet".into()))
        );

        // Legacy baseline JSON without `structured_entries` must still deserialize cleanly.
        let legacy = r#"{"schema_version":1,"plugin_id":"agent-claude","captured_at":100}"#;
        let parsed_legacy: TakeoverBaseline =
            zenpie_x::json::from_str(legacy).expect("deserialize legacy baseline");
        assert!(parsed_legacy.structured_entries.is_empty());
        assert!(parsed_legacy.is_empty());
    }
}
