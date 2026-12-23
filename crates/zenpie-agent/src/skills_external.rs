mod adopt;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use zenpie_decl::{Assignment, LoadMode, Targets};
use zenpie_host::{Manifest, Slot};

use crate::HostError;
use crate::skills_discovery::frontmatter::parse_frontmatter_lenient;
use crate::skills_discovery::{MAX_BYTES, MAX_FILES, portable_part};
use crate::skills_library::{LOCAL_SKILLS_SUBDIR, valid_skill_id};
use crate::sync::{DYNAMIC_SKILLS_ROUTER_NAME, SKILL_MANIFEST, prune_empty_dir_tree};

const PREVIEW_MAX_BYTES: usize = 8 * 1024;
const SKILL_MD_HEADER_MAX_BYTES: usize = 48 * 1024;
const MAX_EMPTY_DIR_DEPTH: usize = 16;
const MAX_RETURNED_WARNINGS: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalSkillOrigin {
    pub source_label: String,
    pub agent_id: Option<String>,
    pub path: PathBuf,
    pub is_symlink: bool,
    pub link_target: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExternalSkillStatus {
    Unmanaged,
    BrokenLink { reason: String },
    InvalidSkill { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExternalSkill {
    pub id: String,
    pub name: String,
    pub description: String,
    pub primary_path: PathBuf,
    pub origins: Vec<ExternalSkillOrigin>,
    pub status: ExternalSkillStatus,
    pub file_count: usize,
    pub total_bytes: u64,
    pub already_in_library: bool,
    pub skill_md_preview: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptMode {
    #[default]
    MoveIntoManaged,
    CopyOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdoptConflictPolicy {
    #[default]
    Reject,
    Rename,
    OverwriteLocal,
}

fn default_adopt_load_mode() -> LoadMode {
    LoadMode::Dynamic
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptExternalSkillRequest {
    pub source_path: PathBuf,
    #[serde(default)]
    pub skill_id: Option<String>,
    #[serde(default)]
    pub desired_id: Option<String>,
    #[serde(default)]
    pub origins_to_migrate: Vec<PathBuf>,
    #[serde(default)]
    pub mode: AdoptMode,
    #[serde(default)]
    pub conflict_policy: AdoptConflictPolicy,
    #[serde(default)]
    pub targets: Targets,
    #[serde(default = "default_adopt_load_mode")]
    pub load_mode: LoadMode,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AdoptExternalSkillResult {
    pub id: String,
    pub managed_rel_path: String,
    pub files_copied: usize,
    pub snapshot_id: Option<String>,
    pub migrated_origins: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSkillRoot {
    pub source_label: String,
    pub agent_id: String,
    pub dir: PathBuf,
}

#[derive(Debug, Clone)]
pub(crate) struct ExternalSkillRoot {
    source_label: String,
    agent_id: Option<String>,
    dir: PathBuf,
    is_local_pool: bool,
}

pub(super) fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

fn expand_agent_skills_virtual_path(
    raw: &str,
    home_dir: &Path,
    config_dir: Option<&Path>,
) -> Option<PathBuf> {
    let trimmed = raw.trim();
    let without_glob = trimmed
        .strip_suffix("/**")
        .or_else(|| trimmed.strip_suffix("/*"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');

    let (base, rest) = if let Some(r) = without_glob.strip_prefix("~/") {
        (home_dir, r)
    } else if let Some(r) = without_glob.strip_prefix("$HOME/") {
        (home_dir, r)
    } else {
        let r = without_glob.strip_prefix("$CONFIG_DIR/")?;
        (config_dir?, r)
    };

    if rest.is_empty() || rest.contains('\\') {
        return None;
    }
    let segments: Vec<&str> = rest.split('/').collect();
    if segments
        .iter()
        .any(|s| s.is_empty() || *s == "." || *s == ".." || s.contains(':'))
    {
        return None;
    }
    if !matches!(segments.last().copied(), Some("skills" | "prompts")) {
        return None;
    }

    let mut path = base.to_path_buf();
    for seg in segments {
        path.push(seg);
    }
    Some(path)
}

pub fn extract_agent_skill_roots(
    manifest: &Manifest,
    home_dir: &Path,
    config_dir: Option<&Path>,
) -> Vec<AgentSkillRoot> {
    if !manifest.modules.iter().any(|m| m.slot == Slot::Agent) {
        return Vec::new();
    }
    let label = manifest
        .ui
        .as_ref()
        .and_then(|ui| ui.label.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| manifest.name.trim());
    let source_label = if label.is_empty() {
        manifest.id.clone()
    } else {
        label.to_string()
    };

    let mut seen = BTreeSet::new();
    let mut roots = Vec::new();
    for raw in &manifest.capabilities.agent_paths {
        let Some(dir) = expand_agent_skills_virtual_path(raw, home_dir, config_dir) else {
            continue;
        };
        if seen.insert(canonical_or_self(&dir)) {
            roots.push(AgentSkillRoot {
                source_label: source_label.clone(),
                agent_id: manifest.id.clone(),
                dir,
            });
        }
    }
    roots
}

pub(crate) fn external_skill_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
) -> Vec<ExternalSkillRoot> {
    let global_agents_dir = home_dir.join(".agents").join("skills");
    let local_pool_dir = data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR);

    let mut seen = BTreeSet::new();
    seen.insert(canonical_or_self(&global_agents_dir));
    let local_pool_key = canonical_or_self(&local_pool_dir);

    let mut roots = vec![ExternalSkillRoot {
        source_label: "全局 ~/.agents".to_string(),
        agent_id: None,
        dir: global_agents_dir,
        is_local_pool: false,
    }];

    let mut sorted_agents = agent_roots.to_vec();
    sorted_agents.sort_by(|a, b| {
        (
            a.agent_id.to_ascii_lowercase(),
            a.dir.as_os_str(),
            a.source_label.to_ascii_lowercase(),
        )
            .cmp(&(
                b.agent_id.to_ascii_lowercase(),
                b.dir.as_os_str(),
                b.source_label.to_ascii_lowercase(),
            ))
    });

    for agent_root in sorted_agents {
        let key = canonical_or_self(&agent_root.dir);
        if key == local_pool_key || !seen.insert(key) {
            continue;
        }
        roots.push(ExternalSkillRoot {
            source_label: agent_root.source_label,
            agent_id: Some(agent_root.agent_id),
            dir: agent_root.dir,
            is_local_pool: false,
        });
    }

    roots.push(ExternalSkillRoot {
        source_label: "本机目录".to_string(),
        agent_id: None,
        dir: local_pool_dir,
        is_local_pool: true,
    });
    roots
}

fn err(msg: impl Into<String>) -> HostError {
    HostError::Skill(msg.into())
}

fn io_err(e: impl std::fmt::Display) -> HostError {
    HostError::Io(e.to_string())
}

fn truncate_utf8(text: &str, max_bytes: usize) -> String {
    if text.len() <= max_bytes {
        return text.to_string();
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

fn normalize_skill_slug(raw: &str) -> Result<String, HostError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(err("技能标识不能为空"));
    }
    let mut out = String::with_capacity(trimmed.len());
    let mut last_dash = false;
    for ch in trimmed.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() || matches!(lower, '_' | '.') {
            out.push(lower);
            last_dash = false;
        } else if !last_dash {
            out.push('-');
            last_dash = true;
        }
    }
    let cleaned = out.trim_matches(['-', '.']).to_string();
    if cleaned.len() > 64 || !valid_skill_id(&cleaned) || !portable_part(&cleaned) {
        return Err(err(format!("技能标识 `{raw}` 无法规范化为合法 ID")));
    }
    Ok(cleaned)
}

fn is_link_entry(path: &Path, lmeta: &fs::Metadata) -> (bool, Option<String>) {
    let link_target = fs::read_link(path).ok().map(|p| p.display().to_string());
    let is_symlink = lmeta.file_type().is_symlink() || link_target.is_some();
    (is_symlink, link_target)
}

fn inspect_skill_dir_walk(
    dir: &Path,
    depth: usize,
    count_files: bool,
    visited: &mut BTreeSet<PathBuf>,
    is_empty: &mut bool,
    count: &mut usize,
    bytes: &mut u64,
) {
    let want_count = count_files && *count < MAX_FILES && *bytes < MAX_BYTES as u64;
    let want_empty = *is_empty;
    if !want_empty && !want_count {
        return;
    }
    let Ok(rd) = fs::read_dir(dir) else {
        *is_empty = false;
        return;
    };
    for entry in rd {
        let Ok(entry) = entry else {
            *is_empty = false;
            continue;
        };
        let path = entry.path();
        let Ok(lmeta) = fs::symlink_metadata(&path) else {
            *is_empty = false;
            continue;
        };
        let is_link = lmeta.file_type().is_symlink() || fs::read_link(&path).is_ok();
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        let skip_count = name_str == ".git" || name_str == SKILL_MANIFEST;
        let entry_count = want_count && !skip_count;

        if is_link {
            *is_empty = false;
            if entry_count && let Ok(meta) = fs::metadata(&path) {
                if meta.is_dir() {
                    let canon = canonical_or_self(&path);
                    if visited.insert(canon.clone()) {
                        inspect_skill_dir_walk(
                            &path,
                            depth + 1,
                            true,
                            visited,
                            is_empty,
                            count,
                            bytes,
                        );
                        visited.remove(&canon);
                    }
                } else if meta.is_file() {
                    *count = count.saturating_add(1);
                    *bytes = bytes.saturating_add(meta.len());
                }
            }
        } else if lmeta.is_dir() {
            if *is_empty && depth >= MAX_EMPTY_DIR_DEPTH {
                *is_empty = false;
            }
            let recurse_empty = *is_empty && depth < MAX_EMPTY_DIR_DEPTH;
            let recurse_count = entry_count && *count < MAX_FILES && *bytes < MAX_BYTES as u64;
            if recurse_empty || recurse_count {
                let canon = canonical_or_self(&path);
                if visited.insert(canon.clone()) {
                    inspect_skill_dir_walk(
                        &path,
                        depth + 1,
                        entry_count,
                        visited,
                        is_empty,
                        count,
                        bytes,
                    );
                    visited.remove(&canon);
                }
            }
        } else if lmeta.is_file() {
            *is_empty = false;
            if entry_count {
                *count = count.saturating_add(1);
                *bytes = bytes.saturating_add(lmeta.len());
            }
        } else {
            *is_empty = false;
        }
    }
}

fn inspect_skill_dir_bounded(dir: &Path) -> (bool, usize, u64) {
    let mut is_empty = true;
    let mut count = 0usize;
    let mut bytes = 0u64;
    let mut visited = BTreeSet::new();
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return (false, 0, 0);
    };
    if meta.file_type().is_symlink() || fs::read_link(dir).is_ok() || !meta.is_dir() {
        return (false, 0, 0);
    }
    if let Ok(canon) = fs::canonicalize(dir) {
        visited.insert(canon);
    }
    inspect_skill_dir_walk(
        dir,
        0,
        true,
        &mut visited,
        &mut is_empty,
        &mut count,
        &mut bytes,
    );
    (is_empty, count, bytes)
}

fn prune_stale_adopt_staging_dirs(local_root: &Path) {
    let Ok(rd) = fs::read_dir(local_root) else {
        return;
    };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with(".adopt-") {
            continue;
        }
        let path = entry.path();
        let Ok(lmeta) = fs::symlink_metadata(&path) else {
            continue;
        };
        if lmeta.file_type().is_symlink() || !lmeta.is_dir() {
            continue;
        }
        let is_empty = fs::read_dir(&path)
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        let is_stale = lmeta
            .modified()
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|age| age.as_secs() >= 600);
        if is_empty || is_stale {
            let _ = zenpie_x::remove_dir_all_resilient(&path);
        }
    }
}

fn read_bounded_file(path: &Path, max_bytes: usize) -> Result<Vec<u8>, HostError> {
    let mut buf = Vec::new();
    File::open(path)
        .map_err(|e| err(format!("无法读取 {}: {e}", path.display())))?
        .take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| err(format!("读取 {} 失败: {e}", path.display())))?;
    if buf.len() > max_bytes {
        return Err(err(format!(
            "文件 {} 超过 {} 字节上限",
            path.display(),
            max_bytes
        )));
    }
    Ok(buf)
}

fn read_skill_md_header(path: &Path) -> Result<String, HostError> {
    let meta = fs::metadata(path).map_err(|e| err(format!("无法读取 {}: {e}", path.display())))?;
    if !meta.is_file() {
        return Err(err(format!("文件 {} 不是普通文件", path.display())));
    }
    let file_len = meta.len();
    if file_len > MAX_BYTES as u64 {
        return Err(err(format!(
            "文件 {} 超过 {} 字节上限",
            path.display(),
            MAX_BYTES
        )));
    }
    let limit = (SKILL_MD_HEADER_MAX_BYTES as u64).min(file_len);
    let mut buf = Vec::with_capacity(usize::try_from(limit).unwrap_or(0));
    File::open(path)
        .map_err(|e| err(format!("无法读取 {}: {e}", path.display())))?
        .take(SKILL_MD_HEADER_MAX_BYTES as u64)
        .read_to_end(&mut buf)
        .map_err(|e| err(format!("读取 {} 失败: {e}", path.display())))?;
    if file_len <= SKILL_MD_HEADER_MAX_BYTES as u64 {
        return String::from_utf8(buf).map_err(|_| err("SKILL.md 不是有效的 UTF-8 文本"));
    }
    match std::str::from_utf8(&buf) {
        Ok(valid) => Ok(valid.to_string()),
        Err(e) if e.error_len().is_none() => {
            Ok(String::from_utf8_lossy(&buf[..e.valid_up_to()]).into_owned())
        }
        Err(_) => Err(err("SKILL.md 不是有效的 UTF-8 文本")),
    }
}

fn status_rank(status: &ExternalSkillStatus) -> u8 {
    match status {
        ExternalSkillStatus::Unmanaged => 0,
        ExternalSkillStatus::InvalidSkill { .. } => 1,
        ExternalSkillStatus::BrokenLink { .. } => 2,
    }
}

pub fn scan_external_skills(
    home_dir: &Path,
    _config_dir: Option<&Path>,
    data_dir: &Path,
    registered_ids: &BTreeSet<String>,
) -> Result<Vec<ExternalSkill>, HostError> {
    scan_external_skills_with_roots(home_dir, data_dir, &[], registered_ids)
}

pub fn scan_external_skills_with_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
    registered_ids: &BTreeSet<String>,
) -> Result<Vec<ExternalSkill>, HostError> {
    let roots = external_skill_roots(home_dir, data_dir, agent_roots);
    let mut merged: BTreeMap<PathBuf, ExternalSkill> = BTreeMap::new();
    let mut broken: Vec<ExternalSkill> = Vec::new();

    for root in &roots {
        if root.is_local_pool {
            prune_stale_adopt_staging_dirs(&root.dir);
        }
        let Ok(rd) = fs::read_dir(&root.dir) else {
            continue;
        };
        for entry in rd.flatten() {
            let raw_name = entry.file_name().to_string_lossy().into_owned();
            if raw_name.is_empty() || raw_name.starts_with('.') {
                continue;
            }
            let entry_path = entry.path();
            let Ok(lmeta) = fs::symlink_metadata(&entry_path) else {
                continue;
            };
            let (is_symlink, link_target) = is_link_entry(&entry_path, &lmeta);

            let origin = ExternalSkillOrigin {
                source_label: root.source_label.clone(),
                agent_id: root.agent_id.clone(),
                path: entry_path.clone(),
                is_symlink,
                link_target: link_target.clone(),
            };

            let id = normalize_skill_slug(&raw_name).unwrap_or_else(|_| raw_name.clone());
            if root.is_local_pool
                && (registered_ids.contains(&raw_name.to_ascii_lowercase())
                    || registered_ids.contains(&id.to_ascii_lowercase()))
            {
                continue;
            }

            if is_symlink {
                let target_meta = fs::metadata(&entry_path);
                match target_meta {
                    Err(e) => {
                        let reason = match &link_target {
                            Some(t) => format!("目标不存在或无法访问（指向 {t}）：{e}"),
                            None => format!("悬空符号链接或失效联接点：{e}"),
                        };
                        broken.push(ExternalSkill {
                            id: id.clone(),
                            name: id.clone(),
                            description: String::new(),
                            primary_path: entry_path,
                            origins: vec![origin],
                            status: ExternalSkillStatus::BrokenLink { reason },
                            file_count: 0,
                            total_bytes: 0,
                            already_in_library: registered_ids.contains(&id.to_ascii_lowercase()),
                            skill_md_preview: None,
                        });
                        continue;
                    }
                    Ok(meta) if !meta.is_dir() => {
                        continue;
                    }
                    Ok(_) => {
                        if let Err(e) = fs::read_dir(&entry_path) {
                            let reason = match &link_target {
                                Some(t) => format!("链接目标无法读取（指向 {t}）：{e}"),
                                None => format!("链接目标无法读取：{e}"),
                            };
                            broken.push(ExternalSkill {
                                id: id.clone(),
                                name: id.clone(),
                                description: String::new(),
                                primary_path: entry_path,
                                origins: vec![origin],
                                status: ExternalSkillStatus::BrokenLink { reason },
                                file_count: 0,
                                total_bytes: 0,
                                already_in_library: registered_ids
                                    .contains(&id.to_ascii_lowercase()),
                                skill_md_preview: None,
                            });
                            continue;
                        }
                    }
                }
            } else if !lmeta.is_dir() {
                continue;
            }

            if entry_path.join(SKILL_MANIFEST).exists() {
                continue;
            }

            let canonical = canonical_or_self(&entry_path);
            if let Some(existing) = merged.get_mut(&canonical) {
                if !existing.origins.iter().any(|o| o.path == origin.path) {
                    existing.origins.push(origin);
                }
                if !is_symlink
                    && existing
                        .origins
                        .first()
                        .is_some_and(|first| first.is_symlink)
                {
                    existing.primary_path = entry_path;
                }
                continue;
            }

            let walk_root = if is_symlink { &canonical } else { &entry_path };
            let (is_empty, file_count, total_bytes) = inspect_skill_dir_bounded(walk_root);
            if is_empty {
                if !is_symlink && raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME) {
                    prune_empty_dir_tree(&entry_path);
                }
                continue;
            }
            if !root.is_local_pool
                && !is_symlink
                && raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME)
                && !entry_path.join("SKILL.md").exists()
            {
                continue;
            }

            let skill_md_path = entry_path.join("SKILL.md");
            let skill_md_meta = fs::metadata(&skill_md_path);
            let (name, description, status, skill_md_preview) = match skill_md_meta {
                Ok(m) if m.is_file() => match read_skill_md_header(&skill_md_path) {
                    Ok(text) => {
                        if text.trim().is_empty() {
                            (
                                id.clone(),
                                String::new(),
                                ExternalSkillStatus::InvalidSkill {
                                    reason: "SKILL.md 内容为空".into(),
                                },
                                None,
                            )
                        } else {
                            let preview = Some(truncate_utf8(&text, PREVIEW_MAX_BYTES));
                            match parse_frontmatter_lenient(&text) {
                                Ok(Some(fm)) => (
                                    fm.name.unwrap_or_else(|| id.clone()),
                                    fm.description.unwrap_or_default(),
                                    ExternalSkillStatus::Unmanaged,
                                    preview,
                                ),
                                Ok(None) => (
                                    id.clone(),
                                    String::new(),
                                    ExternalSkillStatus::Unmanaged,
                                    preview,
                                ),
                                Err(e) => (
                                    id.clone(),
                                    String::new(),
                                    ExternalSkillStatus::InvalidSkill {
                                        reason: e.to_string(),
                                    },
                                    preview,
                                ),
                            }
                        }
                    }
                    Err(e) => (
                        id.clone(),
                        String::new(),
                        ExternalSkillStatus::InvalidSkill {
                            reason: e.to_string(),
                        },
                        None,
                    ),
                },
                _ => (
                    id.clone(),
                    String::new(),
                    ExternalSkillStatus::InvalidSkill {
                        reason: "缺少 SKILL.md".into(),
                    },
                    None,
                ),
            };

            let already_in_library = registered_ids.contains(&id.to_ascii_lowercase());
            merged.insert(
                canonical,
                ExternalSkill {
                    id,
                    name,
                    description,
                    primary_path: entry_path,
                    origins: vec![origin],
                    status,
                    file_count,
                    total_bytes,
                    already_in_library,
                    skill_md_preview,
                },
            );
        }
    }

    let mut out: Vec<ExternalSkill> = merged.into_values().collect();
    out.extend(broken);
    out.sort_by(|a, b| {
        (
            status_rank(&a.status),
            a.id.to_ascii_lowercase(),
            a.primary_path.as_os_str(),
        )
            .cmp(&(
                status_rank(&b.status),
                b.id.to_ascii_lowercase(),
                b.primary_path.as_os_str(),
            ))
    });
    Ok(out)
}

