use std::collections::{BTreeMap, HashMap};
use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use zenpie_decl::{SyncOp, SyncPlan};
use zenpie_host::Capabilities;
use zenpie_x::crypto::{Sha256Hasher, hex_lower, random_bytes, sha256_hex};
use zenpie_x::skill_folder::{is_ignored_skill_runtime_entry, is_ignored_skill_runtime_path};

use crate::HostError;
use crate::skills_library::normalize_skill_rel_path;

use super::types::{
    ChangeGroup, DYNAMIC_SKILLS_ROUTER_NAME, FileChange, SKILL_MANIFEST, SyncError,
};
use super::{Work, is_dir_tree_empty, is_symlink_or_junction, read_text, safe_token};

const MAX_SOURCE_DIR_DEPTH: usize = 8;
const MAX_FILES_PER_SOURCE_SKILL: usize = 256;
const MAX_BYTES_PER_SOURCE_SKILL: u64 = 16 * 1024 * 1024;
const MAX_FILES_PER_SKILL_OP: usize = 4096;
const MAX_BYTES_PER_SKILL_OP: u64 = 128 * 1024 * 1024;
const MAX_STAT_CACHE_ENTRIES: usize = 8192;
const RACY_CLEAN_WINDOW_SECS: u64 = 2;

const SKILL_REF_TOKEN_PREFIX: &str = "__zenpie_skill_ref:";
const SKILL_REF_TOKEN_SUFFIX: &str = "__";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct SkillManifest {
    pub(super) owner: String,
    pub(super) files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct FileStat {
    len: u64,
    mtime_secs: u64,
    mtime_nanos: u32,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    dev: u64,
}

impl FileStat {
    fn from_meta(meta: &fs::Metadata) -> Option<Self> {
        let modified = meta.modified().ok()?;
        let dur = modified.duration_since(UNIX_EPOCH).ok()?;
        #[cfg(unix)]
        let (ino, dev) = {
            use std::os::unix::fs::MetadataExt;
            (meta.ino(), meta.dev())
        };
        Some(Self {
            len: meta.len(),
            mtime_secs: dur.as_secs(),
            mtime_nanos: dur.subsec_nanos(),
            #[cfg(unix)]
            ino,
            #[cfg(unix)]
            dev,
        })
    }

    fn is_racy_clean(&self, now_secs: u64) -> bool {
        now_secs.saturating_sub(self.mtime_secs) <= RACY_CLEAN_WINDOW_SECS
            || self.mtime_secs > now_secs
    }
}

#[derive(Debug, Clone)]
struct StatEntry {
    stat: FileStat,
    sha256: String,
    is_binary: bool,
}

#[derive(Debug, Default)]
pub(super) struct StatCache {
    entries: Mutex<HashMap<PathBuf, StatEntry>>,
}

impl StatCache {
    fn lock_entries(&self) -> std::sync::MutexGuard<'_, HashMap<PathBuf, StatEntry>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn hash_file(
        &self,
        path: &Path,
        label: &str,
    ) -> Result<Option<(String, u64, bool)>, SyncError> {
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(SyncError::Io(e.to_string())),
        };
        if is_symlink_or_junction(path, &meta) || !meta.file_type().is_file() {
            return Err(SyncError::Denied(format!(
                "{label} 不是普通文件或包含符号链接"
            )));
        }

        let stat = FileStat::from_meta(&meta);
        if let Some(st) = stat
            && !st.is_racy_clean(zenpie_x::now_unix_secs())
            && let Some(hit) = self.lock_entries().get(path).filter(|h| h.stat == st)
        {
            return Ok(Some((hit.sha256.clone(), st.len, hit.is_binary)));
        }

        let (sha256, len, is_binary) = stream_hash_and_probe(path)?;
        if let Some(st) = stat {
            self.insert(
                path.to_path_buf(),
                StatEntry {
                    stat: FileStat { len, ..st },
                    sha256: sha256.clone(),
                    is_binary,
                },
            );
        }
        Ok(Some((sha256, len, is_binary)))
    }

    pub(super) fn record_written(&self, path: &Path, sha256: String, is_binary: bool) {
        let Ok(meta) = fs::symlink_metadata(path) else {
            return;
        };
        if !is_symlink_or_junction(path, &meta)
            && meta.file_type().is_file()
            && let Some(stat) = FileStat::from_meta(&meta)
        {
            self.insert(
                path.to_path_buf(),
                StatEntry {
                    stat,
                    sha256,
                    is_binary,
                },
            );
        }
    }

    pub(super) fn invalidate(&self, path: &Path) {
        self.lock_entries().remove(path);
    }

    fn insert(&self, path: PathBuf, entry: StatEntry) {
        let mut guard = self.lock_entries();
        if guard.len() >= MAX_STAT_CACHE_ENTRIES {
            guard.clear();
        }
        guard.insert(path, entry);
    }
}

