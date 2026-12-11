//! 无头 GPUI `debug_bounds` 对齐与几何回归测试：
//! 验证 Skills/MCP 二维矩阵、模型别名表、运行日志、总览近期请求、请求记录、
//! 接口格式兼容、AI 工具行以及脱敏对比表格在像素级上严格对齐（误差 <= 1.0px）。

use std::sync::Arc;

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::component::Root;
use gpui_kit::{AppContext, Bounds, Modifiers, Pixels, TestAppContext, VisualTestContext, point};
use serde_json::json;
use zenpie_decl::{ActionSpec, ActionStyle, PluginUiDescribe};
use zenpie_desktop::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

fn require_bounds(cx: &mut VisualTestContext, selector: &'static str) -> Bounds<Pixels> {
    cx.debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing debug_bounds for `{selector}`"))
}

fn click_bounds(cx: &mut VisualTestContext, selector: &'static str) {
    let b = require_bounds(cx, selector);
    cx.simulate_click(
        point(
            b.origin.x + b.size.width / 2.0,
            b.origin.y + b.size.height / 2.0,
        ),
        Modifiers::none(),
    );
    draw(cx);
}

fn assert_near(actual: f32, expected: f32, label: &str) {
    let diff = (actual - expected).abs();
    assert!(
        diff <= 1.0,
        "{label}: expected {expected:.2}, got {actual:.2} (diff {diff:.2} > 1.0)"
    );
}

fn assert_same_x_and_w(a: Bounds<Pixels>, b: Bounds<Pixels>, label: &str) {
    assert_near(
        f32::from(a.origin.x),
        f32::from(b.origin.x),
        &format!("{label} origin.x"),
    );
    assert_near(
        f32::from(a.size.width),
        f32::from(b.size.width),
        &format!("{label} width"),
    );
}

fn assert_same_center_x(a: Bounds<Pixels>, b: Bounds<Pixels>, label: &str) {
    let ac = f32::from(a.origin.x) + f32::from(a.size.width) / 2.0;
    let bc = f32::from(b.origin.x) + f32::from(b.size.width) / 2.0;
    assert_near(ac, bc, &format!("{label} center.x"));
}

#[test]
fn visual_alignment_matrix_header_cells_and_actions_match_within_1px() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut app = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut app;
            cx.update(gpui_kit::component::init);
            cx.update(|cx| set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx));

            let shell = cx.new(|_| ShellView::new(PageId::Skills, ThemeMode::Light, true));
            let _tap = shell.update(cx, |s, cx| {
                let tap = s.connect_plugin_test_tap(cx);
                s.seed_visual_alignment_fixtures(cx);
                tap
            });
            let s_win = shell.clone();
            let (_root, cx) = cx.add_window_view(move |window, cx| Root::new(s_win, window, cx));
            draw(cx);

            // Skills matrix
            assert_same_x_and_w(
                require_bounds(cx, "matrix-hdr-left"),
                require_bounds(cx, "matrix-left-rust-best-practices"),
                "skills left column",
            );
            assert_same_center_x(
                require_bounds(cx, "matrix-col-hdr-pi"),
                require_bounds(cx, "matrix-cell-rust-best-practices-pi"),
                "skills col pi vs cell",
            );
            assert_same_center_x(
                require_bounds(cx, "matrix-col-hdr-zed"),
                require_bounds(cx, "matrix-cell-rust-best-practices-zed"),
                "skills col zed vs cell",
            );
            assert_same_center_x(
                require_bounds(cx, "matrix-col-hdr-claude"),
                require_bounds(cx, "matrix-cell-rust-best-practices-claude"),
                "skills col claude vs cell",
            );
            assert_same_x_and_w(
                require_bounds(cx, "matrix-hdr-actions"),
                require_bounds(cx, "matrix-right-rust-best-practices"),
                "skills right actions",
            );

            // MCP matrix
            shell.update(cx, |s, cx| s.navigate_to(PageId::Mcp, cx));
            draw(cx);
            assert_same_x_and_w(
                require_bounds(cx, "matrix-hdr-left"),
                require_bounds(cx, "matrix-left-__websearch_group__"),
                "mcp left column",
            );
            assert_same_center_x(
                require_bounds(cx, "matrix-col-hdr-pi"),
                require_bounds(cx, "matrix-cell-__websearch_group__-pi"),
                "mcp col pi vs cell",
            );
            assert_same_center_x(
                require_bounds(cx, "matrix-col-hdr-zed"),
                require_bounds(cx, "matrix-cell-__websearch_group__-zed"),
                "mcp col zed vs cell",
            );
            assert_same_center_x(
                require_bounds(cx, "matrix-col-hdr-claude"),
                require_bounds(cx, "matrix-cell-__websearch_group__-claude"),
                "mcp col claude vs cell",
            );
            assert_same_x_and_w(
                require_bounds(cx, "matrix-hdr-actions"),
                require_bounds(cx, "matrix-right-__websearch_group__"),
                "mcp right actions",
            );

            drop(exec);
        },
        None,
    );
}

