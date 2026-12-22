use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_agent::{ChangeGroup, ChangeKind, FileChange, Preview, SKILL_MANIFEST};

use super::inspect::strip_jsonc_comments;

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
}

impl TakeoverBaseline {
    fn empty(plugin_id: &str) -> Self {
        Self {
            schema_version: BASELINE_SCHEMA_VERSION,
            plugin_id: plugin_id.to_string(),
            captured_at: zenpie_x::now_unix_secs(),
            files: BTreeMap::new(),
            removed_mcp_entries: Vec::new(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty() && self.removed_mcp_entries.is_empty()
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

fn is_global_rules_path(virt: &str) -> bool {
    !virt.starts_with("$WORKSPACE/") && (virt.ends_with(".md") || virt.ends_with(".rules"))
}

fn is_private_pruned_file(ch: &FileChange) -> bool {
    if ch.kind() != ChangeKind::Delete || !matches!(ch.group, ChangeGroup::Config) {
        return false;
    }
    if ch.path.starts_with("$WORKSPACE/")
        || ch.path.ends_with(SKILL_MANIFEST)
        || ch.path.ends_with(".zenpie-bak")
        || ch.path.contains("/zenpie-skills/")
    {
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

fn extract_mcp_maps(raw: &str) -> Vec<(Vec<String>, serde_json::Map<String, Value>)> {
    let clean = strip_jsonc_comments(raw);
    let Ok(val) = zenpie_x::json::from_str::<Value>(&clean) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    if let Some(m) = val
        .get("mcp")
        .and_then(|v| v.get("servers"))
        .and_then(Value::as_object)
    {
        out.push((vec!["mcp".into(), "servers".into()], m.clone()));
    }
    if let Some(m) = val.get("mcpServers").and_then(Value::as_object) {
        out.push((vec!["mcpServers".into()], m.clone()));
    }
    if let Some(m) = val.get("context_servers").and_then(Value::as_object) {
        out.push((vec!["context_servers".into()], m.clone()));
    }
    out
}

fn read_change_before_text(ch: &FileChange) -> Option<String> {
    if !ch.existed_before() {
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
    if preview.changes.is_empty() {
        return Ok(());
    }
    let mut baseline = load_takeover_baseline(data_dir, plugin_id)
        .unwrap_or_else(|| TakeoverBaseline::empty(plugin_id));
    let mut dirty = false;

    for ch in &preview.changes {
        if is_global_rules_path(&ch.path) && !baseline.files.contains_key(&ch.path) {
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

        if is_private_pruned_file(ch) && !baseline.files.contains_key(&ch.path) {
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

        if (ch.path.ends_with(".json") || ch.path.ends_with(".jsonc"))
            && let (Some(before_text), Some(after_text)) =
                (ch.before.as_deref(), ch.after.as_deref())
        {
            let before_maps = extract_mcp_maps(before_text);
            let after_maps = extract_mcp_maps(after_text);
            let after_keys_by_prefix: BTreeMap<Vec<String>, BTreeSet<String>> = after_maps
                .into_iter()
                .map(|(prefix, map)| (prefix, map.into_iter().map(|(k, _)| k).collect()))
                .collect();
            for (prefix, map) in before_maps {
                let after_keys = after_keys_by_prefix.get(&prefix);
                for (name, val) in map {
                    if name.eq_ignore_ascii_case("zenpie") {
                        continue;
                    }
                    let still_present = after_keys.is_some_and(|ks| ks.contains(&name));
                    if still_present {
                        continue;
                    }
                    let mut full_keys = prefix.clone();
                    full_keys.push(name);
                    let already_saved = baseline
                        .removed_mcp_entries
                        .iter()
                        .any(|e| e.path == ch.path && e.keys == full_keys);
                    if !already_saved {
                        baseline.removed_mcp_entries.push(BaselineMcpEntry {
                            path: ch.path.clone(),
                            real: ch.real.clone(),
                            keys: full_keys,
                            value: val,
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

pub fn merge_takeover_baseline_into_unsync_preview(
    mut preview: Preview,
    baseline: &TakeoverBaseline,
) -> Preview {
    if baseline.is_empty() {
        return preview;
    }

    for entry in baseline.files.values() {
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

    let mut mcp_by_path: BTreeMap<String, Vec<&BaselineMcpEntry>> = BTreeMap::new();
    for entry in &baseline.removed_mcp_entries {
        mcp_by_path
            .entry(entry.path.clone())
            .or_default()
            .push(entry);
    }

    for (virt_path, entries) in mcp_by_path {
        let Some(first) = entries.first() else {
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
        for entry in entries {
            if let Ok(updated) =
                zenpie_agent::edit::edit_jsonc(&text, &entry.keys, Some(&entry.value))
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
