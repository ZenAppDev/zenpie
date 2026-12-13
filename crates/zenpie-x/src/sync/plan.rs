//! 跨设备同步配置（`config/sync.toml`）、本机基线账本（`state/sync-state.json`）与三方哈希漂移状态机
//! （docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」与「规则」两节）。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::SyncError;
use super::paths::{canonical_json_bytes, sha256_hex};
use crate::{atomic_write, load_json_or_quarantine};

/// 同步配置与状态格式版本。
pub const SYNC_SCHEMA_VERSION: u32 = 1;

fn default_schema_version() -> u32 {
    SYNC_SCHEMA_VERSION
}

fn default_branch() -> String {
    "main".into()
}

fn default_true() -> bool {
    true
}

fn default_auto_fetch_mins() -> u32 {
    15
}

fn default_proxy() -> String {
    "inherit".into()
}

/// 冲突自动裁决策略（docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SyncConflictPolicy {
    /// 按文件最近变更时间戳自动裁决：较新的一方胜出（默认）。
    #[default]
    LatestWins,
    /// 暂停同步并交由用户逐项手工裁决。
    Manual,
}

/// `~/.zenpie/config/sync.toml`（docs/architecture/11-cross-device-sync.md 的「规则」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncConfig {
    /// 格式版本（固定 1）。
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// 默认关闭（红线 1）。
    #[serde(default)]
    pub enabled: bool,
    /// 用户自有私有远程仓库地址（短标识、SSH 或 HTTPS，严禁内联凭据）。
    #[serde(default)]
    pub remote_url: String,
    /// 同步分支（默认 `main`）。
    #[serde(default = "default_branch")]
    pub branch: String,
    /// 本机可读设备名。
    #[serde(default)]
    pub device_name: String,
    /// 是否开启可选 E2EE 凭据同步（默认关，红线 2）。
    #[serde(default)]
    pub sync_secrets: bool,
    /// 是否同步对等联邦节点非敏感模板（默认关）。
    #[serde(default)]
    pub sync_peers_template: bool,
    /// 是否同步跨设备桌面偏好（默认开，不含窗口坐标）。
    #[serde(default = "default_true")]
    pub sync_desktop_prefs: bool,
    /// 是否同步受管 `AGENTS.md` 全局与模板指令规则（默认开；落盘原生 Agent 仍走 `Plan-Only` 审批）。
    #[serde(default = "default_true")]
    pub sync_agents_md: bool,
    /// 后台定时同步周期（分钟，默认 15；0 表示关闭定时轮询）。
    #[serde(default = "default_auto_fetch_mins")]
    pub auto_fetch_interval_mins: u32,
    /// 达到检查周期时是否自动执行双向同步（默认开；关闭时仅做只读 `fetch`）。
    #[serde(default = "default_true")]
    pub auto_sync: bool,
    /// 冲突裁决策略（默认 `LatestWins` 较新优先）。
    #[serde(default)]
    pub conflict_policy: SyncConflictPolicy,
    /// 代理策略：`inherit` / `direct` / 显式代理 URL。
    #[serde(default = "default_proxy")]
    pub proxy: String,
}

impl Default for SyncConfig {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            enabled: false,
            remote_url: String::new(),
            branch: default_branch(),
            device_name: default_device_name(),
            sync_secrets: false,
            sync_peers_template: false,
            sync_desktop_prefs: true,
            sync_agents_md: true,
            auto_fetch_interval_mins: default_auto_fetch_mins(),
            auto_sync: true,
            conflict_policy: SyncConflictPolicy::LatestWins,
            proxy: default_proxy(),
        }
    }
}

fn default_device_name() -> String {
    std::env::var("HOSTNAME")
        .or_else(|_| std::env::var("COMPUTERNAME"))
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("zenpie-{}", std::env::consts::OS))
}