#[test]
fn visual_alignment_across_routes_protocol_overview_requests_logs_agents_and_redact_diff() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut app = TestAppContext::build(dispatcher.clone(), None);
            let cx = &mut app;
            cx.update(gpui_kit::component::init);
            cx.update(|cx| set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx));

            let shell = cx.new(|_| ShellView::new(PageId::Routing, ThemeMode::Dark, true));
            let _tap = shell.update(cx, |s, cx| {
                let tap = s.connect_plugin_test_tap(cx);
                s.seed_visual_alignment_fixtures(cx);
                s.select_alignment_routing_tab("routes", cx);
                tap
            });
            let s_win = shell.clone();
            let (_root, cx) = cx.add_window_view(move |window, cx| Root::new(s_win, window, cx));
            draw(cx);

            // 1. Route aliases: composer key & arrow align with saved rows + fixed trailing actions
            let comp_key = require_bounds(cx, "rt-alias-composer-key");
            let comp_arrow = require_bounds(cx, "rt-alias-composer-arrow");
            let row0_key = require_bounds(cx, "rt-alias-row-key-0");
            let row1_key = require_bounds(cx, "rt-alias-row-key-1");
            let row0_arrow = require_bounds(cx, "rt-alias-row-arrow-0");
            let row1_arrow = require_bounds(cx, "rt-alias-row-arrow-1");
            let row0_act = require_bounds(cx, "rt-alias-row-actions-0");
            let row1_act = require_bounds(cx, "rt-alias-row-actions-1");
            assert_same_x_and_w(comp_key, row0_key, "alias composer vs row 0 key");
            assert_same_x_and_w(row0_key, row1_key, "alias row 0 vs row 1 key");
            assert_same_center_x(comp_arrow, row0_arrow, "alias composer vs row 0 arrow");
            assert_same_center_x(row0_arrow, row1_arrow, "alias row 0 vs row 1 arrow");
            assert_same_x_and_w(row0_act, row1_act, "alias trailing actions");

            // 2. Protocol: endpoints vs passthrough left label & copy column + 4x4 matrix
            shell.update(cx, |s, cx| s.select_alignment_routing_tab("protocol", cx));
            draw(cx);
            let ep_left = require_bounds(cx, "protocol-ep-left-0");
            let pass_left = require_bounds(cx, "protocol-pass-left-0");
            assert_near(
                f32::from(ep_left.size.width),
                164.0,
                "protocol-ep-left-0 width",
            );
            assert_same_x_and_w(ep_left, pass_left, "protocol endpoints vs passthrough left");
            assert_same_x_and_w(
                require_bounds(cx, "protocol-ep-copy-0"),
                require_bounds(cx, "protocol-pass-copy-0"),
                "protocol copy button slot",
            );
            assert_same_x_and_w(
                require_bounds(cx, "protocol-matrix-hdr-0"),
                require_bounds(cx, "protocol-matrix-cell-0-0"),
                "protocol 4x4 col 0",
            );
            assert_same_x_and_w(
                require_bounds(cx, "protocol-matrix-hdr-1"),
                require_bounds(cx, "protocol-matrix-cell-0-1"),
                "protocol 4x4 col 1",
            );
            assert_same_x_and_w(
                require_bounds(cx, "protocol-matrix-hdr-2"),
                require_bounds(cx, "protocol-matrix-cell-0-2"),
                "protocol 4x4 col 2",
            );
            assert_same_x_and_w(
                require_bounds(cx, "protocol-matrix-hdr-3"),
                require_bounds(cx, "protocol-matrix-cell-0-3"),
                "protocol 4x4 col 3",
            );

            // 3. Overview recent traces tabular slots
            shell.update(cx, |s, cx| s.navigate_to(PageId::Overview, cx));
            draw(cx);
            assert_same_x_and_w(
                require_bounds(cx, "ov-trace-tok-0"),
                require_bounds(cx, "ov-trace-tok-1"),
                "overview trace tok",
            );
            assert_same_x_and_w(
                require_bounds(cx, "ov-trace-ms-0"),
                require_bounds(cx, "ov-trace-ms-1"),
                "overview trace ms",
            );
            assert_same_x_and_w(
                require_bounds(cx, "ov-trace-status-0"),
                require_bounds(cx, "ov-trace-status-1"),
                "overview trace status",
            );

            // 4. Requests compact rows tabular latency & status badge slots
            shell.update(cx, |s, cx| s.navigate_to(PageId::Requests, cx));
            draw(cx);
            assert_same_x_and_w(
                require_bounds(cx, "req-row-latency-0"),
                require_bounds(cx, "req-row-latency-1"),
                "requests latency column",
            );
            assert_same_x_and_w(
                require_bounds(cx, "req-row-status-0"),
                require_bounds(cx, "req-row-status-1"),
                "requests status column",
            );

            // 5. Logs: live stream + file browser structured columns
            shell.update(cx, |s, cx| s.navigate_to(PageId::Logs, cx));
            draw(cx);
            let live_ts0 = require_bounds(cx, "live-log-ts-0");
            let live_msg0 = require_bounds(cx, "live-log-msg-0");
            assert_near(
                f32::from(live_ts0.origin.y),
                f32::from(live_msg0.origin.y),
                "live log ts vs msg y",
            );
            assert_same_x_and_w(live_ts0, require_bounds(cx, "live-log-ts-1"), "live log ts");
            assert_same_x_and_w(
                require_bounds(cx, "live-log-level-0"),
                require_bounds(cx, "live-log-level-1"),
                "live log level",
            );
            assert_same_x_and_w(
                require_bounds(cx, "live-log-src-0"),
                require_bounds(cx, "live-log-src-1"),
                "live log src",
            );
            assert_same_x_and_w(
                live_msg0,
                require_bounds(cx, "live-log-msg-1"),
                "live log msg",
            );

            click_bounds(cx, "logs-mode-1");
            assert_same_x_and_w(
                require_bounds(cx, "log-tail-ts-0"),
                require_bounds(cx, "log-tail-ts-1"),
                "log tail ts",
            );
            assert_same_x_and_w(
                require_bounds(cx, "log-tail-level-0"),
                require_bounds(cx, "log-tail-level-1"),
                "log tail level",
            );
            assert_same_x_and_w(
                require_bounds(cx, "log-tail-src-0"),
                require_bounds(cx, "log-tail-src-1"),
                "log tail src",
            );
            assert_same_x_and_w(
                require_bounds(cx, "log-tail-msg-0"),
                require_bounds(cx, "log-tail-msg-1"),
                "log tail msg",
            );

            // 6. Agents: active & inactive rows fixed columns + trailing slots
            shell.update(cx, |s, cx| s.navigate_to(PageId::Agents, cx));
            draw(cx);
            assert_same_x_and_w(
                require_bounds(cx, "agent-row-name-agent-claude"),
                require_bounds(cx, "agent-row-name-agent-codex"),
                "agents row name",
            );
            assert_same_x_and_w(
                require_bounds(cx, "agent-row-model-agent-claude"),
                require_bounds(cx, "agent-row-model-agent-codex"),
                "agents row model",
            );
            assert_same_x_and_w(
                require_bounds(cx, "agent-row-context-agent-claude"),
                require_bounds(cx, "agent-row-context-agent-codex"),
                "agents row context",
            );
            assert_same_x_and_w(
                require_bounds(cx, "agent-row-actions-agent-claude"),
                require_bounds(cx, "agent-row-actions-agent-codex"),
                "agents row actions",
            );
            click_bounds(cx, "agents-toggle-inactive");
            assert_same_x_and_w(
                require_bounds(cx, "agent-inactive-actions-0"),
                require_bounds(cx, "agent-inactive-actions-1"),
                "agents inactive trailing actions",
            );

            // 7. Redact diff table columns >= 176px & aligned header/row geometry
            let redact_row = InstalledPluginRow {
                id: "middleware-redact".into(),
                name: "敏感信息脱敏".into(),
                version: "0.0.3".into(),
                kind: "wasm".into(),
                host: PluginHost::Gateway,
                slots: vec!["middleware".into()],
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "已激活".into(),
                sha256: None,
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: json!({}),
            };
            let describe = PluginUiDescribe {
                actions: vec![ActionSpec {
                    id: "test_redact".into(),
                    label: "试跑脱敏".into(),
                    style: ActionStyle::Primary,
                    ..Default::default()
                }],
                ..Default::default()
            };
            shell.update(cx, |s, cx| {
                s.seed_plugin_test_state(
                    LocalPluginsSnapshot {
                        installed: vec![redact_row],
                        ..LocalPluginsSnapshot::default()
                    },
                    None,
                    cx,
                );
                s.set_plugin_test_ui("middleware-redact", Some(describe), None, None, cx);
                s.set_plugin_action_result(
                    "middleware-redact",
                    "test_redact",
                    json!({
                        "ok": true,
                        "message": "命中 1 处敏感信息，还原校验通过",
                        "original_text": "token=secret_value_123",
                        "redacted_text": "token=<CUSTOM_SECRET_01>",
                        "restored_text": "token=secret_value_123",
                        "placeholder_count": 1,
                        "unrestored_count": 0,
                        "replaced_counts": { "自定义密钥": 1 },
                        "replacements": [{
                            "placeholder": "<CUSTOM_SECRET_01>",
                            "kind": "自定义密钥",
                            "original": "secret_value_123"
                        }]
                    }),
                    cx,
                );
                s.navigate_to(PageId::Plugins, cx);
                s.open_plugin_inspector("middleware-redact".into());
            });
            draw(cx);
            let hdr_ph = require_bounds(cx, "redact-diff-hdr-placeholder");
            let row_ph = require_bounds(cx, "redact-diff-row-0-placeholder");
            assert!(
                f32::from(hdr_ph.size.width) >= 176.0,
                "placeholder column must be >= 176px, got {:?}",
                hdr_ph.size.width
            );
            assert_same_x_and_w(hdr_ph, row_ph, "redact diff placeholder column");
            assert_same_x_and_w(
                require_bounds(cx, "redact-diff-hdr-kind"),
                require_bounds(cx, "redact-diff-row-0-kind"),
                "redact diff kind column",
            );
            assert_same_x_and_w(
                require_bounds(cx, "redact-diff-hdr-original"),
                require_bounds(cx, "redact-diff-row-0-original"),
                "redact diff original column",
            );

            drop(exec);
        },
        None,
    );
}
