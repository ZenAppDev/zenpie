use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};

use serde::Serialize;
use zenpie_decl::Assignment;

use crate::HostError;
use crate::host::SNAPSHOT_DIR;
use crate::skills_discovery::{Finding, MAX_BYTES, MAX_FILES};
use crate::skills_library::{
    LOCAL_SKILLS_SUBDIR, normalize_inner_rel_path, normalize_skill_rel_path,
};
use crate::sync::{DYNAMIC_SKILLS_ROUTER_NAME, SKILL_MANIFEST};

use super::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptExternalSkillResult, AdoptMode,
    AgentSkillRoot, ExternalSkillRoot, ImportSkillFilesRequest, MAX_RETURNED_WARNINGS,
    canonical_or_self, err, external_skill_roots, io_err, is_link_entry, is_link_path,
    is_registered_name, is_reserved_skill_name, normalize_skill_slug, read_bounded_file,
};

pub(crate) struct CollectedExternalSkill {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) files: HashMap<String, Vec<u8>>,
    pub(crate) warnings: Vec<String>,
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

pub(crate) fn collect_external_skill_files(
    source_dir: &Path,
    fallback_id: &str,
) -> Result<CollectedExternalSkill, HostError> {
    let collected =
        zenpie_x::skill_folder::collect_skill_folder_files(source_dir, fallback_id).map_err(err)?;
    Ok(CollectedExternalSkill {
        name: collected.name,
        description: collected.description,
        files: collected.files.into_iter().collect(),
        warnings: warnings_of(collected.findings),
    })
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
    visited: &mut HashSet<PathBuf>,
    file_count: &mut usize,
    total_bytes: &mut usize,
) -> Result<(), HostError> {
    fs::create_dir_all(dst).map_err(io_err)?;
    for entry in fs::read_dir(src).map_err(io_err)? {
        let entry = entry.map_err(io_err)?;
        let raw_name = entry.file_name();
        let name_str = raw_name.to_string_lossy();
        if name_str == ".git"
            || name_str.eq_ignore_ascii_case(SKILL_MANIFEST)
            || zenpie_x::skill_folder::is_ignored_skill_runtime_entry(&name_str)
        {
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
    let mut visited = HashSet::new();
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
    registered_ids: &BTreeSet<String>,
    candidates: &[PathBuf],
) -> Result<(Option<String>, Vec<PathBuf>), HostError> {
    let dest_canon = fs::canonicalize(dest_dir).ok();
    let mut to_migrate: Vec<(PathBuf, bool, Option<String>)> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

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
        let registered_origin = raw_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| is_registered_name(registered_ids, n));
        if !is_symlink && registered_origin && raw_path.join(SKILL_MANIFEST).exists() {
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
    files: &HashMap<String, Vec<u8>>,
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
    adopt_external_skill_dyn(
        dirs,
        req,
        registered_ids,
        &is_remote_locked,
        &mut persist_registration,
    )
}

type PersistSkillFn<'a> =
    &'a mut dyn FnMut(&str, &str, &str, &str, &Assignment) -> Result<(), HostError>;

#[inline(never)]
fn adopt_external_skill_dyn(
    dirs: &ExternalSkillDirs<'_>,
    req: &AdoptExternalSkillRequest,
    registered_ids: &BTreeSet<String>,
    is_remote_locked: &dyn Fn(&str) -> Result<bool, HostError>,
    persist_registration: PersistSkillFn<'_>,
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
            backup_and_remove_origins(
                data_dir,
                &final_id,
                &dest_dir,
                &roots,
                registered_ids,
                &candidates,
            )?
        }
    };

    Ok(AdoptExternalSkillResult {
        id: final_id,
        managed_rel_path,
        files_copied: collected.files.len(),
        snapshot_id,
        migrated_origins,
        warnings: collected.warnings,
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
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    let mut lower_paths: HashSet<String> = HashSet::new();
    let mut findings: Vec<Finding> = Vec::new();
    let mut total_bytes = 0usize;
    for (raw_rel, bytes) in &req.files {
        let norm_rel = normalize_inner_rel_path(raw_rel)?;
        if norm_rel.eq_ignore_ascii_case(SKILL_MANIFEST)
            || zenpie_x::skill_folder::is_ignored_skill_runtime_path(&norm_rel)
        {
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
            zenpie_x::skill_folder::audit_skill_file(&norm_rel, text, false, &mut findings);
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
    let (name, description) =
        match zenpie_x::skill_folder::parse_frontmatter_lenient(skill_md_text).map_err(err)? {
            Some(fm) => (
                fm.name.unwrap_or_else(|| base_id.clone()),
                fm.description.unwrap_or_default(),
            ),
            None => (base_id.clone(), String::new()),
        };
    zenpie_x::sort::sort_by(&mut findings, |a, b| {
        (&a.path, a.line).cmp(&(&b.path, b.line))
    });

    let local_root = data_dir.join("skills").join(LOCAL_SKILLS_SUBDIR);
    let conflicts = |candidate: &str| -> Result<(bool, bool), HostError> {
        let remote = is_remote_locked(candidate)?;
        let in_lib = is_registered_name(registered_ids, candidate);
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
