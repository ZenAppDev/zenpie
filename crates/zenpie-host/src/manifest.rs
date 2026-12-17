//! `plugin.toml` 清单结构（字段与校验规则以本文件为准，见 03-plugin-abi.md 的「插件包与清单」一节）。
//!
//! 字段名与线上形态就是清单格式：这里改一个名字就是改清单格式，
//! 会让已发布的插件全部装不上。

use serde::{Deserialize, Serialize};

use crate::{Cardinality, ManifestError, Slot};

/// 插件形态（03-plugin-abi.md 的「三种插件形态」一节）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PluginKind {
    /// 纯声明包（无代码）。
    Declarative,
    /// Core WebAssembly 插件（`wasm32-unknown-unknown` + `wasmi`）。
    Wasm,
    /// 纯 Rust 稳定 ABI 动态库。
    RustDylib,
}

impl PluginKind {
    /// 线上形态的固定 `kebab-case` 字符串（与 `#[serde(rename_all = "kebab-case")]` 完全一致）。
    pub const fn as_str(self) -> &'static str {
        match self {
            PluginKind::Declarative => "declarative",
            PluginKind::Wasm => "wasm",
            PluginKind::RustDylib => "rust-dylib",
        }
    }

    /// 该形态对应的产物文件名；`declarative` 没有单一产物。
    pub const fn entry_name(self) -> Option<&'static str> {
        match self {
            PluginKind::Declarative => None,
            PluginKind::Wasm => Some("plugin.wasm"),
            PluginKind::RustDylib => Some("plugin.dylib"),
        }
    }

    /// 动态库形态是否被当前宿主策略允许（03-plugin-abi.md 的「加载器的七个阶段」一节：准入阶段的 `--allow-dylib-plugins`）。
    pub const fn is_dylib(self) -> bool {
        matches!(self, PluginKind::RustDylib)
    }
}

/// 激活时机。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activation {
    /// 随宿主即刻实例化。
    Eager,
    /// 首次命中才实例化。
    Lazy,
}

/// 导航槽位：只有独占槽位能进「能力中心」主侧边栏。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NavSlot {
    /// 进「能力中心」。
    Capability,
    /// 不进侧边栏（多例插件一律走这里）。
    None,
}

/// 声明式界面的页面声明（清单的 `[ui]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ui {
    /// 导航槽位。
    pub nav_slot: NavSlot,
    /// 页面模板，取值与 `zenpie-decl` 的 `PageLayout` 一致。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout: Option<String>,
    /// 侧边栏与页面标题。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// 图标文件名，默认 `icon.svg`。
    #[serde(default = "default_icon")]
    pub icon: String,
}

fn default_icon() -> String {
    "icon.svg".to_string()
}

/// 模块声明（`[[modules]]`）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleDecl {
    /// 槽位。
    pub slot: Slot,
    /// 模块名，同一插件内唯一。
    pub name: String,
    /// 基数，必须等于槽位内置约束。
    pub cardinality: Cardinality,
}

/// 最小权限声明（清单的 `[capabilities]`）。
///
/// 全部字段默认空/`false`：**未声明即拒绝**，这是权限模型的核心。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Capabilities {
    /// 主机白名单，只写主机名；普通插件仅 HTTPS，provider 可访问 HTTP。
    pub http_allow_hosts: Vec<String>,
    /// 是否允许 provider 访问 RFC1918 私网与 IPv6 ULA（含 DNS 解析结果）。
    pub allow_private_network: bool,
    /// 是否允许 MCP 插件访问用户明确授权的回环 HTTP 端点。
    pub allow_local_http: bool,
    /// 是否允许 MCP 插件经宿主启动用户配置的 stdio MCP 进程。
    pub mcp_stdio: bool,
    /// 可经能力总线调用的槽位。
    pub use_slots: Vec<Slot>,
    /// 是否开放 `data/` 隔离 KV。
    pub storage: bool,
    /// 本地只读探测路径白名单（仅 `skills` / `agent` 可用）。
    pub agent_paths: Vec<String>,
    /// Provider 本机凭据导入路径白名单；运行时 descriptor 只能引用其中已确认的路径。
    pub local_import_paths: Vec<String>,
    /// 允许探测版本的 CLI 二进制名（仅本地槽位可用）。
    pub probe_binaries: Vec<String>,
    /// 是否允许宿主为该 Agent 的命令行工具安装/移除受管 Shell 包装函数（仅 `agent` 槽位可用）。
    #[serde(default)]
    pub shell_wrapper: bool,
}

