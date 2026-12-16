//! Plan-Only 落盘执行器（01-architecture.md §5）。
//!
//! ```text
//! SyncPlan ──preview()──▶ 白名单复核（resolve_for_write）→ 内存保格式变换 / 磁盘引用增量比对 → 轻量 Preview（摘要覆盖真字节 SHA-256）
//!                              │ 受管区块 / 受管 Skill 被手改 → SyncError::Drift（暂停覆盖）
//!          ──apply(摘要)──▶ 复核摘要与磁盘未变 → 轻量快照落盘（内容寻址 blob）→ 校验流式原子写入（任一失败整组还原）→ 清理空目录
//!          ──rollback(id)─▶ 复核文件仍是当时写入的 SHA-256 → 逆序字节级还原 → 删除当时新建的空目录
//! ```
//!
//! 插件只给出计划，所有路径由宿主按插件声明的 `agent_paths` 重新展开和复核；
//! 引用式技能源路径严格限定在 `<data>/skills/` 下，绝不允许穿越或符号链接逃逸。

mod keychain;
mod skill;
mod snapshot;
mod types;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::edit::{BlockError, edit_jsonc, edit_managed_markdown, edit_toml, edit_yaml};
use zenpie_decl::{StructuredFormat, SyncOp, SyncPlan};
use zenpie_host::Capabilities;
use zenpie_host::wasm::FsLocalProbe;

pub use keychain::{KeychainChange, KeychainRecord, KeychainStore, os_keychain};
pub use skill::SkillRefTable;
pub use types::{
    ChangeGroup, ChangeKind, DEFAULT_DIFF_MAX_BYTES, DYNAMIC_SKILLS_ROUTER_NAME, FileChange,
    LoadedFileDiff, Preview, SKILL_MANIFEST, SkillChangeSummary, SyncError,
};

use skill::{StatCache, verify_source_file_under};
use snapshot::{SnapshotFile, disk_file_sha256, inline_sha, restore_entry, write_snapshot};
use types::digest_of;

const MAX_EMPTY_DIR_DEPTH: usize = 16;

pub(super) fn io(e: impl std::fmt::Display) -> SyncError {
    SyncError::Io(e.to_string())
}

fn edit_err(path: &str, e: impl std::fmt::Display) -> SyncError {
    SyncError::Edit {
        path: path.to_string(),
        reason: e.to_string(),
    }
}

