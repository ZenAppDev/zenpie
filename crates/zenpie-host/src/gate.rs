//! Stage 2：权限、哈希、策略与独占基数守门（03-plugin-abi.md 的「加载器的七个阶段」、「槽位与跨插件调用」与「插件包与清单」三节）。
//!
//! 输入是 Stage 0/1 已经扫过、算好摘要的插件，输出是每个插件「能不能进 Stage 3」的判定。
//! 本阶段仍然**不执行任何插件代码**，全部判定只依赖清单、摘要、持久化启用配置与信任账本。
//!
//! 版本兼容矩阵（`schema_version` / `abi_version` / `decl_version`）与宿主策略
//! （`--allow-dylib-plugins`）只看单份清单就能判定，已经在 [`Manifest::validate`] 里拦掉。
//! 本阶段补上需要「跨插件」或「跨时间」信息才能判定的部分：
//!
//! 1. 同一个 id 出现在多个目录（例如安装目录被手工复制）；
//! 2. `min_host_version`；
//! 3. 独占槽位的启用冲突（「槽位与跨插件调用」一节的 `exclusive_slot_conflict`）；
//! 4. 信任账本比对（ADR-0013：首次安装、哈希变化、来源变化、能力扩张、升级为 `rust-dylib`）。

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::{Capabilities, Cardinality, Manifest, PluginKind, Slot};

/// Stage 2 的一个输入：Stage 0/1 已经通过的插件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    /// 已通过静态校验的清单。
    pub manifest: Manifest,
    /// Stage 1 的联合 SHA-256（[`crate::digest_dir`]）。
    pub sha256: String,
    /// 安装来源：仓库 URL + Release Tag，或 `--dev` 目录。
    ///
    /// 取自宿主自己的安装记录，**不是**清单里插件自述的 `repository`。
    pub source: String,
}

impl Candidate {
    /// 插件 id。
    pub fn id(&self) -> &str {
        &self.manifest.id
    }
}

/// 信任账本中的一条确认快照（ADR-0013 的 `(id, version, source, sha256, kind, capabilities)`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustRecord {
    /// 插件 id。
    pub id: String,
    /// 确认时的版本号。
    pub version: String,
    /// 确认时的安装来源。
    pub source: String,
    /// 确认时的联合 SHA-256。
    pub sha256: String,
    /// 确认时的插件形态。
    pub kind: PluginKind,
    /// 确认时的权限声明。
    #[serde(default)]
    pub capabilities: Capabilities,
}

impl TrustRecord {
    /// 以候选插件当前的状态生成快照。
    pub fn of(candidate: &Candidate) -> Self {
        Self {
            id: candidate.manifest.id.clone(),
            version: candidate.manifest.version.clone(),
            source: candidate.source.clone(),
            sha256: candidate.sha256.clone(),
            kind: candidate.manifest.kind,
            capabilities: candidate.manifest.capabilities.clone(),
        }
    }
}

/// 本地信任账本：用户经原生对话框或 `zenpie plugins confirm` 放行过的插件快照。
///
/// 持久化格式是 TOML（[`TrustLedger::to_toml`]），落盘的原子写由调用方负责。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrustLedger {
    #[serde(default)]
    plugins: BTreeMap<String, TrustRecord>,
}

impl TrustLedger {
    /// 空账本。
    pub fn new() -> Self {
        Self::default()
    }

    /// 查询某个插件的确认快照。
    pub fn get(&self, id: &str) -> Option<&TrustRecord> {
        self.plugins.get(id)
    }

    /// 用户放行后写入（或覆盖）快照。
    pub fn confirm(&mut self, candidate: &Candidate) {
        self.plugins
            .insert(candidate.manifest.id.clone(), TrustRecord::of(candidate));
    }

    /// 还原一条既有快照（回滚到上一版本时，恢复当时用户确认过的记录）。
    pub fn restore(&mut self, record: TrustRecord) {
        self.plugins.insert(record.id.clone(), record);
    }

    /// 撤销信任（卸载或用户手动收回）。
    pub fn revoke(&mut self, id: &str) -> Option<TrustRecord> {
        self.plugins.remove(id)
    }

