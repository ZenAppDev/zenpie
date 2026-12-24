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

pub use zenpie_x::{default_os_config_dir, strip_jsonc as strip_jsonc_comments};

fn resolve_global_virtual_path(virt: &str, home: &Path, os_config_dir: &Path) -> Option<PathBuf> {
    let (base, rest) = virt
        .strip_prefix("~/")
        .or_else(|| virt.strip_prefix("$HOME/"))
        .map(|r| (home, r))
        .or_else(|| {
            virt.strip_prefix("$CONFIG_DIR/")
                .map(|r| (os_config_dir, r))
        })?;
    if rest.contains('\\')
        || rest
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
    {
        return None;
    }
    Some(base.join(rest))
}

pub fn parse_manifest_agent_paths(plugins_dir: &Path, plugin_id: &str) -> Vec<String> {
    let Ok(raw) = std::fs::read_to_string(plugins_dir.join(plugin_id).join("plugin.toml")) else {
        return Vec::new();
    };
    let (mut inside, mut paths) = (false, Vec::new());
    for t in raw.lines().map(str::trim) {
        if t.starts_with("agent_paths") {
            inside = true;
        }
        if inside {
            paths.extend(
                t.split('"')
                    .skip(1)
                    .step_by(2)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string),
            );
            if t.ends_with(']') {
                break;
            }
        }
    }
    paths
}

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
    let (mut has_any_marker, mut has_managed, mut in_block, mut outside) =
        (false, false, false, String::new());
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("<!-- zenpie:begin") {
            has_any_marker = true;
            has_managed |= trimmed.starts_with(&owner_marker);
            in_block = true;
        } else if trimmed == "<!-- zenpie:end -->" {
            in_block = false;
        } else if !in_block {
            outside.push_str(line);
            outside.push('\n');
        }
    }
    let has_private = !outside.trim().is_empty();
    if !has_any_marker && has_private {
        if recorded_sha256.is_some_and(|expected| {
            expected.eq_ignore_ascii_case(&zenpie_x::crypto::sha256_hex(doc.as_bytes()))
        }) {
            return (false, true);
        }
        if global_rules.is_some_and(|g| {
            let norm_g = normalize_rules_body(g);
            !norm_g.is_empty() && normalize_rules_body(doc) == norm_g
        }) {
            return (false, full_takeover_rules_synced);
        }
    }
    (has_private, has_managed)
}