impl SyncConfig {
    /// 从 `<config>/sync.toml` 读取；不存在返回默认关闭配置。
    pub fn load(path: &Path) -> Result<Self, SyncError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(SyncError::Io(e.to_string())),
        };
        let cfg: Self = toml_edit::de::from_str(&text)
            .map_err(|e| SyncError::Invalid(format!("解析 {} 失败：{e}", path.display())))?;
        cfg.validate()?;
        Ok(cfg)
    }

    /// 原子保存为 TOML。
    pub fn save(&self, path: &Path) -> Result<(), SyncError> {
        self.validate()?;
        let text = toml_edit::ser::to_string_pretty(self)
            .map_err(|e| SyncError::Invalid(format!("序列化 sync.toml 失败：{e}")))?;
        atomic_write(path, text.as_bytes()).map_err(|e| SyncError::Io(e.to_string()))
    }

    /// 校验配置合法性（尤其禁止在 remote_url 中内联明文密码/PAT）。
    pub fn validate(&self) -> Result<(), SyncError> {
        if self.schema_version != SYNC_SCHEMA_VERSION {
            return Err(SyncError::Invalid(format!(
                "不支持的 sync.toml schema_version {}",
                self.schema_version
            )));
        }
        if self.branch.trim().is_empty() || self.branch.contains("..") || self.branch.contains(' ')
        {
            return Err(SyncError::Invalid(format!(
                "非法的同步分支名 `{}`",
                self.branch
            )));
        }
        let url = self.remote_url.trim();
        if (url.starts_with("http://") || url.starts_with("https://"))
            && let Some(after_scheme) = url.split_once("://").map(|(_, r)| r)
        {
            let authority = after_scheme.split('/').next().unwrap_or_default();
            if authority.contains('@') {
                return Err(SyncError::Invalid(
                    "仓库地址严禁内联用户名或访问令牌，请在同步设置中单独填写 Token（保存于 .zenpie/data/sync-git.token）".into(),
                ));
            }
        }
        Ok(())
    }
}

/// 通用远程仓库目标解析：兼容 `owner/repo`、任意 `https?://host/owner/repo(.git)` 或 `git@host:owner/repo(.git)`。
pub fn parse_repo_slug(raw: &str) -> Option<(String, String)> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let path_part = if let Some(rest) = trimmed.strip_prefix("ssh://") {
        rest.split_once('/')?.1
    } else if let Some(rest) = trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
    {
        rest.split_once('/')?.1
    } else if let Some((_, rhs)) = trimmed.split_once(':')
        && trimmed.contains('@')
        && !trimmed.contains("://")
    {
        rhs
    } else if !trimmed.contains("://") && !trimmed.contains('@') {
        trimmed
    } else {
        return None;
    };

    let clean = path_part.trim_matches('/');
    let mut parts = clean.split('/');
    let owner = parts.next()?.trim();
    let repo_raw = parts.next()?.trim();
    if parts.next().is_some() {
        return None;
    }
    let repo = repo_raw.strip_suffix(".git").unwrap_or(repo_raw);
    let valid_part = |s: &str, allow_dot_underscore: bool| {
        !s.is_empty()
            && s.len() <= 100
            && s != "."
            && s != ".."
            && !s.contains("..")
            && s.bytes().all(|b| {
                b.is_ascii_alphanumeric()
                    || b == b'-'
                    || (allow_dot_underscore && matches!(b, b'_' | b'.'))
            })
    };
    if valid_part(owner, false) && valid_part(repo, true) {
        Some((owner.to_string(), repo.to_string()))
    } else {
        None
    }
}

/// 将命名空间与仓库名组合为规范短标识 `owner/repo`。
pub fn format_repo_slug(owner: &str, repo: &str) -> Option<String> {
    let o = owner.trim();
    let r = repo.trim().strip_suffix(".git").unwrap_or(repo.trim());
    if o.is_empty() && r.is_empty() {
        return None;
    }
    if o.is_empty() {
        return parse_repo_slug(r).map(|(po, pr)| format!("{po}/{pr}"));
    }
    if r.is_empty() {
        return parse_repo_slug(o).map(|(po, pr)| format!("{po}/{pr}"));
    }
    parse_repo_slug(&format!("{o}/{r}")).map(|(po, pr)| format!("{po}/{pr}"))
}

/// 向后兼容旧版导出名（委托通用 [`parse_repo_slug`]，不含特定托管商硬编码）。
pub fn parse_github_owner_repo(raw: &str) -> Option<(String, String)> {
    parse_repo_slug(raw)
}

/// 向后兼容旧版导出名（委托通用 [`format_repo_slug`]，不含特定托管商硬编码）。
pub fn format_github_owner_repo(owner: &str, repo: &str) -> Option<String> {
    format_repo_slug(owner, repo)
}