    /// 比对候选插件与确认快照，返回全部需要重新确认的原因；为空表示可以直接放行。
    ///
    /// 原因会**全部列出**而不是遇到第一条就返回：确认对话框需要一次性告诉用户变了什么。
    pub fn evaluate(&self, candidate: &Candidate) -> Vec<PendingReason> {
        let Some(trusted) = self.plugins.get(candidate.id()) else {
            return vec![PendingReason::FirstInstall];
        };
        let mut reasons = Vec::new();
        if trusted.sha256 != candidate.sha256 {
            reasons.push(PendingReason::HashChanged {
                trusted: trusted.sha256.clone(),
                actual: candidate.sha256.clone(),
            });
        }
        if trusted.source != candidate.source {
            reasons.push(PendingReason::SourceChanged {
                trusted: trusted.source.clone(),
                actual: candidate.source.clone(),
            });
        }
        if !trusted.kind.is_dylib() && candidate.manifest.kind.is_dylib() {
            reasons.push(PendingReason::KindEscalated { from: trusted.kind });
        }
        let added = CapabilityDelta::added(&trusted.capabilities, &candidate.manifest.capabilities);
        if !added.is_empty() {
            reasons.push(PendingReason::CapabilitiesExpanded(added));
        }
        reasons
    }

    /// 从 TOML 文本读取账本。
    pub fn from_toml(text: &str) -> Result<Self, String> {
        toml_edit::de::from_str(text).map_err(|e| e.to_string())
    }

    /// 序列化为 TOML 文本。
    pub fn to_toml(&self) -> Result<String, String> {
        toml_edit::ser::to_string_pretty(self).map_err(|e| e.to_string())
    }
}

/// 需要用户重新确认的原因（ADR-0013）。
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum PendingReason {
    /// 账本里没有这个插件。
    FirstInstall,
    /// 联合 SHA-256 与确认时不同。
    HashChanged {
        /// 确认时的摘要。
        trusted: String,
        /// 当前摘要。
        actual: String,
    },
    /// 安装来源与确认时不同。
    SourceChanged {
        /// 确认时的来源。
        trusted: String,
        /// 当前来源。
        actual: String,
    },
    /// 形态升级为 `rust-dylib`（获得原生代码执行能力）。
    KindEscalated {
        /// 确认时的形态。
        from: PluginKind,
    },
    /// 权限范围扩大，只列出**新增**的部分。
    CapabilitiesExpanded(CapabilityDelta),
}

/// 相对确认快照新增的权限。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct CapabilityDelta {
    /// 新增的 HTTP(S) 主机。
    pub http_allow_hosts: Vec<String>,
    /// 新允许 provider 访问 RFC1918 私网与 IPv6 ULA（含 DNS 解析结果）。
    pub allow_private_network: bool,
    /// 新允许 MCP 插件访问回环 HTTP 端点。
    pub allow_local_http: bool,
    /// 新允许 MCP 插件启动 stdio MCP 进程。
    pub mcp_stdio: bool,
    /// 新增的总线槽位。
    pub use_slots: Vec<Slot>,
    /// 新开启了隔离存储。
    pub storage: bool,
    /// 新增的只读探测路径。
    pub agent_paths: Vec<String>,
    /// 新增的 provider 本机凭据导入路径。
    pub local_import_paths: Vec<String>,
    /// 新增的可探测二进制。
    pub probe_binaries: Vec<String>,
    /// 新允许宿主为该 Agent 安装受管 Shell 包装函数。
    pub shell_wrapper: bool,
}

impl CapabilityDelta {
    /// 计算 `actual` 相对 `trusted` 新增的权限；收窄的部分不计入。
    pub fn added(trusted: &Capabilities, actual: &Capabilities) -> Self {
        fn new_items<T: Ord + Clone>(old: &[T], new: &[T]) -> Vec<T> {
            let old: BTreeSet<&T> = old.iter().collect();
            let fresh: BTreeSet<&T> = new.iter().filter(|x| !old.contains(x)).collect();
            fresh.into_iter().cloned().collect()
        }
        Self {
            http_allow_hosts: new_items(&trusted.http_allow_hosts, &actual.http_allow_hosts),
            allow_private_network: actual.allow_private_network && !trusted.allow_private_network,
            allow_local_http: actual.allow_local_http && !trusted.allow_local_http,
            mcp_stdio: actual.mcp_stdio && !trusted.mcp_stdio,
            use_slots: new_items(&trusted.use_slots, &actual.use_slots),
            storage: actual.storage && !trusted.storage,
            agent_paths: new_items(&trusted.agent_paths, &actual.agent_paths),
            local_import_paths: new_items(&trusted.local_import_paths, &actual.local_import_paths),
            probe_binaries: new_items(&trusted.probe_binaries, &actual.probe_binaries),
            shell_wrapper: actual.shell_wrapper && !trusted.shell_wrapper,
        }
    }