fn inspect_rule_file(
    state: &mut AgentPrivateState,
    virt: &str,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    ctx: AgentPrivateInspectContext<'_>,
) {
    if let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
        && let Ok(doc) = std::fs::read_to_string(&real)
    {
        state.has_rules_file = true;
        let recorded_sha = ctx
            .managed_files_sha256
            .and_then(|m| m.get(virt))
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

fn inspect_private_mcp_from_jsonc(raw: &str, out: &mut BTreeSet<String>) {
    let Ok(val) = zenpie_x::json::from_str::<Value>(&strip_jsonc_comments(raw)) else {
        return;
    };
    for map in [
        val.get("mcp")
            .and_then(|m| m.get("servers"))
            .and_then(Value::as_object),
        val.get("mcpServers").and_then(Value::as_object),
        val.get("context_servers").and_then(Value::as_object),
    ]
    .into_iter()
    .flatten()
    {
        out.extend(
            map.keys()
                .filter(|k| !k.eq_ignore_ascii_case("zenpie"))
                .cloned(),
        );
    }
    if let Some(mcp_map) = val.get("mcp").and_then(Value::as_object) {
        out.extend(
            mcp_map
                .iter()
                .filter(|(k, v)| {
                    !k.eq_ignore_ascii_case("zenpie") && k.as_str() != "servers" && v.is_object()
                })
                .map(|(k, _)| k.clone()),
        );
    }
}

fn inspect_private_mcp_from_toml(raw: &str, out: &mut BTreeSet<String>) {
    for t in raw.lines().map(str::trim) {
        if let Some(rest) = t
            .strip_prefix("[mcp_servers.")
            .or_else(|| t.strip_prefix("[mcp.servers."))
            .and_then(|s| s.strip_suffix(']'))
        {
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
    let mut names: Vec<String> = detect_result
        .get("private_mcp_servers")?
        .as_array()?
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
    inspect_agent_private_state_with_context(
        plugins_dir,
        plugin_id,
        AgentPrivateInspectContext::default(),
    )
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
            ..Default::default()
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
            ..Default::default()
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
            state.skills_dir.get_or_insert_with(|| dir_virt.to_string());
            if let Some(real_dir) = resolve_global_virtual_path(dir_virt, home, os_config_dir)
                && let Ok(entries) = std::fs::read_dir(&real_dir)
            {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if !entry
                        .file_type()
                        .is_ok_and(|ft| !ft.is_symlink() && ft.is_dir())
                        || std::fs::read_link(&path).is_ok()
                    {
                        continue;
                    }
                    let Some(name) = entry
                        .file_name()
                        .to_str()
                        .filter(|n| !n.starts_with('.'))
                        .map(str::to_string)
                    else {
                        continue;
                    };
                    let owned = std::fs::read_to_string(path.join(SKILL_MANIFEST))
                        .ok()
                        .and_then(|t| zenpie_x::json::from_str::<Value>(&t).ok())
                        .is_some_and(|v| v.get("owner").and_then(Value::as_str) == Some(plugin_id));
                    if owned {
                        state.managed_skill_names.push(name);
                    } else if std::fs::symlink_metadata(path.join("SKILL.md"))
                        .is_ok_and(|m| m.is_file())
                    {
                        state.private_skill_names.push(name);
                    }
                }
            }
            continue;
        }
        let is_active_rule = declared_rules.as_ref().map_or_else(
            || super::is_rule_file_path(virt),
            |active| active.contains(virt.as_str()),
        );
        if is_active_rule {
            inspected_rules.insert(virt.as_str());
            inspect_rule_file(&mut state, virt, plugin_id, home, os_config_dir, ctx);
        } else if declared_rules.is_some() && super::is_rule_file_path(virt) {
            continue;
        } else if !skip_mcp_guessing
            && let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
            && let Ok(raw) = std::fs::read_to_string(&real)
        {
            if virt.ends_with(".json") || virt.ends_with(".jsonc") {
                inspect_private_mcp_from_jsonc(&raw, &mut private_mcps);
            } else if virt.ends_with(".toml") {
                inspect_private_mcp_from_toml(&raw, &mut private_mcps);
            }
        }
    }
    if let Some(active) = &declared_rules {
        for virt in active
            .iter()
            .copied()
            .filter(|v| !v.starts_with("$WORKSPACE/") && !inspected_rules.contains(v))
        {
            inspect_rule_file(&mut state, virt, plugin_id, home, os_config_dir, ctx);
        }
    }
    state.private_mcp_names = match ctx.detect_private_mcp {
        Some(servers) => servers
            .iter()
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect(),
        None => private_mcps.into_iter().collect(),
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
    items.sort_by_key(std::fs::DirEntry::file_name);
    for entry in items {
        let path = entry.path();
        let Ok(ft) = entry.file_type() else { continue };
        if ft.is_symlink() || std::fs::read_link(&path).is_ok() {
            continue;
        }
        let Some(name) = entry
            .file_name()
            .to_str()
            .filter(|n| !n.contains(['/', '\\']))
            .map(str::to_string)
        else {
            continue;
        };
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
    let (Some(skills_virt), Some(skills_real)) = (
        private_state.skills_dir.as_deref(),
        private_state
            .skills_dir
            .as_deref()
            .and_then(|v| resolve_global_virtual_path(v, home, os_config_dir)),
    ) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let prefix = skills_virt.trim_end_matches('/');
    for dir_name in private_state
        .private_skill_names
        .iter()
        .filter(|n| !keep_skill_names.contains(*n))
    {
        collect_skill_files_recursive(
            &format!("{prefix}/{dir_name}"),
            &skills_real.join(dir_name),
            &mut out,
        );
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
    let state = inspect_agent_private_state_in_dirs(plugins_dir, plugin_id, home, os_config_dir);
    collect_private_skill_prune_files_from_state(&state, home, os_config_dir, keep_skill_names)
}
