//! Reference-based skill resolution for `agent.plan-sync`.
//!
//! Avoids reading and serializing megabytes of skill file bodies into `wasmi` JSON by:
//! 1. Resolving standard `<data>/skills/` metadata directly from `LocalHost::settings` when present
//!    (skipping `Slot::Skills` `list-index` Wasm file-body reads altogether).
//! 2. Registering disk-backed static and dynamic skill directories into [`SkillRefTable`] with tiny
//!    per-call CSPRNG placeholder tokens so unmodified 1.0 `agent-*` plugins stay 100% compatible
//!    and `LocalHost::plan_sync_with_refs` hydrates them into `SyncOp::SyncSkillRef`.
//! 3. Preserving full backward compatibility for inline-only skills and custom `Slot::Skills` plugins.

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use zenpie_agent::{LocalHost, SKILL_MANIFEST, SkillRefTable};
use zenpie_decl::{Assignment, LoadMode, assignments_of};

use super::progressive::{
    collapse_whitespace, is_safe_skill_rel_path, sanitize_dynamic_skill_name, sanitize_skill_files,
};

const MAX_SKILL_DIR_DEPTH: usize = 8;
const FRONTMATTER_HEAD_BYTES: usize = 8 * 1024;

/// Per-agent resolved skill payloads and host-issued reference table ready for `plan_sync_with_refs`.
#[derive(Debug, Clone, Default)]
pub(crate) struct ResolvedAgentSkills {
    pub(crate) skills: Vec<Value>,
    pub(crate) dynamic_skills: Vec<Value>,
    pub(crate) refs: SkillRefTable,
}

#[derive(Debug, Clone)]
struct DiskSkillRef {
    entry_rel: String,
    token: String,
    frontmatter_desc: Option<String>,
}

#[derive(Debug, Clone)]
struct CatalogSkillEntry {
    id: String,
    summary: String,
    rel_path: String,
    inline_files: Option<Map<String, Value>>,
    disk_ref: Option<DiskSkillRef>,
}

#[derive(Debug, Clone)]
enum CatalogMode {
    Disabled,
    SettingsFastPath {
        entries: Vec<CatalogSkillEntry>,
        assignments: Vec<Assignment>,
        refs: SkillRefTable,
        skills_root: PathBuf,
    },
    PluginFallback {
        skills_root: PathBuf,
    },
}

/// Reusable skills catalog loaded once per sync batch (or single sync) to eliminate redundant
/// disk scans and `Slot::Skills` Wasm reads across multiple agents.
#[derive(Debug, Clone)]
pub(crate) struct SharedSkillsCatalog {
    mode: CatalogMode,
}

impl SharedSkillsCatalog {
    /// Create an empty disabled catalog (used when `sync_skills` is disabled across the batch).
    pub(crate) fn disabled() -> Self {
        Self {
            mode: CatalogMode::Disabled,
        }
    }

    /// Load skill metadata once from the active `Slot::Skills` plugin settings, registering every
    /// disk-backed skill directory into a shared [`SkillRefTable`].
    pub(crate) fn load(host: &LocalHost) -> Self {
        let Some(skills_plugin_id) = host.skills_hub() else {
            return Self {
                mode: CatalogMode::Disabled,
            };
        };
        let skills_root = host.dirs().data.join("skills");
        let settings = host.settings(&skills_plugin_id, "default");
        Self::from_settings(&settings, &skills_root)
    }

    pub(crate) fn from_settings(settings: &Value, skills_root: &Path) -> Self {
        let Some(raw_skills) = settings.get("skills").and_then(Value::as_array) else {
            return Self {
                mode: CatalogMode::PluginFallback {
                    skills_root: skills_root.to_path_buf(),
                },
            };
        };
        if raw_skills.is_empty() {
            return Self {
                mode: CatalogMode::PluginFallback {
                    skills_root: skills_root.to_path_buf(),
                },
            };
        }

        let assignments = assignments_of(settings);
        let mut refs = SkillRefTable::new();
        let mut entries = Vec::with_capacity(raw_skills.len());

        for item in raw_skills {
            let Some(id) = item
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|id| valid_skill_id(id))
            else {
                continue;
            };
            let origin = item
                .get("origin")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|o| !o.is_empty())
                .unwrap_or("local");
            let rel_path = item
                .get("path")
                .and_then(Value::as_str)
                .and_then(normalize_skill_dir_rel)
                .unwrap_or_else(|| {
                    if origin == "remote" {
                        id.to_string()
                    } else {
                        format!("local/{id}")
                    }
                });
            let summary = item
                .get("description")
                .or_else(|| item.get("summary"))
                .and_then(Value::as_str)
                .map(collapse_whitespace)
                .unwrap_or_default();
            let inline_files = item
                .get("files")
                .and_then(Value::as_object)
                .and_then(sanitize_skill_files);

