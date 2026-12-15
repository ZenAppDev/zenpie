//! Read-only inspection of an agent's existing private & ZenPie-managed configuration files
//! (rules, MCP servers, and static skills) plus Full-Takeover skill prune discovery.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde_json::Value;

const SKILL_MANIFEST_FILE: &str = ".zenpie-managed.json";

/// 探测单个本机 Agent 现有的私有与受管配置（纯只读，供 GUI 展示与全权接管预览）。
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgentPrivateState {
    /// 目标全局规则文件是否存在。
    pub has_rules_file: bool,
    /// 规则文件中是否包含 ZenPie 受管区块之外的手写/私有正文。
    pub has_private_rules: bool,
    /// 规则文件中是否已写入本插件的 `<!-- zenpie:begin -->` 受管区块。
    pub has_managed_rules: bool,
    /// 在原生配置文件中检出的非 ZenPie 私有 MCP 服务名称列表。
    pub private_mcp_names: Vec<String>,
    /// 技能目录中非 ZenPie 管理的私有 Skill 目录名列表。
    pub private_skill_names: Vec<String>,
    /// 技能目录中由当前插件托管的 ZenPie Skill 目录名列表。
    pub managed_skill_names: Vec<String>,
    /// 全局技能根目录虚拟路径（如 `~/.config/opencode/skills`）。
    pub skills_dir: Option<String>,
}

impl AgentPrivateState {
    /// 是否检测到任何私有配置（手写规则、私有 MCP 或私有 Skills）。
    pub fn has_any_private(&self) -> bool {
        self.has_private_rules
            || !self.private_mcp_names.is_empty()
            || !self.private_skill_names.is_empty()
    }
}

pub(super) use zenpie_x::default_os_config_dir;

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

