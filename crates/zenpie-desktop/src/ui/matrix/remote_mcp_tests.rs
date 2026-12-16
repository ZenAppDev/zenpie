//! 远程服务器 MCP 简化表格列（仅保留服务名称与接口地址 + 启用开关）
//! 以及本地工作区按具体可用 MCP 服务拉平远程服务器条目的离屏渲染与数据模型回归测试。

use cpui::{Context, Offscreen, Theme};
use zenpie_api::{
    FederationMcpService, McpServerInfo, McpServerToolInfo, NetworkZone, PeerHealth, PeerInfo,
};
use zenpie_decl::{Assignment, LoadMode, Targets};

use crate::matrix::{Capability, MatrixRow, rows_with_peers};
use crate::session::WorkspaceTarget;
use crate::shell::{CapabilityPlugin, PageId};
use crate::tokens::{ThemeMode, size};
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn make_mcp_shell(live: LiveMatrix) -> ShellView {
    let mut shell = ShellView::new(PageId::Mcp, ThemeMode::Light, false);
    shell.reduce_motion = true;
    shell.capabilities = vec![CapabilityPlugin {
        plugin_id: "mcp-hub".into(),
        slot: "mcp".into(),
        label: "MCPs".into(),
        layout: zenpie_decl::PageLayout::MasterDetail,
    }];
    shell.live = Some(live);
    shell
}

#[test]
fn remote_workspace_mcp_table_and_inspector_omit_agent_and_load_mode_columns() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = true;
    live.active_workspace = WorkspaceTarget::Remote("corp-gpu".into());
    live.agents = vec!["agent-claude".into(), "agent-codex".into()];
    live.mcp_servers = vec![McpServerInfo {
        id: "context7".into(),
        plugin_id: "mcp-hub".into(),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        auth_pool: None,
        auth_headers: Vec::new(),
        source: None,
        canonical_slug: None,
        oauth: None,
    }];
    live.rows = vec![MatrixRow {
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        assignment: Assignment {
            id: "context7".into(),
            label: "Context7".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
    }];

    let mut shell = make_mcp_shell(live);
    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let probes = &shell.matrix_search.workbench.test_probes;
    assert_eq!(probes.row_ids_rendered, vec!["context7"]);
    assert!(
        probes.header_col_centers.is_empty(),
        "远程服务器 MCP 列表不应渲染 AI 工具列"
    );
    assert!(
        probes.cell_centers.is_empty(),
        "远程服务器 MCP 列表不应渲染 AI 工具勾选单元格"
    );
    assert!(
        !probes.load_mode_col_rendered,
        "远程服务器 MCP 列表不应渲染加载方式列"
    );
    assert!(
        probes.switch_col_rendered,
        "远程服务器 MCP 列表应保留启用开关列"
    );

    // 打开详情抽屉时也不应显示 AI 工具分配和加载方式卡片
    shell.matrix_search.workbench.inspected_entry_id = Some("context7".into());
    ctx.frame(&mut off, &mut shell);
    let insp_probes = &shell.matrix_search.workbench.test_probes;
    assert!(
        !insp_probes.inspector_targets_card_rendered,
        "远程服务器 MCP 详情不应显示 AI 工具分配卡片"
    );
    assert!(
        !insp_probes.inspector_load_mode_card_rendered,
        "远程服务器 MCP 详情不应显示加载方式卡片"
    );
}

