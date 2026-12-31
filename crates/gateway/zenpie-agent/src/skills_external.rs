mod adopt;

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use zenpie_decl::Assignment;
use zenpie_host::{Manifest, Slot};
use zenpie_x::json::{Value, json};

pub use zenpie_api::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptExternalSkillResult, AdoptMode,
    ExternalSkill, ExternalSkillOrigin, ExternalSkillStatus, ImportSkillFilesRequest,
};

use crate::HostError;
use crate::skills_discovery::frontmatter::parse_frontmatter_lenient;
use crate::skills_discovery::{MAX_BYTES, MAX_FILES, portable_part};
use crate::skills_library::{LOCAL_SKILLS_SUBDIR, valid_skill_id};
use crate::sync::{DYNAMIC_SKILLS_ROUTER_NAME, SKILL_MANIFEST, prune_empty_dir_tree};

const PREVIEW_MAX_BYTES: usize = 8 * 1024;
const SKILL_MD_HEADER_MAX_BYTES: usize = 48 * 1024;
const MAX_EMPTY_DIR_DEPTH: usize = 16;
const MAX_RETURNED_WARNINGS: usize = 64;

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
    let p = trimmed
        .strip_suffix("/**")
        .or_else(|| trimmed.strip_suffix("/*"))
        .unwrap_or(trimmed)
        .trim_end_matches('/');
    let (base, rest) = if let Some(r) = p.strip_prefix("~/").or_else(|| p.strip_prefix("$HOME/")) {
        (home_dir, r)
    } else {
        (config_dir?, p.strip_prefix("$CONFIG_DIR/")?)
    };
    if rest.is_empty() || rest.contains('\\') {
        return None;
    }
    let segments: Vec<&str> = rest.split('/').collect();
    if segments
        .iter()
        .any(|s| s.is_empty() || matches!(*s, "." | "..") || s.contains(':'))
        || !matches!(segments.last().copied(), Some("skills" | "prompts"))
    {
        return None;
    }
    Some(
        segments
            .into_iter()
            .fold(base.to_path_buf(), |acc, s| acc.join(s)),
    )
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
    zenpie_x::sort::sort_by(&mut sorted_agents, |a, b| {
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

pub(crate) fn normalize_skill_slug(raw: &str) -> Result<String, HostError> {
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
    if lmeta.file_type().is_symlink() {
        let link_target = fs::read_link(path).ok().map(|p| p.display().to_string());
        return (true, link_target);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if (lmeta.file_attributes() & 0x0400) != 0
            && let Ok(target) = fs::read_link(path)
        {
            return (true, Some(target.display().to_string()));
        }
    }
    (false, None)
}

fn is_link_path(path: &Path, lmeta: &fs::Metadata) -> bool {
    is_link_entry(path, lmeta).0
}

fn find_skill_md_path(dir: &Path) -> Option<PathBuf> {
    let direct = dir.join("SKILL.md");
    if fs::symlink_metadata(&direct).is_ok() {
        return Some(direct);
    }
    let rd = fs::read_dir(dir).ok()?;
    for entry in rd.flatten() {
        if entry
            .file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case("SKILL.md")
        {
            return Some(entry.path());
        }
    }
    None
}

struct DirWalk {
    visited: BTreeSet<PathBuf>,
    is_empty: bool,
    count: usize,
    bytes: u64,
}

impl DirWalk {
    fn visit_subdir(&mut self, path: &Path, depth: usize, count_files: bool) {
        let canon = canonical_or_self(path);
        if self.visited.insert(canon.clone()) {
            self.walk(path, depth + 1, count_files);
            self.visited.remove(&canon);
        }
    }

    fn walk(&mut self, dir: &Path, depth: usize, count_files: bool) {
        let want_count = count_files && self.count < MAX_FILES && self.bytes < MAX_BYTES as u64;
        if !self.is_empty && !want_count {
            return;
        }
        let Ok(rd) = fs::read_dir(dir) else {
            self.is_empty = false;
            return;
        };
        for entry in rd {
            let Ok(entry) = entry else {
                self.is_empty = false;
                continue;
            };
            let path = entry.path();
            let Ok(lmeta) = fs::symlink_metadata(&path) else {
                self.is_empty = false;
                continue;
            };
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str == ".git"
                || name_str.eq_ignore_ascii_case(SKILL_MANIFEST)
                || zenpie_x::skill_folder::is_ignored_skill_runtime_entry(&name_str)
            {
                continue;
            }
            let entry_count = want_count;

            if is_link_path(&path, &lmeta) {
                self.is_empty = false;
                if entry_count && let Ok(meta) = fs::metadata(&path) {
                    if meta.is_dir() {
                        self.visit_subdir(&path, depth, true);
                    } else if meta.is_file() {
                        self.count = self.count.saturating_add(1);
                        self.bytes = self.bytes.saturating_add(meta.len());
                    }
                }
            } else if lmeta.is_dir() {
                if self.is_empty && depth >= MAX_EMPTY_DIR_DEPTH {
                    self.is_empty = false;
                }
                let recurse_count =
                    entry_count && self.count < MAX_FILES && self.bytes < MAX_BYTES as u64;
                if (self.is_empty && depth < MAX_EMPTY_DIR_DEPTH) || recurse_count {
                    self.visit_subdir(&path, depth, entry_count);
                }
            } else if lmeta.is_file() {
                self.is_empty = false;
                if entry_count {
                    self.count = self.count.saturating_add(1);
                    self.bytes = self.bytes.saturating_add(lmeta.len());
                }
            } else {
                self.is_empty = false;
            }
        }
    }
}

fn inspect_skill_dir_bounded(dir: &Path) -> (bool, usize, u64) {
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return (false, 0, 0);
    };
    if is_link_path(dir, &meta) || !meta.is_dir() {
        return (false, 0, 0);
    }
    let mut visited = BTreeSet::new();
    if let Ok(canon) = fs::canonicalize(dir) {
        visited.insert(canon);
    }
    let mut state = DirWalk {
        visited,
        is_empty: true,
        count: 0,
        bytes: 0,
    };
    state.walk(dir, 0, true);
    (state.is_empty, state.count, state.bytes)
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

fn broken_external_skill(
    id: String,
    primary_path: PathBuf,
    origin: ExternalSkillOrigin,
    reason: String,
    already_in_library: bool,
) -> ExternalSkill {
    ExternalSkill {
        name: id.clone(),
        id,
        description: String::new(),
        primary_path,
        origins: vec![origin],
        status: ExternalSkillStatus::BrokenLink { reason },
        file_count: 0,
        total_bytes: 0,
        already_in_library,
        skill_md_preview: None,
    }
}

fn inspect_skill_md(
    skill_md_path: &Path,
    id: &str,
) -> (String, String, ExternalSkillStatus, Option<String>) {
    let invalid = |reason: String, preview: Option<String>| {
        (
            id.to_string(),
            String::new(),
            ExternalSkillStatus::InvalidSkill { reason },
            preview,
        )
    };
    if !fs::metadata(skill_md_path).is_ok_and(|m| m.is_file()) {
        return invalid("缺少 SKILL.md".into(), None);
    }
    let text = match read_skill_md_header(skill_md_path) {
        Ok(t) => t,
        Err(e) => return invalid(e.to_string(), None),
    };
    if text.trim().is_empty() {
        return invalid("SKILL.md 内容为空".into(), None);
    }
    let preview = Some(truncate_utf8(&text, PREVIEW_MAX_BYTES));
    match parse_frontmatter_lenient(&text) {
        Ok(Some(fm)) => (
            fm.name.unwrap_or_else(|| id.to_string()),
            fm.description.unwrap_or_default(),
            ExternalSkillStatus::Unmanaged,
            preview,
        ),
        Ok(None) => (
            id.to_string(),
            String::new(),
            ExternalSkillStatus::Unmanaged,
            preview,
        ),
        Err(e) => invalid(e.to_string(), preview),
    }
}

fn remove_link_entry(path: &Path, label: &str) -> Result<(), HostError> {
    fs::remove_dir(path)
        .or_else(|_| fs::remove_file(path))
        .map_err(|e| err(format!("{label} {} 失败: {e}", path.display())))
}

fn is_registered_name(registered_ids: &BTreeSet<String>, raw_name: &str) -> bool {
    let id = normalize_skill_slug(raw_name).unwrap_or_else(|_| raw_name.to_string());
    registered_ids.contains(&raw_name.to_ascii_lowercase())
        || registered_ids.contains(&id.to_ascii_lowercase())
}

fn skill_entry_name(path: &Path) -> Result<&str, HostError> {
    path.file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| err("无效技能目录名"))
}

pub(super) fn is_reserved_skill_name(raw_name: &str) -> bool {
    raw_name.is_empty()
        || raw_name.starts_with('.')
        || raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME)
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
            if raw_name.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME) {
                let entry_path = entry.path();
                if let Ok(lmeta) = fs::symlink_metadata(&entry_path)
                    && !is_link_path(&entry_path, &lmeta)
                    && lmeta.is_dir()
                    && inspect_skill_dir_bounded(&entry_path).0
                {
                    prune_empty_dir_tree(&entry_path);
                }
                continue;
            }
            if is_reserved_skill_name(&raw_name) {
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
            if root.is_local_pool && is_registered_name(registered_ids, &raw_name) {
                continue;
            }
            let already_in_library = registered_ids.contains(&id.to_ascii_lowercase());

            if is_symlink {
                let reason = match fs::metadata(&entry_path) {
                    Err(e) => Some(match &link_target {
                        Some(t) => format!("目标不存在或无法访问（指向 {t}）：{e}"),
                        None => format!("悬空符号链接或失效联接点：{e}"),
                    }),
                    Ok(meta) if !meta.is_dir() => continue,
                    Ok(_) => fs::read_dir(&entry_path).err().map(|e| match &link_target {
                        Some(t) => format!("链接目标无法读取（指向 {t}）：{e}"),
                        None => format!("链接目标无法读取：{e}"),
                    }),
                };
                if let Some(reason) = reason {
                    broken.push(broken_external_skill(
                        id,
                        entry_path,
                        origin,
                        reason,
                        already_in_library,
                    ));
                    continue;
                }
            } else if !lmeta.is_dir() {
                continue;
            }

            if already_in_library && entry_path.join(SKILL_MANIFEST).exists() {
                continue;
            }

            let canonical = canonical_or_self(&entry_path);
            if let Some(existing) = merged.get_mut(&canonical) {
                if !is_symlink && existing.origins.iter().all(|o| o.is_symlink) {
                    existing.primary_path = entry_path;
                }
                if !existing.origins.iter().any(|o| o.path == origin.path) {
                    existing.origins.push(origin);
                }
                continue;
            }

            let walk_root = if is_symlink { &canonical } else { &entry_path };
            let (is_empty, file_count, total_bytes) = inspect_skill_dir_bounded(walk_root);
            if is_empty {
                continue;
            }
            let skill_md_path = find_skill_md_path(&entry_path);

            let skill_md_target = skill_md_path.unwrap_or_else(|| entry_path.join("SKILL.md"));
            let (name, description, status, skill_md_preview) =
                inspect_skill_md(&skill_md_target, &id);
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
    zenpie_x::sort::sort_by(&mut out, |a, b| {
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
pub(crate) use self::adopt::{
    ExternalSkillDirs, adopt_external_skill_with, import_skill_files_with, sanitize_adopted_from,
};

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
    if !is_link_entry(path, &lmeta).0 {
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
    remove_link_entry(path, "清理失效链接")
}

fn is_valid_skill_dir(dir: &Path) -> bool {
    let skill_md = find_skill_md_path(dir).unwrap_or_else(|| dir.join("SKILL.md"));
    read_skill_md_header(&skill_md)
        .is_ok_and(|text| !text.trim().is_empty() && parse_frontmatter_lenient(&text).is_ok())
}

fn remove_skill_path(
    path: &Path,
    is_symlink: bool,
    link_label: &str,
    dir_label: &str,
) -> Result<(), HostError> {
    if is_symlink {
        remove_link_entry(path, link_label)
    } else {
        zenpie_x::remove_dir_all_resilient(path)
            .map_err(|e| err(format!("{dir_label} {} 失败: {e}", path.display())))
    }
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
    let raw_name = skill_entry_name(path)?;
    if is_reserved_skill_name(raw_name) {
        return Err(err(format!(
            "路径 {} 是隐藏或受保护目录，拒绝删除",
            path.display()
        )));
    }
    if is_registered_name(registered_ids, raw_name) {
        return Err(err(format!(
            "目录 {} 属于已登记或受管技能，拒绝删除",
            path.display()
        )));
    }
    let lmeta = fs::symlink_metadata(path)
        .map_err(|e| err(format!("无法访问路径 {}: {e}", path.display())))?;
    let is_symlink = is_link_entry(path, &lmeta).0;
    if !is_symlink && !lmeta.is_dir() {
        return Err(err(format!("路径 {} 不是目录，拒绝删除", path.display())));
    }
    if is_valid_skill_dir(path) {
        return Err(err(format!(
            "目录 {} 包含有效 SKILL.md，不是无效目录，拒绝删除",
            path.display()
        )));
    }
    remove_skill_path(
        path,
        is_symlink,
        "清理无效本地技能链接",
        "删除无效本地技能目录",
    )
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

    for raw_path in paths {
        let normalized = match (raw_path.parent(), raw_path.file_name()) {
            (Some(p), Some(n)) => p.join(n),
            _ => raw_path.clone(),
        };
        let path = &normalized;
        if !seen.insert(normalized.clone()) {
            continue;
        }
        let Some(root) = roots
            .iter()
            .find(|root| is_direct_child_of_any_root(path, std::slice::from_ref(root)))
        else {
            return Err(err(format!(
                "路径 {} 不在已知外部技能根目录下，拒绝删除",
                path.display()
            )));
        };
        let raw_name = skill_entry_name(path)?;
        if is_reserved_skill_name(raw_name) {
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
        let is_symlink = is_link_entry(path, &lmeta).0;
        if !is_symlink && !lmeta.is_dir() {
            return Err(err(format!("路径 {} 不是目录，拒绝删除", path.display())));
        }
        if !is_symlink
            && is_registered_name(registered_ids, raw_name)
            && path.join(SKILL_MANIFEST).exists()
        {
            return Err(err(format!(
                "目录 {} 属于 ZenPie 受管同步目录，拒绝删除",
                path.display()
            )));
        }
        if root.is_local_pool && is_registered_name(registered_ids, raw_name) {
            return Err(err(format!(
                "目录 {} 属于已登记的受管技能，请在技能库详情中删除",
                path.display()
            )));
        }
        validated.push((normalized, is_symlink));
    }

    if validated.is_empty() {
        return Err(err("未找到可删除的外部技能目录"));
    }

    zenpie_x::sort::sort_by_key(&mut validated, |(_, is_symlink)| !*is_symlink);
    let count = validated.len();
    for (path, is_symlink) in validated {
        remove_skill_path(&path, is_symlink, "删除外部技能链接", "删除外部技能目录")?;
    }
    Ok(count)
}

fn upsert_json_by_id(
    obj: &mut zenpie_x::json::Map<String, Value>,
    key: &str,
    id: &str,
    item: Value,
) -> Result<(), HostError> {
    let arr = obj
        .entry(key.to_string())
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .ok_or_else(|| err(format!("设置字段 {key} 不是数组")))?;
    arr.retain(|entry| {
        !entry
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|old| old.eq_ignore_ascii_case(id))
    });
    arr.push(item);
    Ok(())
}

pub(crate) fn detect_github_repository(path: &Path) -> Option<String> {
    let start = canonical_or_self(path);
    let mut cur = start.as_path();
    for _ in 0..6 {
        let dot_git = cur.join(".git");
        let config_path = if dot_git.is_dir() {
            Some(dot_git.join("config"))
        } else if dot_git.is_file() {
            fs::read_to_string(&dot_git)
                .ok()
                .and_then(|s| {
                    s.lines()
                        .find_map(|l| l.trim().strip_prefix("gitdir:"))
                        .map(|p| p.trim().to_string())
                })
                .map(|raw| {
                    let p = PathBuf::from(raw);
                    if p.is_absolute() {
                        p.join("config")
                    } else {
                        cur.join(p).join("config")
                    }
                })
        } else {
            None
        };
        if let Some(cfg_path) = config_path
            && let Ok(text) = fs::read_to_string(&cfg_path)
            && let Some(repo) = parse_git_config_origin_github(&text)
        {
            return Some(repo);
        }
        cur = cur.parent()?;
    }
    None
}

fn parse_git_config_origin_github(text: &str) -> Option<String> {
    let mut in_origin = false;
    let mut fallback_url = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            let inner = line[1..line.len() - 1].trim();
            in_origin = inner.eq_ignore_ascii_case("remote \"origin\"");
            continue;
        }
        if let Some((k, v)) = line.split_once('=')
            && k.trim().eq_ignore_ascii_case("url")
        {
            let url = v.trim().trim_matches('"');
            if let Some(repo) = crate::skills_discovery::normalize_github_repo_slug(url) {
                if in_origin {
                    return Some(repo);
                }
                if fallback_url.is_none() {
                    fallback_url = Some(repo);
                }
            }
        }
    }
    fallback_url
}

pub(crate) struct AdoptedSkillRecord<'a> {
    pub(crate) id: &'a str,
    pub(crate) name: &'a str,
    pub(crate) description: &'a str,
    pub(crate) managed_rel_path: &'a str,
    pub(crate) adopted_from_logical: &'a str,
    pub(crate) git_repository: Option<&'a str>,
    pub(crate) assignment: &'a Assignment,
}

pub(crate) fn upsert_adopted_skill_settings(
    mut settings: Value,
    record: &AdoptedSkillRecord<'_>,
) -> Result<Value, HostError> {
    if !settings.is_object() {
        settings = json!({});
    }
    let obj = settings
        .as_object_mut()
        .ok_or_else(|| err("技能设置不是 JSON 对象"))?;
    let mut source = zenpie_x::json::Map::new();
    source.insert("kind".into(), json!("local"));
    source.insert("adopted_from".into(), json!(record.adopted_from_logical));
    if let Some(repo) = record
        .git_repository
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        source.insert("git_repository".into(), json!(repo));
    }
    upsert_json_by_id(
        obj,
        "skills",
        record.id,
        json!({
            "id": record.id,
            "name": record.name,
            "summary": record.description,
            "origin": "local",
            "path": record.managed_rel_path,
            "source": Value::Object(source),
        }),
    )?;
    upsert_json_by_id(
        obj,
        "assignments",
        record.id,
        zenpie_x::json::to_value(record.assignment).map_err(io_err)?,
    )?;
    Ok(settings)
}
