//! CPUI `Offscreen` 无头渲染与像素对齐几何回归测试：
//! - 二维工具分配矩阵表头缩进（`24 + 14 + 1 = 39px`）与每一列 Agent 复选框中心 `<= 1.0px` 严格对齐
//! - 顶部 `已添加与分配 (N)` <-> `市场` 切换、MCP 7 分类胶囊、技能市场零空白屏（默认精选不为空）与即时拉取请求
//! - 智能粘贴明文密钥剥离、缺失核心组件引导及托盘隐藏重置工作台状态

use cpui::{Context, Offscreen, Theme};
use tokio::sync::mpsc::UnboundedReceiver;
use zenpie_api::{McpServerInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, Targets};

use super::MatrixPageTab;
use super::app_grid::{AGENT_COL_W, TABLE_LOAD_MODE_COL_W, TABLE_ROW_PX, TABLE_SWITCH_COL_W};
use super::paste_import::PasteImportState;
use crate::hub::Request;
use crate::matrix::{Capability, MatrixRow, apply_column_bulk_toggle, toggle_agent_on_assignment};
use crate::session::Command;
use crate::shell::{CapabilityPlugin, PageId};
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
        canonical_slug: None,
        oauth: None,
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
            ..ReflectedToolInfo::default()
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
            ..ReflectedToolInfo::default()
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
            ..ReflectedToolInfo::default()
        },
    ];
    live.mcp_curated_meta_plugin = Some("mcp-hub".into());
    live.mcp_curated_meta = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "sources": [
            {"id": "all", "label": "全部"},
            {"id": "curated", "label": "官方精选", "badge_label": "官方精选", "preview_hint": "curated"}
        ],
        "categories": [
            {"code": "all", "label": "全部"},
            {"code": "dev", "label": "代码与 Git"},
            {"code": "docs", "label": "文档检索"},
            {"code": "data", "label": "数据库与云"},
            {"code": "design", "label": "设计与协作"},
            {"code": "search", "label": "搜索与网页"},
            {"code": "ops", "label": "运维监控"}
        ]
    }))
    .expect("sample mcp meta");
    live.skills_curated_meta_plugin = Some("skills-hub".into());
    live.skills_curated_meta = serde_json::from_value(serde_json::json!({
        "schema_version": 1,
        "topics": [
            {"code": "all", "label": "全部"},
            {"code": "rust", "label": "Rust 与系统"}
        ],
        "entries": [{
            "repository": "leonardomso/rust-skills",
            "skill_id": "rust-skills",
            "name": "Rust Best Practices",
            "topic": "rust",
            "summary_zh": "编写地道、安全、高性能的 Rust 代码"
        }]
    }))
    .expect("sample skills meta");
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

fn test_capabilities() -> Vec<CapabilityPlugin> {
    vec![
        CapabilityPlugin {
            plugin_id: "mcp-hub".into(),
            slot: "mcp".into(),
            label: "MCPs".into(),
            layout: zenpie_decl::PageLayout::MasterDetail,
        },
        CapabilityPlugin {
            plugin_id: "skills-hub".into(),
            slot: "skills".into(),
            label: "技能库".into(),
            layout: zenpie_decl::PageLayout::MasterDetail,
        },
    ]
}

fn make_shell(page: PageId, live: LiveMatrix) -> ShellView {
    let mut shell = ShellView::new(page, ThemeMode::Light, false);
    shell.reduce_motion = true;
    shell.capabilities = test_capabilities();
    shell.live = Some(live);
    shell
}