/// 同步仓库根目录 `manifest.json`（docs/architecture/11-cross-device-sync.md）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncManifest {
    /// 格式版本（固定 1）。
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// 固定标识 `"zenpie-sync"`。
    #[serde(default = "default_manifest_format")]
    pub format: String,
    /// 开启 E2EE 时写入的 `SyncKey` 不可逆指纹（16 进制 16 字符）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_key_fingerprint: Option<String>,
    /// 最近推送设备名。
    #[serde(default)]
    pub last_device: String,
    /// 最近推送时间（Unix 秒）。
    #[serde(default)]
    pub updated_at: u64,
    /// 各受管相对路径最近一次内容实质变化时的 Unix 秒时间戳（仅内容哈希变化时刷新）。
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub file_updated_at: BTreeMap<String, u64>,
}

fn default_manifest_format() -> String {
    "zenpie-sync".into()
}

impl Default for SyncManifest {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            format: default_manifest_format(),
            sync_key_fingerprint: None,
            last_device: String::new(),
            updated_at: 0,
            file_updated_at: BTreeMap::new(),
        }
    }
}

/// 单文件三方状态判定（docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileStatus {
    /// `local == base && remote == base`
    Clean,
    /// `local == base && remote != base`
    RemoteAhead,
    /// `local != base && remote == base`
    LocalAhead,
    /// `local == remote && local != base`
    Converged,
    /// `local != base && remote != base && local != remote`
    Conflict,
}

/// 冲突裁决动作（docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConflictResolution {
    /// 保留本机版本，下次推送覆写远端。
    KeepLocal,
    /// 采纳远端版本，立即导入本机。
    AcceptRemote,
}

/// 一项待人工裁决的并发冲突记录。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ConflictEntry {
    /// 受管相对路径（如 `gateway/router.json`）。
    pub path: String,
    /// 基线 SHA-256（不存在为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_hash: Option<String>,
    /// 本机 SHA-256（不存在为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_hash: Option<String>,
    /// 远端 SHA-256（不存在为空）。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_hash: Option<String>,
    /// 本机内容摘要预览（已脱敏，不含密文解密明文）。
    #[serde(default)]
    pub local_preview: String,
    /// 远端内容摘要预览。
    #[serde(default)]
    pub remote_preview: String,
}

/// `~/.zenpie/state/sync-state.json` 本机基线账本（docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」一节）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncState {
    /// 格式版本（固定 1）。
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    /// 最近成功同步的提交哈希。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_commit: Option<String>,
    /// 最近成功同步的 Unix 秒时间戳。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_synced_at: Option<u64>,
    /// 最近一次 `fetch` 看到的远端提交哈希。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_remote_commit: Option<String>,
    /// 上次同步完成时各受管相对路径的规范内容 SHA-256。
    #[serde(default)]
    pub base_hashes: BTreeMap<String, String>,
    /// 最近一次在本机观测到的各受管相对路径规范内容 SHA-256（用于判定内容是否实质变更）。
    #[serde(default)]
    pub local_file_hashes: BTreeMap<String, String>,
    /// 各受管相对路径最近一次在本机发生内容变化时的 Unix 秒时间戳。
    #[serde(default)]
    pub local_file_updated_at: BTreeMap<String, u64>,
    /// 当前尚未人工裁决的冲突列表。
    #[serde(default)]
    pub pending_conflicts: Vec<ConflictEntry>,
    /// 用户逐项裁决但尚未最终推送/收敛的临时选择：`path -> resolution`。
    #[serde(default)]
    pub resolutions: BTreeMap<String, ConflictResolution>,
    /// 本机项目目录覆写映射（`project_slug -> local_path`，绝不回推污染远端，见 docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」一节）。
    #[serde(default)]
    pub local_path_overrides: BTreeMap<String, String>,
    /// 同步导入后待用户在「插件中心」走 Stage 2 确认的新插件清单（docs/architecture/11-cross-device-sync.md）。
    #[serde(default)]
    pub pending_install_plugins: Vec<String>,
    /// 同步导入时远端期望启用但本机尚未安装/信任的 `agent-active` 插件 ID（防止未确认前反向推送抹除远端配置）。
    #[serde(default)]
    pub pending_agent_active: Vec<String>,
    /// 同步导入后影响原生 Agent 的待同步列表（`PendingSync`，须走 `SyncPlan` Diff 审核，见 docs/architecture/11-cross-device-sync.md）。
    #[serde(default)]
    pub pending_sync_agents: Vec<String>,
}

