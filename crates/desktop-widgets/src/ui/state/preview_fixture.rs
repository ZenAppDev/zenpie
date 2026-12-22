use crate::agent_sync::{
    AgentOwnershipMode, AgentPrivateState, AgentRulesSupport, AgentSyncPolicy,
};
use crate::matrix::{Capability, MatrixRow};
use crate::session::LiveAgentRow;
use crate::ui::state::preview_fixture::data::{s, sv};
use serde_json::json;
use zenpie_api::{McpServerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets};

pub struct AgentSeed {
    pub plugin_id: &'static str,
    pub name: &'static str,
    pub version: &'static str,
    pub detected: bool,
    pub bin: Option<&'static str>,
    pub model: Option<&'static str>,
}

pub struct MatrixSeed {
    pub capability: Capability,
    pub plugin_id: &'static str,
    pub id: &'static str,
    pub label: &'static str,
    pub enabled: bool,
    pub agents: Option<&'static [&'static str]>,
}

pub fn preview_agents() -> (Vec<String>, Vec<LiveAgentRow>) {
    let specs = [
        AgentSeed {
            plugin_id: "agent-claude",
            name: "Claude Code",
            version: "1.0.24",
            detected: true,
            bin: Some("/usr/local/bin/claude"),
            model: Some("claude-sonnet-4"),
        },
        AgentSeed {
            plugin_id: "agent-codex",
            name: "Codex",
            version: "0.42.0",
            detected: true,
            bin: Some("/usr/local/bin/codex"),
            model: Some("gpt-5.3-codex"),
        },
        AgentSeed {
            plugin_id: "agent-opencode",
            name: "OpenCode",
            version: "0.9.8",
            detected: true,
            bin: Some("/usr/local/bin/opencode"),
            model: Some("mimo-v2-pro"),
        },
        AgentSeed {
            plugin_id: "agent-zed",
            name: "Zed",
            version: "0.180.0",
            detected: false,
            bin: None,
            model: None,
        },
    ];
    let rows = specs
        .into_iter()
        .map(|a| LiveAgentRow {
            plugin_id: s(a.plugin_id),
            name: s(a.name),
            version: s(a.version),
            active: true,
            detected: a.detected,
            binary_path: a.bin.map(s),
            last_snapshot: a.detected.then(|| s("2026-12-11T08:10:00Z")),
            rules_support: AgentRulesSupport::default(),
            private_state: AgentPrivateState::default(),
            policy: AgentSyncPolicy {
                mode: AgentOwnershipMode::Merge,
                default_model: a.model.map(s),
                ..AgentSyncPolicy::default()
            },
            launch_status: None,
            capabilities: Default::default(),
        })
        .collect();
    (sv(&["claude", "codex", "opencode", "zed"]), rows)
}

pub fn preview_matrix_rows() -> (Vec<MatrixRow>, Vec<McpServerInfo>, Vec<ReflectedToolInfo>) {
    let specs = [
        MatrixSeed {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub",
            id: "tool:tools-web-search::web_search",
            label: "Web Search",
            enabled: true,
            agents: None,
        },
        MatrixSeed {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub",
            id: "tool:tools-media::generate_image",
            label: "Generate Image",
            enabled: true,
            agents: Some(&["claude", "opencode"]),
        },
        MatrixSeed {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub",
            id: "context7",
            label: "Context7 文档库",
            enabled: true,
            agents: Some(&["claude", "codex"]),
        },
        MatrixSeed {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub",
            id: "github",
            label: "GitHub 工具",
            enabled: true,
            agents: Some(&["claude", "opencode"]),
        },
        MatrixSeed {
            capability: Capability::Skills,
            plugin_id: "skills-hub",
            id: "rust-audit",
            label: "Rust 代码审计",
            enabled: true,
            agents: None,
        },
        MatrixSeed {
            capability: Capability::Skills,
            plugin_id: "skills-hub",
            id: "ui-review",
            label: "界面视觉走查",
            enabled: true,
            agents: Some(&["claude", "codex"]),
        },
        MatrixSeed {
            capability: Capability::Skills,
            plugin_id: "skills-hub",
            id: "git-release",
            label: "发布检查清单",
            enabled: false,
            agents: Some(&["codex"]),
        },
    ];
    let rows = specs
        .into_iter()
        .map(|m| MatrixRow {
            capability: m.capability,
            plugin_id: s(m.plugin_id),
            assignment: Assignment {
                id: s(m.id),
                label: s(m.label),
                enabled: m.enabled,
                targets: match m.agents {
                    None => Targets::Global,
                    Some(list) => Targets::Specific { agents: sv(list) },
                },
                load_mode: LoadMode::Static,
            },
        })
        .collect();
    let servers = vec![
        McpServerInfo {
            plugin_id: s("mcp-hub"),
            id: s("context7"),
            label: s("Context7 文档库"),
            url: s("https://mcp.context7.com/mcp"),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(json!({ "kind": "registry" })),
            canonical_slug: Some(s("context7")),
            oauth: None,
        },
        McpServerInfo {
            plugin_id: s("mcp-hub"),
            id: s("github"),
            label: s("GitHub 工具"),
            url: s("https://api.githubcopilot.com/mcp"),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_pool: Some(s("github")),
            auth_headers: Vec::new(),
            source: Some(json!({ "kind": "manual" })),
            canonical_slug: Some(s("github")),
            oauth: None,
        },
    ];
    let reflected_tools = vec![
        ReflectedToolInfo {
            tool_id: s("tool:tools-web-search::web_search"),
            plugin_id: s("tools-web-search"),
            plugin_name: s("联网搜索"),
            name: s("web_search"),
            title: Some(s("Web Search")),
            description: s("通过已配置的搜索源插件执行联网检索"),
            category: Some(s("search")),
            input_schema: None,
            annotations: Some(json!({ "readOnlyHint": true, "openWorldHint": true })),
            ..ReflectedToolInfo::default()
        },
        ReflectedToolInfo {
            tool_id: s("tool:tools-media::generate_image"),
            plugin_id: s("tools-media"),
            plugin_name: s("媒体生成"),
            name: s("generate_image"),
            title: Some(s("Generate Image")),
            description: s("经由已启用的图像生成模型供应商插件生成图片"),
            category: Some(s("media")),
            input_schema: None,
            annotations: Some(json!({ "openWorldHint": true })),
            ..ReflectedToolInfo::default()
        },
    ];
    (rows, servers, reflected_tools)
}

pub mod data;
