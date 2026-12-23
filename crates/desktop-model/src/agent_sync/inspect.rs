use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde_json::Value;
use zenpie_agent::SKILL_MANIFEST;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentPrivateState {
    pub has_rules_file: bool,

    pub has_private_rules: bool,

    pub has_managed_rules: bool,

    pub private_mcp_names: Vec<String>,

    pub private_skill_names: Vec<String>,

    pub managed_skill_names: Vec<String>,

    pub skills_dir: Option<String>,
}

impl AgentPrivateState {
    pub fn has_any_private(&self) -> bool {
        self.has_private_rules
            || !self.private_mcp_names.is_empty()
            || !self.private_skill_names.is_empty()
    }
}

pub use zenpie_x::default_os_config_dir;

fn resolve_global_virtual_path(virt: &str, home: &Path, os_config_dir: &Path) -> Option<PathBuf> {
    let (base, rest) = if let Some(r) = virt.strip_prefix("~/") {
        (home, r)
    } else if let Some(r) = virt.strip_prefix("$HOME/") {
        (home, r)
    } else {
        let r = virt.strip_prefix("$CONFIG_DIR/")?;
        (os_config_dir, r)
    };
    if rest.contains('\\')
        || rest
            .split('/')
            .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return None;
    }
    Some(base.join(rest))
}

pub fn parse_manifest_agent_paths(plugins_dir: &Path, plugin_id: &str) -> Vec<String> {
    let manifest_path = plugins_dir.join(plugin_id).join("plugin.toml");
    let Ok(raw) = std::fs::read_to_string(&manifest_path) else {
        return Vec::new();
    };
    let mut inside = false;
    let mut paths = Vec::new();
    for line in raw.lines() {
        let t = line.trim();
        if t.starts_with("agent_paths") {
            inside = true;
        }
        if inside {
            for seg in t.split('"').skip(1).step_by(2) {
                if !seg.is_empty() {
                    paths.push(seg.to_string());
                }
            }
            if t.ends_with(']') {
                break;
            }
        }
    }
    paths
}

pub use zenpie_x::strip_jsonc as strip_jsonc_comments;

#[derive(Debug, Clone, Copy, Default)]
pub struct AgentPrivateInspectContext<'a> {
    pub detect_private_mcp: Option<&'a [String]>,

    pub global_rules: Option<&'a str>,

    pub managed_files_sha256: Option<&'a BTreeMap<String, String>>,

    pub full_takeover_rules_synced: bool,

    pub rules_paths: Option<&'a [String]>,
}

fn normalize_rules_body(text: &str) -> String {
    text.replace("\r\n", "\n").trim().to_string()
}

fn inspect_rules_text(
    doc: &str,
    plugin_id: &str,
    global_rules: Option<&str>,
    recorded_sha256: Option<&str>,
    full_takeover_rules_synced: bool,
) -> (bool, bool) {
    let owner_marker = format!("<!-- zenpie:begin owner=\"{plugin_id}\"");
    let mut has_any_marker = false;
    let mut has_managed = false;
    let mut in_managed_block = false;
    let mut outside = String::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("<!-- zenpie:begin") {
            has_any_marker = true;
            if trimmed.starts_with(&owner_marker) {
                has_managed = true;
            }
            in_managed_block = true;
            continue;
        }
        if trimmed == "<!-- zenpie:end -->" {
            in_managed_block = false;
            continue;
        }
        if !in_managed_block {
            outside.push_str(line);
            outside.push('\n');
        }
    }
    let has_private = !outside.trim().is_empty();
    if !has_any_marker && has_private {
        let matches_recorded = recorded_sha256.is_some_and(|expected| {
            expected.eq_ignore_ascii_case(&zenpie_x::crypto::sha256_hex(doc.as_bytes()))
        });
        if matches_recorded {
            return (false, true);
        }
        let matches_global = global_rules.is_some_and(|g| {
            let norm_g = normalize_rules_body(g);
            !norm_g.is_empty() && normalize_rules_body(doc) == norm_g
        });
        if matches_global {
            return (false, full_takeover_rules_synced);
        }
    }
    (has_private, has_managed)
}