#[test]
fn matrix_2d_header_indent_and_checkbox_centers_align_within_one_pixel_offscreen() {
    assert_eq!(TABLE_ROW_PX, 20.0);
    assert_eq!(AGENT_COL_W, 108.0);
    assert_eq!(TABLE_LOAD_MODE_COL_W, 96.0);
    assert_eq!(TABLE_SWITCH_COL_W, 96.0);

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
    assert!(
        probes.mcp_table_card_height > 80.0,
        "MCP unified table card must grow to fit header and rows (got height {:.2}px)",
        probes.mcp_table_card_height
    );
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

    // Skills page uses the exact same unified table card layout and <= 1.0px alignment
    shell.goto(PageId::Skills);
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    let skill_probes = &shell.matrix_search.workbench.test_probes;
    assert!(
        skill_probes.mcp_table_card_height > 80.0,
        "Skills unified table card must grow to fit header and rows (got {:.2}px)",
        skill_probes.mcp_table_card_height
    );
    assert!(
        skill_probes
            .row_ids_rendered
            .iter()
            .any(|id| id == "rust-best-practices")
    );
    for (col_id, &hdr_cx) in &skill_probes.header_col_centers {
        let cell_cx = skill_probes
            .cell_centers
            .get(&("rust-best-practices".to_string(), col_id.clone()))
            .copied()
            .unwrap_or_else(|| panic!("missing skills cell center for ({col_id})"));
        let delta = (hdr_cx - cell_cx).abs();
        assert!(
            delta <= 1.0,
            "skills column `{col_id}` misaligned: header_cx={hdr_cx:.2}, cell_cx={cell_cx:.2}, delta={delta:.2}px"
        );
    }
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

    // Switch MCP to `市场` -> renders all 7 categories and fires Request::McpSearch immediately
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

    // Switch to Skills -> `市场` -> curated list must not be empty & empty-query SkillsSearch fires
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

    // 3. Smart paste applies plugin-returned MCP parse response & scrubs plaintext secret immediately
    let mut paste = PasteImportState::new(
        Capability::Mcp,
        "mcp-hub".into(),
        cols,
        None,
        Some(r#"{"mcpServers":{"demo":{"url":"https://mcp.demo.dev/mcp"}}}"#.into()),
    );
    let parsed = crate::matrix::paste::decode_mcp_import_response(&serde_json::json!({
        "scrubbed_text": r#"{"mcpServers":{"demo":{"url":"https://mcp.demo.dev/mcp","headers":{"Authorization":"<已移入下方加密密钥栏>"}}}}"#,
        "had_inline_secrets": true,
        "servers": [{
            "id": "demo",
            "label": "Demo",
            "transport": "http",
            "url": "https://mcp.demo.dev/mcp",
            "command": "",
            "args": [],
            "secrets": [{
                "kind": "header",
                "name": "Authorization",
                "bearer": true,
                "value": "sk-secret-token-123456"
            }]
        }]
    }))
    .expect("decode plugin parse");
    paste.apply_parsed_mcp_import(parsed);
    assert!(paste.scrubbed_notice, "inline secret must be scrubbed");
    assert!(
        !paste
            .paste_form
            .text
            .get("raw")
            .is_some_and(|s| s.contains("sk-secret-token-123456")),
        "plaintext secret must never remain in visible textarea"
    );
    assert_eq!(paste.parsed_mcp_items.len(), 1);
    assert_eq!(paste.paste_secrets.len(), 1);
    assert!(!format!("{:?}", paste.paste_secrets[0]).contains("sk-secret-token-123456"));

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
    shell.capabilities = test_capabilities();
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
        reduce_motion: true,
        key_sheet_open: false,
        hide_accounts: false,
        workspace_is_local: true,
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        plugin_ui: None,
        plugin_ui_loading: false,
        plugin_ui_error: None,
        tx: live.tx.clone(),
        rows: live.rows.clone(),
        agent_columns: vec![],
        mcp_servers: vec![],
        reflected_tools: vec![],
        mcp_test_results: Default::default(),
        keypools: vec![],
        peers: vec![],
        external_skills: vec![],
        external_skills_loading: false,
        current_entry_id: None,
        live_status: live.status,
        live_message: None,
        mcp_curated_meta: Default::default(),
        skills_curated_meta: Default::default(),
    };
    let rows = super::app_grid::compute_display_rows(&props, &[]);
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].title, "media-gen");
    assert_eq!(rows[0].health_label, "插件未启用");
    assert!(rows[0].summary_line.contains("未启用"));
}

