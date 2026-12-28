use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use zenpie_decl::Assignment;

use crate::HostError;
use crate::host::SNAPSHOT_DIR;
use crate::skills_discovery::frontmatter::parse_frontmatter_lenient;
use crate::skills_discovery::{self, Finding, MAX_BYTES, MAX_FILES};
use crate::skills_library::{
    LOCAL_SKILLS_SUBDIR, normalize_inner_rel_path, normalize_skill_rel_path,
};
use crate::sync::{DYNAMIC_SKILLS_ROUTER_NAME, SKILL_MANIFEST};

use super::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptExternalSkillResult, AdoptMode,
    AgentSkillRoot, ExternalSkillRoot, ImportSkillFilesRequest, MAX_RETURNED_WARNINGS,
    canonical_or_self, err, external_skill_roots, io_err, is_link_entry, is_link_path,
    is_reserved_skill_name, normalize_skill_slug, read_bounded_file,
};

pub(crate) struct CollectedExternalSkill {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) files: BTreeMap<String, Vec<u8>>,
    pub(crate) findings: Vec<Finding>,
}

fn is_executable_file(meta: &fs::Metadata) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o111 != 0
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        false
    }
}

struct CollectState<'a> {
    files: &'a mut BTreeMap<String, Vec<u8>>,
    lower_paths: &'a mut BTreeSet<String>,
    findings: &'a mut Vec<Finding>,
    total_bytes: &'a mut usize,
}

fn collect_external_skill_dir(
    dir: &Path,
    prefix: &str,
    visited: &mut BTreeSet<PathBuf>,
    state: &mut CollectState<'_>,
) -> Result<(), HostError> {
    let mut entries: Vec<_> = fs::read_dir(dir)
        .map_err(|e| err(format!("读取目录 {} 失败: {e}", dir.display())))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| err(format!("遍历目录 {} 失败: {e}", dir.display())))?;
    entries.sort_by_key(|e| e.file_name());

    for entry in entries {
        let raw_name = entry.file_name().to_string_lossy().into_owned();
        if raw_name == ".git" || raw_name.eq_ignore_ascii_case(SKILL_MANIFEST) {
            continue;
        }
        let rel = if prefix.is_empty() {
            raw_name
        } else {
            format!("{prefix}/{raw_name}")
        };
        let norm_rel = normalize_inner_rel_path(&rel)?;
        let path = entry.path();
        let lmeta = fs::symlink_metadata(&path)
            .map_err(|e| err(format!("读取 {} 元数据失败: {e}", path.display())))?;
        if is_link_path(&path, &lmeta) {
            return Err(err(format!(
                "外部技能包含符号链接或联接点 `{norm_rel}`，拒绝纳管"
            )));
        }
        if lmeta.is_dir() {
            let canon = canonical_or_self(&path);
            if !visited.insert(canon.clone()) {
                continue;
            }
            let res = collect_external_skill_dir(&path, &norm_rel, visited, state);
            visited.remove(&canon);
            res?;
            continue;
        }
        if !lmeta.is_file() {
            return Err(err(format!(
                "外部技能包含非普通文件 `{norm_rel}`，拒绝纳管"
            )));
        }
        if state.files.len() >= MAX_FILES {
            return Err(err(format!("外部技能文件数量超过上限（{MAX_FILES} 个）")));
        }
        if !state.lower_paths.insert(norm_rel.to_ascii_lowercase()) {
            return Err(err(format!(
                "外部技能包含跨平台大小写冲突的路径 `{norm_rel}`"
            )));
        }
        let remaining = MAX_BYTES.saturating_sub(*state.total_bytes);
        let bytes = read_bounded_file(&path, remaining)
            .map_err(|_| err("外部技能总大小超过 16 MiB 上限"))?;
        *state.total_bytes = state.total_bytes.saturating_add(bytes.len());

        if let Ok(text) = std::str::from_utf8(&bytes) {
            skills_discovery::audit(&norm_rel, text, is_executable_file(&lmeta), state.findings);
        }
        state.files.insert(norm_rel, bytes);
    }
    Ok(())
}