use self::adopt::is_direct_child_of_any_root;
pub(crate) use self::adopt::{ExternalSkillDirs, adopt_external_skill_with, sanitize_adopted_from};

pub fn remove_broken_external_link_under_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
    path: &Path,
) -> Result<(), HostError> {
    let roots = external_skill_roots(home_dir, data_dir, agent_roots);
    if !is_direct_child_of_any_root(path, &roots) {
        return Err(err(format!(
            "路径 {} 不在已知外部技能根目录下，拒绝清理",
            path.display()
        )));
    }
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| err(format!("无法访问路径 {}: {e}", path.display())))?;
    let (is_symlink, _) = is_link_entry(path, &lmeta);
    if !is_symlink {
        return Err(err(format!(
            "路径 {} 不是符号链接或联接点，拒绝清理",
            path.display()
        )));
    }
    if let Ok(meta) = fs::metadata(path)
        && (!meta.is_dir() || fs::read_dir(path).is_ok())
    {
        return Err(err(format!(
            "路径 {} 指向有效目标，并非失效链接，拒绝清理",
            path.display()
        )));
    }
    fs::remove_dir(path)
        .or_else(|_| fs::remove_file(path))
        .map_err(|e| err(format!("清理失效链接 {} 失败: {e}", path.display())))
}