fn sample_mcp_plugin_ui() -> zenpie_decl::PluginUiDescribe {
    use serde_json::json;
    use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, FieldSpec, SelectOption, VisibleWhen};

    zenpie_decl::PluginUiDescribe {
        actions: vec![
            ActionSpec {
                id: "paste_mcp_import".into(),
                label: "粘贴导入".into(),
                description: None,
                style: ActionStyle::Primary,
                confirm: None,
                inputs: vec![FieldSpec {
                    key: "raw".into(),
                    label: "粘贴 MCP 配置、地址或命令".into(),
                    description: None,
                    kind: FieldKind::MultilineText,
                    required: true,
                    default: None,
                    placeholder: Some("粘贴 JSON / URL / 命令".into()),
                    group: None,
                    visible_when: None,
                    advanced: false,
                }],
            },
            ActionSpec {
                id: "add_mcp_server".into(),
                label: "手动添加 MCP".into(),
                description: None,
                style: ActionStyle::Primary,
                confirm: None,
                inputs: vec![
                    FieldSpec {
                        key: "transport".into(),
                        label: "传输方式".into(),
                        description: None,
                        kind: FieldKind::Select {
                            options: vec![
                                SelectOption {
                                    value: "http".into(),
                                    label: "HTTP / 本机回环".into(),
                                    description: None,
                                },
                                SelectOption {
                                    value: "stdio".into(),
                                    label: "本机 stdio 命令".into(),
                                    description: None,
                                },
                            ],
                        },
                        required: true,
                        default: Some(json!("http")),
                        placeholder: None,
                        group: None,
                        visible_when: None,
                        advanced: false,
                    },
                    FieldSpec {
                        key: "label".into(),
                        label: "显示名称".into(),
                        description: None,
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: None,
                        advanced: false,
                    },
                    FieldSpec {
                        key: "id".into(),
                        label: "服务 ID".into(),
                        description: None,
                        kind: FieldKind::Text,
                        required: false,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: None,
                        advanced: true,
                    },
                    FieldSpec {
                        key: "url".into(),
                        label: "服务地址".into(),
                        description: None,
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: Some(VisibleWhen {
                            field: "transport".into(),
                            equals: json!("http"),
                        }),
                        advanced: false,
                    },
                    FieldSpec {
                        key: "command".into(),
                        label: "启动命令".into(),
                        description: None,
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: Some(VisibleWhen {
                            field: "transport".into(),
                            equals: json!("stdio"),
                        }),
                        advanced: false,
                    },
                    FieldSpec {
                        key: "args".into(),
                        label: "启动参数".into(),
                        description: None,
                        kind: FieldKind::StringList,
                        required: false,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: Some(VisibleWhen {
                            field: "transport".into(),
                            equals: json!("stdio"),
                        }),
                        advanced: false,
                    },
                ],
            },
            ActionSpec {
                id: "edit_mcp_server".into(),
                label: "编辑 MCP 服务".into(),
                description: None,
                style: ActionStyle::Primary,
                confirm: None,
                inputs: vec![
                    FieldSpec {
                        key: "label".into(),
                        label: "显示名称".into(),
                        description: None,
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: None,
                        advanced: false,
                    },
                    FieldSpec {
                        key: "command".into(),
                        label: "启动命令".into(),
                        description: None,
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: Some(VisibleWhen {
                            field: "transport".into(),
                            equals: json!("stdio"),
                        }),
                        advanced: false,
                    },
                    FieldSpec {
                        key: "args".into(),
                        label: "启动参数".into(),
                        description: None,
                        kind: FieldKind::StringList,
                        required: false,
                        default: None,
                        placeholder: None,
                        group: None,
                        visible_when: Some(VisibleWhen {
                            field: "transport".into(),
                            equals: json!("stdio"),
                        }),
                        advanced: false,
                    },
                ],
            },
        ],
        ..zenpie_decl::PluginUiDescribe::default()
    }
}

