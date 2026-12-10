//! `VisualTestContext` 端到端界面测试：
//! - 顶部弹簧 `TabBar` 切换（`已添加与分配 (N)` <-> `发现黄页`）与技能黄页打开即检索（零空白屏）
//! - 二维激活矩阵单元格点击即存、列头批量全开/全关、`常驻/按需` 切换胶囊、`480px` 右侧详情抽屉与 `520px` 粘贴导入弹窗
//! - 缺失核心组件引导跳转「插件管理 · 插件市场」与托盘隐藏后重开窗口重建 `InputState`

use gpui_kit::*;
use tokio::sync::mpsc::UnboundedReceiver;
use zenpie_api::McpServerInfo;
use zenpie_decl::{Assignment, LoadMode, Targets};

use crate::hub::Request;
use crate::matrix::{Capability, MatrixRow};
use crate::pages::demo_capabilities;
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection};
use crate::tokens::{ThemeMode, size};
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

fn click_selector(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing debug_bounds for selector `{selector}`"));
    let center = point(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    );
    cx.simulate_click(center, gpui_kit::Modifiers::none());
    draw(cx);
}

fn click_selector_x_ratio(cx: &mut VisualTestContext, selector: &'static str, ratio: f32) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing debug_bounds for selector `{selector}`"));
    let target = point(
        bounds.origin.x + bounds.size.width * ratio,
        bounds.origin.y + bounds.size.height / 2.0,
    );
    cx.simulate_click(target, gpui_kit::Modifiers::none());
    draw(cx);
}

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
    live.agents = vec!["agent-claude".into(), "agent-codex".into()];
    live.mcp_servers = vec![McpServerInfo {
        id: "context7".into(),
        plugin_id: "mcp-hub".into(),
        label: "Context7".into(),
        url: "https://mcp.context7.com/mcp".into(),
        auth_pool: None,
        auth_headers: vec![],
        source: Some(serde_json::json!({ "registry": "curated" })),
    }];
    live.rows = vec![
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "web_search".into(),
                label: "联网搜索".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "fetch".into(),
                label: "网页抓取".into(),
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

fn configure_shell_capabilities(shell: &mut ShellView) {
    shell.capabilities = demo_capabilities();
}

#[core::prelude::v1::test]
fn visual_matrix_top_switch_toggles_assigned_and_yellow_pages_on_mcp_and_skills() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (live, mut rx) = sample_live_matrix();
            let (view, cx) = cx.add_window_view(|_, _| {
                let mut shell = ShellView::new(PageId::Mcp, ThemeMode::Light, false);
                shell.reduce_motion = true;
                configure_shell_capabilities(&mut shell);
                shell.live = Some(live);
                shell
            });
            let cx: &mut VisualTestContext = cx;
            let handle = cx.update(|window, _| window.window_handle());
            cx.simulate_window_resize(
                handle,
                gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
            );
            draw(cx);
            let _ = drain_commands(&mut rx);

            assert!(cx.debug_bounds("matrix-assigned-grid-root").is_some());
            assert!(cx.debug_bounds("matrix-row-__websearch_group__").is_some());
            assert!(cx.debug_bounds("matrix-row-context7").is_some());

            // Switch MCP top TabBar to `发现黄页`
            click_selector_x_ratio(cx, "matrix-top-switch-mcp", 0.78);
            assert!(cx.debug_bounds("mcp-yellow-pages-root").is_some());
            for cat in ["all", "dev", "docs", "data", "design", "search", "ops"] {
                let sel = Box::leak(format!("mcp-dir-cat-{cat}").into_boxed_str());
                assert!(
                    cx.debug_bounds(sel).is_some(),
                    "missing MCP category chip `{sel}`"
                );
            }
            let cmds = drain_commands(&mut rx);
            assert!(
                cmds.iter().any(|c| matches!(
                    c,
                    Command::Hub { request, .. } if matches!(**request, Request::McpSearch(_))
                )),
                "opening MCP Yellow Pages must immediately dispatch Request::McpSearch"
            );

            // Switch back to `已添加与分配`
            click_selector_x_ratio(cx, "matrix-top-switch-mcp", 0.22);
            assert!(cx.debug_bounds("matrix-assigned-grid-root").is_some());

            // Navigate to `技能库` and switch to `发现黄页` -> must fire empty-query `SkillsSearch` (zero blank screen)
            view.update(cx, |shell, cx| {
                shell.goto(PageId::Skills);
                cx.notify();
            });
            draw(cx);
            let _ = drain_commands(&mut rx);
            assert!(cx.debug_bounds("matrix-row-rust-best-practices").is_some());

            click_selector_x_ratio(cx, "matrix-top-switch-skills", 0.78);
            assert!(cx.debug_bounds("skills-yellow-pages-root").is_some());
            for tp in ["all", "rust", "frontend", "review", "testing", "writing"] {
                let sel = Box::leak(format!("skills-topic-{tp}").into_boxed_str());
                assert!(
                    cx.debug_bounds(sel).is_some(),
                    "missing Skills topic chip `{sel}`"
                );
            }
            let skill_cmds = drain_commands(&mut rx);
            assert!(
                skill_cmds.iter().any(|c| matches!(
                    c,
                    Command::Hub { request, .. }
                        if matches!(&**request, Request::SkillsSearch { query, force: false } if query.is_empty())
                )),
                "opening Skills Yellow Pages must immediately dispatch empty-query Request::SkillsSearch"
            );
        },
        None,
    );
}