fn is_valid_skill_dir(dir: &Path) -> bool {
    let skill_md_path = dir.join("SKILL.md");
    let Ok(text) = read_skill_md_header(&skill_md_path) else {
        return false;
    };
    if text.trim().is_empty() {
        return false;
    }
    parse_frontmatter_lenient(&text).is_ok()
}

pub fn remove_invalid_local_skill_under(
    data_dir: &Path,
    registered_ids: &BTreeSet<String>,
    path: &Path,
) -> Result<(), HostError> {
    let local_root = ExternalSkillRoot {
        source_label: "本机目录".to_string(),
        agent_id: None,
        dir: data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR),
        is_local_pool: true,
    };
    if !is_direct_child_of_any_root(path, &[local_root]) {
        return Err(err(format!(
            "路径 {} 不在本机技能目录下，拒绝删除",
            path.display()
        )));
    }
    let raw_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| err("无效技能目录名"))?;
    if raw_name.is_empty() || raw_name.starts_with('.') {
        return Err(err(format!(
            "路径 {} 是隐藏或内部暂存目录，拒绝删除",
            path.display()
        )));
    }
    let id = normalize_skill_slug(raw_name).unwrap_or_else(|_| raw_name.to_string());
    if registered_ids.contains(&raw_name.to_ascii_lowercase())
        || registered_ids.contains(&id.to_ascii_lowercase())
        || path.join(SKILL_MANIFEST).exists()
    {
        return Err(err(format!(
            "目录 {} 属于已登记或受管技能，拒绝删除",
            path.display()
        )));
    }
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| err(format!("无法访问路径 {}: {e}", path.display())))?;
    let (is_symlink, _) = is_link_entry(path, &lmeta);
    if !is_symlink && !lmeta.is_dir() {
        return Err(err(format!("路径 {} 不是目录，拒绝删除", path.display())));
    }
    if is_valid_skill_dir(path) {
        return Err(err(format!(
            "目录 {} 包含有效 SKILL.md，不是无效目录，拒绝删除",
            path.display()
        )));
    }
    if is_symlink {
        fs::remove_dir(path)
            .or_else(|_| fs::remove_file(path))
            .map_err(|e| err(format!("清理无效本地技能链接 {} 失败: {e}", path.display())))
    } else {
        zenpie_x::remove_dir_all_resilient(path)
            .map_err(|e| err(format!("删除无效本地技能目录 {} 失败: {e}", path.display())))
    }
}