pub(crate) fn collect_external_skill_files(
    source_dir: &Path,
    fallback_id: &str,
) -> Result<CollectedExternalSkill, HostError> {
    let root_lmeta = fs::symlink_metadata(source_dir).map_err(|e| {
        err(format!(
            "无法访问外部技能目录 {}: {e}",
            source_dir.display()
        ))
    })?;
    let root_is_dir = if is_link_path(source_dir, &root_lmeta) {
        fs::metadata(source_dir)
            .map_err(|e| {
                err(format!(
                    "无法访问外部技能目录 {}: {e}",
                    source_dir.display()
                ))
            })?
            .is_dir()
    } else {
        root_lmeta.is_dir()
    };
    if !root_is_dir {
        return Err(err(format!(
            "外部技能源路径 {} 不是目录",
            source_dir.display()
        )));
    }

    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut lower_paths: BTreeSet<String> = BTreeSet::new();
    let mut findings: Vec<Finding> = Vec::new();
    let mut total_bytes = 0usize;
    let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
    if let Ok(canon_root) = fs::canonicalize(source_dir) {
        visited.insert(canon_root);
    }
    let mut state = CollectState {
        files: &mut files,
        lower_paths: &mut lower_paths,
        findings: &mut findings,
        total_bytes: &mut total_bytes,
    };
    collect_external_skill_dir(source_dir, "", &mut visited, &mut state)?;

    if !files.contains_key("SKILL.md")
        && let Some(alt_key) = files
            .keys()
            .find(|k| !k.contains('/') && k.eq_ignore_ascii_case("SKILL.md"))
            .cloned()
        && let Some(bytes) = files.remove(&alt_key)
    {
        files.insert("SKILL.md".to_string(), bytes);
    }

    let skill_md_bytes = files
        .get("SKILL.md")
        .ok_or_else(|| err("外部技能缺少 SKILL.md，无法纳管"))?;
    let skill_md_text = std::str::from_utf8(skill_md_bytes)
        .map_err(|_| err("SKILL.md 不是有效的 UTF-8 文本，无法纳管"))?;
    if skill_md_text.trim().is_empty() {
        return Err(err("SKILL.md 内容为空，无法纳管"));
    }

    let (name, description) = match parse_frontmatter_lenient(skill_md_text)? {
        Some(fm) => (
            fm.name.unwrap_or_else(|| fallback_id.to_string()),
            fm.description.unwrap_or_default(),
        ),
        None => (fallback_id.to_string(), String::new()),
    };

    findings.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));

    Ok(CollectedExternalSkill {
        name,
        description,
        files,
        findings,
    })
}

fn warnings_of(findings: Vec<Finding>) -> Vec<String> {
    let total_findings = findings.len();
    let mut warnings: Vec<String> = findings
        .into_iter()
        .take(MAX_RETURNED_WARNINGS)
        .map(|f| match f.line {
            Some(line) => format!("{}:{line} — {}", f.path, f.reason),
            None => format!("{} — {}", f.path, f.reason),
        })
        .collect();
    if total_findings > MAX_RETURNED_WARNINGS {
        warnings.push(format!(
            "另有 {} 条静态安全扫描提示未展开",
            total_findings - MAX_RETURNED_WARNINGS
        ));
    }
    warnings
}

/// What a folder with a `SKILL.md` holds. Nothing is copied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillFolder {
    pub name: String,
    pub description: String,
    pub files: usize,
    pub findings: Vec<Finding>,
}

pub fn look_into_skill_folder(dir: &Path) -> Result<SkillFolder, HostError> {
    let fallback = dir.file_name().and_then(|n| n.to_str()).unwrap_or("skill");
    let skill = collect_external_skill_files(dir, fallback)?;
    Ok(SkillFolder {
        name: skill.name,
        description: skill.description,
        files: skill.files.len(),
        findings: skill.findings,
    })
}

pub fn read_skill_folder_files(dir: &Path) -> Result<BTreeMap<String, Vec<u8>>, HostError> {
    let fallback = dir.file_name().and_then(|n| n.to_str()).unwrap_or("skill");
    Ok(collect_external_skill_files(dir, fallback)?.files)
}

pub(super) fn is_direct_child_of_any_root(path: &Path, roots: &[ExternalSkillRoot]) -> bool {
    let Some(parent) = path.parent() else {
        return false;
    };
    let Some(file_name) = path.file_name() else {
        return false;
    };
    if !matches!(
        Path::new(file_name).components().next(),
        Some(Component::Normal(_))
    ) || Path::new(file_name).components().count() != 1
    {
        return false;
    }
    let Ok(canon_parent) = fs::canonicalize(parent) else {
        return false;
    };
    roots.iter().any(|r| {
        fs::canonicalize(&r.dir)
            .map(|canon_root| canon_root == canon_parent)
            .unwrap_or(false)
    })
}