impl Capabilities {
    /// 该声明是否为空（用于判断「权限是否扩张」）。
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

/// 插件自声明资源期望（清单的 `[limits]`），受宿主硬上限钳制。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Limits {
    /// 期望内存上限（MiB）。
    pub max_memory_mb: Option<u32>,
    /// 单次调用超时（毫秒）。
    pub call_timeout_ms: Option<u32>,
    /// 闲置回收时间（秒）。
    pub idle_reclaim_secs: Option<u32>,
}

/// 一份完整的 `plugin.toml`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    /// 清单格式版本，当前固定 `1`。
    pub schema_version: u32,
    /// 全局唯一插件标识。
    pub id: String,
    /// 展示名称。
    pub name: String,
    /// 语义化版本号。
    pub version: String,
    /// 兼容的 `zenpie-abi` 主次版本。
    pub abi_version: String,
    /// 声明式 UI 协议版本；无 UI 可省略。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decl_version: Option<String>,
    /// 插件形态。
    pub kind: PluginKind,
    /// 激活时机。
    pub activation: Activation,
    /// 来源 GitHub 仓库地址。
    pub repository: String,
    /// 一句话说明。
    pub description: String,
    /// SPDX 许可证标识。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
    /// 最低宿主版本。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_host_version: Option<String>,
    /// 该插件改名取代的旧插件 ID 列表（供 `registry.json` 与宿主提示迁移）。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub replaces: Vec<String>,
    /// 模块声明，至少 1 项。
    #[serde(default = "Vec::new")]
    pub modules: Vec<ModuleDecl>,
    /// 声明式界面。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui: Option<Ui>,
    /// 最小权限声明。
    #[serde(default)]
    pub capabilities: Capabilities,
    /// 资源期望。
    #[serde(default)]
    pub limits: Limits,
}

/// 插件 id 的合法字符集：`^[a-z0-9][a-z0-9-]{1,62}$`。
pub(crate) fn valid_id(id: &str) -> bool {
    let bytes = id.as_bytes();
    match bytes {
        [] => false,
        _ => {
            let len_ok = (2..=63).contains(&bytes.len());
            let head_ok = bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit();
            let rest_ok = bytes[1..]
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-');
            len_ok && head_ok && rest_ok
        }
    }
}

/// 主机名是否合法：只允许域名/IP 字面量，不允许 scheme、端口、路径。
pub use zenpie_x::is_valid_allow_host as valid_allow_host;

