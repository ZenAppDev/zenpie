//! `SyncPlan`：插件只能「申请」落盘，写入由宿主执行（01-architecture.md 的「安全边界」一节）。
//!
//! 这是 Plan-Only 安全模型的数据形态。插件探测完本机 Agent 配置后，
//! 返回一份操作清单；宿主复核路径白名单、生成快照、展示 Diff、用户确认后才真正写。
//! 因此这里**不提供任何执行能力**，只有声明。
//!
//! 路径一律是虚拟路径（`~/`、`$HOME/`、`$CONFIG_DIR/`、`$WORKSPACE/` 开头），
//! 宿主按插件声明的 `agent_paths` 展开并复核；插件看不到也写不了白名单外的真实路径。

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// 结构化配置的格式。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum StructuredFormat {
    /// TOML（`toml_edit`，保注释与表顺序）。
    #[default]
    Toml,
    /// JSON / JSONC（CST 编辑，保注释与尾逗号）。
    Jsonc,
    /// YAML（纯 Rust 保格式块映射编辑，保注释、缩进、BOM 与 CRLF）。
    Yaml,
}

/// 对一个键的设置或删除。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeyEdit {
    /// 键路径：每一段是字面键名（如 `["mcp_servers", "zenpie", "url"]`）。
    pub keys: Vec<String>,
    /// 新值；`None` 表示删除该键。
    #[serde(default)]
    pub value: Option<Value>,
}

/// 一类落盘操作。
///
/// 四类操作对应四种保格式策略，具体由 `zenpie-agent` 与受管区块引擎实现。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncOp {
    /// 结构化编辑：保注释、缩进、BOM 与 CRLF（TOML / JSONC / YAML）。
    EditStructured {
        /// 目标文件虚拟路径，必须落在插件声明的 `agent_paths` 白名单内。
        path: String,
        /// 格式。
        #[serde(default)]
        format: StructuredFormat,
        /// 有序键编辑。
        #[serde(default)]
        edits: Vec<KeyEdit>,
    },
    /// Markdown 受管区块编辑：只在本插件的 `<!-- zenpie:begin/end -->` 区间内写入，哈希漂移则暂停。
    EditManagedMarkdown {
        /// 目标文件虚拟路径。
        path: String,
        /// 区块正文；`None` 表示移除本插件的区块（解绑）。
        #[serde(default)]
        body: Option<String>,
    },
    /// 把一个 Skill 同步为目标目录下的受管副本（逐文件 SHA-256 跟踪，手改即漂移）。
    SyncSkill {
        /// Skill 名称（目录名）。
        name: String,
        /// 目标技能根目录虚拟路径（如 `~/.codex/skills`）。
        #[serde(default)]
        target: String,
        /// `相对路径 → 文本内容`；空表示移除该 Skill 的受管副本。
        #[serde(default)]
        files: BTreeMap<String, String>,
    },
    /// 引用式同步 Skill：直接从宿主受管技能库（`<data>/skills/`）按校验过的相对目录增量复制，
    /// 避免把 MB 级技能正文经由 Wasm/JSON 传递；同时兼容少量内联文件（如动态路由的 `SKILL.md`）。
    SyncSkillRef {
        /// Skill 名称（目录名）。
        name: String,
        /// 目标技能根目录虚拟路径（如 `~/.codex/skills`）。
        #[serde(default)]
        target: String,
        /// 可选：整个技能源目录相对 `<data>/skills/` 的规范化 POSIX 路径（如 `"pdf"` 或 `"local/my-skill"`）。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        source: Option<String>,
        /// 可选：子目录挂载表 `目标相对前缀（如 ".skills/pdf"）→ 相对 <data>/skills/ 的源目录路径`。
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        mounts: BTreeMap<String, String>,
        /// 可选：少量内联文本文件（如按需动态路由索引 `SKILL.md`）。
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        files: BTreeMap<String, String>,
    },
    /// 管理 ZenPie 自己拥有的文件（解绑时可直接删除）。
    ManageOwnedFile {
        /// 目标文件虚拟路径。
        path: String,
        /// 文件内容；`None` 表示删除。
        #[serde(default)]
        content: Option<String>,
    },
    /// 写入或清理平台系统钥匙串条目（如 Agent 客户端的网关 API Key，避免硬编码特定插件 ID）。
    Keychain {
        /// 系统钥匙串服务名：网关的 http(s) 地址（如 `http://127.0.0.1:3625/v1`）。宿主只写入
        /// 本次传给插件的 `gateway.base_url` 之下的条目；macOS 写成 Internet Password 的 server。
        service: String,
        /// 账号或条目标识（如 `"api_key"` / 用户名）。
        #[serde(default)]
        account: String,
        /// 可选环境变量名提示（如 `"OPENAI_API_KEY"`），供无系统钥匙串环境展示说明。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env_key: Option<String>,
        /// 凭据值；`None` 表示解绑并删除该钥匙串条目。
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<String>,
        /// 免授权读取该条目的 App bundle id（macOS 钥匙串 ACL，如 `"dev.zed.Zed"`）。
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        trusted_apps: Vec<String>,
    },
}

impl SyncOp {
    /// 线上形态的固定 `kind` 标签。
    pub fn kind_str(&self) -> &'static str {
        match self {
            SyncOp::EditStructured { .. } => "edit_structured",
            SyncOp::EditManagedMarkdown { .. } => "edit_managed_markdown",
            SyncOp::SyncSkill { .. } => "sync_skill",
            SyncOp::SyncSkillRef { .. } => "sync_skill_ref",
            SyncOp::ManageOwnedFile { .. } => "manage_owned_file",
            SyncOp::Keychain { .. } => "keychain",
        }
    }
}

/// 一次同步的完整计划。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPlan {
    /// 计划所属的 Agent 插件 id（如 `agent-codex`）；也是受管区块的所有者。
    pub agent: String,
    /// 有序操作列表；宿主按顺序执行，任一失败即整体回滚。
    pub operations: Vec<SyncOp>,
}

impl SyncPlan {
    /// 新建一份空计划。
    pub fn new(agent: impl Into<String>) -> Self {
        Self {
            agent: agent.into(),
            operations: Vec::new(),
        }
    }

    /// 追加一个操作，便于链式构造。
    #[must_use]
    pub fn push(mut self, op: SyncOp) -> Self {
        self.operations.push(op);
        self
    }

    /// 没有任何键编辑的 `EditStructured`（TOML）。
    pub fn edit_structured(path: impl Into<String>) -> SyncOp {
        SyncOp::EditStructured {
            path: path.into(),
            format: StructuredFormat::Toml,
            edits: Vec::new(),
        }
    }

    /// 是否为空计划（无需落盘）。
    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }
}
