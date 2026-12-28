#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ManifestError {
    Toml(String),

    UnsupportedSchemaVersion {
        actual: u32,
        expected: u32,
    },

    IncompatibleAbiVersion {
        actual: String,
        expected: String,
    },

    IncompatibleDeclVersion {
        actual: String,
        expected: String,
    },

    InvalidId {
        actual: String,
        reason: String,
    },

    InvalidField {
        field: String,
        reason: String,
    },

    InvalidRepository {
        actual: String,
    },

    NoModules,

    DuplicateModuleName {
        name: String,
    },

    CardinalityMismatch {
        slot: String,
        expected: crate::Cardinality,
        actual: crate::Cardinality,
    },

    InvalidNavSlot {
        slot: String,
    },

    CapabilityNotAllowedForSlot {
        capability: String,
        slot: String,
        allowed: Vec<String>,
    },

    InvalidAllowHost {
        host: String,
    },

    InvalidAgentPath {
        path: String,
    },

    InvalidProbeBinary {
        name: String,
    },
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Toml(v0) => write!(f, "plugin.toml 解析失败：{v0}"),
            Self::UnsupportedSchemaVersion { actual, expected } => {
                write!(f, "schema_version {actual} 不受支持，当前只接受 {expected}")
            }
            Self::IncompatibleAbiVersion { actual, expected } => {
                write!(f, "abi_version `{actual}` 不兼容，宿主支持 {expected}")
            }
            Self::IncompatibleDeclVersion { actual, expected } => {
                write!(f, "decl_version `{actual}` 不兼容，宿主支持 {expected}")
            }
            Self::InvalidId { actual, reason } => write!(f, "id `{actual}` 不合法：{reason}"),
            Self::InvalidField { field, reason } => write!(f, "字段 `{field}` 不合法：{reason}"),
            Self::InvalidRepository { actual } => {
                write!(f, "repository `{actual}` 必须是 https 的 GitHub 仓库地址")
            }
            Self::NoModules => f.write_str("至少需要声明一个 [[modules]]"),
            Self::DuplicateModuleName { name } => write!(f, "模块名 `{name}` 重复声明"),
            Self::CardinalityMismatch {
                slot,
                expected,
                actual,
            } => write!(
                f,
                "槽位 `{slot}` 只允许 {expected:?}，但插件声明了 {actual:?}"
            ),
            Self::InvalidNavSlot { slot } => {
                write!(f, "槽位 `{slot}` 是独占槽位，nav_slot 只能是 `capability`")
            }
            Self::CapabilityNotAllowedForSlot {
                capability,
                slot,
                allowed,
            } => write!(
                f,
                "能力 `{capability}` 只允许槽位 {allowed:?} 使用，当前插件槽位是 `{slot}`"
            ),
            Self::InvalidAllowHost { host } => write!(
                f,
                "http_allow_hosts 中的 `{host}` 不合法：只写主机名，不带 scheme、端口或路径"
            ),
            Self::InvalidAgentPath { path } => write!(
                f,
                "agent_paths 中的 `{path}` 不合法：必须以 `$HOME/`、`~/`、`$CONFIG_DIR/` 或 `$WORKSPACE/` 开头"
            ),
            Self::InvalidProbeBinary { name } => write!(
                f,
                "probe_binaries 中的 `{name}` 不合法：只写可执行文件名，不带路径"
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ScanError {
    MissingDir { path: String },

    MissingManifest { path: String },

    InvalidManifest { path: String, source: ManifestError },

    MissingEntry { path: String, entry: String },

    Symlink { path: String },

    Io { path: String, reason: String },
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::MissingDir { path } => write!(f, "插件目录 `{path}` 不存在"),
            Self::MissingManifest { path } => write!(f, "`{path}` 缺少 plugin.toml"),
            Self::InvalidManifest { path, source } => write!(f, "`{path}` 的清单不合法：{source}"),
            Self::MissingEntry { path, entry } => write!(f, "`{path}` 声明的 `{entry}` 不存在"),
            Self::Symlink { path } => write!(f, "`{path}` 是符号链接，插件包内不允许出现"),
            Self::Io { path, reason } => write!(f, "读取 `{path}` 失败：{reason}"),
        }
    }
}

impl std::error::Error for ScanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::InvalidManifest { source, .. } => Some(source),
            _ => None,
        }
    }
}