pub(super) fn stream_hash_and_probe(path: &Path) -> Result<(String, u64, bool), SyncError> {
    let mut file = File::open(path).map_err(|e| SyncError::Io(e.to_string()))?;
    let mut hasher = Sha256Hasher::new();
    let mut buf = [0u8; 64 * 1024];
    let mut total = 0u64;
    let mut is_binary = false;
    let mut first_chunk = true;

    loop {
        let n = file
            .read(&mut buf)
            .map_err(|e| SyncError::Io(e.to_string()))?;
        if n == 0 {
            break;
        }
        let slice = &buf[..n];
        hasher.update(slice);
        if !is_binary {
            if slice.contains(&0) {
                is_binary = true;
            } else if first_chunk {
                let probe_len = n.min(8192);
                is_binary = !is_valid_utf8_prefix(&slice[..probe_len]);
            }
        }
        first_chunk = false;
        total = total.saturating_add(n as u64);
    }
    Ok((hasher.finalize_hex(), total, is_binary))
}

pub(super) fn is_valid_utf8_prefix(bytes: &[u8]) -> bool {
    match std::str::from_utf8(bytes) {
        Ok(_) => true,
        Err(e) => e.error_len().is_none() && bytes.len().saturating_sub(e.valid_up_to()) <= 3,
    }
}

#[derive(Debug, Clone)]
struct SkillRefEntry {
    source_rel: String,
    entry_rel: String,
}

#[derive(Debug, Clone, Default)]
pub struct SkillRefTable {
    tokens: HashMap<String, SkillRefEntry>,
}

impl SkillRefTable {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_dir(
        &mut self,
        source_rel: impl Into<String>,
        entry_rel: impl Into<String>,
    ) -> Result<String, HostError> {
        let norm_source = normalize_skill_rel_path(&source_rel.into())?;
        let raw_entry = entry_rel.into();
        let norm_entry = raw_entry.trim().to_string();
        if !is_safe_target_rel_path(&norm_entry) {
            return Err(HostError::Skill(format!(
                "技能入口路径 `{raw_entry}` 不合法"
            )));
        }
        let mut rand_buf = [0u8; 16];
        let rand_hex = if random_bytes(&mut rand_buf).is_ok() {
            hex_lower(&rand_buf)
        } else {
            sha256_hex(zenpie_x::unique_stamp().as_bytes())
        };
        let token = format!("{SKILL_REF_TOKEN_PREFIX}{rand_hex}{SKILL_REF_TOKEN_SUFFIX}");
        self.tokens.insert(
            token.clone(),
            SkillRefEntry {
                source_rel: norm_source,
                entry_rel: norm_entry,
            },
        );
        Ok(token)
    }

    pub fn is_empty(&self) -> bool {
        self.tokens.is_empty()
    }

    pub fn len(&self) -> usize {
        self.tokens.len()
    }