pub(super) fn safe_token(s: &str) -> bool {
    !s.is_empty()
        && !s.starts_with('.')
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn keychain_change(op: &SyncOp) -> Option<KeychainChange> {
    match op {
        SyncOp::Keychain {
            service,
            account,
            env_key,
            value,
            trusted_apps,
        } => Some(KeychainChange {
            service: service.clone(),
            account: account.clone(),
            env_key: env_key.clone(),
            value: value.clone(),
            trusted_apps: trusted_apps.clone(),
        }),
        _ => None,
    }
}

pub(super) fn read_text(real: &Path, virt: &str) -> Result<Option<String>, SyncError> {
    match std::fs::read(real) {
        Ok(b) => String::from_utf8(b)
            .map(Some)
            .map_err(|_| edit_err(virt, "不是 UTF-8 文本")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

fn remove_empty_dirs(dirs: &[PathBuf]) {
    let mut d = dirs.to_vec();
    d.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in d {
        // 只删空目录：用户在里面放了东西就保留
        let _ = std::fs::remove_dir(dir);
    }
}

pub(super) fn is_symlink_or_junction(path: &Path, meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink() || std::fs::read_link(path).is_ok()
}

/// 判断 `dir` 是否为「实质为空」的真实目录树：整个子树内不含任何普通文件、符号链接/联接点或不可读项，
/// 仅包含零个或多个空子目录（例如旧版本删除受管技能后残留的 `zenpie-skills/.skills/<name>/` 骨架）。
///
/// 遇到任意 I/O 错误、符号链接/联接点或超过深度上限时保守返回 `false`，绝不把用户有效目录误判为空。
pub fn is_dir_tree_empty(dir: &Path) -> bool {
    is_dir_tree_empty_inner(dir, MAX_EMPTY_DIR_DEPTH)
}

fn is_dir_tree_empty_inner(dir: &Path, remaining_depth: usize) -> bool {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return false;
    };
    if is_symlink_or_junction(dir, &meta) || !meta.is_dir() {
        return false;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries {
        let Ok(entry) = entry else {
            return false;
        };
        let path = entry.path();
        let Ok(cmeta) = std::fs::symlink_metadata(&path) else {
            return false;
        };
        if is_symlink_or_junction(&path, &cmeta) || !cmeta.is_dir() {
            return false;
        }
        if remaining_depth == 0 || !is_dir_tree_empty_inner(&path, remaining_depth - 1) {
            return false;
        }
    }
    true
}

/// 自底向上清理真实目录 `dir` 下所有空子目录，若 `dir` 自身变空也一并移除；
/// 绝不跟随或删除符号链接/联接点，也绝不删除任何文件。
pub(crate) fn prune_empty_dir_tree(dir: &Path) {
    prune_empty_dir_tree_inner(dir, MAX_EMPTY_DIR_DEPTH);
}

fn prune_empty_dir_tree_inner(dir: &Path, remaining_depth: usize) {
    let Ok(meta) = std::fs::symlink_metadata(dir) else {
        return;
    };
    if is_symlink_or_junction(dir, &meta) || !meta.is_dir() {
        return;
    }
    if remaining_depth > 0
        && let Ok(entries) = std::fs::read_dir(dir)
    {
        for entry in entries.flatten() {
            let child = entry.path();
            if let Ok(cmeta) = std::fs::symlink_metadata(&child)
                && !is_symlink_or_junction(&child, &cmeta)
                && cmeta.is_dir()
            {
                prune_empty_dir_tree_inner(&child, remaining_depth - 1);
            }
        }
    }
    let _ = std::fs::remove_dir(dir);
}

fn find_managed_skill_root(file_path: &Path) -> Option<PathBuf> {
    let mut cur = file_path.parent()?;
    for _ in 0..=MAX_EMPTY_DIR_DEPTH {
        if cur.join(SKILL_MANIFEST).is_file() {
            return Some(cur.to_path_buf());
        }
        cur = cur.parent()?;
    }
    None
}

fn infer_pruned_skill_dir(virt_path: &str, real_path: &Path) -> Option<PathBuf> {
    let segs: Vec<&str> = virt_path.split('/').filter(|s| !s.is_empty()).collect();
    let skills_idx = segs.iter().position(|s| *s == "skills")?;
    let skill_dir_idx = skills_idx + 1;
    // 至少包含 `<skills>/<skill-name>/<file>`，严格止步于技能目录本身，绝不触碰上层 `skills/` 根目录
    if skill_dir_idx + 1 >= segs.len() {
        return None;
    }
    let pops = segs.len() - 1 - skill_dir_idx;
    let mut dir = real_path;
    for _ in 0..pops {
        dir = dir.parent()?;
    }
    Some(dir.to_path_buf())
}

fn prune_empty_ancestors_below(start_dir: &Path, stop_exclusive: &Path) {
    let mut cur = Some(start_dir);
    while let Some(d) = cur {
        if d == stop_exclusive {
            break;
        }
        let Ok(meta) = std::fs::symlink_metadata(d) else {
            break;
        };
        if is_symlink_or_junction(d, &meta) || !meta.is_dir() {
            break;
        }
        if std::fs::remove_dir(d).is_err() {
            break;
        }
        cur = d.parent();
    }
}

/// 在 `apply()` 全部文件变更落盘成功后，回收已删技能（含渐进式路由 `zenpie-skills/.skills/*`、
/// 含子目录的受管技能、以及全权接管清理的私有技能）留下的空目录骨架，绝不触碰 Agent 配置根目录或 `skills/` 根目录。
fn prune_empty_dirs_after_deletions(changes: &[FileChange]) {
    let mut removed_skill_dirs: Vec<PathBuf> = Vec::new();
    for c in changes.iter().filter(|c| !c.exists_after()) {
        if c.real.file_name().and_then(|n| n.to_str()) == Some(SKILL_MANIFEST)
            && let Some(skill_dir) = c.real.parent()
            && !removed_skill_dirs.iter().any(|d| d == skill_dir)
        {
            removed_skill_dirs.push(skill_dir.to_path_buf());
        }
    }
    for skill_dir in &removed_skill_dirs {
        prune_empty_dir_tree(skill_dir);
    }

    let mut pruned_unmanaged_skill_dirs: Vec<PathBuf> = Vec::new();
    for c in changes.iter().filter(|c| !c.exists_after()) {
        if removed_skill_dirs
            .iter()
            .any(|root| c.real.starts_with(root))
        {
            continue;
        }
        if let Some(skill_root) = find_managed_skill_root(&c.real) {
            if let Some(parent) = c.real.parent() {
                prune_empty_ancestors_below(parent, &skill_root);
            }
        } else if let Some(skill_dir) = infer_pruned_skill_dir(&c.path, &c.real)
            && !pruned_unmanaged_skill_dirs.iter().any(|d| d == &skill_dir)
        {
            pruned_unmanaged_skill_dirs.push(skill_dir);
        }
    }
    for skill_dir in &pruned_unmanaged_skill_dirs {
        prune_empty_dir_tree(skill_dir);
    }
}

#[derive(Default)]
pub(super) struct Work {
    files: Vec<FileChange>,
}

impl Work {
    fn slot(&mut self, virt: &str, real: PathBuf) -> Result<&mut FileChange, SyncError> {
        if let Some(i) = self.files.iter().position(|f| f.real == real) {
            return Ok(&mut self.files[i]);
        }
        let before = read_text(&real, virt)?;
        self.files
            .push(FileChange::inline(virt, real, before.clone(), before));
        Ok(self.files.last_mut().expect("刚刚压入"))
    }

    pub(super) fn upsert(&mut self, next: FileChange) {
        if let Some(existing) = self.files.iter_mut().find(|f| f.real == next.real) {
            existing.after = next.after;
            existing.after_sha256 = next.after_sha256;
            existing.after_bytes = next.after_bytes;
            existing.source_real = next.source_real;
            existing.group = next.group;
            existing.is_binary |= next.is_binary;
        } else {
            self.files.push(next);
        }
    }
}

fn finalize_change(mut f: FileChange) -> FileChange {
    if let Some(text) = &f.before {
        f.before_sha256 = Some(inline_sha(text));
        f.before_bytes = text.len() as u64;
    }
    if let Some(text) = &f.after {
        f.after_sha256 = Some(inline_sha(text));
        f.after_bytes = text.len() as u64;
    } else if f.source_real.is_none() {
        f.after_sha256 = None;
        f.after_bytes = 0;
    }
    f
}

/// 落盘执行器。
#[derive(Debug, Clone)]
pub struct SyncExecutor {
    probe: FsLocalProbe,
    snapshots: PathBuf,
    skills_root: Option<PathBuf>,
    keychain: Option<Arc<dyn KeychainStore>>,
    stat_cache: Arc<StatCache>,
}

impl SyncExecutor {
    /// `probe` 决定 `$HOME` / `$CONFIG_DIR` / `$WORKSPACE`；`snapshots` 存放回滚快照。
    /// 默认不接系统钥匙串：计划里的钥匙串条目不进预览。
    pub fn new(probe: FsLocalProbe, snapshots: impl Into<PathBuf>) -> Self {
        Self {
            probe,
            snapshots: snapshots.into(),
            skills_root: None,
            keychain: None,
            stat_cache: Arc::new(StatCache::default()),
        }
    }

    /// 绑定受管技能库根目录（`<data>/skills`），供 `SyncOp::SyncSkillRef` 安全读取源目录与按需 Diff。
    #[must_use]
    pub fn with_skills_root(mut self, skills_root: impl Into<PathBuf>) -> Self {
        self.skills_root = Some(skills_root.into());
        self
    }

    /// 接入系统钥匙串后端（`None` 关闭）。
    #[must_use]
    pub fn with_keychain(mut self, keychain: Option<Arc<dyn KeychainStore>>) -> Self {
        self.keychain = keychain;
        self
    }

    /// 按已写记录收敛预览里的钥匙串条目并重算摘要（见 [`KeychainRecord`]）：
    /// 写入只保留 `gateway`（本次传给插件的 `gateway.base_url`）之下的条目。
    pub fn reconcile_keychain(
        &self,
        preview: &mut Preview,
        recorded: &[KeychainRecord],
        gateway: Option<&str>,
        unsync: bool,
    ) {
        if self.keychain.is_none() {
            return;
        }
        let planned = std::mem::take(&mut preview.keychain);
        preview.keychain = keychain::reconcile(planned, recorded, gateway, unsync);
        preview.digest = digest_of(&preview.changes, &preview.keychain);
    }

    pub(super) fn resolve(&self, caps: &Capabilities, virt: &str) -> Result<PathBuf, SyncError> {
        self.probe
            .resolve_for_write(caps, virt)
            .map_err(|e| SyncError::Denied(e.message))
    }

    /// 按需加载单条变更的前后文本（供预览抽屉展开技能文件时计算逐行 Diff）。
    pub fn load_file_diff(
        &self,
        change: &FileChange,
        max_bytes: usize,
    ) -> Result<LoadedFileDiff, SyncError> {
        snapshot::load_file_diff(self.skills_root.as_deref(), change, max_bytes)
    }

    /// 生成预览：全程只读，不碰磁盘上的任何文件。
    pub fn preview(&self, plan: &SyncPlan, caps: &Capabilities) -> Result<Preview, SyncError> {
        if !safe_token(&plan.agent) {
            return Err(SyncError::Denied(format!(
                "插件 id {:?} 不合法",
                plan.agent
            )));
        }
        let mut work = Work::default();
        let mut keychain: Vec<KeychainChange> = Vec::new();
        for op in &plan.operations {
            match op {
                SyncOp::EditStructured {
                    path,
                    format,
                    edits,
                } => {
                    if edits.is_empty() {
                        continue;
                    }
                    let real = self.resolve(caps, path)?;
                    let f = work.slot(path, real)?;
                    let mut text = f.after.clone().unwrap_or_default();
                    for e in edits {
                        text = match format {
                            StructuredFormat::Toml => edit_toml(&text, &e.keys, e.value.as_ref())
                                .map_err(|err| edit_err(path, err))?,
                            StructuredFormat::Jsonc => edit_jsonc(&text, &e.keys, e.value.as_ref())
                                .map_err(|err| edit_err(path, err))?,
                            StructuredFormat::Yaml => edit_yaml(&text, &e.keys, e.value.as_ref())
                                .map_err(|err| edit_err(path, err))?,
                            other => {
                                return Err(SyncError::Unsupported(format!("格式 {other:?}")));
                            }
                        };
                    }
                    f.after = Some(text);
                }
                SyncOp::EditManagedMarkdown { path, body } => {
                    let real = self.resolve(caps, path)?;
                    let f = work.slot(path, real)?;
                    let doc = f.after.clone().unwrap_or_default();
                    let out =
                        edit_managed_markdown(&doc, &plan.agent, body.as_deref()).map_err(|e| {
                            match e {
                                BlockError::Drift => SyncError::Drift(path.clone()),
                                other => edit_err(path, other),
                            }
                        })?;
                    // 解绑后文件只剩空白：说明它本来就只装着受管区块，整个删除
                    f.after = if body.is_none() && out.trim().is_empty() {
                        None
                    } else {
                        Some(out)
                    };
                }
                SyncOp::SyncSkill {
                    name,
                    target,
                    files,
                } => self.plan_skill(&mut work, caps, &plan.agent, name, target, files)?,
                SyncOp::SyncSkillRef {
                    name,
                    target,
                    source,
                    mounts,
                    files,
                } => self.plan_skill_ref(
                    &mut work,
                    caps,
                    &plan.agent,
                    name,
                    target,
                    source.as_deref(),
                    mounts,
                    files,
                )?,
                SyncOp::ManageOwnedFile { path, content } => {
                    let real = self.resolve(caps, path)?;
                    let slot = work.slot(path, real)?;
                    slot.after = content.clone();
                    slot.after_sha256 = content.as_deref().map(inline_sha);
                }
                SyncOp::Keychain { .. } => {
                    let Some(change) = keychain_change(op) else {
                        continue;
                    };
                    keychain::validate(&change)?;
                    if self.keychain.is_some() {
                        keychain
                            .retain(|c| c.service != change.service || c.account != change.account);
                        keychain.push(change);
                    }
                }
                other => return Err(SyncError::Unsupported(other.kind_str().to_string())),
            }
        }
        let changes: Vec<FileChange> = work
            .files
            .into_iter()
            .map(finalize_change)
            .filter(|f| f.effective_before_sha256() != f.effective_after_sha256())
            .collect();
        Ok(Preview {
            agent: plan.agent.clone(),
            digest: digest_of(&changes, &keychain),
            changes,
            keychain,
        })
    }

    fn apply_single_change(&self, c: &FileChange, fsync: bool) -> Result<(), SyncError> {
        if !c.exists_after() {
            return zenpie_x::remove_if_exists(&c.real).map_err(io);
        }
        if let Some(src) = &c.source_real {
            let verified_src = verify_source_file_under(self.skills_root.as_deref(), src)?;
            let expected_sha = c
                .after_sha256
                .as_deref()
                .ok_or(SyncError::ConfirmMismatch)?;
            zenpie_x::atomic_copy_verified(&verified_src, &c.real, expected_sha, fsync, false)
                .map_err(|e| {
                    if e.kind() == std::io::ErrorKind::InvalidData {
                        SyncError::Stale(c.path.clone())
                    } else {
                        io(e)
                    }
                })?;
            return Ok(());
        }
        if let Some(text) = &c.after {
            if fsync {
                zenpie_x::atomic_write(&c.real, text.as_bytes()).map_err(io)?;
            } else {
                zenpie_x::atomic_write_nosync(&c.real, text.as_bytes()).map_err(io)?;
            }
            return Ok(());
        }
        Err(SyncError::ConfirmMismatch)
    }

    /// 用户在原生确认框核对后回传 `confirmed_digest`：轻量快照 → 校验原子写入。返回快照 id（用于一键回滚）。
    pub fn apply(&self, preview: &Preview, confirmed_digest: &str) -> Result<String, SyncError> {
        if confirmed_digest != preview.digest
            || digest_of(&preview.changes, &preview.keychain) != preview.digest
        {
            return Err(SyncError::ConfirmMismatch);
        }
        if !safe_token(&preview.agent) {
            return Err(SyncError::Denied(preview.agent.clone()));
        }

        // 写前复核：目标文件未变（防并发手改）+ 引用源文件仍在受管库且未变
        for c in &preview.changes {
            if c.after.is_some() && c.source_real.is_some() {
                return Err(SyncError::ConfirmMismatch);
            }
            let expected_before = c.effective_before_sha256();
            match expected_before {
                None => match std::fs::symlink_metadata(&c.real) {
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Ok(_) => return Err(SyncError::Stale(c.path.clone())),
                    Err(e) => return Err(io(e)),
                },
                Some(ref expected_sha) => {
                    let cur_sha = disk_file_sha256(&c.real).map_err(|e| match e {
                        SyncError::Drift(_) => SyncError::Stale(c.path.clone()),
                        other => other,
                    })?;
                    if cur_sha.as_deref() != Some(expected_sha.as_str()) {
                        return Err(SyncError::Stale(c.path.clone()));
                    }
                }
            }
            if let Some(src) = &c.source_real {
                let verified_src = verify_source_file_under(self.skills_root.as_deref(), src)?;
                let meta = std::fs::symlink_metadata(&verified_src)
                    .map_err(|_| SyncError::Stale(c.path.clone()))?;
                if meta.len() != c.effective_after_bytes() {
                    return Err(SyncError::Stale(c.path.clone()));
                }
            }
        }

        if !preview.keychain.is_empty() {
            let store = self
                .keychain
                .as_ref()
                .ok_or_else(|| SyncError::Unsupported("当前平台不支持系统钥匙串".into()))?;
            for change in &preview.keychain {
                keychain::validate(change)?;
                store.apply(change).map_err(SyncError::Io)?;
            }
        }

        let mut created: Vec<PathBuf> = Vec::new();
        for c in preview.changes.iter().filter(|c| c.exists_after()) {
            let mut p = c.real.parent();
            while let Some(d) = p {
                if d.exists() {
                    break;
                }
                if !created.iter().any(|x| x == d) {
                    created.push(d.to_path_buf());
                }
                p = d.parent();
            }
        }

        let millis = zenpie_x::now_unix_ms();
        // 同一毫秒内连续落盘（如同步后立即解绑）时加序号，绝不覆盖已有快照
        let mut seq = 0u32;
        let (id, snap_dir) = loop {
            let id = format!("{millis:013}-{seq:03}-{}", preview.agent);
            let dir = self.snapshots.join(&id);
            if !dir.exists() {
                break (id, dir);
            }
            seq += 1;
        };

        let snap = write_snapshot(&snap_dir, &id, &preview.agent, &preview.changes, &created)?;
        let mut pending_sync_dirs: BTreeSet<PathBuf> = BTreeSet::new();

        for (i, c) in preview.changes.iter().enumerate() {
            let fsync = matches!(
                c.group,
                ChangeGroup::Config
                    | ChangeGroup::Skill {
                        is_manifest: true,
                        ..
                    }
            );
            if let Err(e) = self.apply_single_change(c, fsync) {
                for entry in snap.entries[..i].iter().rev() {
                    let _ = restore_entry(&snap_dir, entry);
                    self.stat_cache.invalidate(&entry.real);
                }
                remove_empty_dirs(&created);
                let _ = std::fs::remove_dir_all(&snap_dir);
                return Err(e);
            }
            if let Some(after_sha) = c.effective_after_sha256() {
                self.stat_cache
                    .record_written(&c.real, after_sha, c.is_binary);
                if !fsync && let Some(parent) = c.real.parent() {
                    pending_sync_dirs.insert(parent.to_path_buf());
                }
            } else {
                self.stat_cache.invalidate(&c.real);
            }
        }

        for dir in pending_sync_dirs {
            let _ = zenpie_x::sync_dir(&dir);
        }
        prune_empty_dirs_after_deletions(&preview.changes);
        Ok(id)
    }

    /// 一键回滚：文件必须仍是当时写入的字节哈希（否则视为手改，拒绝覆盖），逆序字节级还原。
    pub fn rollback(&self, id: &str) -> Result<(), SyncError> {
        if !safe_token(id) {
            return Err(SyncError::Snapshot(id.to_string()));
        }
        let dir = self.snapshots.join(id);
        let snap: SnapshotFile = std::fs::read(dir.join("snapshot.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| SyncError::Snapshot(id.to_string()))?;
        let entries = snap.normalized_entries();

        for entry in &entries {
            let actual_sha = disk_file_sha256(&entry.real).map_err(|e| match e {
                SyncError::Drift(_) => SyncError::Drift(entry.path.clone()),
                other => other,
            })?;
            if actual_sha != entry.after_sha256 {
                return Err(SyncError::Drift(entry.path.clone()));
            }
        }
        for entry in entries.iter().rev() {
            restore_entry(&dir, entry)?;
            self.stat_cache.invalidate(&entry.real);
        }
        remove_empty_dirs(&snap.created_dirs);
        std::fs::remove_dir_all(&dir).map_err(io)
    }

    /// 可回滚的快照 id（新的在后）。
    pub fn snapshots(&self) -> Vec<String> {
        let mut ids: Vec<String> = std::fs::read_dir(&self.snapshots)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().join("snapshot.json").is_file())
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .collect();
        ids.sort();
        ids
    }
}
