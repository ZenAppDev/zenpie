use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{LazyLock, RwLock};

use zenpie_decl::LoadMode;

pub fn friendly_tool_label(raw: &str) -> String {
    let resolved = crate::agent_labels::resolve_agent_label(raw);
    if resolved.is_empty() {
        raw.to_string()
    } else {
        resolved
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkillOriginKind {
    Remote {
        source_label: Option<String>,
        repository: String,
        commit_sha: String,
    },
    Local,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillOriginMeta {
    pub origin: SkillOriginKind,
    pub display_path: String,
    pub summary: String,
}

impl SkillOriginMeta {
    pub fn is_remote(&self) -> bool {
        matches!(self.origin, SkillOriginKind::Remote { .. })
    }

    pub fn source_chip_label(&self) -> &str {
        match &self.origin {
            SkillOriginKind::Remote {
                source_label: Some(label),
                ..
            } if !label.trim().is_empty() => label.trim(),
            SkillOriginKind::Remote { .. } => "Git 锁定",
            SkillOriginKind::Local => "本地",
        }
    }

    pub fn commit_short(&self) -> Option<String> {
        match &self.origin {
            SkillOriginKind::Remote { commit_sha, .. } if !commit_sha.is_empty() => {
                Some(commit_sha.chars().take(7).collect())
            }
            _ => None,
        }
    }
}

fn strip_github_origin(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("https://www.github.com/"))
        .unwrap_or(trimmed)
        .to_string()
}

fn format_skill_display_path(raw_path: Option<&str>, id: &str, is_remote: bool) -> String {
    let cleaned = raw_path
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| s.replace('\\', "/"))
        .map(|s| {
            let mut cur = s.as_str();
            while let Some(rest) = cur.strip_prefix("./") {
                cur = rest;
            }
            cur.trim_start_matches('/').to_string()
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

pub fn parse_skills_metadata_from_json(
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
                    .map(strip_github_origin)
                    .unwrap_or_default();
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
                .map(strip_github_origin)
                .unwrap_or_default();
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

pub fn refresh_skill_meta_cache(data_dir: &Path, plugin_id: &str) {
    let lock_json = std::fs::read(data_dir.join("skills-lock.json"))
        .ok()
        .and_then(|b| zenpie_x::json::from_slice::<serde_json::Value>(&b).ok());
    let settings_json = std::fs::read(data_dir.join("agent-settings.json"))
        .ok()
        .and_then(|b| zenpie_x::json::from_slice::<serde_json::Value>(&b).ok());
    let entries =
        parse_skills_metadata_from_json(lock_json.as_ref(), settings_json.as_ref(), plugin_id);
    let mut cache = SKILL_META_CACHE
        .write()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = entries;
}

pub fn refresh_remote_skill_meta_cache(resp: &zenpie_api::RemoteSkillsResponse) {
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

pub fn cached_skill_meta(_plugin_id: &str, skill_id: &str) -> SkillOriginMeta {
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

pub fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}