fn inspect_private_mcp_from_jsonc(raw: &str, out: &mut BTreeSet<String>) {
    let clean = strip_jsonc_comments(raw);
    let Ok(val) = zenpie_x::json::from_str::<Value>(&clean) else {
        return;
    };
    let maps = [
        val.get("mcp")
            .and_then(|m| m.get("servers"))
            .and_then(Value::as_object),
        val.get("mcpServers").and_then(Value::as_object),
        val.get("context_servers").and_then(Value::as_object),
    ];
    for map in maps.into_iter().flatten() {
        for key in map.keys() {
            if !key.eq_ignore_ascii_case("zenpie") {
                out.insert(key.clone());
            }
        }
    }
    if let Some(mcp_map) = val.get("mcp").and_then(Value::as_object) {
        for (key, entry) in mcp_map {
            if !key.eq_ignore_ascii_case("zenpie") && key != "servers" && entry.is_object() {
                out.insert(key.clone());
            }
        }
    }
}

fn inspect_private_mcp_from_toml(raw: &str, out: &mut BTreeSet<String>) {
    for line in raw.lines() {
        let t = line.trim();
        let rest = t
            .strip_prefix("[mcp_servers.")
            .or_else(|| t.strip_prefix("[mcp.servers."))
            .and_then(|s| s.strip_suffix(']'));
        if let Some(rest) = rest {
            let name = rest
                .split('.')
                .next()
                .unwrap_or_default()
                .trim()
                .trim_matches('"')
                .trim_matches('\'');
            if !name.is_empty() && !name.eq_ignore_ascii_case("zenpie") {
                out.insert(name.to_string());
            }
        }
    }
}

pub fn parse_detect_private_mcp_servers(detect_result: &Value) -> Option<Vec<String>> {
    let arr = detect_result.get("private_mcp_servers")?.as_array()?;
    let mut names: Vec<String> = arr
        .iter()
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect();
    names.sort();
    names.dedup();
    Some(names)
}

pub fn inspect_agent_private_state(plugins_dir: &Path, plugin_id: &str) -> AgentPrivateState {
    inspect_agent_private_state_with_detect(plugins_dir, plugin_id, None)
}

pub fn inspect_agent_private_state_with_detect(
    plugins_dir: &Path,
    plugin_id: &str,
    detect_private_mcp: Option<&[String]>,
) -> AgentPrivateState {
    inspect_agent_private_state_with_context(
        plugins_dir,
        plugin_id,
        AgentPrivateInspectContext {
            detect_private_mcp,
            ..AgentPrivateInspectContext::default()
        },
    )
}

pub fn inspect_agent_private_state_with_context(
    plugins_dir: &Path,
    plugin_id: &str,
    ctx: AgentPrivateInspectContext<'_>,
) -> AgentPrivateState {
    let Some(home) = zenpie_x::dirs::home_dir() else {
        return AgentPrivateState::default();
    };
    let os_config = default_os_config_dir(&home);
    inspect_agent_private_state_in_dirs_with_context(plugins_dir, plugin_id, &home, &os_config, ctx)
}

pub fn inspect_agent_private_state_in_dirs(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
) -> AgentPrivateState {
    inspect_agent_private_state_in_dirs_with_context(
        plugins_dir,
        plugin_id,
        home,
        os_config_dir,
        AgentPrivateInspectContext::default(),
    )
}

pub fn inspect_agent_private_state_in_dirs_with_detect(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    detect_private_mcp: Option<&[String]>,
) -> AgentPrivateState {
    inspect_agent_private_state_in_dirs_with_context(
        plugins_dir,
        plugin_id,
        home,
        os_config_dir,
        AgentPrivateInspectContext {
            detect_private_mcp,
            ..AgentPrivateInspectContext::default()
        },
    )
}