    /// 是否没有任何新增。
    pub fn is_empty(&self) -> bool {
        self.http_allow_hosts.is_empty()
            && !self.allow_private_network
            && !self.allow_local_http
            && !self.mcp_stdio
            && self.use_slots.is_empty()
            && !self.storage
            && self.agent_paths.is_empty()
            && self.local_import_paths.is_empty()
            && self.probe_binaries.is_empty()
            && !self.shell_wrapper
    }
}

/// 宿主版本号，只比较 `MAJOR.MINOR.PATCH` 核心段。
///
/// `-pre` / `+build` 后缀会被忽略：`min_host_version` 只用来挡掉明显过旧的宿主，
/// 不承担预发布版之间的精细排序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    /// 主版本。
    pub major: u64,
    /// 次版本。
    pub minor: u64,
    /// 修订号。
    pub patch: u64,
}

impl Version {
    /// 构造版本号。
    pub const fn new(major: u64, minor: u64, patch: u64) -> Self {
        Self {
            major,
            minor,
            patch,
        }
    }
}

/// 版本号格式不合法。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("`{0}` 不是合法的版本号")]
pub struct InvalidVersion(pub String);

impl FromStr for Version {
    type Err = InvalidVersion;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let invalid = || InvalidVersion(s.to_string());
        let core = s.split(['-', '+']).next().unwrap_or_default();
        let parts: Vec<&str> = core.split('.').collect();
        if parts.len() > 3 {
            return Err(invalid());
        }
        let mut nums = [0u64; 3];
        for (slot, part) in nums.iter_mut().zip(&parts) {
            if part.is_empty() || !part.bytes().all(|b| b.is_ascii_digit()) {
                return Err(invalid());
            }
            *slot = part.parse().map_err(|_| invalid())?;
        }
        Ok(Self::new(nums[0], nums[1], nums[2]))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// Stage 2 拒绝的原因。被拒绝的插件保持未激活，不影响其它插件。
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum GateRejection {
    /// 同一个 id 出现在多个目录，无法判断哪个才是用户要的，全部拒绝。
    #[error("插件 id 在多个目录中重复出现")]
    DuplicatePluginId,
    /// 宿主版本低于插件要求。
    #[error("需要宿主版本 >= {required}，当前是 {actual}")]
    HostTooOld {
        /// 插件要求的最低版本。
        required: Version,
        /// 当前宿主版本。
        actual: Version,
    },
    /// `min_host_version` 写法不合法。
    #[error("min_host_version `{value}` 不是合法的版本号")]
    InvalidMinHostVersion {
        /// 原始写法。
        value: String,
    },
    /// 同一独占槽位有多个启用插件（03-plugin-abi.md 的「槽位与跨插件调用」一节），需要用户显式指定唯一生效项。
    #[error("独占槽位 `{}` 同时启用了多个插件：{}", .slot.as_str(), .plugins.join("、"))]
    ExclusiveSlotConflict {
        /// 冲突的槽位。
        slot: Slot,
        /// 在该槽位上同时启用的全部插件 id（已排序）。
        plugins: Vec<String>,
    },
}

impl GateRejection {
    /// 稳定的机器可读错误码，供插件中心与 CLI 展示和匹配。
    pub const fn code(&self) -> &'static str {
        match self {
            GateRejection::DuplicatePluginId => "duplicate_plugin_id",
            GateRejection::HostTooOld { .. } => "host_too_old",
            GateRejection::InvalidMinHostVersion { .. } => "invalid_min_host_version",
            GateRejection::ExclusiveSlotConflict { .. } => "exclusive_slot_conflict",
        }
    }
}

/// 单个插件的 Stage 2 判定。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GateOutcome {
    /// 已启用且已被信任，可以进入 Stage 3。
    Ready,
    /// 已安装但未启用；信任比对推迟到用户启用时再做。
    Inactive,
    /// 已启用，但需要用户重新确认后才能执行。
    PendingConfirmation(Vec<PendingReason>),
    /// 被拒绝，保持未激活。
    Rejected(GateRejection),
}

impl GateOutcome {
    /// 是否可以进入 Stage 3。
    pub fn is_ready(&self) -> bool {
        matches!(self, GateOutcome::Ready)
    }
}

/// 报告中的一项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateEntry {
    /// 插件 id。
    pub id: String,
    /// 判定结果。
    pub outcome: GateOutcome,
}

