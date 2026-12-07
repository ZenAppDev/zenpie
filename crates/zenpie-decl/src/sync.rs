//! `SyncPlan`：插件只能「申请」落盘，写入由宿主执行（01-architecture.md §5）。
//!
//! 这是 Plan-Only 安全模型的数据形态。插件探测完本机 Agent 配置后，
//! 返回一份操作清单；宿主复核路径白名单、生成快照、展示 Diff、用户确认后才真正写。
//! 因此这里**不提供任何执行能力**，只有声明。

use serde::{Deserialize, Serialize};

/// 一类落盘操作。
///
/// 四类操作对应四种保格式策略，具体由 `zenpie-edit` 与受管区块引擎实现。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SyncOp {
    /// 结构化编辑：保注释、缩进、BOM 与 CRLF（TOML / JSONC / YAML）。
    EditStructured {
        /// 目标文件绝对路径，必须落在插件声明的 `agent_paths` 白名单内。
        path: String,
    },
    /// Markdown 受管区块编辑：只在 `<!-- zenpie:begin/end -->` 区间内写入，哈希漂移则暂停。
    EditManagedMarkdown {
        /// 目标文件绝对路径。
        path: String,
    },
    /// 同步一个 Skill 到目标 Agent 的技能目录（symlink / Junction / 受管副本）。
    SyncSkill {
        /// Skill 名称。
        name: String,
    },
    /// 管理 ZenPie 自己拥有的文件（解绑时可直接删除）。
    ManageOwnedFile {
        /// 目标文件绝对路径。
        path: String,
    },
}

impl SyncOp {
    /// 线上形态的固定 `kind` 标签。
    pub fn kind_str(&self) -> &'static str {
        match self {
            SyncOp::EditStructured { .. } => "edit_structured",
            SyncOp::EditManagedMarkdown { .. } => "edit_managed_markdown",
            SyncOp::SyncSkill { .. } => "sync_skill",
            SyncOp::ManageOwnedFile { .. } => "manage_owned_file",
        }
    }
}

/// 一次同步的完整计划。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncPlan {
    /// 计划所属的 Agent 插件 id（如 `agent-codex`）。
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

    /// `EditStructured` 的便捷构造。
    pub fn edit_structured(path: impl Into<String>) -> SyncOp {
        SyncOp::EditStructured { path: path.into() }
    }

    /// 是否为空计划（无需落盘）。
    pub fn is_empty(&self) -> bool {
        self.operations.is_empty()
    }
}