pub fn inspect_agent_private_state_in_dirs_with_context(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    ctx: AgentPrivateInspectContext<'_>,
) -> AgentPrivateState {
    let paths = parse_manifest_agent_paths(plugins_dir, plugin_id);
    let mut state = AgentPrivateState::default();
    let mut private_mcps = BTreeSet::new();
    let skip_mcp_guessing = ctx.detect_private_mcp.is_some();

    let declared_rules: Option<BTreeSet<&str>> = ctx
        .rules_paths
        .filter(|list| !list.is_empty())
        .map(|list| list.iter().map(String::as_str).collect());
    let mut inspected_rules = BTreeSet::new();

    for virt in &paths {
        if virt.starts_with("$WORKSPACE/") {
            continue;
        }
        if let Some(dir_virt) = virt.strip_suffix("/**").or_else(|| virt.strip_suffix("/*")) {
            if state.skills_dir.is_none() {
                state.skills_dir = Some(dir_virt.to_string());
            }
            if let Some(real_dir) = resolve_global_virtual_path(dir_virt, home, os_config_dir)
                && real_dir.is_dir()
                && let Ok(entries) = std::fs::read_dir(&real_dir)
            {
                for entry in entries.flatten() {
                    let path = entry.path();
                    let Ok(ft) = entry.file_type() else {
                        continue;
                    };
                    if ft.is_symlink() || std::fs::read_link(&path).is_ok() || !ft.is_dir() {
                        continue;
                    }
                    let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                        continue;
                    };
                    if name.starts_with('.') {
                        continue;
                    }
                    let manifest = path.join(SKILL_MANIFEST);
                    let owned_by_plugin = std::fs::read_to_string(&manifest)
                        .ok()
                        .and_then(|t| zenpie_x::json::from_str::<Value>(&t).ok())
                        .and_then(|v| {
                            v.get("owner")
                                .and_then(Value::as_str)
                                .map(|o| o == plugin_id)
                        })
                        .unwrap_or(false);
                    if owned_by_plugin {
                        state.managed_skill_names.push(name);
                    } else if std::fs::symlink_metadata(path.join("SKILL.md"))
                        .is_ok_and(|meta| meta.is_file())
                    {
                        state.private_skill_names.push(name);
                    }
                }
            }
            continue;
        }
        let is_active_rule = match &declared_rules {
            Some(active) => active.contains(virt.as_str()),
            None => super::is_rule_file_path(virt),
        };
        if is_active_rule {
            inspected_rules.insert(virt.as_str());
            if let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
                && let Ok(doc) = std::fs::read_to_string(&real)
            {
                state.has_rules_file = true;
                let recorded_sha = ctx
                    .managed_files_sha256
                    .and_then(|map| map.get(virt))
                    .map(String::as_str);
                let (has_priv, has_managed) = inspect_rules_text(
                    &doc,
                    plugin_id,
                    ctx.global_rules,
                    recorded_sha,
                    ctx.full_takeover_rules_synced,
                );
                state.has_private_rules |= has_priv;
                state.has_managed_rules |= has_managed;
            }
            continue;
        }
        if declared_rules.is_some() && super::is_rule_file_path(virt) {
            continue;
        }
        if !skip_mcp_guessing
            && (virt.ends_with(".json") || virt.ends_with(".jsonc"))
            && let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
            && let Ok(raw) = std::fs::read_to_string(&real)
        {
            inspect_private_mcp_from_jsonc(&raw, &mut private_mcps);
        } else if !skip_mcp_guessing
            && virt.ends_with(".toml")
            && let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
            && let Ok(raw) = std::fs::read_to_string(&real)
        {
            inspect_private_mcp_from_toml(&raw, &mut private_mcps);
        }
    }

    if let Some(active) = &declared_rules {
        for virt in active {
            if virt.starts_with("$WORKSPACE/") || inspected_rules.contains(virt) {
                continue;
            }
            if let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
                && let Ok(doc) = std::fs::read_to_string(&real)
            {
                state.has_rules_file = true;
                let recorded_sha = ctx
                    .managed_files_sha256
                    .and_then(|map| map.get(*virt))
                    .map(String::as_str);
                let (has_priv, has_managed) = inspect_rules_text(
                    &doc,
                    plugin_id,
                    ctx.global_rules,
                    recorded_sha,
                    ctx.full_takeover_rules_synced,
                );
                state.has_private_rules |= has_priv;
                state.has_managed_rules |= has_managed;
            }
        }
    }

    state.private_mcp_names = if let Some(servers) = ctx.detect_private_mcp {
        let dedup: BTreeSet<String> = servers
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        dedup.into_iter().collect()
    } else {
        private_mcps.into_iter().collect()
    };
    state.private_skill_names.sort();
    state.managed_skill_names.sort();
    state
}

