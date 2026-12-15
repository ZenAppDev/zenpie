//! Plan-Only 落盘执行器（01-architecture.md §5）。
//!
//! ```text
//! SyncPlan ──preview()──▶ 白名单复核（resolve_for_write）→ 内存中保格式变换 → Preview（逐文件 before/after + 摘要）
//!                              │ 受管区块 / 受管 Skill 被手改 → SyncError::Drift（暂停覆盖）
//!          ──apply(摘要)──▶ 复核摘要与磁盘未变 → 快照落盘 → 逐文件原子写入（任一失败整组还原）→ 清理已删技能留下的空目录
//!          ──rollback(id)─▶ 复核文件仍是当时写入的内容 → 逆序字节级还原 → 删除当时新建的空目录
//! ```
//!
//! 插件只给出计划，所有路径由宿主按插件声明的 `agent_paths` 重新展开和复核。

mod keychain;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crate::edit::{BlockError, edit_jsonc, edit_managed_markdown, edit_toml, edit_yaml};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_decl::{StructuredFormat, SyncOp, SyncPlan};
use zenpie_host::Capabilities;
use zenpie_host::wasm::FsLocalProbe;
use zenpie_x::crypto::sha256_hex;

pub use keychain::{KeychainChange, KeychainRecord, KeychainStore, os_keychain};

/// 受管 Skill 目录里的跟踪清单。
pub const SKILL_MANIFEST: &str = ".zenpie-managed.json";

/// ZenPie 按需渐进加载技能时合成的保留路由技能目录名（`zenpie-skills/SKILL.md` + `.skills/<name>/*`）。
pub const DYNAMIC_SKILLS_ROUTER_NAME: &str = "zenpie-skills";

const MAX_EMPTY_DIR_DEPTH: usize = 16;

/// 落盘失败。
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum SyncError {
    /// 路径不在白名单内或不合法。
    #[error("路径被拒绝：{0}")]
    Denied(String),
    /// 无法编辑。
    #[error("{path}：{reason}")]
    Edit {
        /// 虚拟路径。
        path: String,
        /// 原因。
        reason: String,
    },
    /// 受管内容被手动修改，暂停自动覆盖。
    #[error("{0} 已被手动修改，已暂停自动覆盖")]
    Drift(String),
    /// 确认的摘要与预览不一致。
    #[error("确认的摘要与预览不一致，请重新预览")]
    ConfirmMismatch,
    /// 预览之后文件被改动。
    #[error("{0} 在预览后被修改，请重新预览")]
    Stale(String),
    /// 快照不存在或损坏。
    #[error("快照 {0} 不存在或已损坏")]
    Snapshot(String),
    /// 计划包含当前宿主不支持的操作。
    #[error("不支持的操作：{0}")]
    Unsupported(String),
    /// IO。
    #[error("IO 失败：{0}")]
    Io(String),
}

fn io(e: impl std::fmt::Display) -> SyncError {
    SyncError::Io(e.to_string())
}

fn edit_err(path: &str, e: impl std::fmt::Display) -> SyncError {
    SyncError::Edit {
        path: path.to_string(),
        reason: e.to_string(),
    }
}

fn sha_hex(text: &str) -> String {
    sha256_hex(text.as_bytes())
}

fn safe_token(s: &str) -> bool {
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

/// 一个文件的变更（`None` 表示文件不存在 / 删除）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileChange {
    /// 虚拟路径（展示给用户）。
    pub path: String,
    /// 复核后的真实路径。
    pub real: PathBuf,
    /// 变更前内容。
    pub before: Option<String>,
    /// 变更后内容。
    pub after: Option<String>,
}

/// 确认框展示的预览。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Preview {
    /// Agent 插件 id。
    pub agent: String,
    /// 有实际差异的文件（按写入顺序）。
    pub changes: Vec<FileChange>,
    /// 待写入或删除的系统钥匙串条目（落盘时先于文件执行）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keychain: Vec<KeychainChange>,
    /// 变更摘要：确认时必须原样回传。
    pub digest: String,
}

impl Preview {
    /// 无需落盘。
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty() && self.keychain.is_empty()
    }

    /// 去掉钥匙串条目并重算摘要（无人值守的自动同步用：钥匙串写入可能弹授权框，只在用户手动同步时执行）。
    #[must_use]
    pub fn without_keychain(mut self) -> Self {
        self.keychain.clear();
        self.digest = digest_of(&self.changes, &self.keychain);
        self
    }
}

