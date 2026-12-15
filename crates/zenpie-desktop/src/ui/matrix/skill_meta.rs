//! 技能来源/路径缓存与 AI 工具友好命名纯函数辅助。

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{LazyLock, RwLock};

use zenpie_decl::LoadMode;

pub(super) fn friendly_tool_label(raw: &str) -> String {
    let resolved = crate::agent_labels::resolve_agent_label(raw);
    if resolved.is_empty() {
        raw.to_string()
    } else {
        resolved
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SkillOriginKind {
    Remote {
        source_label: Option<String>,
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

    pub(super) fn source_chip_label(&self) -> &str {
        match &self.origin {
            SkillOriginKind::Remote {
                source_label: Some(label),
                ..
            } if !label.trim().is_empty() => label.trim(),
            SkillOriginKind::Remote { .. } => "Git 锁定",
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

static SKILL_META_CACHE: LazyLock<RwLock<BTreeMap<String, SkillOriginMeta>>> =
    LazyLock::new(|| RwLock::new(BTreeMap::new()));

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
                let source_label = src
                    .and_then(|s| s.get("source_label").or_else(|| s.get("label")))
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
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
                    source_label,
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
            if let Some(entry_plugin) = entry.get("plugin").and_then(serde_json::Value::as_str)
                && entry_plugin != plugin_id
            {
                continue;
            }
            let raw_path = entry.get("path").and_then(serde_json::Value::as_str);
            let source_label = entry
                .get("source_label")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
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
                        source_label,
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

/// Hydrate the in-memory skill origin metadata table off the UI thread (background session worker).
pub(crate) fn refresh_skill_meta_cache(data_dir: &Path, plugin_id: &str) {
    let lock_json = std::fs::read(data_dir.join("skills-lock.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let settings_json = std::fs::read(data_dir.join("agent-settings.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
    let entries =
        parse_skills_metadata_from_json(lock_json.as_ref(), settings_json.as_ref(), plugin_id);
    let mut cache = SKILL_META_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = entries;
}

/// Hydrate the in-memory skill metadata cache from a remote server's `/api/v1/skills` snapshot.
pub(crate) fn refresh_remote_skill_meta_cache(resp: &zenpie_api::RemoteSkillsResponse) {
    let mut entries = BTreeMap::new();
    for skill in &resp.skills {
        let is_remote = skill.origin.eq_ignore_ascii_case("remote");
        let origin = if is_remote {
            SkillOriginKind::Remote {
                source_label: Some("远程服务器".into()),
                repository: String::new(),
                commit_sha: String::new(),
            }
        } else {
            SkillOriginKind::Local
        };
        entries.insert(
            skill.id.clone(),
            SkillOriginMeta {
                origin,
                display_path: format_skill_display_path(
                    Some(skill.path.as_str()),
                    &skill.id,
                    is_remote,
                ),
                summary: skill.summary.clone().unwrap_or_default().trim().to_string(),
            },
        );
    }
    let mut cache = SKILL_META_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = entries;
}

/// Pure memory lookup for render frames (zero disk I/O on UI thread).
pub(super) fn cached_skill_meta(_plugin_id: &str, skill_id: &str) -> SkillOriginMeta {
    if let Ok(cache) = SKILL_META_CACHE.read()
        && let Some(found) = cache.get(skill_id)
    {
        return found.clone();
    }

    SkillOriginMeta {
        origin: SkillOriginKind::Local,
        display_path: format_skill_display_path(None, skill_id, false),
        summary: String::new(),
    }
}

pub(super) fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
                    "source_label": "社区目录",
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
        assert_eq!(remote.source_chip_label(), "社区目录");
        assert_eq!(remote.commit_short().as_deref(), Some("abcdef1"));
    }

    #[test]
    fn refresh_remote_skill_meta_cache_hydrates_summary_and_path() {
        let resp = zenpie_api::RemoteSkillsResponse {
            skills: vec![zenpie_api::RemoteSkillSummary {
                id: "remote-guide".into(),
                name: "Remote Guide".into(),
                summary: Some("远程规范指南".into()),
                origin: "local".into(),
                path: "local/remote-guide".into(),
                file_count: 1,
                total_bytes: 128,
            }],
            assignments: Vec::new(),
        };
        refresh_remote_skill_meta_cache(&resp);
        let meta = cached_skill_meta("skills", "remote-guide");
        assert_eq!(meta.display_path, "skills/local/remote-guide");
        assert_eq!(meta.summary, "远程规范指南");
    }
}