fn collect_skill_files_recursive(virt_prefix: &str, real_dir: &Path, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(real_dir) else {
        return;
    };
    let mut items: Vec<_> = entries.flatten().collect();
    items.sort_by_key(|e| e.file_name());
    for entry in items {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if ft.is_symlink() || std::fs::read_link(&path).is_ok() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_string) else {
            continue;
        };
        if name.contains('/') || name.contains('\\') {
            continue;
        }
        let next_virt = format!("{virt_prefix}/{name}");
        if ft.is_dir() {
            collect_skill_files_recursive(&next_virt, &path, out);
        } else if ft.is_file() {
            out.push(next_virt);
        }
    }
}

pub fn collect_private_skill_prune_files_from_state(
    private_state: &AgentPrivateState,
    home: &Path,
    os_config_dir: &Path,
    keep_skill_names: &BTreeSet<String>,
) -> Vec<String> {
    let Some(skills_virt) = private_state.skills_dir.as_deref() else {
        return Vec::new();
    };
    let Some(skills_real) = resolve_global_virtual_path(skills_virt, home, os_config_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dir_name in &private_state.private_skill_names {
        if keep_skill_names.contains(dir_name) {
            continue;
        }
        let sub_virt = format!("{}/{dir_name}", skills_virt.trim_end_matches('/'));
        collect_skill_files_recursive(&sub_virt, &skills_real.join(dir_name), &mut out);
    }
    out.sort();
    out.dedup();
    out
}

pub fn collect_private_skill_prune_files(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    keep_skill_names: &BTreeSet<String>,
) -> Vec<String> {
    let private_state =
        inspect_agent_private_state_in_dirs(plugins_dir, plugin_id, home, os_config_dir);
    collect_private_skill_prune_files_from_state(
        &private_state,
        home,
        os_config_dir,
        keep_skill_names,
    )
}

#[cfg(test)]
#[test]
fn zed_takeover_excludes_prompt_database_from_private_skills_and_pruning() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path();
    let plugins = home.join("plugins");
    let config = home.join(".config");
    let prompts = config.join("zed/prompts");
    let db = prompts.join("prompts-library-db.0.mdb");
    std::fs::create_dir_all(plugins.join("agent-zed")).expect("plugin dir");
    std::fs::write(
        plugins.join("agent-zed/plugin.toml"),
        r#"agent_paths = ["$CONFIG_DIR/zed/prompts/**"]"#,
    )
    .expect("manifest");
    std::fs::create_dir_all(&db).expect("database dir");
    std::fs::write(db.join("data.mdb"), [0xff, 0xfe]).expect("binary data");
    std::fs::write(db.join("lock.mdb"), [0; 8]).expect("lock file");
    std::fs::create_dir_all(prompts.join("notes")).expect("notes dir");
    std::fs::write(prompts.join("notes/README.md"), "notes").expect("unrelated text");
    std::fs::create_dir_all(prompts.join("review/refs")).expect("skill dir");
    std::fs::write(prompts.join("review/SKILL.md"), "# Review").expect("skill");
    std::fs::write(prompts.join("review/refs/check.md"), "check").expect("skill reference");

    let state = inspect_agent_private_state_in_dirs(&plugins, "agent-zed", home, &config);
    assert_eq!(state.private_skill_names, ["review"]);
    assert_eq!(
        collect_private_skill_prune_files(&plugins, "agent-zed", home, &config, &BTreeSet::new()),
        [
            "$CONFIG_DIR/zed/prompts/review/SKILL.md",
            "$CONFIG_DIR/zed/prompts/review/refs/check.md",
        ]
    );
}