fn copy_dir_recursive_walk(
    src: &Path,
    dst: &Path,
    visited: &mut BTreeSet<PathBuf>,
    file_count: &mut usize,
    total_bytes: &mut usize,
) -> Result<(), HostError> {
    fs::create_dir_all(dst).map_err(io_err)?;
    for entry in fs::read_dir(src).map_err(io_err)? {
        let entry = entry.map_err(io_err)?;
        let raw_name = entry.file_name();
        let name_str = raw_name.to_string_lossy();
        if name_str == ".git" || name_str.eq_ignore_ascii_case(SKILL_MANIFEST) {
            continue;
        }
        let from = entry.path();
        let to = dst.join(&raw_name);
        let Ok(lmeta) = fs::symlink_metadata(&from) else {
            continue;
        };
        if is_link_path(&from, &lmeta) {
            continue;
        }
        if lmeta.is_dir() {
            let canon = canonical_or_self(&from);
            if !visited.insert(canon.clone()) {
                continue;
            }
            let res = copy_dir_recursive_walk(&from, &to, visited, file_count, total_bytes);
            visited.remove(&canon);
            res?;
        } else if lmeta.is_file() {
            if *file_count >= MAX_FILES {
                return Err(err(format!("备份快照文件数量超过上限（{MAX_FILES} 个）")));
            }
            let remaining = MAX_BYTES.saturating_sub(*total_bytes);
            let bytes = read_bounded_file(&from, remaining)
                .map_err(|_| err("备份快照总大小超过 16 MiB 上限"))?;
            *file_count = file_count.saturating_add(1);
            *total_bytes = total_bytes.saturating_add(bytes.len());
            fs::write(&to, &bytes).map_err(io_err)?;
        }
    }
    Ok(())
}

fn copy_dir_recursive_bounded(src: &Path, dst: &Path) -> Result<(), HostError> {
    let mut visited = BTreeSet::new();
    if let Ok(canon) = fs::canonicalize(src) {
        visited.insert(canon);
    }
    let mut file_count = 0usize;
    let mut total_bytes = 0usize;
    copy_dir_recursive_walk(src, dst, &mut visited, &mut file_count, &mut total_bytes)
}

#[derive(Debug, Serialize)]
struct AdoptSnapshotEntry {
    original_path: PathBuf,
    is_symlink: bool,
    link_target: Option<String>,
    backup_subdir: Option<String>,
}

#[derive(Debug, Serialize)]
struct AdoptSnapshotManifest {
    id: String,
    skill_id: String,
    created_at_unix: u64,
    entries: Vec<AdoptSnapshotEntry>,
}

fn backup_and_remove_origins(
    data_dir: &Path,
    skill_id: &str,
    dest_dir: &Path,
    roots: &[ExternalSkillRoot],
    candidates: &[PathBuf],
) -> Result<(Option<String>, Vec<PathBuf>), HostError> {
    let dest_canon = fs::canonicalize(dest_dir).ok();
    let mut to_migrate: Vec<(PathBuf, bool, Option<String>)> = Vec::new();
    let mut seen: BTreeSet<PathBuf> = BTreeSet::new();

    for raw_path in candidates {
        if !seen.insert(raw_path.clone()) {
            continue;
        }
        if !is_direct_child_of_any_root(raw_path, roots) {
            continue;
        }
        let Ok(lmeta) = fs::symlink_metadata(raw_path) else {
            continue;
        };
        let (is_symlink, link_target) = is_link_entry(raw_path, &lmeta);
        if !is_symlink && raw_path.join(SKILL_MANIFEST).exists() {
            continue;
        }
        if !is_symlink
            && let (Some(dc), Ok(pc)) = (&dest_canon, fs::canonicalize(raw_path))
            && *dc == pc
        {
            continue;
        }
        to_migrate.push((raw_path.clone(), is_symlink, link_target));
    }

    if to_migrate.is_empty() {
        return Ok((None, Vec::new()));
    }

    let snapshots_root = data_dir.join(SNAPSHOT_DIR);
    fs::create_dir_all(&snapshots_root).map_err(io_err)?;
    let millis = zenpie_x::now_unix_ms();
    let mut seq = 0u32;
    let (snapshot_id, snap_dir) = loop {
        let candidate_id = format!("{millis:013}-{seq:03}-adopt-{skill_id}");
        let candidate_dir = snapshots_root.join(&candidate_id);
        if !candidate_dir.exists() {
            break (candidate_id, candidate_dir);
        }
        seq += 1;
    };
    fs::create_dir_all(&snap_dir).map_err(io_err)?;

    let mut manifest_entries = Vec::with_capacity(to_migrate.len());
    for (idx, (orig_path, is_symlink, link_target)) in to_migrate.iter().enumerate() {
        let backup_subdir = if !*is_symlink {
            let rel = format!("backups/{idx}");
            copy_dir_recursive_bounded(orig_path, &snap_dir.join(&rel))?;
            Some(rel)
        } else {
            None
        };
        manifest_entries.push(AdoptSnapshotEntry {
            original_path: orig_path.clone(),
            is_symlink: *is_symlink,
            link_target: link_target.clone(),
            backup_subdir,
        });
    }

    let manifest = AdoptSnapshotManifest {
        id: snapshot_id.clone(),
        skill_id: skill_id.to_string(),
        created_at_unix: zenpie_x::now_unix_secs(),
        entries: manifest_entries,
    };
    let manifest_bytes = zenpie_x::json::to_vec_pretty(&manifest).map_err(io_err)?;
    zenpie_x::atomic_write(&snap_dir.join("adopt-manifest.json"), &manifest_bytes)
        .map_err(io_err)?;
    let _ = zenpie_x::dirs::restrict_dir(&snap_dir);

    let mut migrated = Vec::with_capacity(to_migrate.len());
    for (orig_path, is_symlink, _) in to_migrate {
        if is_symlink {
            fs::remove_dir(&orig_path)
                .or_else(|_| fs::remove_file(&orig_path))
                .map_err(|e| err(format!("清理原链接 {} 失败: {e}", orig_path.display())))?;
        } else {
            zenpie_x::remove_dir_all_resilient(&orig_path)
                .map_err(|e| err(format!("清理原目录 {} 失败: {e}", orig_path.display())))?;
        }
        migrated.push(orig_path);
    }

    Ok((Some(snapshot_id), migrated))
}

