//! CPUI `Offscreen` 无头渲染与像素对齐几何回归测试：
//! - 二维工具分配矩阵表头缩进（`24 + 14 + 1 = 39px`）与每一列 Agent 复选框中心 `<= 1.0px` 严格对齐
//! - 顶部 `已添加与分配 (N)` <-> `发现黄页` 切换、MCP 7 分类胶囊、技能黄页零空白屏（默认精选不为空）与即时拉取请求
//! - 智能粘贴明文密钥剥离、缺失核心组件引导及托盘隐藏重置工作台状态

use cpui::{Context, Offscreen, Theme};
use tokio::sync::mpsc::UnboundedReceiver;
use zenpie_api::{McpServerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets};

use super::MatrixPageTab;
use super::app_grid::{GRID_HEADER_PX, GRID_PAGE_PX, GRID_ROW_CARD_BORDER_PX, GRID_ROW_CARD_PX};
use super::paste_import::PasteImportState;
use crate::hub::Request;
use crate::matrix::{Capability, MatrixRow, apply_column_bulk_toggle, toggle_agent_on_assignment};
use crate::pages::demo_capabilities;
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::{ThemeMode, size};
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn drain_commands(rx: &mut UnboundedReceiver<Command>) -> Vec<Command> {
    let mut out = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        out.push(cmd);
    }
    out
}