impl Default for SyncState {
    fn default() -> Self {
        Self {
            schema_version: SYNC_SCHEMA_VERSION,
            last_synced_commit: None,
            last_synced_at: None,
            last_remote_commit: None,
            base_hashes: BTreeMap::new(),
            local_file_hashes: BTreeMap::new(),
            local_file_updated_at: BTreeMap::new(),
            pending_conflicts: Vec::new(),
            resolutions: BTreeMap::new(),
            local_path_overrides: BTreeMap::new(),
            pending_install_plugins: Vec::new(),
            pending_agent_active: Vec::new(),
            pending_sync_agents: Vec::new(),
        }
    }
}

impl SyncState {
    /// 分级自愈读取（坏文件自动隔离并重置为空基线）。
    pub fn load(path: &Path) -> Self {
        load_json_or_quarantine::<Self>(path).0
    }

    /// 原子保存规范 JSON。
    pub fn save(&self, path: &Path) -> Result<(), SyncError> {
        let val = serde_json::to_value(self).map_err(|e| SyncError::Invalid(e.to_string()))?;
        let bytes = canonical_json_bytes(&val);
        atomic_write(path, &bytes).map_err(|e| SyncError::Io(e.to_string()))
    }
}

/// 三方哈希比对结果。
#[derive(Debug, Clone, Default)]
pub struct ThreeWayPlan {
    /// 每个受管路径的状态分类。
    pub statuses: BTreeMap<String, FileStatus>,
    /// 仅远端领先、可安全拉取导入的路径。
    pub remote_ahead: Vec<String>,
    /// 仅本机领先、可安全推送的路径。
    pub local_ahead: Vec<String>,
    /// 两端改成了完全相同内容、可直接推进基线的路径。
    pub converged: Vec<String>,
    /// 两端并发改写且不一致的冲突项。
    pub conflicts: Vec<ConflictEntry>,
}

fn preview_bytes(bytes: Option<&Vec<u8>>) -> String {
    let Some(b) = bytes else {
        return "<已删除 / 不存在>".into();
    };
    let text = String::from_utf8_lossy(b);
    if text.len() <= 512 {
        text.into_owned()
    } else {
        let mut end = 512;
        while !text.is_char_boundary(end) && end > 0 {
            end -= 1;
        }
        format!("{}…（共 {} 字节）", &text[..end], b.len())
    }
}