impl Manifest {
    /// 从 TOML 文本解析。
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        toml_edit::de::from_str(text).map_err(|e| ManifestError::Toml(e.to_string()))
    }

    /// 跑 Stage 0/1 的全部静态校验。
    ///
    /// `host` 提供宿主侧策略，便于测试与远端无头实例分别验证。
    pub fn validate(&self, host: &HostPolicy) -> Result<(), ManifestError> {
        if self.schema_version != crate::SCHEMA_VERSION {
            return Err(ManifestError::UnsupportedSchemaVersion {
                actual: self.schema_version,
                expected: crate::SCHEMA_VERSION,
            });
        }
        if !version_supported(&self.abi_version, crate::SUPPORTED_ABI_VERSIONS) {
            return Err(ManifestError::IncompatibleAbiVersion {
                actual: self.abi_version.clone(),
                expected: crate::SUPPORTED_ABI_VERSIONS.join(" / "),
            });
        }
        if let Some(decl) = &self.decl_version
            && !version_supported(decl, crate::SUPPORTED_DECL_VERSIONS)
        {
            return Err(ManifestError::IncompatibleDeclVersion {
                actual: decl.clone(),
                expected: crate::SUPPORTED_DECL_VERSIONS.join(" / "),
            });
        }
        if !valid_id(&self.id) {
            return Err(ManifestError::InvalidId {
                actual: self.id.clone(),
                reason: "只允许小写字母、数字与连字符，且以字母或数字开头".to_string(),
            });
        }
        for old_id in &self.replaces {
            if !valid_id(old_id) || old_id == &self.id {
                return Err(ManifestError::InvalidField {
                    field: "replaces".to_string(),
                    reason: format!("无效的替代目标插件 id `{old_id}`"),
                });
            }
        }
        if self.name.is_empty() || self.name.chars().count() > 64 {
            return Err(ManifestError::InvalidField {
                field: "name".to_string(),
                reason: "长度必须在 1–64 字符之间".to_string(),
            });
        }
        if self.description.is_empty() || self.description.chars().count() > 200 {
            return Err(ManifestError::InvalidField {
                field: "description".to_string(),
                reason: "长度必须在 1–200 字符之间".to_string(),
            });
        }
        if !self.repository.starts_with("https://") {
            return Err(ManifestError::InvalidRepository {
                actual: self.repository.clone(),
            });
        }
        if self.modules.is_empty() {
            return Err(ManifestError::NoModules);
        }

        let mut seen = std::collections::BTreeSet::new();
        for module in &self.modules {
            if !seen.insert(module.name.as_str()) {
                return Err(ManifestError::DuplicateModuleName {
                    name: module.name.clone(),
                });
            }
            let expected = module.slot.cardinality();
            if module.cardinality != expected {
                return Err(ManifestError::CardinalityMismatch {
                    slot: module.slot.as_str().to_string(),
                    expected,
                    actual: module.cardinality,
                });
            }
        }

        self.validate_ui()?;
        self.validate_capabilities()?;
        self.validate_limits(host)?;
        Ok(())
    }

    fn validate_ui(&self) -> Result<(), ManifestError> {
        let Some(ui) = &self.ui else {
            return Ok(());
        };
        if ui.nav_slot == NavSlot::Capability {
            // 只有独占槽位能进「能力中心」（02-layout.md 的「侧栏不随插件数量变长」一节）。
            let all_exclusive = self
                .modules
                .iter()
                .all(|m| m.slot.cardinality() == Cardinality::Exclusive);
            if !all_exclusive {
                return Err(ManifestError::InvalidNavSlot {
                    slot: self
                        .modules
                        .first()
                        .map_or("unknown", |m| m.slot.as_str())
                        .to_string(),
                });
            }
            if ui.layout.is_none() {
                return Err(ManifestError::InvalidField {
                    field: "ui.layout".to_string(),
                    reason: "进能力中心的插件必须声明页面模板".to_string(),
                });
            }
        }
        Ok(())
    }

    fn validate_capabilities(&self) -> Result<(), ManifestError> {
        let local_only = [Slot::Skills, Slot::Agent];
        let slots: Vec<Slot> = self.modules.iter().map(|m| m.slot).collect();
        let has_local_slot = slots.iter().any(|s| local_only.contains(s));

        for host in &self.capabilities.http_allow_hosts {
            if !valid_allow_host(host) {
                return Err(ManifestError::InvalidAllowHost { host: host.clone() });
            }
        }

        if self.capabilities.allow_private_network
            && let Some(slot) = slots.iter().find(|s| **s != Slot::Provider)
        {
            return Err(ManifestError::CapabilityNotAllowedForSlot {
                capability: "allow_private_network".to_string(),
                slot: slot.as_str().to_string(),
                allowed: vec![Slot::Provider.as_str().to_string()],
            });
        }

        for (enabled, capability) in [
            (self.capabilities.allow_local_http, "allow_local_http"),
            (self.capabilities.mcp_stdio, "mcp_stdio"),
        ] {
            if enabled && let Some(slot) = slots.iter().find(|s| **s != Slot::Mcp) {
                return Err(ManifestError::CapabilityNotAllowedForSlot {
                    capability: capability.to_string(),
                    slot: slot.as_str().to_string(),
                    allowed: vec![Slot::Mcp.as_str().to_string()],
                });
            }
        }

        if !self.capabilities.local_import_paths.is_empty()
            && let Some(slot) = slots.iter().find(|s| **s != Slot::Provider)
        {
            return Err(ManifestError::CapabilityNotAllowedForSlot {
                capability: "local_import_paths".to_string(),
                slot: slot.as_str().to_string(),
                allowed: vec![Slot::Provider.as_str().to_string()],
            });
        }

        if self.capabilities.shell_wrapper
            && let Some(slot) = slots.iter().find(|s| **s != Slot::Agent)
        {
            return Err(ManifestError::CapabilityNotAllowedForSlot {
                capability: "shell_wrapper".to_string(),
                slot: slot.as_str().to_string(),
                allowed: vec![Slot::Agent.as_str().to_string()],
            });
        }

        if !has_local_slot {
            if !self.capabilities.agent_paths.is_empty() {
                return Err(ManifestError::CapabilityNotAllowedForSlot {
                    capability: "agent_paths".to_string(),
                    slot: slots.first().map_or("unknown", |s| s.as_str()).to_string(),
                    allowed: local_only.iter().map(|s| s.as_str().to_string()).collect(),
                });
            }
            if !self.capabilities.probe_binaries.is_empty() {
                return Err(ManifestError::CapabilityNotAllowedForSlot {
                    capability: "probe_binaries".to_string(),
                    slot: slots.first().map_or("unknown", |s| s.as_str()).to_string(),
                    allowed: local_only.iter().map(|s| s.as_str().to_string()).collect(),
                });
            }
        }

        let has_skills_slot = slots.contains(&Slot::Skills);
        for path in &self.capabilities.agent_paths {
            if path.starts_with("$ZENPIE_SKILLS/") {
                if !has_skills_slot {
                    return Err(ManifestError::CapabilityNotAllowedForSlot {
                        capability: "agent_paths($ZENPIE_SKILLS/)".to_string(),
                        slot: slots.first().map_or("unknown", |s| s.as_str()).to_string(),
                        allowed: vec![Slot::Skills.as_str().to_string()],
                    });
                }
            } else {
                let known = ["$HOME/", "~/", "$CONFIG_DIR/", "$WORKSPACE/"];
                if !known.iter().any(|k| path.starts_with(k)) {
                    return Err(ManifestError::InvalidAgentPath { path: path.clone() });
                }
            }
            if path.contains("..") {
                return Err(ManifestError::InvalidAgentPath { path: path.clone() });
            }
        }

        for path in &self.capabilities.local_import_paths {
            let known = [
                "$HOME/",
                "~/",
                "$CONFIG_DIR/",
                "$DATA_DIR/",
                "$APPDATA/",
                "$LOCALAPPDATA/",
            ];
            if !known.iter().any(|k| path.starts_with(k))
                || path.contains("..")
                || path.contains('*')
                || path.contains('\0')
            {
                return Err(ManifestError::InvalidAgentPath { path: path.clone() });
            }
        }

        for binary in &self.capabilities.probe_binaries {
            if binary.contains('/') || binary.contains('\\') || binary.is_empty() {
                return Err(ManifestError::InvalidProbeBinary {
                    name: binary.clone(),
                });
            }
        }

        // 能力总线不得指向自己所在的独占槽位，避免自环。
        if let Some(first) = self.modules.first()
            && self.modules.len() == 1
            && self.capabilities.use_slots.contains(&first.slot)
        {
            return Err(ManifestError::CapabilityNotAllowedForSlot {
                capability: "use_slots".to_string(),
                slot: first.slot.as_str().to_string(),
                allowed: vec!["其它槽位".to_string()],
            });
        }
        Ok(())
    }

    fn validate_limits(&self, host: &HostPolicy) -> Result<(), ManifestError> {
        // 插件自声明的期望只做基本合理性检查，真正的钳制在 Stage 4 由宿主执行。
        if let Some(0) = self.limits.max_memory_mb {
            return Err(ManifestError::InvalidField {
                field: "limits.max_memory_mb".to_string(),
                reason: "必须大于 0".to_string(),
            });
        }
        if let Some(0) = self.limits.call_timeout_ms {
            return Err(ManifestError::InvalidField {
                field: "limits.call_timeout_ms".to_string(),
                reason: "必须大于 0".to_string(),
            });
        }
        if host.allow_dylib_plugins {
            return Ok(());
        }
        if self.kind.is_dylib() {
            // 03-plugin-abi.md 的「加载器的七个阶段」一节，准入阶段：远端无头实例默认 --allow-dylib-plugins=false。
            return Err(ManifestError::InvalidField {
                field: "kind".to_string(),
                reason: "当前宿主策略不允许 rust-dylib 插件".to_string(),
            });
        }
        Ok(())
    }

    /// 主槽位（第一个模块的槽位），用于路由与基数判定。
    pub fn primary_slot(&self) -> Option<Slot> {
        self.modules.first().map(|m| m.slot)
    }

    /// 声明登记的产物文件（Stage 0 存在性检查用）。
    ///
    /// 图标只在「能力中心」侧边栏展示，因此仅 `nav_slot = "capability"` 的插件需要它；
    /// 聚合进固定工作区的多例插件（`nav_slot = "none"`）不需要额外图标文件。
    pub fn entry_files(&self) -> Vec<&'static str> {
        let mut files = Vec::new();
        if let Some(entry) = self.kind.entry_name() {
            files.push(entry);
        }
        if self
            .ui
            .as_ref()
            .is_some_and(|ui| ui.nav_slot == NavSlot::Capability)
        {
            files.push("icon.svg");
        }
        files
    }
}