/// 一次 Stage 2 的完整报告。
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GateReport {
    /// 与输入的候选插件一一对应、顺序一致。
    pub entries: Vec<GateEntry>,
    /// 启用配置里有、但磁盘上没装的插件 id（已排序），用于提示用户清理配置。
    pub missing_active: Vec<String>,
}

impl GateReport {
    /// 查询某个插件的判定（同 id 重复时返回第一项，它们的判定相同）。
    pub fn outcome(&self, id: &str) -> Option<&GateOutcome> {
        self.entries.iter().find(|e| e.id == id).map(|e| &e.outcome)
    }

    /// 可以进入 Stage 3 的插件 id。
    pub fn ready_ids(&self) -> impl Iterator<Item = &str> {
        self.entries
            .iter()
            .filter(|e| e.outcome.is_ready())
            .map(|e| e.id.as_str())
    }
}

/// 执行 Stage 2。
///
/// - `active`：持久化启用配置中标记为 `active` 的插件 id；
/// - `ledger`：本地信任账本；
/// - `host_version`：当前宿主版本，用于 `min_host_version`。
///
/// 判定优先级：同 id 重复 > 宿主版本 > 未启用 > 独占冲突 > 待确认 > 就绪。
/// 独占冲突按启用配置**字面**判定：只要同一独占槽位启用了多个插件（不论它们各自是否还有别的问题），
/// 就全部拒绝，由用户显式指定唯一生效项，避免宿主替用户做选择。
pub fn gate(
    candidates: &[Candidate],
    active: &BTreeSet<String>,
    ledger: &TrustLedger,
    host_version: Version,
) -> GateReport {
    let mut id_count: BTreeMap<&str, usize> = BTreeMap::new();
    for candidate in candidates {
        *id_count.entry(candidate.id()).or_default() += 1;
    }

    // 同一插件在同一独占槽位声明多个模块也只算一次。
    let mut claims: BTreeMap<Slot, BTreeSet<&str>> = BTreeMap::new();
    for candidate in candidates {
        let id = candidate.id();
        if !active.contains(id) || id_count.get(id).copied() != Some(1) {
            continue;
        }
        for module in &candidate.manifest.modules {
            if module.slot.cardinality() == Cardinality::Exclusive {
                claims.entry(module.slot).or_default().insert(id);
            }
        }
    }
    let conflicts: BTreeMap<Slot, Vec<String>> = claims
        .into_iter()
        .filter(|(_, ids)| ids.len() > 1)
        .map(|(slot, ids)| (slot, ids.into_iter().map(str::to_string).collect()))
        .collect();

    let entries = candidates
        .iter()
        .map(|candidate| GateEntry {
            id: candidate.id().to_string(),
            outcome: decide(
                candidate,
                &id_count,
                &conflicts,
                active,
                ledger,
                host_version,
            ),
        })
        .collect();

    let installed: BTreeSet<&str> = candidates.iter().map(Candidate::id).collect();
    let missing_active = active
        .iter()
        .filter(|id| !installed.contains(id.as_str()))
        .cloned()
        .collect();

    GateReport {
        entries,
        missing_active,
    }
}

fn decide(
    candidate: &Candidate,
    id_count: &BTreeMap<&str, usize>,
    conflicts: &BTreeMap<Slot, Vec<String>>,
    active: &BTreeSet<String>,
    ledger: &TrustLedger,
    host_version: Version,
) -> GateOutcome {
    let id = candidate.id();
    if id_count.get(id).copied().unwrap_or_default() > 1 {
        return GateOutcome::Rejected(GateRejection::DuplicatePluginId);
    }
    if let Some(min) = &candidate.manifest.min_host_version {
        match min.parse::<Version>() {
            Err(_) => {
                return GateOutcome::Rejected(GateRejection::InvalidMinHostVersion {
                    value: min.clone(),
                });
            }
            Ok(required) if required > host_version => {
                return GateOutcome::Rejected(GateRejection::HostTooOld {
                    required,
                    actual: host_version,
                });
            }
            Ok(_) => {}
        }
    }
    if !active.contains(id) {
        return GateOutcome::Inactive;
    }
    if let Some((slot, plugins)) = conflicts
        .iter()
        .find(|(_, plugins)| plugins.iter().any(|p| p == id))
    {
        return GateOutcome::Rejected(GateRejection::ExclusiveSlotConflict {
            slot: *slot,
            plugins: plugins.clone(),
        });
    }
    let reasons = ledger.evaluate(candidate);
    if reasons.is_empty() {
        GateOutcome::Ready
    } else {
        GateOutcome::PendingConfirmation(reasons)
    }
}