            let is_dynamic = assignments
                .iter()
                .find(|a| a.id == id)
                .is_some_and(|a| a.load_mode == LoadMode::Dynamic);

            let disk_ref = if inline_files.is_none() {
                register_disk_skill_ref(
                    &mut refs,
                    skills_root,
                    &rel_path,
                    is_dynamic && summary.is_empty(),
                )
            } else {
                None
            };

            entries.push(CatalogSkillEntry {
                id: id.to_string(),
                summary,
                rel_path,
                inline_files,
                disk_ref,
            });
        }

        Self {
            mode: CatalogMode::SettingsFastPath {
                entries,
                assignments,
                refs,
                skills_root: skills_root.to_path_buf(),
            },
        }
    }

    /// Returns `true` when this catalog serves agents directly from metadata without invoking
    /// `list-index` over Wasm.
    #[cfg(test)]
    pub(crate) fn is_fast_path(&self) -> bool {
        matches!(self.mode, CatalogMode::SettingsFastPath { .. })
    }

    /// Synchronous fast-path resolver for unit tests (avoids needing a live Wasm host).
    #[cfg(test)]
    pub(crate) fn resolve_fast_path_for_agent(
        &self,
        agent_id: &str,
    ) -> Option<ResolvedAgentSkills> {
        let CatalogMode::SettingsFastPath {
            entries,
            assignments,
            refs,
            skills_root,
        } = &self.mode
        else {
            return None;
        };
        let mut skills = Vec::new();
        let mut dynamic_skills = Vec::new();
        let mut seen_dynamic = BTreeSet::new();

        for entry in entries {
            let (visible, mode) = match assignments.iter().find(|a| a.id == entry.id) {
                Some(a) => (a.visible_to(Some(agent_id)), a.load_mode),
                None => (true, LoadMode::Static),
            };
            if !visible {
                continue;
            }
            match mode {
                LoadMode::Static => {
                    if let Some(files) = &entry.inline_files {
                        skills.push(json!({"name": entry.id, "files": files}));
                    } else if let Some(dref) = &entry.disk_ref {
                        let mut files = Map::new();
                        files.insert(dref.entry_rel.clone(), Value::String(dref.token.clone()));
                        skills.push(json!({"name": entry.id, "files": Value::Object(files)}));
                    }
                }
                LoadMode::Dynamic | _ => {
                    let Some(dyn_name) = sanitize_dynamic_skill_name(&entry.id) else {
                        continue;
                    };
                    if !seen_dynamic.insert(dyn_name.clone()) {
                        continue;
                    }
                    let description = (!entry.summary.is_empty())
                        .then(|| entry.summary.clone())
                        .or_else(|| {
                            entry
                                .disk_ref
                                .as_ref()
                                .and_then(|d| d.frontmatter_desc.clone())
                        });
                    let mut obj = Map::new();
                    obj.insert("name".into(), Value::String(dyn_name));
                    if let Some(desc) = description {
                        obj.insert("description".into(), Value::String(desc));
                    }
                    if let Some(files) = &entry.inline_files {
                        obj.insert("files".into(), Value::Object(files.clone()));
                    } else if let Some(dref) = &entry.disk_ref {
                        let mut files = Map::new();
                        files.insert(dref.entry_rel.clone(), Value::String(dref.token.clone()));
                        obj.insert("files".into(), Value::Object(files));
                    } else {
                        obj.insert(
                            "path".into(),
                            Value::String(resolved_skill_md_path(skills_root, &entry.rel_path)),
                        );
                    }
                    dynamic_skills.push(Value::Object(obj));
                }
            }
        }
        Some(ResolvedAgentSkills {
            skills,
            dynamic_skills,
            refs: refs.clone(),
        })
    }

    /// Resolve static and dynamic skill payloads for `agent_id`.
    pub(crate) async fn resolve_for_agent(
        &self,
        host: &LocalHost,
        agent_id: &str,
    ) -> Result<ResolvedAgentSkills, String> {
        match &self.mode {
            CatalogMode::Disabled => Ok(ResolvedAgentSkills::default()),
            CatalogMode::SettingsFastPath {
                entries,
                assignments,
                refs,
                skills_root,
            } => {
                let mut skills = Vec::new();
                let mut dynamic_skills = Vec::new();
                let mut seen_dynamic = BTreeSet::new();

                for entry in entries {
                    let (visible, mode) = match assignments.iter().find(|a| a.id == entry.id) {
                        Some(a) => (a.visible_to(Some(agent_id)), a.load_mode),
                        None => (true, LoadMode::Static),
                    };
                    if !visible {
                        continue;
                    }
                    match mode {
                        LoadMode::Static => {
                            if let Some(files) = &entry.inline_files {
                                skills.push(json!({
                                    "name": entry.id,
                                    "files": files,
                                }));
                            } else if let Some(dref) = &entry.disk_ref {
                                let mut files = Map::new();
                                files.insert(
                                    dref.entry_rel.clone(),
                                    Value::String(dref.token.clone()),
                                );
                                skills.push(json!({
                                    "name": entry.id,
                                    "files": Value::Object(files),
                                }));
                            }
                        }
                        LoadMode::Dynamic | _ => {
                            let Some(dyn_name) = sanitize_dynamic_skill_name(&entry.id) else {
                                continue;
                            };
                            if !seen_dynamic.insert(dyn_name.clone()) {
                                continue;
                            }
                            let description = (!entry.summary.is_empty())
                                .then(|| entry.summary.clone())
                                .or_else(|| {
                                    entry
                                        .disk_ref
                                        .as_ref()
                                        .and_then(|d| d.frontmatter_desc.clone())
                                });
                            let mut obj = Map::new();
                            obj.insert("name".into(), Value::String(dyn_name));
                            if let Some(desc) = description {
                                obj.insert("description".into(), Value::String(desc));
                            }
                            if let Some(files) = &entry.inline_files {
                                obj.insert("files".into(), Value::Object(files.clone()));
                            } else if let Some(dref) = &entry.disk_ref {
                                let mut files = Map::new();
                                files.insert(
                                    dref.entry_rel.clone(),
                                    Value::String(dref.token.clone()),
                                );
                                obj.insert("files".into(), Value::Object(files));
                            } else if let Some(body) =
                                load_skill_body_fallback(host, &entry.id).await
                            {
                                let mut files = Map::new();
                                files.insert("SKILL.md".into(), Value::String(body));
                                obj.insert("files".into(), Value::Object(files));
                            } else {
                                obj.insert(
                                    "path".into(),
                                    Value::String(resolved_skill_md_path(
                                        skills_root,
                                        &entry.rel_path,
                                    )),
                                );
                            }
                            dynamic_skills.push(Value::Object(obj));
                        }
                    }
                }

                Ok(ResolvedAgentSkills {
                    skills,
                    dynamic_skills,
                    refs: refs.clone(),
                })
            }
            CatalogMode::PluginFallback { skills_root } => {
                let index = host
                    .call_skills("list-index", json!({"scope": {"agent": agent_id}}))
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(resolve_skills_from_index(host, &index, skills_root).await)
            }
        }
    }
}