    pub fn hydrate_plan(&self, plan: &mut SyncPlan) {
        if self.tokens.is_empty() {
            return;
        }
        for op in &mut plan.operations {
            let SyncOp::SyncSkill {
                name,
                target,
                files,
            } = op
            else {
                continue;
            };
            if !files.values().any(|v| self.tokens.contains_key(v)) {
                continue;
            }
            let mut source: Option<String> = None;
            let mut mounts: BTreeMap<String, String> = BTreeMap::new();
            let mut inline_files: BTreeMap<String, String> = BTreeMap::new();

            for (k, v) in std::mem::take(files) {
                if let Some(entry) = self.tokens.get(&v) {
                    if k == entry.entry_rel {
                        source = Some(entry.source_rel.clone());
                    } else if let Some(prefix) = k.strip_suffix(&format!("/{}", entry.entry_rel))
                        && !prefix.is_empty()
                    {
                        mounts.insert(prefix.to_string(), entry.source_rel.clone());
                    } else if let Some((prefix, _)) = k.rsplit_once('/')
                        && !prefix.is_empty()
                    {
                        mounts.insert(prefix.to_string(), entry.source_rel.clone());
                    } else {
                        source = Some(entry.source_rel.clone());
                    }
                } else {
                    inline_files.insert(k, v);
                }
            }

            *op = SyncOp::SyncSkillRef {
                name: std::mem::take(name),
                target: std::mem::take(target),
                source,
                mounts,
                files: inline_files,
            };
        }
    }
}

pub(super) fn is_safe_target_rel_path(rel: &str) -> bool {
    !rel.is_empty()
        && rel != SKILL_MANIFEST
        && !rel.contains('\\')
        && !rel.starts_with('/')
        && !rel.contains(':')
        && !rel.chars().any(char::is_control)
        && !rel
            .split('/')
            .any(|s| s.is_empty() || s == "." || s == "..")
}

pub(super) fn classify_skill_file(skill_name: &str, rel: &str) -> ChangeGroup {
    if rel == SKILL_MANIFEST {
        return ChangeGroup::Skill {
            skill: skill_name.to_string(),
            rel_path: rel.to_string(),
            dynamic: skill_name == DYNAMIC_SKILLS_ROUTER_NAME,
            is_manifest: true,
        };
    }
    if skill_name == DYNAMIC_SKILLS_ROUTER_NAME {
        if rel == "SKILL.md" {
            return ChangeGroup::Config;
        }
        if let Some(rest) = rel.strip_prefix(".skills/")
            && let Some((sub_skill, inner_rel)) = rest.split_once('/')
            && !sub_skill.is_empty()
            && !inner_rel.is_empty()
        {
            return ChangeGroup::Skill {
                skill: sub_skill.to_string(),
                rel_path: inner_rel.to_string(),
                dynamic: true,
                is_manifest: false,
            };
        }
        return ChangeGroup::Skill {
            skill: skill_name.to_string(),
            rel_path: rel.to_string(),
            dynamic: true,
            is_manifest: false,
        };
    }
    ChangeGroup::Skill {
        skill: skill_name.to_string(),
        rel_path: rel.to_string(),
        dynamic: false,
        is_manifest: false,
    }
}

pub(super) fn resolve_source_dir_under(
    skills_root: &Path,
    rel_dir: &str,
) -> Result<PathBuf, SyncError> {
    let norm = normalize_skill_rel_path(rel_dir).map_err(|e| SyncError::Denied(e.to_string()))?;
    let root_meta = fs::symlink_metadata(skills_root)
        .map_err(|_| SyncError::Denied(format!("受管技能源目录 `{rel_dir}` 不存在")))?;
    if is_symlink_or_junction(skills_root, &root_meta) || !root_meta.file_type().is_dir() {
        return Err(SyncError::Denied("受管技能库根目录不是有效目录".into()));
    }
    let canon_root = fs::canonicalize(skills_root).map_err(|e| SyncError::Io(e.to_string()))?;

    let mut cur = skills_root.to_path_buf();
    for seg in norm.split('/') {
        cur.push(seg);
        let meta = fs::symlink_metadata(&cur)
            .map_err(|_| SyncError::Denied(format!("受管技能源目录 `{rel_dir}` 不存在")))?;
        if is_symlink_or_junction(&cur, &meta) || !meta.file_type().is_dir() {
            return Err(SyncError::Denied(format!(
                "受管技能源目录 `{rel_dir}` 包含符号链接或不是目录"
            )));
        }
    }
    let canon_dir = fs::canonicalize(&cur).map_err(|e| SyncError::Io(e.to_string()))?;
    if !canon_dir.starts_with(&canon_root) {
        return Err(SyncError::Denied(format!(
            "受管技能源目录 `{rel_dir}` 越界逃逸"
        )));
    }
    Ok(canon_dir)
}

