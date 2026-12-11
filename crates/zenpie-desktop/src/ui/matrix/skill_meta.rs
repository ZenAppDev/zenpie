//! 技能来源/路径缓存、内置联网搜索状态摘要与 AI 工具友好命名纯函数辅助。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{LazyLock, Mutex};
use std::time::SystemTime;

use zenpie_decl::{Assignment, LoadMode};

use crate::hub::{
    SearchSourceDraft, apply_search_sources_to_settings, search_sources_from_settings,
};
use crate::matrix::{Capability, MatrixRow};
use crate::session::Command;
use crate::ui::state::LiveMatrix;

const DEFAULT_SKILLS_HUB_ID: &str = "skills-hub";
pub(super) const WEBSEARCH_PRIMARY_ID: &str = "web_search";
pub(super) const WEBSEARCH_FETCH_ID: &str = "fetch";

pub(super) fn is_builtin_search_id(id: &str) -> bool {
    matches!(id, WEBSEARCH_PRIMARY_ID | WEBSEARCH_FETCH_ID)
}

pub(super) fn friendly_tool_label(raw: &str) -> String {
    let key = raw.trim().strip_prefix("agent-").unwrap_or(raw.trim());
    match key.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "zed" => "Zed".into(),
        "pi" => "Pi".into(),
        "dsh" => "Dsh".into(),
        _ => raw.to_string(),
    }
}

