use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use zenpie_agent::{LocalHost, SKILL_MANIFEST, SkillRefTable};
use zenpie_decl::{Assignment, LoadMode, assignments_of};
use zenpie_x::json::{Map, Value, json};

use super::progressive::{
    collapse_whitespace, is_safe_skill_rel_path, sanitize_dynamic_skill_name, sanitize_skill_files,
};

const MAX_SKILL_DIR_DEPTH: usize = 8;
const FRONTMATTER_HEAD_BYTES: usize = 8 * 1024;

#[derive(Debug, Clone, Default)]
pub struct ResolvedAgentSkills {
    pub skills: Vec<Value>,
    pub dynamic_skills: Vec<Value>,
    pub refs: Arc<SkillRefTable>,
}

#[derive(Debug, Clone)]
struct DiskRef {
    entry_rel: String,
    token: String,
    frontmatter_desc: Option<String>,
}

#[derive(Debug, Clone)]
struct CatalogSkill {
    id: String,
    summary: String,
    rel_path: String,
    inline: Option<Map<String, Value>>,
    disk: Option<DiskRef>,
}

#[derive(Debug, Clone)]
enum CatalogMode {
    Disabled,
    Fast {
        entries: Vec<CatalogSkill>,
        assignments: Vec<Assignment>,
        refs: Arc<SkillRefTable>,
        root: PathBuf,
    },
    Fallback {
        root: PathBuf,
    },
}

fn sfield<'a>(v: &'a Value, k: &str) -> Option<&'a str> {
    v.get(k)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn desc_of(v: &Value) -> Option<String> {
    v.get("description")
        .or_else(|| v.get("summary"))
        .and_then(Value::as_str)
        .map(collapse_whitespace)
        .filter(|s| !s.is_empty())
}

fn inline_of(v: &Value) -> Option<Map<String, Value>> {
    v.get("files")
        .and_then(Value::as_object)
        .and_then(sanitize_skill_files)
}

fn files_val(inline: Option<Map<String, Value>>, disk: Option<&DiskRef>) -> Option<Value> {
    if let Some(m) = inline {
        return Some(Value::Object(m));
    }
    disk.map(|d| {
        Value::Object(Map::from_iter([(
            d.entry_rel.clone(),
            Value::String(d.token.clone()),
        )]))
    })
}

fn push_dyn(
    out: &mut Vec<Value>,
    name: String,
    desc: Option<String>,
    files: Option<Value>,
    path: Option<String>,
) -> bool {
    let mut obj = Map::from_iter([("name".into(), Value::String(name))]);
    if let Some(d) = desc {
        obj.insert("description".into(), Value::String(d));
    }
    let missing = if let Some(f) = files {
        obj.insert("files".into(), f);
        false
    } else {
        if let Some(p) = path {
            obj.insert("path".into(), Value::String(p));
        }
        true
    };
    out.push(Value::Object(obj));
    missing
}

async fn attach_fallback(host: &LocalHost, dyn_val: &mut Value, skill_id: &str) {
    let body = host
        .call_skills("load-skill", json!({"skill-id": skill_id}))
        .await
        .ok()
        .and_then(|v| {
            v.get("body")
                .and_then(Value::as_str)
                .filter(|b| !b.trim().is_empty())
                .map(str::to_string)
        });
    if let Some(b) = body
        && let Some(obj) = dyn_val.as_object_mut()
    {
        obj.insert(
            "files".into(),
            Value::Object(Map::from_iter([("SKILL.md".into(), Value::String(b))])),
        );
        obj.remove("path");
    }
}

#[derive(Debug, Clone)]
pub struct SharedSkillsCatalog {
    mode: CatalogMode,
}

impl SharedSkillsCatalog {
    pub fn disabled() -> Self {
        Self {
            mode: CatalogMode::Disabled,
        }
    }

    pub fn load(host: &LocalHost) -> Self {
        match host.skills_hub() {
            Some(pid) => Self::from_settings(
                &host.settings(&pid, "default"),
                &host.dirs().data.join("skills"),
            ),
            None => Self::disabled(),
        }
    }

