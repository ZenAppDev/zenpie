//! 外部全局技能安全收集、受管入库（复制/挪入共管）、快照备份与路径规约。

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use zenpie_decl::Assignment;

use crate::HostError;
use crate::host::SNAPSHOT_DIR;
use crate::skills_discovery::frontmatter::parse_frontmatter_lenient;
use crate::skills_discovery::{self, Finding, MAX_BYTES, MAX_FILES};
use crate::skills_library::{
    LOCAL_SKILLS_SUBDIR, normalize_inner_rel_path, normalize_skill_rel_path,
};
use crate::sync::SKILL_MANIFEST;

use super::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptExternalSkillResult, AdoptMode,
    ExternalSkillRoot, MAX_RETURNED_WARNINGS, err, external_skill_roots, io_err, is_link_entry,
    normalize_skill_slug, read_bounded_file,
};

pub(crate) struct CollectedExternalSkill {
    pub(crate) name: String,
    pub(crate) description: String,
    pub(crate) files: BTreeMap<String, Vec<u8>>,
    pub(crate) warnings: Vec<String>,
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
            raw_name.clone()
        } else {
            format!("{prefix}/{raw_name}")
        };
        let norm_rel = normalize_inner_rel_path(&rel)?;
        let path = entry.path();
        let meta = fs::metadata(&path)
            .map_err(|e| err(format!("读取 {} 元数据失败: {e}", path.display())))?;
        if meta.is_dir() {
            let canon = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            if !visited.insert(canon.clone()) {
                continue;
            }
            let res = collect_external_skill_dir(&path, &norm_rel, visited, state);
            visited.remove(&canon);
            res?;
            continue;
        }
        if !meta.is_file() {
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
            skills_discovery::audit(&norm_rel, text, is_executable_file(&meta), state.findings);
        }
        state.files.insert(norm_rel, bytes);
    }
    Ok(())
}

/// 递归安全收集外部技能目录中的所有普通文件并运行静态安全审计（安全跟随有效软链与目录联接点并防环）。
pub(crate) fn collect_external_skill_files(
    source_dir: &Path,
    fallback_id: &str,
) -> Result<CollectedExternalSkill, HostError> {
    let root_meta = fs::metadata(source_dir).map_err(|e| {
        err(format!(
            "无法访问外部技能目录 {}: {e}",
            source_dir.display()
        ))
    })?;
    if !root_meta.is_dir() {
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

    Ok(CollectedExternalSkill {
        name,
        description,
        files,
        warnings,
    })
}

fn clear_readonly_flag(path: &Path, meta: &fs::Metadata) {
    let mut perms = meta.permissions();
    if !perms.readonly() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        perms.set_mode(perms.mode() | 0o200);
    }
    #[cfg(windows)]
    {
        #[expect(
            clippy::permissions_set_readonly_false,
            reason = "Windows-only FILE_ATTRIBUTE_READONLY clear; Unix uses PermissionsExt 0o200"
        )]
        perms.set_readonly(false);
    }
    let _ = fs::set_permissions(path, perms);
}

fn clear_readonly_recursive(path: &Path) {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return;
    };
    if meta.file_type().is_symlink() || fs::read_link(path).is_ok() {
        return;
    }
    clear_readonly_flag(path, &meta);
    if meta.is_dir() {
        for entry in fs::read_dir(path).into_iter().flatten().flatten() {
            clear_readonly_recursive(&entry.path());
        }
    }
}

pub(super) fn remove_dir_all_resilient(path: &Path) -> io::Result<()> {
    if fs::symlink_metadata(path).is_err() {
        return Ok(());
    }
    clear_readonly_recursive(path);
    let mut attempt = 0u32;
    loop {
        match fs::remove_dir_all(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if attempt < 5 => {
                let retryable = matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::DirectoryNotEmpty
                ) || matches!(e.raw_os_error(), Some(5 | 32 | 145));
                if !retryable {
                    return Err(e);
                }
                attempt += 1;
                clear_readonly_recursive(path);
                std::thread::sleep(Duration::from_millis(20u64 << (attempt - 1)));
            }
            Err(e) => return Err(e),
        }
    }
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

fn copy_dir_recursive_no_symlinks(src: &Path, dst: &Path) -> Result<(), HostError> {
    fs::create_dir_all(dst).map_err(io_err)?;
    for entry in fs::read_dir(src).map_err(io_err)? {
        let entry = entry.map_err(io_err)?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        let lmeta = fs::symlink_metadata(&from).map_err(io_err)?;
        if lmeta.file_type().is_symlink() || fs::read_link(&from).is_ok() {
            continue;
        }
        if lmeta.is_dir() {
            copy_dir_recursive_no_symlinks(&from, &to)?;
        } else if lmeta.is_file() {
            fs::copy(&from, &to).map_err(io_err)?;
        }
    }
    Ok(())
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
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis());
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
            copy_dir_recursive_no_symlinks(orig_path, &snap_dir.join(&rel))?;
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
    let manifest_bytes = serde_json::to_vec_pretty(&manifest).map_err(io_err)?;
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
            remove_dir_all_resilient(&orig_path)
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
    let staged = tempfile::Builder::new()
        .prefix(".adopt-")
        .tempdir_in(local_root)
        .map_err(io_err)?;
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
        let holder = tempfile::Builder::new()
            .prefix(".adopt-old-")
            .tempdir_in(local_root)
            .map_err(io_err)?;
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
        let _ = remove_dir_all_resilient(&backup_root);
    }
    Ok(())
}

fn canonical_or_self(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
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

/// 将外部来源路径规约为跨平台 POSIX 逻辑路径，严禁将本机用户名与 OS 绝对路径写入 `agent-settings.json`。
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

/// 外部技能目录上下文。
pub(crate) struct ExternalSkillDirs<'a> {
    pub(crate) home_dir: &'a Path,
    pub(crate) config_dir: Option<&'a Path>,
    pub(crate) data_dir: &'a Path,
}

/// 纳管外部技能的核心原语（供 `LocalHost::adopt_external_skill` 调用）。
pub(crate) fn adopt_external_skill_with(
    dirs: &ExternalSkillDirs<'_>,
    req: &AdoptExternalSkillRequest,
    registered_ids: &BTreeSet<String>,
    is_remote_locked: impl Fn(&str) -> Result<bool, HostError>,
    mut persist_registration: impl FnMut(&str, &str, &str, &str, &Assignment) -> Result<(), HostError>,
) -> Result<AdoptExternalSkillResult, HostError> {
    let ExternalSkillDirs {
        home_dir,
        config_dir,
        data_dir,
    } = *dirs;
    let raw_id = req
        .desired_id
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| req.skill_id.as_deref().filter(|s| !s.trim().is_empty()))
        .or_else(|| req.source_path.file_name().and_then(|n| n.to_str()))
        .ok_or_else(|| err("无法确定外部技能 ID"))?;
    let base_id = normalize_skill_slug(raw_id)?;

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
            let roots = external_skill_roots(home_dir, config_dir, data_dir);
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
        warnings: collected.warnings,
    })
}