fn write_staged_skill_dir(
    local_root: &Path,
    dest_dir: &Path,
    files: &BTreeMap<String, Vec<u8>>,
    allow_overwrite: bool,
) -> Result<(), HostError> {
    fs::create_dir_all(local_root).map_err(io_err)?;
    let staged = zenpie_x::tmp::TempDir::create_in(local_root, ".adopt-").map_err(io_err)?;
    for (rel, bytes) in files {
        let target = staged.path().join(rel);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent).map_err(io_err)?;
        }
        let mut f = File::options()
            .write(true)
            .create_new(true)
            .open(&target)
            .map_err(io_err)?;
        f.write_all(bytes)
            .and_then(|()| f.sync_all())
            .map_err(io_err)?;
    }

    let old_backup = if fs::symlink_metadata(dest_dir).is_ok() {
        if !allow_overwrite {
            return Err(err(format!("目标受管目录 {} 已存在", dest_dir.display())));
        }
        let holder =
            zenpie_x::tmp::TempDir::create_in(local_root, ".adopt-old-").map_err(io_err)?;
        let prev = holder.path().join("prev");
        fs::rename(dest_dir, &prev).map_err(io_err)?;
        Some((holder, prev))
    } else {
        None
    };

    if let Err(rename_err) = fs::rename(staged.path(), dest_dir) {
        if let Some((_holder, prev)) = old_backup {
            let _ = fs::rename(&prev, dest_dir);
        }
        return Err(io_err(rename_err));
    }
    let _ = staged.keep();
    if let Some((holder, _prev)) = old_backup {
        let backup_root = holder.keep();
        let _ = zenpie_x::remove_dir_all_resilient(&backup_root);
    }
    Ok(())
}