/// 执行严格的 Base / Local / Remote 三方哈希比对（docs/architecture/11-cross-device-sync.md 的「冲突怎么处理」一节）。
///
/// - 忽略 `manifest.json`（元数据由每次提交自动生成）；
/// - 遵循 `resolutions`：若用户已显式裁决某冲突项为 `KeepLocal` 或 `AcceptRemote`，自动转化为对应方向的变更。
pub fn compute_three_way(
    base_hashes: &BTreeMap<String, String>,
    local_files: &BTreeMap<String, Vec<u8>>,
    remote_files: &BTreeMap<String, Vec<u8>>,
    resolutions: &BTreeMap<String, ConflictResolution>,
) -> ThreeWayPlan {
    let mut all_paths: BTreeSet<String> = BTreeSet::new();
    all_paths.extend(base_hashes.keys().cloned());
    all_paths.extend(local_files.keys().cloned());
    all_paths.extend(remote_files.keys().cloned());
    all_paths.remove("manifest.json");

    let mut plan = ThreeWayPlan::default();
    for path in all_paths {
        let base_h = base_hashes.get(&path).cloned();
        let local_h = local_files.get(&path).map(|b| sha256_hex(b));
        let remote_h = remote_files.get(&path).map(|b| sha256_hex(b));

        let status = if local_h == base_h && remote_h == base_h {
            FileStatus::Clean
        } else if local_h == base_h && remote_h != base_h {
            FileStatus::RemoteAhead
        } else if local_h != base_h && remote_h == base_h {
            FileStatus::LocalAhead
        } else if local_h == remote_h {
            FileStatus::Converged
        } else {
            // 命中三方并发冲突：检查是否已有用户逐项裁决
            match resolutions.get(&path) {
                Some(ConflictResolution::KeepLocal) => FileStatus::LocalAhead,
                Some(ConflictResolution::AcceptRemote) => FileStatus::RemoteAhead,
                None => FileStatus::Conflict,
            }
        };

        plan.statuses.insert(path.clone(), status);
        match status {
            FileStatus::Clean => {}
            FileStatus::RemoteAhead => plan.remote_ahead.push(path),
            FileStatus::LocalAhead => plan.local_ahead.push(path),
            FileStatus::Converged => plan.converged.push(path),
            FileStatus::Conflict => {
                let is_secret = path.starts_with("secrets/");
                plan.conflicts.push(ConflictEntry {
                    path: path.clone(),
                    base_hash: base_h,
                    local_hash: local_h,
                    remote_hash: remote_h,
                    local_preview: if is_secret {
                        "<已加密凭据信封（不展示明文）>".into()
                    } else {
                        preview_bytes(local_files.get(&path))
                    },
                    remote_preview: if is_secret {
                        "<已加密凭据信封（不展示明文）>".into()
                    } else {
                        preview_bytes(remote_files.get(&path))
                    },
                });
            }
        }
    }
    plan
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn three_way_detects_all_five_states_and_honors_resolutions() {
        let v0 = b"{\"v\":0}\n".to_vec();
        let v1_local = b"{\"v\":1}\n".to_vec();
        let v2_remote = b"{\"v\":2}\n".to_vec();
        let v_same = b"{\"v\":9}\n".to_vec();

        let mut base = BTreeMap::new();
        for k in ["a", "b", "c", "d", "e"] {
            base.insert(k.to_string(), sha256_hex(&v0));
        }

        let mut local = BTreeMap::new();
        local.insert("a".into(), v0.clone()); // Clean
        local.insert("b".into(), v0.clone()); // RemoteAhead
        local.insert("c".into(), v1_local.clone()); // LocalAhead
        local.insert("d".into(), v_same.clone()); // Converged
        local.insert("e".into(), v1_local.clone()); // Conflict

        let mut remote = BTreeMap::new();
        remote.insert("a".into(), v0.clone());
        remote.insert("b".into(), v2_remote.clone());
        remote.insert("c".into(), v0.clone());
        remote.insert("d".into(), v_same);
        remote.insert("e".into(), v2_remote);

        let plan = compute_three_way(&base, &local, &remote, &BTreeMap::new());
        assert_eq!(plan.statuses["a"], FileStatus::Clean);
        assert_eq!(plan.remote_ahead, vec!["b"]);
        assert_eq!(plan.local_ahead, vec!["c"]);
        assert_eq!(plan.converged, vec!["d"]);
        assert_eq!(plan.conflicts.len(), 1);
        assert_eq!(plan.conflicts[0].path, "e");

        // 逐项裁决 KeepLocal 后转为 LocalAhead
        let mut res = BTreeMap::new();
        res.insert("e".into(), ConflictResolution::KeepLocal);
        let plan2 = compute_three_way(&base, &local, &remote, &res);
        assert!(plan2.conflicts.is_empty());
        assert!(plan2.local_ahead.iter().any(|i| i == "e"));
    }

    #[test]
    fn sync_config_rejects_inline_credentials_in_url() {
        let cfg = SyncConfig {
            remote_url: "https://user:ghp_secret@github.com/alice/sync.git".into(),
            ..SyncConfig::default()
        };
        assert!(cfg.validate().is_err());
        let ok_ssh = SyncConfig {
            remote_url: "git@github.com:alice/sync.git".into(),
            ..SyncConfig::default()
        };
        assert!(ok_ssh.validate().is_ok());
        assert!(ok_ssh.auto_sync);
        assert_eq!(ok_ssh.conflict_policy, SyncConflictPolicy::LatestWins);

        // 兼容旧版未含 auto_sync / conflict_policy 的 sync.toml
        let legacy: SyncConfig =
            toml_edit::de::from_str("schema_version = 1\nenabled = true\n").expect("legacy toml");
        assert!(legacy.auto_sync);
        assert_eq!(legacy.conflict_policy, SyncConflictPolicy::LatestWins);
    }
}