    pub fn from_settings(settings: &Value, skills_root: &Path) -> Self {
        let Some(raw) = settings
            .get("skills")
            .and_then(Value::as_array)
            .filter(|a| !a.is_empty())
        else {
            return Self {
                mode: CatalogMode::Fallback {
                    root: skills_root.to_path_buf(),
                },
            };
        };
        let assignments = assignments_of(settings);
        let (mut refs, mut entries) = (SkillRefTable::new(), Vec::with_capacity(raw.len()));
        for item in raw {
            let Some(id) = sfield(item, "id").filter(|id| valid_skill_id(id)) else {
                continue;
            };
            let origin = sfield(item, "origin").unwrap_or("local");
            let rel_path = item
                .get("path")
                .and_then(Value::as_str)
                .and_then(norm_dir_rel)
                .unwrap_or_else(|| {
                    if origin == "remote" {
                        id.into()
                    } else {
                        format!("local/{id}")
                    }
                });
            let summary = desc_of(item).unwrap_or_default();
            let inline = inline_of(item);
            let is_dyn = assignments
                .iter()
                .any(|a| a.id == id && a.load_mode == LoadMode::Dynamic);
            let disk = inline
                .is_none()
                .then(|| {
                    register_disk_ref(
                        &mut refs,
                        skills_root,
                        &rel_path,
                        is_dyn && summary.is_empty(),
                    )
                })
                .flatten();
            entries.push(CatalogSkill {
                id: id.into(),
                summary,
                rel_path,
                inline,
                disk,
            });
        }
        Self {
            mode: CatalogMode::Fast {
                entries,
                assignments,
                refs: Arc::new(refs),
                root: skills_root.to_path_buf(),
            },
        }
    }

    pub async fn resolve_for_agent(
        &self,
        host: &LocalHost,
        agent_id: &str,
    ) -> Result<ResolvedAgentSkills, String> {
        match &self.mode {
            CatalogMode::Disabled => Ok(ResolvedAgentSkills::default()),
            CatalogMode::Fast {
                entries,
                assignments,
                refs,
                root,
            } => {
                let (mut resolved, fbs) = resolve_fast(entries, assignments, refs, root, agent_id);
                for (idx, eid) in fbs {
                    attach_fallback(host, &mut resolved.dynamic_skills[idx], &eid).await;
                }
                Ok(resolved)
            }
            CatalogMode::Fallback { root } => {
                let idx = host
                    .call_skills("list-index", json!({"scope": {"agent": agent_id}}))
                    .await
                    .map_err(|e| e.to_string())?;
                Ok(resolve_skills_from_index(host, &idx, root).await)
            }
        }
    }
}

fn resolve_fast(
    entries: &[CatalogSkill],
    assignments: &[Assignment],
    refs: &Arc<SkillRefTable>,
    root: &Path,
    agent_id: &str,
) -> (ResolvedAgentSkills, Vec<(usize, String)>) {
    let (mut skills, mut dyn_skills, mut seen, mut fbs) =
        (Vec::new(), Vec::new(), BTreeSet::new(), Vec::new());
    for e in entries {
        let (vis, mode) = assignments
            .iter()
            .find(|a| a.id == e.id)
            .map_or((true, LoadMode::Static), |a| {
                (a.visible_to(Some(agent_id)), a.load_mode)
            });
        if !vis {
            continue;
        }
        let files = files_val(e.inline.clone(), e.disk.as_ref());
        if mode == LoadMode::Static {
            if let Some(f) = files {
                skills.push(json!({"name": e.id, "files": f}));
            }
            continue;
        }
        let Some(name) = sanitize_dynamic_skill_name(&e.id) else {
            continue;
        };
        if !seen.insert(name.clone()) {
            continue;
        }
        let desc = (!e.summary.is_empty())
            .then(|| e.summary.clone())
            .or_else(|| e.disk.as_ref().and_then(|d| d.frontmatter_desc.clone()));
        let path = files.is_none().then(|| skill_md_path(root, &e.rel_path));
        if push_dyn(&mut dyn_skills, name, desc, files, path) {
            fbs.push((dyn_skills.len() - 1, e.id.clone()));
        }
    }
    (
        ResolvedAgentSkills {
            skills,
            dynamic_skills: dyn_skills,
            refs: Arc::clone(refs),
        },
        fbs,
    )
}