fn strip_prefix_posix(path: &Path, base: &Path) -> Option<String> {
    let rel_buf = match path.strip_prefix(base) {
        Ok(r) => r.to_path_buf(),
        Err(_) => {
            let canon_path = canonical_or_self(path);
            let canon_base = canonical_or_self(base);
            canon_path.strip_prefix(&canon_base).ok()?.to_path_buf()
        }
    };
    let parts: Vec<String> = rel_buf
        .components()
        .filter_map(|c| match c {
            Component::Normal(seg) => Some(seg.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    Some(parts.join("/"))
}

pub(crate) fn sanitize_adopted_from(path: &Path, dirs: &ExternalSkillDirs<'_>) -> String {
    if let Some(rel) = strip_prefix_posix(path, dirs.data_dir) {
        return if rel.is_empty() {
            "$ZENPIE_HOME/data".to_string()
        } else {
            format!("$ZENPIE_HOME/data/{rel}")
        };
    }
    if let Some(cfg) = dirs.config_dir
        && let Some(rel) = strip_prefix_posix(path, cfg)
    {
        return if rel.is_empty() {
            "$CONFIG_DIR".to_string()
        } else {
            format!("$CONFIG_DIR/{rel}")
        };
    }
    if let Some(rel) = strip_prefix_posix(path, dirs.home_dir) {
        return if rel.is_empty() {
            "$HOME".to_string()
        } else {
            format!("$HOME/{rel}")
        };
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.contains(['/', '\\']))
        .map_or_else(|| "external".to_string(), str::to_string)
}

pub(crate) struct ExternalSkillDirs<'a> {
    pub(crate) home_dir: &'a Path,
    pub(crate) config_dir: Option<&'a Path>,
    pub(crate) data_dir: &'a Path,
    pub(crate) agent_roots: &'a [AgentSkillRoot],
}

pub(crate) fn adopt_external_skill_with(
    dirs: &ExternalSkillDirs<'_>,
    req: &AdoptExternalSkillRequest,
    registered_ids: &BTreeSet<String>,
    is_remote_locked: impl Fn(&str) -> Result<bool, HostError>,
    mut persist_registration: impl FnMut(&str, &str, &str, &str, &Assignment) -> Result<(), HostError>,
) -> Result<AdoptExternalSkillResult, HostError> {
    let ExternalSkillDirs {
        home_dir,
        data_dir,
        agent_roots,
        ..
    } = *dirs;
    let roots = external_skill_roots(home_dir, data_dir, agent_roots);
    if !is_direct_child_of_any_root(&req.source_path, &roots) {
        return Err(err(format!(
            "路径 {} 不在已知外部技能根目录下，拒绝纳管",
            req.source_path.display()
        )));
    }
    let source_name = req
        .source_path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(|| err("无效技能目录名"))?;
    if is_reserved_skill_name(source_name) {
        return Err(err(format!(
            "路径 {} 是隐藏或受保护目录，拒绝纳管",
            req.source_path.display()
        )));
    }
    let raw_id = req
        .desired_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| req.skill_id.as_deref().filter(|s| !s.trim().is_empty()))
        .unwrap_or(source_name);
    let base_id = normalize_skill_slug(raw_id)?;
    if base_id.eq_ignore_ascii_case(DYNAMIC_SKILLS_ROUTER_NAME) {
        return Err(err(format!(
            "技能标识 `{base_id}` 为 ZenPie 保留名称，拒绝纳管"
        )));
    }

    let collected = collect_external_skill_files(&req.source_path, &base_id)?;

    let local_root = data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR);
    let source_canon = fs::canonicalize(&req.source_path).ok();

    let is_same_as_source = |candidate: &str| -> bool {
        let dest = local_root.join(candidate);
        match (&source_canon, fs::canonicalize(&dest)) {
            (Some(sc), Ok(dc)) => *sc == dc,
            _ => false,
        }
    };

    let conflicts = |candidate: &str| -> Result<(bool, bool), HostError> {
        let remote = is_remote_locked(candidate)?;
        let in_lib = registered_ids.contains(&candidate.to_ascii_lowercase());
        let dir_exists = local_root.join(candidate).exists() && !is_same_as_source(candidate);
        Ok((remote, remote || in_lib || dir_exists))
    };

    let (final_id, overwrite_existing) = match req.conflict_policy {
        AdoptConflictPolicy::Reject => {
            let (remote, has_conflict) = conflicts(&base_id)?;
            if has_conflict {
                if remote {
                    return Err(err(format!(
                        "技能 `{base_id}` 已作为远程锁定技能存在，不能覆盖"
                    )));
                }
                return Err(err(format!(
                    "技能 `{base_id}` 已存在于受管技能库中，请选择重命名或覆盖"
                )));
            }
            (base_id, false)
        }
        AdoptConflictPolicy::Rename => {
            let mut candidate = base_id.clone();
            let mut suffix = 2u32;
            while conflicts(&candidate)?.1 {
                candidate = format!("{base_id}-{suffix}");
                suffix += 1;
                if suffix > 999 {
                    return Err(err(format!("技能 `{base_id}` 自动重命名次数超出上限")));
                }
            }
            (candidate, false)
        }
        AdoptConflictPolicy::OverwriteLocal => {
            let (remote, _) = conflicts(&base_id)?;
            if remote {
                return Err(err(format!(
                    "技能 `{base_id}` 是远程锁定技能，严禁使用本地技能覆盖"
                )));
            }
            (base_id, true)
        }
    };

    let managed_rel_path = normalize_skill_rel_path(&format!("{LOCAL_SKILLS_SUBDIR}/{final_id}"))?;
    let dest_dir = local_root.join(&final_id);
    let in_place = is_same_as_source(&final_id);

    if !in_place {
        write_staged_skill_dir(&local_root, &dest_dir, &collected.files, overwrite_existing)?;
    }

    let assignment = Assignment {
        id: final_id.clone(),
        label: collected.name.clone(),
        enabled: true,
        targets: req.targets.clone(),
        load_mode: req.load_mode,
    };
    persist_registration(
        &final_id,
        &collected.name,
        &collected.description,
        &managed_rel_path,
        &assignment,
    )?;

    let (snapshot_id, migrated_origins) = match req.mode {
        AdoptMode::CopyOnly => (None, Vec::new()),
        AdoptMode::MoveIntoManaged => {
            let candidates = if req.origins_to_migrate.is_empty() {
                vec![req.source_path.clone()]
            } else {
                req.origins_to_migrate.clone()
            };
            backup_and_remove_origins(data_dir, &final_id, &dest_dir, &roots, &candidates)?
        }
    };

    Ok(AdoptExternalSkillResult {
        id: final_id,
        managed_rel_path,
        files_copied: collected.files.len(),
        snapshot_id,
        migrated_origins,
        warnings: warnings_of(collected.findings),
    })
}