#[cfg(test)]
#[test]
fn full_takeover_plain_rules_are_not_misclassified_as_private() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path();
    let plugins = home.join("plugins");
    let config = home.join(".config");
    std::fs::create_dir_all(plugins.join("agent-pi")).expect("plugin dir");
    std::fs::write(
        plugins.join("agent-pi/plugin.toml"),
        r#"agent_paths = ["~/.pi/agent/AGENTS.md"]"#,
    )
    .expect("manifest");

    let pi_dir = home.join(".pi/agent");
    std::fs::create_dir_all(&pi_dir).expect("pi dir");
    let global_rules = "# Global Agent Instructions\n\n- Reply in Chinese.\n";
    std::fs::write(pi_dir.join("AGENTS.md"), global_rules).expect("write rules");

    let synced_state = inspect_agent_private_state_in_dirs_with_context(
        &plugins,
        "agent-pi",
        home,
        &config,
        AgentPrivateInspectContext {
            global_rules: Some(global_rules),
            full_takeover_rules_synced: true,
            ..AgentPrivateInspectContext::default()
        },
    );
    assert!(synced_state.has_rules_file);
    assert!(!synced_state.has_private_rules);
    assert!(synced_state.has_managed_rules);
    assert!(!synced_state.has_any_private());

    let unsynced_state = inspect_agent_private_state_in_dirs_with_context(
        &plugins,
        "agent-pi",
        home,
        &config,
        AgentPrivateInspectContext {
            global_rules: Some(global_rules),
            full_takeover_rules_synced: false,
            ..AgentPrivateInspectContext::default()
        },
    );
    assert!(!unsynced_state.has_private_rules);
    assert!(!unsynced_state.has_managed_rules);

    let mut managed_shas = BTreeMap::new();
    managed_shas.insert(
        "~/.pi/agent/AGENTS.md".to_string(),
        zenpie_x::crypto::sha256_hex(global_rules.as_bytes()),
    );
    let recorded_state = inspect_agent_private_state_in_dirs_with_context(
        &plugins,
        "agent-pi",
        home,
        &config,
        AgentPrivateInspectContext {
            global_rules: Some("# Updated Global Rules\n"),
            managed_files_sha256: Some(&managed_shas),
            full_takeover_rules_synced: true,
            ..AgentPrivateInspectContext::default()
        },
    );
    assert!(!recorded_state.has_private_rules);
    assert!(recorded_state.has_managed_rules);
    assert!(!recorded_state.has_any_private());

    std::fs::write(
        pi_dir.join("AGENTS.md"),
        format!("{global_rules}\n- My private rule\n"),
    )
    .expect("write private rules");
    let drifted_state = inspect_agent_private_state_in_dirs_with_context(
        &plugins,
        "agent-pi",
        home,
        &config,
        AgentPrivateInspectContext {
            global_rules: Some(global_rules),
            managed_files_sha256: Some(&managed_shas),
            full_takeover_rules_synced: true,
            ..AgentPrivateInspectContext::default()
        },
    );
    assert!(drifted_state.has_private_rules);
    assert!(!drifted_state.has_managed_rules);
    assert!(drifted_state.has_any_private());
}