pub async fn resolve_skills_from_index(
    host: &LocalHost,
    index: &Value,
    skills_root: &Path,
) -> ResolvedAgentSkills {
    let mut resolved = resolve_skills_from_index_pure(index, skills_root);
    let Some(items) = index.get("skills").and_then(Value::as_array) else {
        return resolved;
    };
    let (mut map, mut seen) = (Vec::new(), BTreeSet::new());
    for s in items
        .iter()
        .filter(|s| s.get("load_mode").and_then(Value::as_str) == Some("dynamic"))
    {
        if let Some(orig) = skill_id(s)
            && let Some(name) = sanitize_dynamic_skill_name(orig)
            && seen.insert(name.clone())
        {
            map.push((name, orig.to_string()));
        }
    }
    for dv in &mut resolved.dynamic_skills {
        if dv.get("files").is_some() {
            continue;
        }
        if let Some(name) = dv.get("name").and_then(Value::as_str)
            && let Some((_, orig)) = map.iter().find(|(n, _)| n == name)
        {
            attach_fallback(host, dv, orig).await;
        }
    }
    resolved
}

pub fn resolve_skills_from_index_pure(index: &Value, skills_root: &Path) -> ResolvedAgentSkills {
    let Some(items) = index.get("skills").and_then(Value::as_array) else {
        return ResolvedAgentSkills::default();
    };
    let (mut skills, mut dyn_skills, mut refs, mut seen) = (
        Vec::new(),
        Vec::new(),
        SkillRefTable::new(),
        BTreeSet::new(),
    );
    for s in items {
        let Some(orig) = skill_id(s) else {
            continue;
        };
        let inline = inline_of(s);
        let raw_path = sfield(s, "path").filter(|p| !p.chars().any(char::is_control));
        match s.get("load_mode").and_then(Value::as_str) {
            Some("static") => {
                let d = inline
                    .is_none()
                    .then(|| {
                        raw_path
                            .and_then(norm_dir_rel)
                            .and_then(|r| register_disk_ref(&mut refs, skills_root, &r, false))
                    })
                    .flatten();
                if let Some(f) = files_val(inline, d.as_ref()) {
                    skills.push(json!({"name": orig, "files": f}));
                }
            }
            Some("dynamic") => {
                let Some(name) = sanitize_dynamic_skill_name(orig) else {
                    continue;
                };
                if !seen.insert(name.clone()) {
                    continue;
                }
                let exp_desc = desc_of(s);
                let d = inline
                    .is_none()
                    .then(|| {
                        raw_path
                            .and_then(norm_dir_rel)
                            .or_else(|| norm_dir_rel(orig))
                            .and_then(|r| {
                                register_disk_ref(&mut refs, skills_root, &r, exp_desc.is_none())
                            })
                    })
                    .flatten();
                let desc = exp_desc.or_else(|| d.as_ref().and_then(|x| x.frontmatter_desc.clone()));
                let files = files_val(inline, d.as_ref());
                let path = files.is_none().then_some(raw_path).flatten().map(|rel| {
                    let t = rel.trim_end_matches('/');
                    if is_safe_skill_rel_path(t) {
                        skill_md_path(skills_root, t)
                    } else {
                        rel.to_string()
                    }
                });
                push_dyn(&mut dyn_skills, name, desc, files, path);
            }
            _ => {}
        }
    }
    ResolvedAgentSkills {
        skills,
        dynamic_skills: dyn_skills,
        refs: Arc::new(refs),
    }
}

fn skill_id(s: &Value) -> Option<&str> {
    sfield(s, "id").or_else(|| sfield(s, "name"))
}