fn sample_live_matrix() -> (LiveMatrix, UnboundedReceiver<Command>) {
    let (mut live, rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = true;
    live.skills_enabled = true;
    live.agents = vec![
        "agent-claude".into(),
        "agent-codex".into(),
        "agent-opencode".into(),
        "agent-zed".into(),
    ];
    live.mcp_servers = vec![McpServerInfo {
        id: "context7".into(),
        plugin_id: "mcp-hub".into(),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        auth_pool: None,
        auth_headers: vec![],
        source: Some(serde_json::json!({ "registry": "curated" })),
    }];
    live.reflected_tools = vec![
        ReflectedToolInfo {
            tool_id: "tool:tools-web-search::web_search".into(),
            plugin_id: "tools-web-search".into(),
            plugin_name: "联网搜索".into(),
            name: "web_search".into(),
            title: Some("Web Search".into()),
            description: "Search the web".into(),
            category: Some("search".into()),
            input_schema: None,
            annotations: Some(serde_json::json!({"readOnlyHint": true})),
        },
        ReflectedToolInfo {
            tool_id: "tool:tools-web-search::fetch".into(),
            plugin_id: "tools-web-search".into(),
            plugin_name: "联网搜索".into(),
            name: "fetch".into(),
            title: Some("Web Fetch".into()),
            description: "Fetch web page".into(),
            category: Some("search".into()),
            input_schema: None,
            annotations: Some(serde_json::json!({"readOnlyHint": true})),
        },
        ReflectedToolInfo {
            tool_id: "tool:tools-media::generate_image".into(),
            plugin_id: "tools-media".into(),
            plugin_name: "媒体生成".into(),
            name: "generate_image".into(),
            title: Some("Generate Image".into()),
            description: "Generate images".into(),
            category: Some("media".into()),
            input_schema: None,
            annotations: None,
        },
    ];
    live.rows = vec![
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "tool:tools-web-search::web_search".into(),
                label: "Web Search".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "tool:tools-web-search::fetch".into(),
                label: "Web Fetch".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "tool:tools-media::generate_image".into(),
                label: "Generate Image".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "context7".into(),
                label: "Context7".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".into(),
            assignment: Assignment {
                id: "rust-best-practices".into(),
                label: "Rust Best Practices".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
    ];
    (live, rx)
}

fn make_shell(page: PageId, live: LiveMatrix) -> ShellView {
    let mut shell = ShellView::new(page, ThemeMode::Light, false);
    shell.reduce_motion = true;
    shell.capabilities = demo_capabilities();
    shell.live = Some(live);
    shell
}

#[test]
fn matrix_2d_header_indent_and_checkbox_centers_align_within_one_pixel_offscreen() {
    assert_eq!(GRID_PAGE_PX, 24.0);
    assert_eq!(GRID_ROW_CARD_PX, 14.0);
    assert_eq!(GRID_ROW_CARD_BORDER_PX, 1.0);
    assert_eq!(GRID_HEADER_PX, 39.0);

    let (live, _rx) = sample_live_matrix();
    let mut shell = make_shell(PageId::Mcp, live);
    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

    // Frame 1 computes layout; frame 2 exposes final placed rectangles via Response::rect().
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let probes = &shell.matrix_search.workbench.test_probes;
    assert_eq!(
        probes
            .row_ids_rendered
            .iter()
            .filter(|id| id.starts_with("tool:tools-web-search"))
            .count(),
        1,
        "web_search and fetch from tools-web-search must merge into a single unified 2D matrix row"
    );
    assert!(
        probes
            .row_ids_rendered
            .iter()
            .any(|id| id == "tool:tools-web-search"),
        "reflected tools-web-search plugin must normalize to unified row id `tool:tools-web-search`"
    );
    assert!(
        probes
            .row_ids_rendered
            .iter()
            .any(|id| id == "tool:tools-media"),
        "reflected tools-media plugin must normalize to unified row id `tool:tools-media`"
    );
    assert!(probes.row_ids_rendered.iter().any(|id| id == "context7"));
    assert_eq!(
        probes.header_col_centers.len(),
        4,
        "all 4 agent columns must be laid out"
    );

    for (col_id, &hdr_cx) in &probes.header_col_centers {
        for row_id in &probes.row_ids_rendered {
            let cell_cx = probes
                .cell_centers
                .get(&(row_id.clone(), col_id.clone()))
                .copied()
                .unwrap_or_else(|| panic!("missing cell center for ({row_id}, {col_id})"));
            let delta = (hdr_cx - cell_cx).abs();
            assert!(
                delta <= 1.0,
                "column `{col_id}` row `{row_id}` misaligned: header_cx={hdr_cx:.2}, cell_cx={cell_cx:.2}, delta={delta:.2}px (> 1.0px)"
            );
        }
    }
    assert!(!off.snapshot().pixels.is_empty());
}

#[test]
fn matrix_top_switch_toggles_assigned_and_yellow_pages_on_mcp_and_skills() {
    let (live, mut rx) = sample_live_matrix();
    let mut shell = make_shell(PageId::Mcp, live);
    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

    ctx.frame(&mut off, &mut shell);
    let _ = drain_commands(&mut rx);

    // Switch MCP to `发现黄页` -> renders all 7 categories and fires Request::McpSearch immediately
    shell
        .matrix_search
        .workbench
        .set_active_tab(Capability::Mcp, MatrixPageTab::Directory);
    ctx.frame(&mut off, &mut shell);
    let rendered_cats = &shell
        .matrix_search
        .workbench
        .test_probes
        .mcp_dir_categories_rendered;
    for expected in ["all", "dev", "docs", "data", "design", "search", "ops"] {
        assert!(
            rendered_cats.iter().any(|c| c == expected),
            "missing MCP category chip `{expected}` in {rendered_cats:?}"
        );
    }
    let mcp_cmds = drain_commands(&mut rx);
    assert!(
        mcp_cmds.iter().any(|c| matches!(
            c,
            Command::Hub { request, .. } if matches!(**request, Request::McpSearch(_))
        )),
        "opening MCP Yellow Pages must immediately dispatch Request::McpSearch"
    );

    // Switch to Skills -> `发现黄页` -> curated list must not be empty & empty-query SkillsSearch fires
    shell.goto(PageId::Skills);
    ctx.frame(&mut off, &mut shell);
    let _ = drain_commands(&mut rx);

    shell
        .matrix_search
        .workbench
        .set_active_tab(Capability::Skills, MatrixPageTab::Directory);
    ctx.frame(&mut off, &mut shell);

    assert!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .skills_dir_card_count
            > 0,
        "Skills Yellow Pages must immediately render curated featured cards (non-empty)"
    );
    let skill_cmds = drain_commands(&mut rx);
    assert!(
        skill_cmds.iter().any(|c| matches!(
            c,
            Command::Hub { request, .. }
                if matches!(&**request, Request::SkillsSearch { query, force: false } if query.is_empty())
        )),
        "opening Skills Yellow Pages must immediately dispatch empty-query Request::SkillsSearch"
    );
}

#[test]
fn matrix_cell_mutations_bulk_toggle_and_paste_secret_scrubbing() {
    let (live, mut rx) = sample_live_matrix();
    let cols = vec![
        "claude".to_string(),
        "codex".to_string(),
        "opencode".to_string(),
        "zed".to_string(),
    ];
    let context7 = live
        .rows
        .iter()
        .find(|r| r.assignment.id == "context7")
        .cloned()
        .expect("context7 row");

    // 1. Toggle single cell off: Global -> Specific without `claude`
    let mut toggled = context7.clone();
    toggled.assignment = toggle_agent_on_assignment(&toggled.assignment, "claude", &cols);
    assert_eq!(
        toggled.assignment.targets,
        Targets::Specific {
            agents: vec!["codex".into(), "opencode".into(), "zed".into()]
        }
    );

    // 2. Column bulk disable across MCP rows
    let mcp_rows: Vec<MatrixRow> = live
        .rows
        .iter()
        .filter(|r| r.capability == Capability::Mcp)
        .cloned()
        .collect();
    let bulk = apply_column_bulk_toggle(&mcp_rows, "codex", &cols, false);
    assert!(!bulk.is_empty());

    // 3. Smart paste recognizes MCP JSON & scrubs plaintext secret immediately
    let paste = PasteImportState::new(
        Capability::Mcp,
        "mcp-hub".into(),
        cols,
        Some(
            r#"{"mcpServers":{"demo":{"url":"https://mcp.demo.dev/mcp","headers":{"Authorization":"Bearer sk-secret-token-123456"}}}}"#
                .into(),
        ),
    );
    assert!(paste.scrubbed_notice, "inline secret must be scrubbed");
    assert!(
        !paste.paste_text.contains("sk-secret-token-123456"),
        "plaintext secret must never remain in visible textarea"
    );
    assert_eq!(paste.parsed_mcp_items.len(), 1);

    // 4. Smart paste recognizes GitHub skill repo
    let mut skill_paste = PasteImportState::new(
        Capability::Skills,
        "skills-hub".into(),
        vec!["claude".into()],
        Some("anthropics/skills".into()),
    );
    assert_eq!(
        skill_paste.parsed_skill_repo,
        Some(("anthropics/skills".into(), None))
    );
    skill_paste.ingest_paste_text("");
    assert!(skill_paste.parsed_skill_repo.is_none());

    let _ = drain_commands(&mut rx);
}

#[test]
fn matrix_missing_core_module_and_hide_to_tray_reset_cleanly_offscreen() {
    let (mut live, _rx) = sample_live_matrix();
    live.mcp_enabled = false;

    let mut shell = ShellView::new(PageId::Mcp, ThemeMode::Light, false);
    shell.reduce_motion = true;
    shell.capabilities.clear();
    shell.live = Some(live);

    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());

    // Enable MCP hub, render active workbench, then hide to tray and reopen cleanly.
    shell.capabilities = demo_capabilities();
    if let Some(live) = &mut shell.live {
        live.mcp_enabled = true;
    }
    shell.matrix_search.workbench.mcp_query = "context".into();
    ctx.frame(&mut off, &mut shell);
    assert!(!shell.matrix_search.workbench.mcp_query.is_empty());

    let _ = shell.prepare_hide_to_tray();
    assert!(
        shell.matrix_search.workbench.mcp_query.is_empty(),
        "prepare_hide_to_tray must drop transient MatrixSearchStore state"
    );

    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());
}

#[test]
fn detached_generation_result_row_heals_title_and_renders_offscreen() {
    let (mut live, _rx) = sample_live_matrix();
    live.reflected_tools.clear();
    live.rows = vec![MatrixRow {
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        assignment: Assignment {
            id: "tool:tools-media-gen".into(),
            label: "Generation Result".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Dynamic,
        },
    }];

    let props = super::WorkbenchProps {
        palette: *ShellView::new(PageId::Mcp, ThemeMode::Dark, false).palette(),
        hide_accounts: false,
        workspace_is_local: true,
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        tx: live.tx.clone(),
        rows: live.rows.clone(),
        agent_columns: vec![],
        mcp_servers: vec![],
        reflected_tools: vec![],
        mcp_test_results: Default::default(),
        keypools: vec![],
        peers: vec![],
        skills_checked: Default::default(),
        external_skills: vec![],
        external_skills_loading: false,
        current_entry_id: None,
        live_status: live.status,
        live_message: None,
    };
    let rows = super::app_grid::compute_display_rows(&props, &[]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "图像与视频生成");
    assert_eq!(rows[0].health_label, "插件未启用");
    assert!(rows[0].summary_line.contains("未启用"));
}