pub(super) fn verify_source_file_under(
    skills_root: Option<&Path>,
    source_real: &Path,
) -> Result<PathBuf, SyncError> {
    let root = skills_root.ok_or_else(|| SyncError::Denied("受管技能库目录未配置".into()))?;
    let canon_root = fs::canonicalize(root)
        .map_err(|_| SyncError::Denied("受管技能库目录不存在或不可访问".into()))?;
    let meta = fs::symlink_metadata(source_real)
        .map_err(|_| SyncError::Stale(source_real.display().to_string()))?;
    if is_symlink_or_junction(source_real, &meta) || !meta.file_type().is_file() {
        return Err(SyncError::Denied(format!(
            "受管技能源文件 `{}` 不是普通文件或包含符号链接",
            source_real.display()
        )));
    }
    let canon_src = fs::canonicalize(source_real).map_err(|e| SyncError::Io(e.to_string()))?;
    if !canon_src.starts_with(&canon_root) {
        return Err(SyncError::Denied(format!(
            "受管技能源文件 `{}` 越界逃逸",
            source_real.display()
        )));
    }
    Ok(canon_src)
}

enum DesiredSkillFile {
    Inline(String),
    Disk {
        source_real: PathBuf,
        sha256: String,
        bytes: u64,
        is_binary: bool,
    },
}

fn should_skip_source_entry(name: &str) -> bool {
    name.is_empty()
        || name == ".git"
        || is_ignored_skill_runtime_entry(name)
        || name.eq_ignore_ascii_case(SKILL_MANIFEST)
        || name.starts_with(".adopt-")
        || name.starts_with(".skill-")
        || name.starts_with(".zenpie-tmp-")
}

struct WalkBudget<'a> {
    stat_cache: &'a StatCache,
    skill_files: usize,
    skill_bytes: u64,
    total_files: &'a mut usize,
    total_bytes: &'a mut u64,
}