#[test]
fn local_workspace_mcp_flattens_remote_server_services_into_individual_rows() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = true;
    live.active_workspace = WorkspaceTarget::Local;
    live.agents = vec!["agent-claude".into(), "agent-codex".into()];
    live.peers = vec![
        PeerInfo {
            id: "cloud-hk".into(),
            name: "香港服务器".into(),
            zone: NetworkZone::External,
            inference_url: "https://hk.example.com".into(),
            enabled: true,
            health: PeerHealth::Online,
            mcp_tool_count: 3,
            mcp_services: vec![
                FederationMcpService {
                    id: "context7".into(),
                    label: "Context7".into(),
                    endpoint: Some("https://mcp.context7.com/mcp".into()),
                    tool_count: 2,
                    tools: vec![
                        McpServerToolInfo {
                            name: "resolve-library-id".into(),
                            title: None,
                            description: "Resolve library".into(),
                        },
                        McpServerToolInfo {
                            name: "get-library-docs".into(),
                            title: None,
                            description: "Fetch docs".into(),
                        },
                    ],
                },
                FederationMcpService {
                    id: "github".into(),
                    label: "GitHub".into(),
                    endpoint: Some("https://api.githubcopilot.com/mcp".into()),
                    tool_count: 1,
                    tools: vec![McpServerToolInfo {
                        name: "search_code".into(),
                        title: None,
                        description: "Search code".into(),
                    }],
                },
            ],
            ..PeerInfo::default()
        },
        PeerInfo {
            id: "empty-node".into(),
            name: "无 MCP 节点".into(),
            zone: NetworkZone::Intranet,
            inference_url: "http://10.0.0.9:3625".into(),
            enabled: true,
            health: PeerHealth::Online,
            mcp_tool_count: 0,
            mcp_services: Vec::new(),
            ..PeerInfo::default()
        },
    ];
    live.rows = rows_with_peers(
        Capability::Mcp,
        "mcp-hub",
        &serde_json::json!({
            "assignments": [
                {
                    "id": "peer:cloud-hk/context7",
                    "enabled": true,
                    "targets": {"mode": "specific", "agents": ["claude"]},
                    "load_mode": "dynamic"
                }
            ]
        }),
        &live.peers,
    );

    let mut shell = make_mcp_shell(live);
    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let probes = &shell.matrix_search.workbench.test_probes;
    assert_eq!(
        probes.row_ids_rendered,
        vec!["peer:cloud-hk/context7", "peer:cloud-hk/github"],
        "本地实例应将远程服务器可用 MCP 拉平展示，不出现整服务器行或无 MCP 节点"
    );
    assert!(
        !probes
            .row_ids_rendered
            .iter()
            .any(|id| id == "peer:cloud-hk" || id == "peer:empty-node"),
        "绝不应以服务器维度出现在列表中"
    );
    assert_eq!(
        probes.header_col_centers.len(),
        2,
        "本地实例应保留全部 AI 工具列"
    );
    assert!(probes.load_mode_col_rendered, "本地实例应保留加载方式列");
    assert!(probes.switch_col_rendered, "本地实例应保留启用开关列");

    // 展开拉平的远程 MCP 服务详情时应展示 AI 工具分配、加载方式与接口列表折叠区
    shell.matrix_search.workbench.inspected_entry_id = Some("peer:cloud-hk/context7".into());
    ctx.frame(&mut off, &mut shell);
    let insp_probes = &shell.matrix_search.workbench.test_probes;
    assert!(insp_probes.inspector_targets_card_rendered);
    assert!(insp_probes.inspector_load_mode_card_rendered);
    assert_eq!(
        insp_probes.mcp_tools_disclosure_expanded,
        Some(false),
        "拉平远程 MCP 服务详情应渲染默认折叠的接口列表"
    );
}

#[test]
fn probing_and_offline_peers_render_accurate_remote_mcp_row_states() {
    use std::collections::BTreeMap;

    use crate::matrix::catalog::McpCuratedCatalogMeta;
    use crate::matrix::skills_catalog::SkillsCuratedCatalogMeta;
    use crate::pages::Status;
    use crate::tokens::{AccentPreset, Palette, ThemePreset};
    use crate::ui::matrix::WorkbenchProps;
    use crate::ui::matrix::app_grid::compute_display_rows;

    let peers = vec![
        PeerInfo {
            id: "cloud-hk".into(),
            name: "香港服务器".into(),
            zone: NetworkZone::External,
            inference_url: "https://hk.example.com".into(),
            enabled: true,
            health: PeerHealth::Probing,
            mcp_services: Vec::new(),
            ..PeerInfo::default()
        },
        PeerInfo {
            id: "office-nas".into(),
            name: "办公室节点".into(),
            zone: NetworkZone::Intranet,
            inference_url: "http://10.0.0.8:3625".into(),
            enabled: true,
            health: PeerHealth::Unreachable,
            mcp_services: Vec::new(),
            ..PeerInfo::default()
        },
    ];
    let rows = rows_with_peers(
        Capability::Mcp,
        "mcp-hub",
        &serde_json::json!({
            "assignments": [
                {"id": "peer:cloud-hk/context7", "label": "Context7", "enabled": true},
                {"id": "peer:office-nas/github", "label": "GitHub", "enabled": true}
            ]
        }),
        &peers,
    );
    let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
    let props = WorkbenchProps {
        palette: Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite),
        reduce_motion: true,
        key_sheet_open: false,
        hide_accounts: false,
        workspace_is_local: true,
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        plugin_ui: None,
        plugin_ui_loading: false,
        plugin_ui_error: None,
        tx,
        rows,
        agent_columns: Vec::new(),
        mcp_servers: Vec::new(),
        reflected_tools: Vec::new(),
        mcp_test_results: BTreeMap::new(),
        keypools: Vec::new(),
        peers,
        external_skills: Vec::new(),
        external_skills_loading: false,
        current_entry_id: None,
        live_status: Status::Ok,
        live_message: None,
        mcp_curated_meta: McpCuratedCatalogMeta::default(),
        skills_curated_meta: SkillsCuratedCatalogMeta::default(),
    };

    let display = compute_display_rows(&props, &[]);
    assert_eq!(display.len(), 2);

    assert_eq!(display[0].row_id, "peer:cloud-hk/context7");
    assert_eq!(display[0].health_status, Status::Idle);
    assert_eq!(display[0].health_label, "探测中…");
    assert!(!display[0].is_unhealthy);
    assert!(!display[0].is_detached_peer);
    assert!(display[0].source_is_accent);

    assert_eq!(display[1].row_id, "peer:office-nas/github");
    assert_eq!(display[1].health_status, Status::Error);
    assert_eq!(display[1].health_label, "服务器离线");
    assert!(display[1].is_unhealthy);
    assert!(!display[1].is_detached_peer);
    assert!(display[1].source_is_accent);
}