#[core::prelude::v1::test]
fn visual_matrix_2d_cell_toggle_column_bulk_load_mode_inspector_and_paste_sheet() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (live, mut rx) = sample_live_matrix();
            let (_view, cx) = cx.add_window_view(|_, _| {
                let mut shell = ShellView::new(PageId::Mcp, ThemeMode::Light, false);
                shell.reduce_motion = true;
                configure_shell_capabilities(&mut shell);
                shell.live = Some(live);
                shell
            });
            let cx: &mut VisualTestContext = cx;
            let handle = cx.update(|window, _| window.window_handle());
            cx.simulate_window_resize(
                handle,
                gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
            );
            draw(cx);
            let _ = drain_commands(&mut rx);

            // 1. Click per-agent toggle cell `matrix-cell-context7-claude` -> turns Global into Specific { ["codex"] }
            click_selector(cx, "matrix-cell-context7-claude");
            let cmds = drain_commands(&mut rx);
            let saved = cmds.iter().find_map(|c| match c {
                Command::SaveMatrix(row) if row.assignment.id == "context7" => Some(row),
                _ => None,
            });
            let saved_row = saved.expect("clicking matrix cell must emit Command::SaveMatrix");
            assert_eq!(
                saved_row.assignment.targets,
                Targets::Specific {
                    agents: vec!["codex".into()]
                }
            );

            // 2. Click column header `matrix-col-hdr-codex` -> opens bulk bar -> click `col-bulk-disable-all`
            click_selector(cx, "matrix-col-hdr-codex");
            assert!(cx.debug_bounds("matrix-col-bulk-bar").is_some());
            click_selector(cx, "col-bulk-disable-all");
            let bulk_cmds = drain_commands(&mut rx);
            assert!(
                bulk_cmds
                    .iter()
                    .any(|c| matches!(c, Command::SaveMatrixBatch(rows) if !rows.is_empty())),
                "column bulk disable must emit Command::SaveMatrixBatch"
            );

            // 3. Click load-mode pill `matrix-mode-context7` -> flips Static to Dynamic
            click_selector(cx, "matrix-mode-context7");
            let mode_cmds = drain_commands(&mut rx);
            let mode_saved = mode_cmds.iter().find_map(|c| match c {
                Command::SaveMatrix(row) if row.assignment.id == "context7" => Some(row),
                _ => None,
            });
            assert_eq!(
                mode_saved.expect("load mode save").assignment.load_mode,
                LoadMode::Dynamic
            );

            // 4. Click `详情` -> opens 480px right Slide-Over Detail Inspector
            click_selector(cx, "matrix-inspect-btn-context7");
            let insp_bounds = cx
                .debug_bounds("matrix-inspector-panel")
                .expect("480px right inspector panel");
            assert!(
                (f32::from(insp_bounds.size.width) - 480.0).abs() <= 2.0,
                "inspector width should be ~480px, got {:?}",
                insp_bounds.size.width
            );
            click_selector(cx, "inspector-close-btn");

            // 5. Click `+ 手动添加 / 粘贴导入` -> opens 520px Paste-Import modal card
            click_selector(cx, "matrix-open-paste-import");
            let paste_bounds = cx
                .debug_bounds("matrix-paste-import-card")
                .expect("520px paste import sheet card");
            assert!(
                (f32::from(paste_bounds.size.width) - 520.0).abs() <= 2.0,
                "paste import modal width should be ~520px, got {:?}",
                paste_bounds.size.width
            );
            click_selector(cx, "paste-modal-close");
        },
        None,
    );
}

