//! 宿主内置的高阶设置组件与加载模式（01-architecture.md §4 第 3 条）。

use serde::{Deserialize, Serialize};

/// 宿主内置的高阶设置控件类型。
///
/// 这三类控件的交互（Key 掩码表格、Agent 复选网格、静/动态分段）都由宿主实现，
/// 插件只声明「这里需要一个 KeyPool」，不描述它长什么样。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum SettingType {
    /// 多凭据池编辑器：策略选择 + 掩码 Key 表格 + 测活与冷却倒计时。
    #[default]
    KeyPool,
    /// Agent 目标选择器：全局/指定分段 + 已装 Agent 复选网格。
    AgentTargets,
    /// 加载模式开关：静态常驻 / 动态渐进。
    LoadMode,
    /// 未知设置类型：降级为只读占位，不阻断整页渲染。
    #[serde(other)]
    Unknown,
}

/// 能力的加载模式（01-architecture.md §1.2 第三维）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum LoadMode {
    /// 静态常驻：完整 Schema / 完整 `SKILL.md` 直接暴露。
    #[default]
    Static,
    /// 动态渐进：先只露检索入口，命中后再展开。
    Dynamic,
}

impl LoadMode {
    /// 线上形态的固定字符串。
    pub fn as_str(self) -> &'static str {
        match self {
            LoadMode::Static => "static",
            LoadMode::Dynamic => "dynamic",
        }
    }
}

/// 「给哪个 Agent」（01-architecture.md §1.2 第二维，`SettingType::AgentTargets` 的数据形态）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "mode", rename_all = "snake_case")]
#[non_exhaustive]
pub enum Targets {
    /// 全局默认：对所有 Agent 生效。
    #[default]
    Global,
    /// 只对列出的 Agent 生效。
    Specific {
        /// Agent id（`claude`、`codex` …）。
        agents: Vec<String>,
    },
}

impl Targets {
    /// 某个 Agent 是否命中。`agent` 为 `None`（未绑定 Agent 的调用方）只命中全局默认。
    pub fn includes(&self, agent: Option<&str>) -> bool {
        match self {
            Targets::Global => true,
            Targets::Specific { agents } => agent.is_some_and(|a| agents.iter().any(|x| x == a)),
        }
    }
}

/// 能力中心里的一个条目：加载什么（`enabled`）× 给谁（`targets`）× 静态还是动态（`load_mode`）。
///
/// 约定：独占总控插件（`mcp` / `skills`）把条目列表存在模块设置的 `assignments` 字段里，
/// 宿主与桌面端按这个形态渲染 `AgentTargets` / `LoadMode` 控件并据此过滤可见范围。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assignment {
    /// 条目 id（MCP Server / MCP 工具 / Skill）。
    pub id: String,
    /// 展示名。
    #[serde(default)]
    pub label: String,
    /// 是否加载。
    #[serde(default = "yes")]
    pub enabled: bool,
    /// 给哪些 Agent。
    #[serde(default)]
    pub targets: Targets,
    /// 静态常驻还是动态渐进。
    #[serde(default)]
    pub load_mode: LoadMode,
}

fn yes() -> bool {
    true
}

/// 与反序列化一个只有 `id` 的条目等价：默认启用、全局、静态。
impl Default for Assignment {
    fn default() -> Self {
        Self {
            id: String::new(),
            label: String::new(),
            enabled: yes(),
            targets: Targets::default(),
            load_mode: LoadMode::default(),
        }
    }
}

impl Assignment {
    /// 该条目对某个 Agent 是否可见（已启用且命中目标）。
    pub fn visible_to(&self, agent: Option<&str>) -> bool {
        self.enabled && self.targets.includes(agent)
    }
}

/// 从模块设置 JSON 中取出 `assignments`；缺失或格式不对时为空。
pub fn assignments_of(settings: &serde_json::Value) -> Vec<Assignment> {
    settings
        .get("assignments")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_and_visibility() {
        let a: Assignment = serde_json::from_value(serde_json::json!({
            "id": "context7", "targets": {"mode": "specific", "agents": ["claude", "pi"]}, "load_mode": "dynamic"
        }))
        .expect("parse");
        assert!(a.enabled);
        assert!(a.visible_to(Some("claude")));
        assert!(!a.visible_to(Some("codex")));
        assert!(!a.visible_to(None));
        let g = Assignment {
            targets: Targets::Global,
            ..a.clone()
        };
        assert!(g.visible_to(None));
        let off = Assignment {
            enabled: false,
            ..g
        };
        assert!(!off.visible_to(Some("claude")));
        let s = serde_json::json!({"assignments": [serde_json::to_value(&a).expect("ser")]});
        assert_eq!(assignments_of(&s), vec![a]);
        assert!(assignments_of(&serde_json::json!({})).is_empty());
    }
}