fn digest_of(changes: &[FileChange], keychain: &[KeychainChange]) -> String {
    let bytes = if keychain.is_empty() {
        serde_json::to_vec(changes)
    } else {
        serde_json::to_vec(&(changes, keychain))
    };
    sha256_hex(&bytes.unwrap_or_default())
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SkillManifest {
    owner: String,
    files: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Snapshot {
    id: String,
    agent: String,
    changes: Vec<FileChange>,
    created_dirs: Vec<PathBuf>,
}

fn read_text(real: &Path, virt: &str) -> Result<Option<String>, SyncError> {
    match std::fs::read(real) {
        Ok(b) => String::from_utf8(b)
            .map(Some)
            .map_err(|_| edit_err(virt, "不是 UTF-8 文本")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(e)),
    }
}

fn write_state(real: &Path, content: Option<&str>) -> Result<(), SyncError> {
    match content {
        Some(t) => zenpie_x::atomic_write(real, t.as_bytes()),
        None => zenpie_x::remove_if_exists(real),
    }
    .map_err(io)
}

fn remove_empty_dirs(dirs: &[PathBuf]) {
    let mut d = dirs.to_vec();
    d.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in d {
        // 只删空目录：用户在里面放了东西就保留
        let _ = std::fs::remove_dir(dir);
    }
}

fn is_symlink_or_junction(path: &Path, meta: &std::fs::Metadata) -> bool {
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
    for c in changes.iter().filter(|c| c.after.is_none()) {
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
    for c in changes.iter().filter(|c| c.after.is_none()) {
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
struct Work {
    files: Vec<FileChange>,
}

impl Work {
    fn slot(&mut self, virt: &str, real: PathBuf) -> Result<&mut FileChange, SyncError> {
        if let Some(i) = self.files.iter().position(|f| f.real == real) {
            return Ok(&mut self.files[i]);
        }
        let before = read_text(&real, virt)?;
        self.files.push(FileChange {
            path: virt.to_string(),
            real,
            after: before.clone(),
            before,
        });
        Ok(self.files.last_mut().expect("刚刚压入"))
    }
}

/// 落盘执行器。
#[derive(Debug, Clone)]
pub struct SyncExecutor {
    probe: FsLocalProbe,
    snapshots: PathBuf,
    keychain: Option<Arc<dyn KeychainStore>>,
}

impl SyncExecutor {
    /// `probe` 决定 `$HOME` / `$CONFIG_DIR` / `$WORKSPACE`；`snapshots` 存放回滚快照。
    /// 默认不接系统钥匙串：计划里的钥匙串条目不进预览。
    pub fn new(probe: FsLocalProbe, snapshots: impl Into<PathBuf>) -> Self {
        Self {
            probe,
            snapshots: snapshots.into(),
            keychain: None,
        }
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

    fn resolve(&self, caps: &Capabilities, virt: &str) -> Result<PathBuf, SyncError> {
        self.probe
            .resolve_for_write(caps, virt)
            .map_err(|e| SyncError::Denied(e.message))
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
                SyncOp::ManageOwnedFile { path, content } => {
                    let real = self.resolve(caps, path)?;
                    work.slot(path, real)?.after = content.clone();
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
            .filter(|f| f.before != f.after)
            .collect();
        Ok(Preview {
            agent: plan.agent.clone(),
            digest: digest_of(&changes, &keychain),
            changes,
            keychain,
        })
    }

    fn plan_skill(
        &self,
        work: &mut Work,
        caps: &Capabilities,
        agent: &str,
        name: &str,
        target: &str,
        files: &BTreeMap<String, String>,
    ) -> Result<(), SyncError> {
        if !safe_token(name) {
            return Err(SyncError::Denied(format!("Skill 名称 {name:?} 不合法")));
        }
        let dir_v = format!("{}/{name}", target.trim_end_matches('/'));
        let dir = self.resolve(caps, &dir_v)?;
        let manifest_v = format!("{dir_v}/{SKILL_MANIFEST}");
        let manifest_real = self.resolve(caps, &manifest_v)?;
        let old: Option<SkillManifest> = match read_text(&manifest_real, &manifest_v)? {
            Some(t) => {
                Some(serde_json::from_str(&t).map_err(|_| SyncError::Drift(manifest_v.clone()))?)
            }
            None => None,
        };
        match &old {
            None => {
                // 同名目录不是 ZenPie 管理的：若含真实文件/链接则视为用户自己的 Skill，绝不覆盖；
                // 仅包含空子目录的旧残留骨架（如历史版本移除 `zenpie-skills` 后残留的空 `.skills/`）视为空目录。
                if dir.is_dir() && !is_dir_tree_empty(&dir) {
                    return Err(SyncError::Drift(dir_v));
                }
            }
            Some(m) => {
                if m.owner != agent {
                    return Err(SyncError::Drift(dir_v));
                }
                for (rel, sha) in &m.files {
                    let v = format!("{dir_v}/{rel}");
                    let real = self.resolve(caps, &v)?;
                    let cur = read_text(&real, &v)?;
                    if cur.as_deref().map(sha_hex).as_deref() != Some(sha.as_str()) {
                        return Err(SyncError::Drift(v));
                    }
                }
                for rel in m.files.keys().filter(|r| !files.contains_key(*r)) {
                    let v = format!("{dir_v}/{rel}");
                    let real = self.resolve(caps, &v)?;
                    work.slot(&v, real)?.after = None;
                }
            }
        }
        let mut hashes = BTreeMap::new();
        for (rel, content) in files {
            let bad = rel.is_empty()
                || rel == SKILL_MANIFEST
                || rel.contains('\\')
                || rel.starts_with('/')
                || rel
                    .split('/')
                    .any(|s| s.is_empty() || s == "." || s == "..");
            if bad {
                return Err(SyncError::Denied(format!("Skill 文件路径 {rel:?} 不合法")));
            }
            let v = format!("{dir_v}/{rel}");
            let real = self.resolve(caps, &v)?;
            work.slot(&v, real)?.after = Some(content.clone());
            hashes.insert(rel.clone(), sha_hex(content));
        }
        // 清单最后写：中途失败时不会留下「清单说受管、文件却没写」的状态
        let manifest = work.slot(&manifest_v, manifest_real)?;
        manifest.after = if files.is_empty() {
            None
        } else {
            let m = SkillManifest {
                owner: agent.to_string(),
                files: hashes,
            };
            Some(serde_json::to_string_pretty(&m).map_err(io)? + "\n")
        };
        Ok(())
    }

    /// 用户在原生确认框核对后回传 `confirmed_digest`：快照 → 写入。返回快照 id（用于一键回滚）。
    pub fn apply(&self, preview: &Preview, confirmed_digest: &str) -> Result<String, SyncError> {
        if confirmed_digest != preview.digest
            || digest_of(&preview.changes, &preview.keychain) != preview.digest
        {
            return Err(SyncError::ConfirmMismatch);
        }
        if !safe_token(&preview.agent) {
            return Err(SyncError::Denied(preview.agent.clone()));
        }
        for c in &preview.changes {
            if read_text(&c.real, &c.path)? != c.before {
                return Err(SyncError::Stale(c.path.clone()));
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
        for c in preview.changes.iter().filter(|c| c.after.is_some()) {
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
        let snap = Snapshot {
            id: id.clone(),
            agent: preview.agent.clone(),
            changes: preview.changes.clone(),
            created_dirs: created.clone(),
        };
        // 快照里有用户配置原文（可能含凭据）：先创建并收紧目录权限再以 0600 原子写入
        std::fs::create_dir_all(&snap_dir).map_err(io)?;
        let _ = zenpie_x::dirs::restrict_dir(&snap_dir);
        zenpie_x::atomic_write_restricted(
            &snap_dir.join("snapshot.json"),
            &serde_json::to_vec_pretty(&snap).map_err(io)?,
        )
        .map_err(io)?;
        for (i, c) in preview.changes.iter().enumerate() {
            if let Err(e) = write_state(&c.real, c.after.as_deref()) {
                for done in preview.changes[..i].iter().rev() {
                    let _ = write_state(&done.real, done.before.as_deref());
                }
                remove_empty_dirs(&created);
                let _ = std::fs::remove_dir_all(&snap_dir);
                return Err(e);
            }
        }
        prune_empty_dirs_after_deletions(&preview.changes);
        Ok(id)
    }

    /// 一键回滚：文件必须仍是当时写入的内容（否则视为手改，拒绝覆盖），逆序字节级还原。
    pub fn rollback(&self, id: &str) -> Result<(), SyncError> {
        if !safe_token(id) {
            return Err(SyncError::Snapshot(id.to_string()));
        }
        let dir = self.snapshots.join(id);
        let snap: Snapshot = std::fs::read(dir.join("snapshot.json"))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .ok_or_else(|| SyncError::Snapshot(id.to_string()))?;
        for c in &snap.changes {
            if read_text(&c.real, &c.path)? != c.after {
                return Err(SyncError::Drift(c.path.clone()));
            }
        }
        for c in snap.changes.iter().rev() {
            write_state(&c.real, c.before.as_deref())?;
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