pub(super) fn short_tool_column_label(raw: &str) -> String {
    let key = raw.trim().strip_prefix("agent-").unwrap_or(raw.trim());
    match key.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => "Claude".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "zed" => "Zed".into(),
        "pi" => "Pi".into(),
        "dsh" => "Dsh".into(),
        _ => friendly_tool_label(raw),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SkillOriginKind {
    Remote {
        from_skills_sh: bool,
        repository: String,
        commit_sha: String,
    },
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct SkillOriginMeta {
    pub(super) origin: SkillOriginKind,
    pub(super) display_path: String,
    pub(super) summary: String,
}

impl SkillOriginMeta {
    pub(super) fn is_remote(&self) -> bool {
        matches!(self.origin, SkillOriginKind::Remote { .. })
    }

    pub(super) fn source_chip_label(&self) -> &'static str {
        match &self.origin {
            SkillOriginKind::Remote {
                from_skills_sh: true,
                ..
            } => "skills.sh",
            SkillOriginKind::Remote {
                from_skills_sh: false,
                ..
            } => "Git 锁定",
            SkillOriginKind::Local => "本地",
        }
    }

    pub(super) fn commit_short(&self) -> Option<String> {
        match &self.origin {
            SkillOriginKind::Remote { commit_sha, .. } if !commit_sha.is_empty() => {
                Some(commit_sha.chars().take(7).collect())
            }
            _ => None,
        }
    }
}

fn format_skill_display_path(raw_path: Option<&str>, id: &str, is_remote: bool) -> String {
    let cleaned = raw_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .map(|s| {
            s.trim_start_matches("./")
                .trim_start_matches('/')
                .to_string()
        });
    match cleaned {
        Some(p) if p.starts_with("skills/") => p,
        Some(p) if p.starts_with("local/") => format!("skills/{p}"),
        Some(p) => p,
        None if is_remote => id.to_string(),
        None => format!("skills/local/{id}"),
    }
}

#[derive(Default)]
struct SkillMetaCache {
    lock_mtime: Option<SystemTime>,
    settings_mtime: Option<SystemTime>,
    entries: BTreeMap<String, SkillOriginMeta>,
}

static SKILL_META_CACHE: LazyLock<Mutex<SkillMetaCache>> =
    LazyLock::new(|| Mutex::new(SkillMetaCache::default()));

pub(super) fn parse_skills_metadata_from_json(
    lock_json: Option<&serde_json::Value>,
    settings_json: Option<&serde_json::Value>,
    plugin_id: &str,
) -> BTreeMap<String, SkillOriginMeta> {
    let mut out = BTreeMap::new();

    if let Some(arr) = settings_json
        .and_then(|v| v.get(plugin_id))
        .and_then(|p| p.get("default"))
        .and_then(|m| m.get("skills"))
        .and_then(serde_json::Value::as_array)
    {
        for item in arr {
            let Some(id) = item
                .get("id")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let is_remote = item
                .get("origin")
                .and_then(serde_json::Value::as_str)
                .is_some_and(|o| o.eq_ignore_ascii_case("remote"));
            let raw_path = item.get("path").and_then(serde_json::Value::as_str);
            let summary = item
                .get("summary")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            let origin = if is_remote {
                let src = item.get("source");
                let from_skills_sh = src
                    .and_then(|s| s.get("kind"))
                    .and_then(serde_json::Value::as_str)
                    == Some("skills_sh");
                let repository = src
                    .and_then(|s| s.get("repository"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .trim()
                    .trim_start_matches("https://github.com/")
                    .to_string();
                let commit_sha = src
                    .and_then(|s| s.get("commit_sha"))
                    .and_then(serde_json::Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                SkillOriginKind::Remote {
                    from_skills_sh,
                    repository,
                    commit_sha,
                }
            } else {
                SkillOriginKind::Local
            };
            out.insert(
                id.to_string(),
                SkillOriginMeta {
                    display_path: format_skill_display_path(raw_path, id, is_remote),
                    origin,
                    summary,
                },
            );
        }
    }

    if let Some(skills_map) = lock_json
        .and_then(|v| v.get("skills"))
        .and_then(serde_json::Value::as_object)
    {
        for (id, entry) in skills_map {
            let entry_plugin = entry
                .get("plugin")
                .and_then(serde_json::Value::as_str)
                .unwrap_or(DEFAULT_SKILLS_HUB_ID);
            if entry_plugin != plugin_id && entry_plugin != DEFAULT_SKILLS_HUB_ID {
                continue;
            }
            let raw_path = entry.get("path").and_then(serde_json::Value::as_str);
            let from_skills_sh = entry
                .get("from_skills_sh")
                .and_then(serde_json::Value::as_bool)
                .unwrap_or(false);
            let repository = entry
                .get("repository")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .trim_start_matches("https://github.com/")
                .to_string();
            let commit_sha = entry
                .get("commit_sha")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .to_string();
            let summary = entry
                .get("summary")
                .and_then(serde_json::Value::as_str)
                .unwrap_or_default()
                .trim()
                .to_string();
            out.insert(
                id.clone(),
                SkillOriginMeta {
                    origin: SkillOriginKind::Remote {
                        from_skills_sh,
                        repository,
                        commit_sha,
                    },
                    display_path: format_skill_display_path(raw_path, id, true),
                    summary,
                },
            );
        }
    }

    out
}

fn read_file_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

pub(super) fn cached_skill_meta(plugin_id: &str, skill_id: &str) -> SkillOriginMeta {
    if let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None) {
        let lock_path = dirs.data.join("skills-lock.json");
        let settings_path = dirs.data.join("agent-settings.json");
        let lock_mt = read_file_mtime(&lock_path);
        let settings_mt = read_file_mtime(&settings_path);

        let mut cache = SKILL_META_CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if cache.lock_mtime != lock_mt || cache.settings_mtime != settings_mt {
            let lock_json = std::fs::read(&lock_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
            let settings_json = std::fs::read(&settings_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
            cache.entries = parse_skills_metadata_from_json(
                lock_json.as_ref(),
                settings_json.as_ref(),
                plugin_id,
            );
            cache.lock_mtime = lock_mt;
            cache.settings_mtime = settings_mt;
        }
        if let Some(found) = cache.entries.get(skill_id) {
            return found.clone();
        }
    }

    SkillOriginMeta {
        origin: SkillOriginKind::Local,
        display_path: format_skill_display_path(None, skill_id, false),
        summary: String::new(),
    }
}

pub(super) fn invalidate_skill_meta_cache() {
    let mut cache = SKILL_META_CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    cache.lock_mtime = None;
    cache.settings_mtime = None;
    cache.entries.clear();
}

pub(super) fn effective_search_sources_from_json(
    mcp_settings: &serde_json::Value,
) -> Vec<SearchSourceDraft> {
    search_sources_from_settings(mcp_settings)
}

pub(super) fn send_save_search_sources(
    live: &mut LiveMatrix,
    plugin_id: &str,
    sources: Vec<SearchSourceDraft>,
) {
    live.mcp_settings = apply_search_sources_to_settings(&live.mcp_settings, &sources);
    let _ = live.tx.send(Command::SaveMcpSearchSources {
        plugin_id: plugin_id.to_string(),
        sources,
    });
}

pub(super) fn load_mode_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Dynamic => "按需加载",
        _ => "常驻加载",
    }
}

pub(super) fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}

pub(super) fn websearch_group_summary(
    search: Option<&Assignment>,
    fetch: Option<&Assignment>,
    sources: &[SearchSourceDraft],
) -> String {
    let search_on = search.is_some_and(|a| a.enabled);
    let fetch_on = fetch.is_some_and(|a| a.enabled);
    if !search_on && !fetch_on {
        return "已停用".into();
    }
    let tools = match (search_on, fetch_on) {
        (true, true) => "搜索与抓取",
        (true, false) => "仅联网搜索",
        (false, true) => "仅网页抓取",
        (false, false) => unreachable!(),
    };
    let active_sources: Vec<&SearchSourceDraft> = sources.iter().filter(|s| s.enabled).collect();
    let source_part = match active_sources.as_slice() {
        [] => "待配置引擎".to_string(),
        [only] => only.id.clone(),
        many => format!("{} 等 {} 个引擎", many[0].id, many.len()),
    };
    let mode_part = match (search, fetch) {
        (Some(s), Some(f)) if s.load_mode != f.load_mode => "混合加载",
        (Some(a), _) | (_, Some(a)) => load_mode_label(a.load_mode),
        (None, None) => "常驻加载",
    };
    format!("{tools} · {source_part} · {mode_part}")
}

pub(super) fn visible_matrix_entry_count(
    capability: Option<Capability>,
    rows: &[&MatrixRow],
) -> usize {
    if capability != Some(Capability::Mcp) {
        return rows.len();
    }
    let search_count = rows
        .iter()
        .filter(|r| is_builtin_search_id(&r.assignment.id))
        .count();
    if search_count > 1 {
        rows.len() - (search_count - 1)
    } else {
        rows.len()
    }
}

#[cfg(test)]
mod tests {
    use zenpie_decl::Targets;

    use super::*;

    fn sample_assignment(id: &str, enabled: bool, load_mode: LoadMode) -> Assignment {
        Assignment {
            id: id.into(),
            label: id.into(),
            enabled,
            targets: Targets::Global,
            load_mode,
        }
    }

    #[test]
    fn websearch_summary_reports_tools_engines_and_load_mode() {
        let ws = sample_assignment("web_search", true, LoadMode::Static);
        let ft = sample_assignment("fetch", true, LoadMode::Static);
        let sources = vec![
            SearchSourceDraft {
                id: "anysearch".into(),
                kind: "anysearch".into(),
                base_url: "https://anysearch.example".into(),
                pool: None,
                enabled: true,
                mix: None,
            },
            SearchSourceDraft {
                id: "tavily".into(),
                kind: "tavily".into(),
                base_url: "https://api.tavily.com".into(),
                pool: Some("tavily".into()),
                enabled: true,
                mix: None,
            },
        ];
        assert_eq!(
            websearch_group_summary(Some(&ws), Some(&ft), &sources),
            "搜索与抓取 · anysearch 等 2 个引擎 · 常驻加载"
        );
        let ws_off = sample_assignment("web_search", false, LoadMode::Static);
        let ft_off = sample_assignment("fetch", false, LoadMode::Static);
        assert_eq!(
            websearch_group_summary(Some(&ws_off), Some(&ft_off), &sources),
            "已停用"
        );
    }

    #[test]
    fn visible_entry_count_collapses_websearch_and_fetch_into_one_group() {
        let r1 = MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: sample_assignment("web_search", true, LoadMode::Static),
        };
        let r2 = MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: sample_assignment("fetch", true, LoadMode::Static),
        };
        let r3 = MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: sample_assignment("context7", true, LoadMode::Dynamic),
        };
        let refs = vec![&r1, &r2, &r3];
        assert_eq!(visible_matrix_entry_count(Some(Capability::Mcp), &refs), 2);
        assert_eq!(
            visible_matrix_entry_count(Some(Capability::Skills), &refs),
            3
        );
    }

    #[test]
    fn parse_skills_metadata_merges_settings_and_lockfile() {
        let settings = serde_json::json!({
            "skills-hub": {
                "default": {
                    "skills": [
                        {
                            "id": "my-local",
                            "origin": "local",
                            "path": "local/my-local",
                            "summary": "团队内部规范"
                        }
                    ]
                }
            }
        });
        let lock = serde_json::json!({
            "skills": {
                "rust-best-practices": {
                    "plugin": "skills-hub",
                    "path": "skills/rust-best-practices",
                    "from_skills_sh": true,
                    "repository": "https://github.com/apollographql/skills",
                    "commit_sha": "abcdef1234567890",
                    "summary": "Rust 代码与异步实践"
                }
            }
        });
        let parsed = parse_skills_metadata_from_json(Some(&lock), Some(&settings), "skills-hub");
        let local = parsed.get("my-local").expect("local skill");
        assert!(!local.is_remote());
        assert_eq!(local.source_chip_label(), "本地");
        assert_eq!(local.display_path, "skills/local/my-local");

        let remote = parsed.get("rust-best-practices").expect("remote skill");
        assert!(remote.is_remote());
        assert_eq!(remote.source_chip_label(), "skills.sh");
        assert_eq!(remote.commit_short().as_deref(), Some("abcdef1"));
    }
}