fn valid_skill_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('.')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn norm_dir_rel(raw: &str) -> Option<String> {
    let t = raw.trim().trim_end_matches('/');
    if !is_safe_skill_rel_path(t) || t.chars().any(char::is_control) {
        return None;
    }
    let parts: Vec<&str> = t.split('/').collect();
    (!parts.is_empty() && parts.len() <= MAX_SKILL_DIR_DEPTH).then(|| parts.join("/"))
}

fn register_disk_ref(
    refs: &mut SkillRefTable,
    root: &Path,
    rel_dir: &str,
    read_fm: bool,
) -> Option<DiskRef> {
    let mut dir = root.to_path_buf();
    for seg in norm_dir_rel(rel_dir)?.split('/') {
        dir.push(seg);
        let ft = fs::symlink_metadata(&dir).ok()?.file_type();
        if ft.is_symlink() || !ft.is_dir() {
            return None;
        }
    }
    let entry_rel = if fs::symlink_metadata(dir.join("SKILL.md"))
        .is_ok_and(|m| !m.file_type().is_symlink() && m.file_type().is_file())
    {
        "SKILL.md".to_string()
    } else {
        first_regular_file(&dir, "", 0)?
    };
    let token = refs.register_dir(rel_dir, &entry_rel).ok()?;
    let frontmatter_desc = read_fm.then(|| read_fm_desc(&dir)).flatten();
    Some(DiskRef {
        entry_rel,
        token,
        frontmatter_desc,
    })
}

fn first_regular_file(dir: &Path, prefix: &str, depth: usize) -> Option<String> {
    if depth > MAX_SKILL_DIR_DEPTH {
        return None;
    }
    let mut entries: Vec<_> = fs::read_dir(dir).ok()?.filter_map(Result::ok).collect();
    zenpie_x::sort::sort_by_key(&mut entries, |e| e.file_name());
    for entry in entries {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if ft.is_symlink() {
            continue;
        }
        let name = entry.file_name();
        let Some(ns) = name
            .to_str()
            .filter(|s| !s.is_empty() && !s.starts_with('.') && *s != SKILL_MANIFEST)
        else {
            continue;
        };
        let rel = if prefix.is_empty() {
            ns.to_string()
        } else {
            format!("{prefix}/{ns}")
        };
        if !is_safe_skill_rel_path(&rel) {
            continue;
        }
        if ft.is_file() {
            return Some(rel);
        }
        if ft.is_dir()
            && let Some(found) = first_regular_file(&entry.path(), &rel, depth + 1)
        {
            return Some(found);
        }
    }
    None
}

fn read_fm_desc(dir: &Path) -> Option<String> {
    let p = dir.join("SKILL.md");
    let meta = fs::symlink_metadata(&p).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    let mut buf = Vec::with_capacity(FRONTMATTER_HEAD_BYTES.min(meta.len() as usize));
    File::open(&p)
        .ok()?
        .take(FRONTMATTER_HEAD_BYTES as u64)
        .read_to_end(&mut buf)
        .ok()?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    if lines.next()?.trim() != "---" {
        return None;
    }
    for line in lines {
        let t = line.trim();
        if t == "---" || t == "..." {
            break;
        }
        if let Some(rest) = t.strip_prefix("description:") {
            let v = rest.trim();
            let u = v
                .strip_prefix('"')
                .and_then(|s| s.strip_suffix('"'))
                .or_else(|| v.strip_prefix('\'').and_then(|s| s.strip_suffix('\'')))
                .unwrap_or(v);
            let norm = collapse_whitespace(u);
            if !norm.is_empty() {
                return Some(norm);
            }
        }
    }
    None
}

fn skill_md_path(root: &Path, rel: &str) -> String {
    let mut p = root.to_path_buf();
    p.extend(
        rel.trim_end_matches('/')
            .split('/')
            .filter(|s| !s.is_empty()),
    );
    p.push("SKILL.md");
    p.to_string_lossy().replace('\\', "/")
}