/// Resolve static & dynamic skills from a `Slot::Skills` `list-index` response, preferring
/// [`SkillRefTable`] disk references whenever `<skills_root>/<path>` exists without inline `files`.
pub(crate) async fn resolve_skills_from_index(
    host: &LocalHost,
    index: &Value,
    skills_root: &Path,
) -> ResolvedAgentSkills {
    let mut resolved = resolve_skills_from_index_pure(index, skills_root);
    let Some(items) = index.get("skills").and_then(Value::as_array) else {
        return resolved;
    };

    // For dynamic skills that had neither inline `files` nor a local directory on disk,
    // attempt `load-skill` fallback so custom remote/synthetic skills plugins keep working.
    let mut orig_by_sanitized: Vec<(String, String)> = Vec::new();
    let mut seen = BTreeSet::new();
    for skill in items {
        if skill.get("load_mode").and_then(Value::as_str) != Some("dynamic") {
            continue;
        }
        let Some(orig_id) = skill_identifier(skill) else {
            continue;
        };
        let Some(name) = sanitize_dynamic_skill_name(orig_id) else {
            continue;
        };
        if seen.insert(name.clone()) {
            orig_by_sanitized.push((name, orig_id.to_string()));
        }
    }

    for dyn_val in &mut resolved.dynamic_skills {
        let Some(obj) = dyn_val.as_object_mut() else {
            continue;
        };
        if obj.contains_key("files") {
            continue;
        }
        let Some(name) = obj.get("name").and_then(Value::as_str) else {
            continue;
        };
        let Some((_, orig_id)) = orig_by_sanitized.iter().find(|(n, _)| n == name) else {
            continue;
        };
        if let Some(body) = load_skill_body_fallback(host, orig_id).await {
            let mut files = Map::new();
            files.insert("SKILL.md".into(), Value::String(body));
            obj.insert("files".into(), Value::Object(files));
            obj.remove("path");
        }
    }
    resolved
}

