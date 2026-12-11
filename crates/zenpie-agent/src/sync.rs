//! Plan-Only 落盘执行器（01-architecture.md §5）。
//!
//! ```text
//! SyncPlan ──preview()──▶ 白名单复核（resolve_for_write）→ 内存中保格式变换 → Preview（逐文件 before/after + 摘要）
//!                              │ 受管区块 / 受管 Skill 被手改 → SyncError::Drift（暂停覆盖）
//!          ──apply(摘要)──▶ 复核摘要与磁盘未变 → 快照落盘 → 逐文件原子写入（任一失败整组还原）
//!          ──rollback(id)─▶ 复核文件仍是当时写入的内容 → 逆序字节级还原 → 删除当时新建的空目录
//! ```
//!
//! 插件只给出计划，所有路径由宿主按插件声明的 `agent_paths` 重新展开和复核。

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;
use zenpie_decl::{StructuredFormat, SyncOp, SyncPlan};
use zenpie_edit::{BlockError, edit_jsonc, edit_managed_markdown_with_options, edit_toml};
use zenpie_host::Capabilities;
use zenpie_host::wasm::FsLocalProbe;
use zenpie_x::crypto::sha256_hex;

/// 受管 Skill 目录里的跟踪清单。
pub const SKILL_MANIFEST: &str = ".zenpie-managed.json";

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

/// Non-file OS keychain operation extracted from a [`SyncPlan`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeychainChange {
    /// OS keychain service name.
    pub service: String,
    /// Keychain account/key name.
    pub account: String,
    /// Optional environment variable hint.
    pub env_key: Option<String>,
    /// New secret value, or `None` to remove the entry.
    pub value: Option<String>,
}

/// Extract all [`SyncOp::Keychain`] entries from a [`SyncPlan`] in declaration order.
pub fn keychain_ops(plan: &SyncPlan) -> Vec<KeychainChange> {
    plan.operations
        .iter()
        .filter_map(|op| match op {
            SyncOp::Keychain {
                service,
                account,
                env_key,
                value,
            } => Some(KeychainChange {
                service: service.clone(),
                account: account.clone(),
                env_key: env_key.clone(),
                value: value.clone(),
            }),
            _ => None,
        })
        .collect()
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
    /// 变更摘要：确认时必须原样回传。
    pub digest: String,
}

impl Preview {
    /// 无需落盘。
    pub fn is_empty(&self) -> bool {
        self.changes.is_empty()
    }

    /// 按虚拟路径集合移除用户选择跳过的文件，并同步重算 `digest` 以通过 [`SyncExecutor::apply`] 校验。
    pub fn filter_out_paths(&mut self, skip_paths: &std::collections::BTreeSet<String>) {
        if skip_paths.is_empty() {
            return;
        }
        self.changes.retain(|c| !skip_paths.contains(&c.path));
        self.digest = digest_of(&self.changes);
    }
}

fn digest_of(changes: &[FileChange]) -> String {
    sha256_hex(&serde_json::to_vec(changes).unwrap_or_default())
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

/// 落盘预览时的外部漂移（Drift）逐文件决议策略。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DriftPolicy {
    /// 保留本机手改、本次同步跳过写入的虚拟路径集合（优先级高于 `overwrite_paths`）。
    #[serde(default)]
    pub skip_paths: BTreeSet<String>,
    /// 经用户逐项确认允许覆盖漂移内容的虚拟路径集合。
    #[serde(default)]
    pub overwrite_paths: BTreeSet<String>,
}

impl DriftPolicy {
    /// 指定虚拟路径是否应被跳过。
    pub fn should_skip(&self, path: &str) -> bool {
        self.skip_paths.contains(path)
    }

    /// 指定虚拟路径是否已被用户明确授权覆盖漂移内容（若同时在跳过集中，以跳过为准）。
    pub fn should_overwrite(&self, path: &str) -> bool {
        !self.skip_paths.contains(path) && self.overwrite_paths.contains(path)
    }
}

/// 落盘执行器。
#[derive(Debug, Clone)]
pub struct SyncExecutor {
    probe: FsLocalProbe,
    snapshots: PathBuf,
}

impl SyncExecutor {
    /// `probe` 决定 `$HOME` / `$CONFIG_DIR` / `$WORKSPACE`；`snapshots` 存放回滚快照。
    pub fn new(probe: FsLocalProbe, snapshots: impl Into<PathBuf>) -> Self {
        Self {
            probe,
            snapshots: snapshots.into(),
        }
    }

    fn resolve(&self, caps: &Capabilities, virt: &str) -> Result<PathBuf, SyncError> {
        self.probe
            .resolve_for_write(caps, virt)
            .map_err(|e| SyncError::Denied(e.message))
    }

    /// 生成预览：全程只读，不碰磁盘上的任何文件。
    pub fn preview(&self, plan: &SyncPlan, caps: &Capabilities) -> Result<Preview, SyncError> {
        self.preview_with_policy(plan, caps, &DriftPolicy::default())
    }