/// 宿主侧策略开关（对应 `zenpie serve` 的启动参数）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostPolicy {
    /// 是否允许 `rust-dylib` 插件；官方 Docker 镜像默认 `false`。
    pub allow_dylib_plugins: bool,
}

impl Default for HostPolicy {
    fn default() -> Self {
        Self {
            // 本地桌面宿主默认允许；远端无头由 CLI 显式关掉。
            allow_dylib_plugins: true,
        }
    }
}

impl HostPolicy {
    /// 远端无头实例的默认策略（01-architecture.md 的「本地服务、桌面端与远程服务器」一节）。
    pub const fn headless() -> Self {
        Self {
            allow_dylib_plugins: false,
        }
    }
}

/// 插件声明的 `major.minor` 是否在宿主支持列表内（03-plugin-abi.md 的「ABI 版本」一节）。
///
/// 契约从 `1.0` 起按 SemVer 演进：插件要求的次版本不高于宿主同主版本里最高的那一个即可；
/// `0.x` 预发布版本不再受支持。
///
/// 这里只做 Stage 0/1 的粗筛；导入模块名与导出名的逐项核对在 Stage 4（`wasm::validate`）。
pub fn version_supported(actual: &str, supported: &[&str]) -> bool {
    let Some((major, minor)) = major_minor(actual) else {
        return false;
    };
    major >= 1
        && supported
            .iter()
            .filter_map(|s| major_minor(s))
            .any(|(m, n)| m == major && minor <= n)
}

fn major_minor(v: &str) -> Option<(u32, u32)> {
    let mut it = v.split('.');
    let major = it.next()?.parse().ok()?;
    let minor = it.next().map_or(Some(0), |s| s.parse().ok())?;
    it.next().is_none().then_some((major, minor))
}