/// Pure filesystem-assisted index resolver (no Wasm calls; directly unit-testable).
pub(crate) fn resolve_skills_from_index_pure(
    index: &Value,
    skills_root: &Path,
) -> ResolvedAgentSkills {
    let mut skills = Vec::new();
    let mut dynamic_skills = Vec::new();
    let mut refs = SkillRefTable::new();
    let mut seen_dynamic = BTreeSet::new();

    let Some(items) = index.get("skills").and_then(Value::as_array) else {
        return ResolvedAgentSkills::default();
    };

    for skill in items {
        let mode = skill.get("load_mode").and_then(Value::as_str);
        let Some(orig_id) = skill_identifier(skill) else {
            continue;
        };
        let inline_files = skill
            .get("files")
            .and_then(Value::as_object)
            .and_then(sanitize_skill_files);
        let raw_path = skill
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty() && !s.chars().any(char::is_control));

        match mode {
            Some("static") => {
                if let Some(files) = inline_files {
                    skills.push(json!({
                        "name": orig_id,
                        "files": files,
                    }));
                } else if let Some(rel) = raw_path.and_then(normalize_skill_dir_rel)
                    && let Some(dref) = register_disk_skill_ref(&mut refs, skills_root, &rel, false)
                {
                    let mut files = Map::new();
                    files.insert(dref.entry_rel, Value::String(dref.token));
                    skills.push(json!({
                        "name": orig_id,
                        "files": Value::Object(files),
                    }));
                }
            }
            Some("dynamic") => {
                let Some(name) = sanitize_dynamic_skill_name(orig_id) else {
                    continue;
                };
                if !seen_dynamic.insert(name.clone()) {
                    continue;
                }
                let explicit_desc = skill
                    .get("description")
                    .or_else(|| skill.get("summary"))
                    .and_then(Value::as_str)
                    .map(collapse_whitespace)
                    .filter(|s| !s.is_empty());

                let disk_ref = if inline_files.is_none() {
                    let candidate_rel = raw_path
                        .and_then(normalize_skill_dir_rel)
                        .or_else(|| normalize_skill_dir_rel(orig_id));
                    candidate_rel.and_then(|rel| {
                        register_disk_skill_ref(
                            &mut refs,
                            skills_root,
                            &rel,
                            explicit_desc.is_none(),
                        )
                    })
                } else {
                    None
                };

                let description = explicit_desc
                    .or_else(|| disk_ref.as_ref().and_then(|d| d.frontmatter_desc.clone()));
                let mut obj = Map::new();
                obj.insert("name".into(), Value::String(name));
                if let Some(desc) = description {
                    obj.insert("description".into(), Value::String(desc));
                }
                if let Some(files) = inline_files {
                    obj.insert("files".into(), Value::Object(files));
                } else if let Some(dref) = disk_ref {
                    let mut files = Map::new();
                    files.insert(dref.entry_rel, Value::String(dref.token));
                    obj.insert("files".into(), Value::Object(files));
                } else if let Some(rel) = raw_path {
                    let path_val = if is_safe_skill_rel_path(rel.trim_end_matches('/')) {
                        resolved_skill_md_path(skills_root, rel.trim_end_matches('/'))
                    } else {
                        rel.to_string()
                    };
                    obj.insert("path".into(), Value::String(path_val));
                }
                dynamic_skills.push(Value::Object(obj));
            }
            _ => {}
        }
    }

    ResolvedAgentSkills {
        skills,
        dynamic_skills,
        refs,
    }
}

async fn load_skill_body_fallback(host: &LocalHost, skill_id: &str) -> Option<String> {
    let loaded = host
        .call_skills("load-skill", json!({"skill-id": skill_id}))
        .await
        .ok()?;
    loaded
        .get("body")
        .and_then(Value::as_str)
        .filter(|b| !b.trim().is_empty())
        .map(str::to_string)
}