fn walk_source_dir(
    dir: &Path,
    mount_prefix: &str,
    rel_prefix: &str,
    depth: usize,
    budget: &mut WalkBudget<'_>,
    out: &mut HashMap<String, DesiredSkillFile>,
) -> Result<(), SyncError> {
    if depth > MAX_SOURCE_DIR_DEPTH {
        return Err(SyncError::Denied("受管技能源目录嵌套层级超过上限".into()));
    }
    let rd = fs::read_dir(dir).map_err(|e| SyncError::Io(e.to_string()))?;
    let mut entries: Vec<_> = rd.filter_map(Result::ok).collect();
    zenpie_x::sort::sort_by_key(&mut entries, |e| e.file_name());

    for entry in entries {
        let name_os = entry.file_name();
        let Some(name_str) = name_os.to_str() else {
            return Err(SyncError::Denied("受管技能包含非 UTF-8 文件名".into()));
        };
        if should_skip_source_entry(name_str) {
            continue;
        }
        let child_path = entry.path();
        let meta = fs::symlink_metadata(&child_path).map_err(|e| SyncError::Io(e.to_string()))?;
        if is_symlink_or_junction(&child_path, &meta) {
            return Err(SyncError::Denied(format!(
                "受管技能源目录包含符号链接 `{name_str}`"
            )));
        }

        let inner_rel = if rel_prefix.is_empty() {
            name_str.to_string()
        } else {
            format!("{rel_prefix}/{name_str}")
        };
        let target_rel = if mount_prefix.is_empty() {
            inner_rel.clone()
        } else {
            format!("{mount_prefix}/{inner_rel}")
        };
        if !is_safe_target_rel_path(&target_rel) {
            return Err(SyncError::Denied(format!(
                "Skill 文件路径 {target_rel:?} 不合法"
            )));
        }

        if meta.file_type().is_dir() {
            walk_source_dir(
                &child_path,
                mount_prefix,
                &inner_rel,
                depth + 1,
                budget,
                out,
            )?;
        } else if meta.file_type().is_file() {
            budget.skill_files += 1;
            *budget.total_files += 1;
            if budget.skill_files > MAX_FILES_PER_SOURCE_SKILL
                || *budget.total_files > MAX_FILES_PER_SKILL_OP
            {
                return Err(SyncError::Denied("受管技能文件数量超过上限".into()));
            }
            let Some((sha256, bytes, is_binary)) =
                budget.stat_cache.hash_file(&child_path, &target_rel)?
            else {
                continue;
            };
            budget.skill_bytes = budget.skill_bytes.saturating_add(bytes);
            *budget.total_bytes = budget.total_bytes.saturating_add(bytes);
            if budget.skill_bytes > MAX_BYTES_PER_SOURCE_SKILL
                || *budget.total_bytes > MAX_BYTES_PER_SKILL_OP
            {
                return Err(SyncError::Denied("受管技能总字节数超过上限".into()));
            }
            out.insert(
                target_rel,
                DesiredSkillFile::Disk {
                    source_real: child_path,
                    sha256,
                    bytes,
                    is_binary,
                },
            );
        }
    }
    Ok(())
}