#[test]
fn generic_action_spec_form_drives_mcp_add_visible_when_and_plugin_paste_import() {
    let desc = sample_mcp_plugin_ui();
    let add_inputs = &desc.actions[1].inputs;
    let mut state = PasteImportState::new(
        Capability::Mcp,
        "mcp-hub".into(),
        vec!["claude".into()],
        Some(&desc),
        None,
    );

    // Default transport from ActionSpec is "http": url visible, command/args hidden
    assert!(state.manual_form.is_visible(&add_inputs[3], add_inputs));
    assert!(!state.manual_form.is_visible(&add_inputs[4], add_inputs));
    assert!(!state.manual_form.is_visible(&add_inputs[5], add_inputs));

    // Switch transport to "stdio" generically -> url hidden, command/args visible
    state
        .manual_form
        .select
        .insert("transport".into(), "stdio".into());
    assert!(!state.manual_form.is_visible(&add_inputs[3], add_inputs));
    assert!(state.manual_form.is_visible(&add_inputs[4], add_inputs));
    assert!(state.manual_form.is_visible(&add_inputs[5], add_inputs));

    state
        .manual_form
        .text
        .insert("label".into(), "My Stdio".into());
    state
        .manual_form
        .text
        .insert("command".into(), "uvx".into());
    state
        .manual_form
        .text
        .insert("args".into(), "mcp-server\n--dir\n/tmp/a b".into());
    let vals = state
        .manual_form
        .build_values(add_inputs)
        .expect("stdio values");
    assert_eq!(vals["transport"], serde_json::json!("stdio"));
    assert_eq!(vals["command"], serde_json::json!("uvx"));
    assert_eq!(
        vals["args"],
        serde_json::json!(["mcp-server", "--dir", "/tmp/a b"])
    );
    assert!(!vals.contains_key("url"));

    // Apply plugin parse_mcp_import response with stdio env secret
    let parsed = crate::matrix::paste::decode_mcp_import_response(&serde_json::json!({
        "scrubbed_text": "{\"mcpServers\":{\"cli\":{\"command\":\"uvx\"}}}",
        "had_inline_secrets": true,
        "servers": [{
            "id": "cli",
            "label": "CLI",
            "transport": "stdio",
            "url": "",
            "command": "uvx",
            "args": ["mcp-git"],
            "secrets": [{
                "kind": "env",
                "name": "API_TOKEN",
                "bearer": false,
                "value": "secret-xyz"
            }]
        }]
    }))
    .expect("decode");
    state.apply_parsed_mcp_import(parsed);
    assert!(state.scrubbed_notice);
    assert_eq!(state.paste_secrets.len(), 1);
    assert_eq!(state.paste_secrets[0].kind, "env");
    assert_eq!(state.paste_secrets[0].secret, "secret-xyz");
    assert!(!format!("{:?}", state.paste_secrets[0]).contains("secret-xyz"));
}