    /// 带外部漂移（Drift）逐文件策略生成预览：支持跳过指定路径或覆盖已授权的漂移文件，
    /// 并基于最终变更列表精确重算 `Preview.digest`。
    pub fn preview_with_policy(
        &self,
        plan: &SyncPlan,
        caps: &Capabilities,
        policy: &DriftPolicy,
    ) -> Result<Preview, SyncError> {
        if !safe_token(&plan.agent) {
            return Err(SyncError::Denied(format!(
                "插件 id {:?} 不合法",
                plan.agent
            )));
        }
        let mut work = Work::default();
        for op in &plan.operations {
            match op {
                SyncOp::EditStructured {
                    path,
                    format,
                    edits,
                } => {
                    if edits.is_empty() || policy.should_skip(path) {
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
                            other => {
                                return Err(SyncError::Unsupported(format!("格式 {other:?}")));
                            }
                        };
                    }
                    f.after = Some(text);
                }
                SyncOp::EditManagedMarkdown { path, body } => {
                    if policy.should_skip(path) {
                        continue;
                    }
                    let real = self.resolve(caps, path)?;
                    let f = work.slot(path, real)?;
                    let doc = f.after.clone().unwrap_or_default();
                    let allow_drift = policy.should_overwrite(path);
                    let out = edit_managed_markdown_with_options(
                        &doc,
                        &plan.agent,
                        body.as_deref(),
                        allow_drift,
                    )
                    .map_err(|e| match e {
                        BlockError::Drift => SyncError::Drift(path.clone()),
                        other => edit_err(path, other),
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
                } => self.plan_skill(&mut work, caps, &plan.agent, name, target, files, policy)?,
                SyncOp::ManageOwnedFile { path, content } => {
                    if policy.should_skip(path) {
                        continue;
                    }
                    let real = self.resolve(caps, path)?;
                    work.slot(path, real)?.after = content.clone();
                }
                SyncOp::Keychain { service, .. } => {
                    if service.trim().is_empty() {
                        return Err(SyncError::Denied("钥匙串操作缺少 service 名称".into()));
                    }
                    // Keychain entries are non-file credential updates applied by the host UI/shell
                    // after user confirmation via `keychain_ops(plan)`.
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
            digest: digest_of(&changes),
            changes,
        })
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "内部技能落盘预览辅助函数，直接透传校验所需的上下文切片"
    )]
    fn plan_skill(
        &self,
        work: &mut Work,
        caps: &Capabilities,
        agent: &str,
        name: &str,
        target: &str,
        files: &BTreeMap<String, String>,
        policy: &DriftPolicy,
    ) -> Result<(), SyncError> {
        if !safe_token(name) {
            return Err(SyncError::Denied(format!("Skill 名称 {name:?} 不合法")));
        }
        let dir_v = format!("{}/{name}", target.trim_end_matches('/'));
        let manifest_v = format!("{dir_v}/{SKILL_MANIFEST}");
        if policy.should_skip(&dir_v) || policy.should_skip(&manifest_v) {
            return Ok(());
        }
        let dir = self.resolve(caps, &dir_v)?;
        let manifest_real = self.resolve(caps, &manifest_v)?;
        let overwrite_dir = policy.should_overwrite(&dir_v);
        let overwrite_manifest = overwrite_dir || policy.should_overwrite(&manifest_v);
        let old: Option<SkillManifest> = match read_text(&manifest_real, &manifest_v)? {
            Some(t) => match serde_json::from_str(&t) {
                Ok(m) => Some(m),
                Err(_) if overwrite_manifest => None,
                Err(_) => return Err(SyncError::Drift(manifest_v.clone())),
            },
            None => None,
        };
        let mut skipped_old_hashes: BTreeMap<String, String> = BTreeMap::new();
        match &old {
            None => {
                // 同名目录不是 ZenPie 管理的：用户自己的 Skill，默认绝不覆盖（除非用户显式授权覆盖目录或重建受损清单）
                if !overwrite_manifest
                    && dir.is_dir()
                    && std::fs::read_dir(&dir).map_err(io)?.next().is_some()
                {
                    return Err(SyncError::Drift(dir_v));
                }
            }
            Some(m) => {
                if m.owner != agent && !overwrite_dir {
                    return Err(SyncError::Drift(dir_v));
                }
                for (rel, sha) in &m.files {
                    let v = format!("{dir_v}/{rel}");
                    if policy.should_skip(&v) {
                        skipped_old_hashes.insert(rel.clone(), sha.clone());
                        continue;
                    }
                    let real = self.resolve(caps, &v)?;
                    let cur = read_text(&real, &v)?;
                    if cur.as_deref().map(sha_hex).as_deref() != Some(sha.as_str())
                        && !overwrite_dir
                        && !policy.should_overwrite(&v)
                    {
                        return Err(SyncError::Drift(v));
                    }
                }
                for rel in m.files.keys().filter(|r| !files.contains_key(*r)) {
                    let v = format!("{dir_v}/{rel}");
                    if policy.should_skip(&v) {
                        continue;
                    }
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
            if policy.should_skip(&v) {
                if let Some(old_sha) = skipped_old_hashes.remove(rel) {
                    hashes.insert(rel.clone(), old_sha);
                }
                continue;
            }
            let real = self.resolve(caps, &v)?;
            work.slot(&v, real)?.after = Some(content.clone());
            hashes.insert(rel.clone(), sha_hex(content));
        }
        for (rel, old_sha) in skipped_old_hashes {
            hashes.entry(rel).or_insert(old_sha);
        }
        // 清单最后写：中途失败时不会留下「清单说受管、文件却没写」的状态
        let manifest = work.slot(&manifest_v, manifest_real)?;
        manifest.after = if files.is_empty() && hashes.is_empty() {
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
        if confirmed_digest != preview.digest || digest_of(&preview.changes) != preview.digest {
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
        let millis = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis());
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
        zenpie_x::atomic_write(
            &snap_dir.join("snapshot.json"),
            &serde_json::to_vec_pretty(&snap).map_err(io)?,
        )
        .map_err(io)?;
        // 快照里有用户配置原文（可能含凭据）：只允许本人读
        let _ = zenpie_x::dirs::restrict_dir(&snap_dir);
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