#[core::prelude::v1::test]
fn visual_missing_core_module_routes_to_marketplace_and_tray_reopen_recreates_inputs() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let mut cx = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut cx;
            cx.update(gpui_kit::component::init);

            let (mut live1, _rx1) = sample_live_matrix();
            live1.mcp_enabled = false;

            let win1 = cx.open_window(
                gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
                move |_, _| {
                    let mut s = ShellView::new(PageId::Mcp, ThemeMode::Light, false);
                    s.reduce_motion = true;
                    s.capabilities.clear();
                    s.live = Some(live1);
                    s
                },
            );

            {
                let mut vcx1 = VisualTestContext::from_window(win1.into(), cx);
                draw(&mut vcx1);
                assert!(vcx1.debug_bounds("matrix-missing-core-module").is_some());
                click_selector(&mut vcx1, "install-mcp-hub-cta");

                win1.update(&mut vcx1, |shell, _, cx| {
                    assert_eq!(shell.page, PageId::Plugins);
                    let live = shell.live.as_mut().expect("live");
                    assert_eq!(live.plugin_section, PluginSection::Marketplace);
                    assert_eq!(live.marketplace_plugin_category, PluginCategory::Core);
                    live.mcp_enabled = true;

                    // Enable MCP hub, return to PageId::Mcp, render once, then prepare_hide_to_tray
                    configure_shell_capabilities(shell);
                    shell.goto(PageId::Mcp);
                    cx.notify();
                })
                .expect("verify missing-module routing");
                draw(&mut vcx1);
                assert!(vcx1.debug_bounds("matrix-workbench-root").is_some());

                win1.update(&mut vcx1, |shell, window, _| {
                    shell.prepare_hide_to_tray(window);
                })
                .expect("prepare_hide_to_tray");
            }

            // Reopen a brand new window and verify window-scoped MatrixSearchStore recreates cleanly
            let (live2, _rx2) = sample_live_matrix();
            let win2 = cx.open_window(
                gpui_kit::size(px(size::DEFAULT_WINDOW.0), px(size::DEFAULT_WINDOW.1)),
                move |_, _| {
                    let mut s = ShellView::new(PageId::Mcp, ThemeMode::Light, false);
                    s.reduce_motion = true;
                    configure_shell_capabilities(&mut s);
                    s.live = Some(live2);
                    s
                },
            );
            let mut vcx2 = VisualTestContext::from_window(win2.into(), cx);
            draw(&mut vcx2);
            assert!(vcx2.debug_bounds("matrix-workbench-root").is_some());
            assert!(vcx2.debug_bounds("matrix-search-box").is_some());
        },
        None,
    );
}