fn resolve_under_skill_dir(skill_dir: &Path, rel: &str, virt: &str) -> Result<PathBuf, SyncError> {
    let mut cur = skill_dir.to_path_buf();
    let mut parts = rel.split('/').peekable();
    while let Some(seg) = parts.next() {
        cur.push(seg);
        match fs::symlink_metadata(&cur) {
            Ok(meta) => {
                if is_symlink_or_junction(&cur, &meta) {
                    return Err(SyncError::Denied(format!(
                        "`{virt}` 路径包含符号链接逃逸风险"
                    )));
                }
                if parts.peek().is_some() && !meta.file_type().is_dir() {
                    return Err(SyncError::Drift(virt.to_string()));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                for rest in parts {
                    cur.push(rest);
                }
                break;
            }
            Err(e) => return Err(SyncError::Io(e.to_string())),
        }
    }
    Ok(cur)
}

impl super::SyncExecutor {
    pub(super) fn plan_skill(
        &self,
        work: &mut Work,
        caps: &Capabilities,
        agent: &str,
        name: &str,
        target: &str,
        files: &BTreeMap<String, String>,
    ) -> Result<(), SyncError> {
        let mut desired = HashMap::new();
        for (rel, content) in files {
            if !is_safe_target_rel_path(rel) {
                return Err(SyncError::Denied(format!("Skill 文件路径 {rel:?} 不合法")));
            }
            if is_ignored_skill_runtime_path(rel) {
                continue;
            }
            desired.insert(rel.clone(), DesiredSkillFile::Inline(content.clone()));
        }
        self.plan_skill_desired(work, caps, agent, name, target, desired)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Direct unpack of SyncOp::SyncSkillRef fields alongside executor context"
    )]
    pub(super) fn plan_skill_ref(
        &self,
        work: &mut Work,
        caps: &Capabilities,
        agent: &str,
        name: &str,
        target: &str,
        source: Option<&str>,
        mounts: &BTreeMap<String, String>,
        files: &BTreeMap<String, String>,
    ) -> Result<(), SyncError> {
        let mut desired = HashMap::new();
        let mut total_files = 0usize;
        let mut total_bytes = 0u64;

        if source.is_some() || !mounts.is_empty() {
            let skills_root = self
                .skills_root
                .as_deref()
                .ok_or_else(|| SyncError::Denied("受管技能库目录未配置".into()))?;
            let sources = source.map(|s| ("", s)).into_iter().chain(
                mounts
                    .iter()
                    .map(|(k, v)| (k.trim_end_matches('/'), v.as_str())),
            );
            for (prefix, src_rel) in sources {
                if !prefix.is_empty() && !is_safe_target_rel_path(prefix) {
                    return Err(SyncError::Denied(format!(
                        "Skill 挂载前缀 {prefix:?} 不合法"
                    )));
                }
                let src_dir = resolve_source_dir_under(skills_root, src_rel)?;
                let mut budget = WalkBudget {
                    stat_cache: &self.stat_cache,
                    skill_files: 0,
                    skill_bytes: 0,
                    total_files: &mut total_files,
                    total_bytes: &mut total_bytes,
                };
                walk_source_dir(&src_dir, prefix, "", 0, &mut budget, &mut desired)?;
            }
        }

        for (rel, content) in files {
            if !is_safe_target_rel_path(rel) {
                return Err(SyncError::Denied(format!("Skill 文件路径 {rel:?} 不合法")));
            }
            if is_ignored_skill_runtime_path(rel) {
                continue;
            }
            desired.insert(rel.clone(), DesiredSkillFile::Inline(content.clone()));
        }

        self.plan_skill_desired(work, caps, agent, name, target, desired)
    }

    fn plan_skill_desired(
        &self,
        work: &mut Work,
        caps: &Capabilities,
        agent: &str,
        name: &str,
        target: &str,
        desired: HashMap<String, DesiredSkillFile>,
    ) -> Result<(), SyncError> {
        if !safe_token(name) {
            return Err(SyncError::Denied(format!("Skill 名称 {name:?} 不合法")));
        }
        let dir_v = format!("{}/{name}", target.trim_end_matches('/'));
        let dir = self.resolve(caps, &dir_v)?;
        let manifest_v = format!("{dir_v}/{SKILL_MANIFEST}");
        let manifest_real = self.resolve(caps, &manifest_v)?;
        let old_manifest_text = read_text(&manifest_real, &manifest_v)?;
        let old: Option<SkillManifest> = match &old_manifest_text {
            Some(t) => Some(
                zenpie_x::json::from_str(t).map_err(|_| SyncError::Drift(manifest_v.clone()))?,
            ),
            None => None,
        };

        let mut existing_meta: HashMap<String, (String, u64, bool)> = HashMap::new();

        match &old {
            None => {
                if dir.is_dir() && !is_dir_tree_empty(&dir) {
                    return Err(SyncError::Drift(dir_v));
                }
            }
            Some(m) => {
                if m.owner != agent {
                    return Err(SyncError::Drift(dir_v));
                }
                for (rel, expected_sha) in &m.files {
                    if !is_safe_target_rel_path(rel) {
                        return Err(SyncError::Drift(manifest_v));
                    }
                    if is_ignored_skill_runtime_path(rel) {
                        continue;
                    }
                    let v = format!("{dir_v}/{rel}");
                    let real = resolve_under_skill_dir(&dir, rel, &v)?;
                    let Some((actual_sha, bytes, is_binary)) =
                        self.stat_cache.hash_file(&real, &v).map_err(|e| match e {
                            SyncError::Denied(_) => SyncError::Drift(v.clone()),
                            other => other,
                        })?
                    else {
                        return Err(SyncError::Drift(v));
                    };
                    if actual_sha != *expected_sha {
                        return Err(SyncError::Drift(v));
                    }
                    existing_meta.insert(rel.clone(), (actual_sha, bytes, is_binary));
                }

                for rel in m
                    .files
                    .keys()
                    .filter(|r| !desired.contains_key(*r) && !is_ignored_skill_runtime_path(r))
                {
                    let v = format!("{dir_v}/{rel}");
                    let real = resolve_under_skill_dir(&dir, rel, &v)?;
                    let (before_sha, before_bytes, before_binary) = existing_meta
                        .get(rel)
                        .cloned()
                        .unwrap_or_else(|| (m.files[rel].clone(), 0, false));
                    let group = classify_skill_file(name, rel);
                    let before_inline = if matches!(group, ChangeGroup::Config) && !before_binary {
                        read_text(&real, &v)?
                    } else {
                        None
                    };
                    work.upsert(FileChange {
                        path: v,
                        real,
                        before: before_inline,
                        after: None,
                        before_sha256: Some(before_sha),
                        after_sha256: None,
                        before_bytes,
                        after_bytes: 0,
                        source_real: None,
                        group,
                        is_binary: before_binary,
                    });
                }
            }
        }

        let mut hashes = BTreeMap::new();
        let mut desired_keys: Vec<&String> = desired.keys().collect();
        desired_keys.sort_unstable();
        for rel in desired_keys {
            let Some(item) = desired.get(rel) else {
                continue;
            };
            let (after_sha, after_bytes, after_binary, source_real, inline_after) = match item {
                DesiredSkillFile::Inline(text) => (
                    sha256_hex(text.as_bytes()),
                    text.len() as u64,
                    false,
                    None,
                    Some(text.clone()),
                ),
                DesiredSkillFile::Disk {
                    source_real,
                    sha256,
                    bytes,
                    is_binary,
                } => (
                    sha256.clone(),
                    *bytes,
                    *is_binary,
                    Some(source_real.clone()),
                    None,
                ),
            };
            hashes.insert(rel.clone(), after_sha.clone());

            let v = format!("{dir_v}/{rel}");
            let real = resolve_under_skill_dir(&dir, rel, &v)?;

            let existing = if let Some(hit) = existing_meta.get(rel) {
                Some(hit.clone())
            } else {
                self.stat_cache.hash_file(&real, &v)?
            };

            if existing
                .as_ref()
                .is_some_and(|(cur_sha, _, _)| *cur_sha == after_sha)
            {
                continue;
            }

            let group = classify_skill_file(name, rel);
            let (before_sha256, before_bytes, before_binary) = match existing {
                Some((sha, bytes, bin)) => (Some(sha), bytes, bin),
                None => (None, 0, false),
            };
            let is_binary = before_binary || after_binary;

            let (before_inline, after_inline, kept_source_real) =
                if matches!(group, ChangeGroup::Config) && !is_binary {
                    let b_txt = if before_sha256.is_some() {
                        read_text(&real, &v)?
                    } else {
                        None
                    };
                    let a_txt = match (&inline_after, &source_real) {
                        (Some(t), _) => Some(t.clone()),
                        (None, Some(src)) => read_text(src, &v)?,
                        (None, None) => None,
                    };
                    (b_txt, a_txt, None)
                } else {
                    (None, inline_after, source_real)
                };

            work.upsert(FileChange {
                path: v,
                real,
                before: before_inline,
                after: after_inline,
                before_sha256,
                after_sha256: Some(after_sha),
                before_bytes,
                after_bytes,
                source_real: kept_source_real,
                group,
                is_binary,
            });
        }

        let next_manifest_text = if desired.is_empty() {
            None
        } else {
            let m = SkillManifest {
                owner: agent.to_string(),
                files: hashes,
            };
            Some(
                zenpie_x::json::to_string_pretty(&m).map_err(|e| SyncError::Io(e.to_string()))?
                    + "\n",
            )
        };

        if old_manifest_text != next_manifest_text {
            let mut fc = FileChange::inline(
                manifest_v,
                manifest_real,
                old_manifest_text,
                next_manifest_text,
            );
            fc.group = classify_skill_file(name, SKILL_MANIFEST);
            work.upsert(fc);
        }
        Ok(())
    }
}