pub(super) fn parse_manifest_agent_paths(plugins_dir: &Path, plugin_id: &str) -> Vec<String> {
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

pub(super) fn strip_jsonc_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == '"' {
            in_string = true;
            out.push(c);
        } else if c == '/' && chars.peek() == Some(&'/') {
            chars.next();
            for next in chars.by_ref() {
                if next == '\n' {
                    out.push('\n');
                    break;
                }
            }
        } else if c == '/' && chars.peek() == Some(&'*') {
            chars.next();
            while let Some(next) = chars.next() {
                if next == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    break;
                }
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn inspect_rules_text(doc: &str, plugin_id: &str) -> (bool, bool) {
    let owner_marker = format!("<!-- zenpie:begin owner=\"{plugin_id}\"");
    let mut has_managed = false;
    let mut in_managed_block = false;
    let mut outside = String::new();
    for line in doc.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("<!-- zenpie:begin") {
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
    (has_private, has_managed)
}

fn inspect_private_mcp_from_jsonc(raw: &str, out: &mut BTreeSet<String>) {
    let clean = strip_jsonc_comments(raw);
    let Ok(val) = serde_json::from_str::<Value>(&clean) else {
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
}

fn inspect_private_mcp_from_toml(raw: &str, out: &mut BTreeSet<String>) {
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t
            .strip_prefix("[mcp_servers.")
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

/// 从 `Slot::Agent#detect()` 返回 JSON 中提取 `private_mcp_servers`（缺省字段返回 `None` 以触发兼容回退）。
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

/// 探测当前用户主目录下指定 Agent 的私有配置状态（规则、MCP、Skills）。
pub fn inspect_agent_private_state(plugins_dir: &Path, plugin_id: &str) -> AgentPrivateState {
    inspect_agent_private_state_with_detect(plugins_dir, plugin_id, None)
}

/// 探测当前用户主目录下指定 Agent 的私有配置状态，优先使用 `detect()` 返回的 `private_mcp_servers`。
pub fn inspect_agent_private_state_with_detect(
    plugins_dir: &Path,
    plugin_id: &str,
    detect_private_mcp: Option<&[String]>,
) -> AgentPrivateState {
    let Some(home) = zenpie_x::dirs::home_dir() else {
        return AgentPrivateState::default();
    };
    let os_config = default_os_config_dir(&home);
    inspect_agent_private_state_in_dirs_with_detect(
        plugins_dir,
        plugin_id,
        &home,
        &os_config,
        detect_private_mcp,
    )
}

/// 在指定沙箱 `home` / `os_config_dir` 中只读探测 Agent 私有与受管配置（单测与 E2E 共用）。
pub fn inspect_agent_private_state_in_dirs(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
) -> AgentPrivateState {
    inspect_agent_private_state_in_dirs_with_detect(
        plugins_dir,
        plugin_id,
        home,
        os_config_dir,
        None,
    )
}

/// 在指定沙箱目录中只读探测 Agent 私有配置，若 `detect_private_mcp` 为 `Some` 则直接使用插件自报 MCP 列表。
pub fn inspect_agent_private_state_in_dirs_with_detect(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    detect_private_mcp: Option<&[String]>,
) -> AgentPrivateState {
    let paths = parse_manifest_agent_paths(plugins_dir, plugin_id);
    let mut state = AgentPrivateState::default();
    let mut private_mcps = BTreeSet::new();
    let skip_mcp_guessing = detect_private_mcp.is_some();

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
                    if !entry.file_type().is_ok_and(|ft| ft.is_dir()) {
                        continue;
                    }
                    let Some(name) = entry.file_name().to_str().map(str::to_string) else {
                        continue;
                    };
                    if name.starts_with('.') {
                        continue;
                    }
                    let manifest = entry.path().join(SKILL_MANIFEST_FILE);
                    let owned_by_plugin = std::fs::read_to_string(&manifest)
                        .ok()
                        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                        .and_then(|v| {
                            v.get("owner")
                                .and_then(Value::as_str)
                                .map(|o| o == plugin_id)
                        })
                        .unwrap_or(false);
                    if owned_by_plugin {
                        state.managed_skill_names.push(name);
                    } else if std::fs::symlink_metadata(entry.path().join("SKILL.md"))
                        .is_ok_and(|meta| meta.is_file())
                    {
                        // 技能根目录可能与应用数据库共用。只有含普通 SKILL.md 的私有目录才参与接管清理。
                        state.private_skill_names.push(name);
                    }
                }
            }
            continue;
        }
        if virt.ends_with(".md") || virt.ends_with(".rules") {
            if let Some(real) = resolve_global_virtual_path(virt, home, os_config_dir)
                && let Ok(doc) = std::fs::read_to_string(&real)
            {
                state.has_rules_file = true;
                let (has_priv, has_managed) = inspect_rules_text(&doc, plugin_id);
                state.has_private_rules |= has_priv;
                state.has_managed_rules |= has_managed;
            }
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

    state.private_mcp_names = if let Some(servers) = detect_private_mcp {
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
        if ft.is_symlink() {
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
            collect_skill_files_recursive(&next_virt, &entry.path(), out);
        } else if ft.is_file() {
            out.push(next_virt);
        }
    }
}

/// 收集全权接管模式下待清理的非 ZenPie 私有技能文件虚拟路径（跳过符号链接，确保 Plan-Only 可预览且可回滚）。
pub fn collect_private_skill_prune_files(
    plugins_dir: &Path,
    plugin_id: &str,
    home: &Path,
    os_config_dir: &Path,
    keep_skill_names: &BTreeSet<String>,
) -> Vec<String> {
    let private_state =
        inspect_agent_private_state_in_dirs(plugins_dir, plugin_id, home, os_config_dir);
    let Some(skills_virt) = private_state.skills_dir else {
        return Vec::new();
    };
    let Some(skills_real) = resolve_global_virtual_path(&skills_virt, home, os_config_dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for dir_name in private_state.private_skill_names {
        if keep_skill_names.contains(&dir_name) {
            continue;
        }
        let sub_virt = format!("{}/{dir_name}", skills_virt.trim_end_matches('/'));
        collect_skill_files_recursive(&sub_virt, &skills_real.join(&dir_name), &mut out);
    }
    out.sort();
    out.dedup();
    out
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