pub(crate) fn import_skill_files_with(
    data_dir: &Path,
    req: &ImportSkillFilesRequest,
    registered_ids: &BTreeSet<String>,
    is_remote_locked: impl Fn(&str) -> Result<bool, HostError>,
    mut persist_registration: impl FnMut(&str, &str, &str, &str, &Assignment) -> Result<(), HostError>,
) -> Result<AdoptExternalSkillResult, HostError> {
    let base_id = normalize_skill_slug(&req.desired_id)?;
    if req.files.len() > MAX_FILES {
        return Err(err(format!("外部技能文件数量超过上限（{MAX_FILES} 个）")));
    }
    let mut files: BTreeMap<String, Vec<u8>> = BTreeMap::new();
    let mut lower_paths: BTreeSet<String> = BTreeSet::new();
    let mut findings: Vec<Finding> = Vec::new();
    let mut total_bytes = 0usize;
    for (raw_rel, bytes) in &req.files {
        let norm_rel = normalize_inner_rel_path(raw_rel)?;
        if norm_rel.eq_ignore_ascii_case(SKILL_MANIFEST) {
            continue;
        }
        if !lower_paths.insert(norm_rel.to_ascii_lowercase()) {
            return Err(err(format!(
                "外部技能包含跨平台大小写冲突的路径 `{norm_rel}`"
            )));
        }
        total_bytes = total_bytes.saturating_add(bytes.len());
        if total_bytes > MAX_BYTES {
            return Err(err("外部技能总大小超过 16 MiB 上限"));
        }
        if let Ok(text) = std::str::from_utf8(bytes) {
            skills_discovery::audit(&norm_rel, text, false, &mut findings);
        }
        files.insert(norm_rel, bytes.clone());
    }
    if !files.contains_key("SKILL.md")
        && let Some(alt_key) = files
            .keys()
            .find(|k| !k.contains('/') && k.eq_ignore_ascii_case("SKILL.md"))
            .cloned()
        && let Some(bytes) = files.remove(&alt_key)
    {
        files.insert("SKILL.md".to_string(), bytes);
    }
    let skill_md_bytes = files
        .get("SKILL.md")
        .ok_or_else(|| err("外部技能缺少 SKILL.md，无法纳管"))?;
    let skill_md_text = std::str::from_utf8(skill_md_bytes)
        .map_err(|_| err("SKILL.md 不是有效的 UTF-8 文本，无法纳管"))?;
    if skill_md_text.trim().is_empty() {
        return Err(err("SKILL.md 内容为空，无法纳管"));
    }
    let (name, description) = match parse_frontmatter_lenient(skill_md_text)? {
        Some(fm) => (
            fm.name.unwrap_or_else(|| base_id.clone()),
            fm.description.unwrap_or_default(),
        ),
        None => (base_id.clone(), String::new()),
    };
    findings.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));

    let local_root = data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR);
    let conflicts = |candidate: &str| -> Result<(bool, bool), HostError> {
        let remote = is_remote_locked(candidate)?;
        let in_lib = registered_ids.contains(&candidate.to_ascii_lowercase());
        let dir_exists = local_root.join(candidate).exists();
        Ok((remote, remote || in_lib || dir_exists))
    };
    let (final_id, overwrite_existing) = match req.conflict_policy {
        AdoptConflictPolicy::Reject => {
            let (remote, has_conflict) = conflicts(&base_id)?;
            if has_conflict {
                if remote {
                    return Err(err(format!(
                        "技能 `{base_id}` 已作为远程锁定技能存在，不能覆盖"
                    )));
                }
                return Err(err(format!(
                    "技能 `{base_id}` 已存在于受管技能库中，请选择重命名或覆盖"
                )));
            }
            (base_id, false)
        }
        AdoptConflictPolicy::Rename => {
            let mut candidate = base_id.clone();
            let mut suffix = 2u32;
            while conflicts(&candidate)?.1 {
                candidate = format!("{base_id}-{suffix}");
                suffix += 1;
                if suffix > 999 {
                    return Err(err(format!("技能 `{base_id}` 自动重命名次数超出上限")));
                }
            }
            (candidate, false)
        }
        AdoptConflictPolicy::OverwriteLocal => {
            let (remote, _) = conflicts(&base_id)?;
            if remote {
                return Err(err(format!(
                    "技能 `{base_id}` 是远程锁定技能，严禁使用本地技能覆盖"
                )));
            }
            (base_id, true)
        }
    };

    let managed_rel_path = normalize_skill_rel_path(&format!("{LOCAL_SKILLS_SUBDIR}/{final_id}"))?;
    let dest_dir = local_root.join(&final_id);
    write_staged_skill_dir(&local_root, &dest_dir, &files, overwrite_existing)?;

    let assignment = Assignment {
        id: final_id.clone(),
        label: name.clone(),
        enabled: true,
        targets: req.targets.clone(),
        load_mode: req.load_mode,
    };
    persist_registration(
        &final_id,
        &name,
        &description,
        &managed_rel_path,
        &assignment,
    )?;

    Ok(AdoptExternalSkillResult {
        id: final_id,
        managed_rel_path,
        files_copied: files.len(),
        snapshot_id: None,
        migrated_origins: Vec::new(),
        warnings: warnings_of(findings),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use zenpie_decl::{LoadMode, Targets};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Self {
            static COUNTER: AtomicU64 = AtomicU64::new(0);
            let seq = COUNTER.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!(
                "zenpie-agent-adopt-test-{tag}-{}-{seq}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn base_req(source_path: PathBuf) -> AdoptExternalSkillRequest {
        AdoptExternalSkillRequest {
            source_path,
            skill_id: None,
            desired_id: None,
            origins_to_migrate: Vec::new(),
            mode: AdoptMode::CopyOnly,
            conflict_policy: AdoptConflictPolicy::Reject,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        }
    }

    fn write_skill_md(dir: &Path, name: &str) {
        fs::create_dir_all(dir).expect("create skill dir");
        fs::write(
            dir.join("SKILL.md"),
            format!("---\nname: {name}\ndescription: test skill\n---\n# {name}\n"),
        )
        .expect("write SKILL.md");
    }

    #[test]
    fn adopt_rejects_out_of_root_source_path() {
        let tmp = TempDir::new("out-of-root");
        let home_dir = tmp.0.join("home");
        let data_dir = tmp.0.join("data");
        let global_root = home_dir.join(".agents").join("skills");
        fs::create_dir_all(&global_root).expect("create global root");
        fs::create_dir_all(&data_dir).expect("create data dir");

        let outside_skill = tmp.0.join("outside-skill");
        write_skill_md(&outside_skill, "Outside Skill");

        // Also create a nested subdir inside a valid root (not a direct child).
        let nested_skill = global_root.join("parent").join("nested-skill");
        write_skill_md(&nested_skill, "Nested Skill");

        // Also create a hidden dot-dir directly under a valid root.
        let hidden_skill = global_root.join(".hidden-skill");
        write_skill_md(&hidden_skill, "Hidden Skill");

        let dirs = ExternalSkillDirs {
            home_dir: &home_dir,
            config_dir: None,
            data_dir: &data_dir,
            agent_roots: &[],
        };
        let registered = BTreeSet::new();

        for bad_path in [
            outside_skill.clone(),
            global_root.join("..").join("..").join("outside-skill"),
            nested_skill,
            hidden_skill,
        ] {
            let mut persisted = false;
            let req = base_req(bad_path.clone());
            let err = adopt_external_skill_with(
                &dirs,
                &req,
                &registered,
                |_| Ok(false),
                |_, _, _, _, _| {
                    persisted = true;
                    Ok(())
                },
            )
            .expect_err("out-of-root or hidden source_path must be rejected");
            assert!(
                !persisted,
                "registration must not run for rejected path {}",
                bad_path.display()
            );
            assert!(
                err.to_string().contains("拒绝纳管"),
                "unexpected error for {}: {err}",
                bad_path.display()
            );
        }

        assert!(
            !data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR).exists(),
            "local skill library must remain untouched"
        );
    }

    #[cfg(unix)]
    #[test]
    fn adopt_rejects_symlinks_inside_skill_tree() {
        use std::os::unix::fs::symlink;

        let tmp = TempDir::new("inner-symlink");
        let home_dir = tmp.0.join("home");
        let data_dir = tmp.0.join("data");
        let global_root = home_dir.join(".agents").join("skills");
        fs::create_dir_all(&global_root).expect("create global root");
        fs::create_dir_all(&data_dir).expect("create data dir");

        let secret_dir = tmp.0.join("secrets");
        fs::create_dir_all(&secret_dir).expect("create secret dir");
        let secret_file = secret_dir.join("master.key");
        fs::write(&secret_file, b"SUPER_SECRET_KEY_MATERIAL").expect("write secret");

        let dirs = ExternalSkillDirs {
            home_dir: &home_dir,
            config_dir: None,
            data_dir: &data_dir,
            agent_roots: &[],
        };
        let registered = BTreeSet::new();

        // Case 1: file symlink pointing to an outside secret file.
        let file_link_skill = global_root.join("file-link-skill");
        write_skill_md(&file_link_skill, "File Link Skill");
        fs::create_dir_all(file_link_skill.join("docs")).expect("create docs");
        symlink(&secret_file, file_link_skill.join("docs").join("ref.md"))
            .expect("create file symlink");

        let mut persisted = false;
        let err = adopt_external_skill_with(
            &dirs,
            &base_req(file_link_skill),
            &registered,
            |_| Ok(false),
            |_, _, _, _, _| {
                persisted = true;
                Ok(())
            },
        )
        .expect_err("skill with inner file symlink must be rejected");
        assert!(!persisted);
        assert!(err.to_string().contains("符号链接"));

        // Case 2: directory symlink pointing to an outside secret directory.
        let dir_link_skill = global_root.join("dir-link-skill");
        write_skill_md(&dir_link_skill, "Dir Link Skill");
        symlink(&secret_dir, dir_link_skill.join("linked-secrets")).expect("create dir symlink");

        let err = adopt_external_skill_with(
            &dirs,
            &base_req(dir_link_skill),
            &registered,
            |_| Ok(false),
            |_, _, _, _, _| Ok(()),
        )
        .expect_err("skill with inner directory symlink must be rejected");
        assert!(err.to_string().contains("符号链接"));

        // Case 3: SKILL.md itself is a symlink to an outside file.
        let skill_md_link = global_root.join("skill-md-link");
        fs::create_dir_all(&skill_md_link).expect("create skill_md_link");
        symlink(&secret_file, skill_md_link.join("SKILL.md")).expect("create SKILL.md symlink");

        let err = adopt_external_skill_with(
            &dirs,
            &base_req(skill_md_link),
            &registered,
            |_| Ok(false),
            |_, _, _, _, _| Ok(()),
        )
        .expect_err("skill with symlinked SKILL.md must be rejected");
        assert!(err.to_string().contains("符号链接"));

        assert!(
            !data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR).exists(),
            "no secret file may be copied into managed skill library"
        );
    }

    #[test]
    fn adopt_accepts_valid_skill_under_external_root_and_top_level_symlink() {
        let tmp = TempDir::new("valid-adopt");
        let home_dir = tmp.0.join("home");
        let data_dir = tmp.0.join("data");
        let global_root = home_dir.join(".agents").join("skills");
        let agent_root_dir = home_dir.join(".claude").join("skills");
        fs::create_dir_all(&global_root).expect("create global root");
        fs::create_dir_all(&agent_root_dir).expect("create agent root");
        fs::create_dir_all(&data_dir).expect("create data dir");

        let skill_dir = global_root.join("clean-skill");
        write_skill_md(&skill_dir, "Clean Skill");
        fs::create_dir_all(skill_dir.join("docs")).expect("create docs");
        fs::write(skill_dir.join("docs").join("guide.md"), "hello").expect("write guide");

        let agent_roots = vec![AgentSkillRoot {
            source_label: "Claude".to_string(),
            agent_id: "agent-claude".to_string(),
            dir: agent_root_dir.clone(),
        }];
        let dirs = ExternalSkillDirs {
            home_dir: &home_dir,
            config_dir: None,
            data_dir: &data_dir,
            agent_roots: &agent_roots,
        };
        let registered = BTreeSet::new();

        let mut recorded_ids = Vec::new();
        let res = adopt_external_skill_with(
            &dirs,
            &base_req(skill_dir),
            &registered,
            |_| Ok(false),
            |id, _, _, _, _| {
                recorded_ids.push(id.to_string());
                Ok(())
            },
        )
        .expect("valid skill under global root should adopt");
        assert_eq!(res.id, "clean-skill");
        assert_eq!(res.files_copied, 2);
        assert_eq!(recorded_ids, vec!["clean-skill"]);
        assert!(
            data_dir
                .join("skills")
                .join(LOCAL_SKILLS_SUBDIR)
                .join("clean-skill")
                .join("docs")
                .join("guide.md")
                .is_file()
        );

        // Top-level symlinked skill directory under an agent root remains supported by design.
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let target_dir = tmp.0.join("external-repo-skill");
            write_skill_md(&target_dir, "Linked Top Skill");
            let linked_entry = agent_root_dir.join("linked-top");
            symlink(&target_dir, &linked_entry).expect("create top-level skill symlink");

            let mut req = base_req(linked_entry.clone());
            req.mode = AdoptMode::MoveIntoManaged;
            let res = adopt_external_skill_with(
                &dirs,
                &req,
                &registered,
                |_| Ok(false),
                |_, _, _, _, _| Ok(()),
            )
            .expect("top-level symlinked skill under agent root should adopt");
            assert_eq!(res.id, "linked-top");
            assert_eq!(res.files_copied, 1);
            assert!(
                !linked_entry.exists(),
                "MoveIntoManaged should remove the origin symlink"
            );
            assert!(
                target_dir.join("SKILL.md").is_file(),
                "MoveIntoManaged must not delete the symlink target directory"
            );
        }
    }
}