#[test]
fn stdio_and_loopback_mcp_rows_chips_missing_env_and_inspector_render_offscreen() {
    let (mut live, _rx) = sample_live_matrix();
    live.plugin_ui_cache
        .insert("mcp-hub".into(), sample_mcp_plugin_ui());
    live.mcp_servers.push(McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "local-http".into(),
        label: "Local HTTP".into(),
        url: "http://127.0.0.1:17321/mcp".into(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        auth_pool: None,
        auth_headers: Vec::new(),
        source: None,
        canonical_slug: None,
        oauth: None,
    });
    live.mcp_servers.push(McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "local-stdio".into(),
        label: "Local Stdio".into(),
        url: String::new(),
        command: Some("uvx".into()),
        args: vec!["mcp-server".into()],
        env: vec![zenpie_api::McpServerEnvInfo {
            name: "API_KEY".into(),
            pool: "mcp-local-stdio-env-0".into(),
            keys: Vec::new(),
        }],
        auth_pool: None,
        auth_headers: Vec::new(),
        source: None,
        canonical_slug: None,
        oauth: None,
    });
    live.rows.push(MatrixRow {
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        assignment: Assignment {
            id: "local-http".into(),
            label: "Local HTTP".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
    });
    live.rows.push(MatrixRow {
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        assignment: Assignment {
            id: "local-stdio".into(),
            label: "Local Stdio".into(),
            enabled: true,
            targets: Targets::Global,
            load_mode: LoadMode::Static,
        },
    });

    let props = super::WorkbenchProps {
        palette: *ShellView::new(PageId::Mcp, ThemeMode::Light, false).palette(),
        reduce_motion: true,
        key_sheet_open: false,
        hide_accounts: false,
        workspace_is_local: true,
        capability: Capability::Mcp,
        plugin_id: "mcp-hub".into(),
        plugin_ui: Some(sample_mcp_plugin_ui()),
        plugin_ui_loading: false,
        plugin_ui_error: None,
        tx: live.tx.clone(),
        rows: live
            .rows
            .iter()
            .filter(|r| r.capability == Capability::Mcp)
            .cloned()
            .collect(),
        agent_columns: vec![],
        mcp_servers: live.mcp_servers.clone(),
        reflected_tools: vec![],
        mcp_test_results: Default::default(),
        keypools: vec![],
        peers: vec![],
        external_skills: vec![],
        external_skills_loading: false,
        current_entry_id: None,
        live_status: live.status,
        live_message: None,
        mcp_curated_meta: Default::default(),
        skills_curated_meta: Default::default(),
    };
    let rows = super::app_grid::compute_display_rows(&props, &[]);
    let local_http = rows
        .iter()
        .find(|r| r.row_id == "local-http")
        .expect("local-http");
    assert_eq!(local_http.source_chip, "HTTP");
    let local_stdio = rows
        .iter()
        .find(|r| r.row_id == "local-stdio")
        .expect("local-stdio");
    assert_eq!(local_stdio.source_chip, "stdio");
    assert_eq!(local_stdio.health_label, "待填密钥");
    assert_eq!(local_stdio.summary_line, "uvx mcp-server");

    // Render stdio inspector drawer + plugin-driven edit sheet + paste sheet offscreen without panics
    let stdio_srv = live.mcp_servers.last().cloned().expect("stdio server");
    let mut shell = make_shell(PageId::Mcp, live);
    shell.matrix_search.workbench.inspected_entry_id = Some("local-stdio".into());
    shell.open_mcp_server_editor(stdio_srv);
    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());

    // When mcp-hub is absent, rendering PageId::Mcp closes open MCP edit/paste/sources sheets
    shell.matrix_search.workbench.open_mcp_sources_drawer();
    shell.capabilities.clear();
    if let Some(live) = &mut shell.live {
        live.mcp_enabled = false;
    }
    ctx.frame(&mut off, &mut shell);
    assert!(!shell.models_ui.key_sheets.has_mcp_edit());
    assert!(shell.matrix_search.workbench.paste_sheet.is_none());
    assert!(!shell.matrix_search.workbench.mcp_sources_open);
}

#[test]
fn mcp_sources_drawer_renders_sources_and_closes_on_capability_switch() {
    let (live, _rx) = sample_live_matrix();
    let mut shell = make_shell(PageId::Mcp, live);
    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

    shell.matrix_search.workbench.open_mcp_sources_drawer();
    ctx.frame(&mut off, &mut shell);

    let probes = &shell.matrix_search.workbench.test_probes;
    assert!(
        probes.mcp_sources_drawer_rendered,
        "opening MCP market sources drawer must render the slide-over sheet"
    );
    assert_eq!(
        probes.mcp_sources_count_rendered, 2,
        "drawer must render all sources declared by mcp_curated_meta"
    );

    // Switching to Skills page automatically closes the MCP sources drawer
    shell.goto(PageId::Skills);
    ctx.frame(&mut off, &mut shell);
    assert!(!shell.matrix_search.workbench.mcp_sources_open);
    assert!(
        !shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_sources_drawer_rendered
    );
}

#[test]
fn mcp_inspector_renders_discovered_tools_list_offscreen() {
    let (mut live, _rx) = sample_live_matrix();
    live.mcp_test_results.insert(
        "context7".into(),
        zenpie_api::McpServerTestResult {
            id: "context7".into(),
            ok: true,
            tool_count: Some(2),
            tools: vec![
                zenpie_api::McpServerToolInfo {
                    name: "resolve-library-id".into(),
                    title: Some("Resolve Library".into()),
                    description: "Resolve a package name to a Context7 library ID.".into(),
                },
                zenpie_api::McpServerToolInfo {
                    name: "get-library-docs".into(),
                    title: None,
                    description: "Fetch up-to-date documentation for a library.".into(),
                },
            ],
            latency_ms: 142,
            message: None,
        },
    );
    let mut shell = make_shell(PageId::Mcp, live);
    shell.matrix_search.workbench.inspected_entry_id = Some("context7".into());
    let mut off =
        Offscreen::new(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    assert!(!off.snapshot().pixels.is_empty());
}