fn skill_identifier(skill: &Value) -> Option<&str> {
    skill
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            skill
                .get("name")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
        })
}

fn valid_skill_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn normalize_skill_dir_rel(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if !is_safe_skill_rel_path(trimmed) || trimmed.chars().any(char::is_control) {
        return None;
    }
    let parts: Vec<&str> = trimmed.split('/').collect();
    if parts.is_empty() || parts.len() > MAX_SKILL_DIR_DEPTH {
        return None;
    }
    Some(parts.join("/"))
}

fn resolve_skill_dir_path(skills_root: &Path, rel_dir: &str) -> Option<PathBuf> {
    let norm = normalize_skill_dir_rel(rel_dir)?;
    let mut cur = skills_root.to_path_buf();
    for seg in norm.split('/') {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur).ok()?;
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            return None;
        }
    }
    Some(cur)
}

fn register_disk_skill_ref(
    refs: &mut SkillRefTable,
    skills_root: &Path,
    rel_dir: &str,
    read_frontmatter: bool,
) -> Option<DiskSkillRef> {
    let dir = resolve_skill_dir_path(skills_root, rel_dir)?;
    let entry_rel = find_skill_entry_rel(&dir)?;
    let token = refs.register_dir(rel_dir, &entry_rel).ok()?;
    let frontmatter_desc = if read_frontmatter {
        read_frontmatter_description_head(&dir)
    } else {
        None
    };
    Some(DiskSkillRef {
        entry_rel,
        token,
        frontmatter_desc,
    })
}

/// Finds the canonical entry file inside a skill directory without reading any file contents.
/// Prefers top-level `SKILL.md`; otherwise returns the first sorted non-hidden regular file.
fn find_skill_entry_rel(dir: &Path) -> Option<String> {
    let skill_md = dir.join("SKILL.md");
    if let Ok(meta) = fs::symlink_metadata(&skill_md)
        && !meta.file_type().is_symlink()
        && meta.file_type().is_file()
    {
        return Some("SKILL.md".to_string());
    }
    find_first_regular_file(dir, "", 0)
}

fn find_first_regular_file(dir: &Path, prefix: &str, depth: usize) -> Option<String> {
    if depth > MAX_SKILL_DIR_DEPTH {
        return None;
    }
    let rd = fs::read_dir(dir).ok()?;
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.is_empty() || name_str.starts_with('.') || name_str == SKILL_MANIFEST {
            continue;
        }
        let rel = if prefix.is_empty() {
            name_str.to_string()
        } else {
            format!("{prefix}/{name_str}")
        };
        if !is_safe_skill_rel_path(&rel) {
            continue;
        }
        if ft.is_file() {
            return Some(rel);
        }
        if ft.is_dir()
            && let Some(found) = find_first_regular_file(&entry.path(), &rel, depth + 1)
        {
            return Some(found);
        }
    }
    None
}

fn read_frontmatter_description_head(skill_dir: &Path) -> Option<String> {
    let path = skill_dir.join("SKILL.md");
    let meta = fs::symlink_metadata(&path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let file = File::open(&path).ok()?;
    let mut buf = Vec::with_capacity(FRONTMATTER_HEAD_BYTES.min(meta.len() as usize));
    file.take(FRONTMATTER_HEAD_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    let head = String::from_utf8_lossy(&buf);
    extract_frontmatter_description(&head)
}

fn extract_frontmatter_description(skill_md: &str) -> Option<String> {
    let mut lines = skill_md.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        let trimmed = line.trim();
        if trimmed == "---" || trimmed == "..." {
            break;
        }
        if let Some(rest) = trimmed.strip_prefix("description:") {
            let val = rest.trim();
            let unquoted = if (val.starts_with('"') && val.ends_with('"') && val.len() >= 2)
                || (val.starts_with('\'') && val.ends_with('\'') && val.len() >= 2)
            {
                &val[1..val.len() - 1]
            } else {
                val
            };
            let norm = collapse_whitespace(unquoted);
            if !norm.is_empty() {
                return Some(norm);
            }
        }
    }
    None
}

fn resolved_skill_md_path(skills_root: &Path, rel_dir: &str) -> String {
    let mut p = skills_root.to_path_buf();
    for seg in rel_dir.trim_end_matches('/').split('/') {
        if !seg.is_empty() {
            p.push(seg);
        }
    }
    p.push("SKILL.md");
    p.to_string_lossy().replace('\\', "/")
}