pub fn remove_external_skill_under_roots(
    home_dir: &Path,
    data_dir: &Path,
    agent_roots: &[AgentSkillRoot],
    registered_ids: &BTreeSet<String>,
    paths: &[PathBuf],
) -> Result<usize, HostError> {
    if paths.is_empty() {
        return Err(err("未指定要删除的外部技能路径"));
    }
    let roots = external_skill_roots(home_dir, data_dir, agent_roots);
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();
    let mut validated: Vec<(PathBuf, bool)> = Vec::new();

    for path in paths {
        if !seen.insert(path.clone()) {
            continue;
        }
        let matching_root = roots
            .iter()
            .find(|root| is_direct_child_of_any_root(path, std::slice::from_ref(root)));
        let Some(root) = matching_root else {
            return Err(err(format!(
                "路径 {} 不在已知外部技能根目录下，拒绝删除",
                path.display()
            )));
        };
        let raw_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| err("无效技能目录名"))?;
        if raw_name.is_empty()
            || raw_name.starts_with('.')
            || raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME)
        {
            return Err(err(format!(
                "路径 {} 是隐藏或受保护目录，拒绝删除",
                path.display()
            )));
        }
        let lmeta = match fs::symlink_metadata(path) {
            Ok(meta) => meta,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(err(format!("无法访问路径 {}: {e}", path.display()))),
        };
        let (is_symlink, _) = is_link_entry(path, &lmeta);
        if !is_symlink && !lmeta.is_dir() {
            return Err(err(format!("路径 {} 不是目录，拒绝删除", path.display())));
        }
        if !is_symlink && path.join(SKILL_MANIFEST).exists() {
            return Err(err(format!(
                "目录 {} 属于 ZenPie 受管同步目录，拒绝删除",
                path.display()
            )));
        }
        if root.is_local_pool {
            let id = normalize_skill_slug(raw_name).unwrap_or_else(|_| raw_name.to_string());
            if registered_ids.contains(&raw_name.to_ascii_lowercase())
                || registered_ids.contains(&id.to_ascii_lowercase())
            {
                return Err(err(format!(
                    "目录 {} 属于已登记的受管技能，请在技能库详情中删除",
                    path.display()
                )));
            }
        }
        validated.push((path.clone(), is_symlink));
    }

    if validated.is_empty() {
        return Err(err("未找到可删除的外部技能目录"));
    }

    validated.sort_by_key(|(_, is_symlink)| !*is_symlink);
    let mut removed = 0usize;
    for (path, is_symlink) in validated {
        if is_symlink {
            fs::remove_dir(&path)
                .or_else(|_| fs::remove_file(&path))
                .map_err(|e| err(format!("删除外部技能链接 {} 失败: {e}", path.display())))?;
        } else {
            zenpie_x::remove_dir_all_resilient(&path)
                .map_err(|e| err(format!("删除外部技能目录 {} 失败: {e}", path.display())))?;
        }
        removed += 1;
    }
    Ok(removed)
}

pub(crate) fn upsert_adopted_skill_settings(
    mut settings: Value,
    id: &str,
    name: &str,
    description: &str,
    managed_rel_path: &str,
    adopted_from_logical: &str,
    assignment: &Assignment,
) -> Result<Value, HostError> {
    if !settings.is_object() {
        settings = json!({});
    }
    let obj = settings
        .as_object_mut()
        .ok_or_else(|| err("技能设置不是 JSON 对象"))?;

    let skills = obj
        .entry("skills".to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| err("设置字段 skills 不是数组"))?;
    skills.retain(|item| {
        !item
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|old| old.eq_ignore_ascii_case(id))
    });
    skills.push(json!({
        "id": id,
        "name": name,
        "summary": description,
        "origin": "local",
        "path": managed_rel_path,
        "source": {
            "kind": "local",
            "adopted_from": adopted_from_logical,
        },
    }));

    let assignments = obj
        .entry("assignments".to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| err("设置字段 assignments 不是数组"))?;
    assignments.retain(|item| {
        !item
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|old| old.eq_ignore_ascii_case(id))
    });
    assignments.push(zenpie_x::json::to_value(assignment).map_err(io_err)?);

    Ok(settings)
}
