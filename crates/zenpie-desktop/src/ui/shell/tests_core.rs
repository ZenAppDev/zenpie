use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{Bounds, MouseButton, WindowBounds, WindowOptions, point, px, size};

use super::orrery_bridge::{
    aggregate_key_counts, build_orrery_call_records, format_timestamp_hms, latest_ttft_ms,
    selected_orrery_telemetry,
};
use super::topbar::{GatewayHealth, compute_gateway_health, nav_badge_tooltip};
use super::*;
use crate::demo::{DemoDataset, DemoMode};
use crate::matrix::Capability;
use crate::orrery::{CameraPose, HitTarget};
use crate::session::{Command, Update};
use crate::theme::{apply_theme, register_fonts, zp_mode};
use crate::tokens::ThemeMode;
use crate::ui::capabilities::bind_capabilities_keys;
use crate::ui::components::StatusTone;
use crate::ui::models::bind_models_keys;
use crate::ui::state::{DesktopModel, DesktopStore, StoreMode, SystemSection};
use crate::ui::workbench::bind_workbench_keys;

#[test]
fn nav_tab_and_orrery_pose_cli_parsing_cover_all_variants() {
    assert_eq!(NavTab::from_cli_str("workbench"), Some(NavTab::Workbench));
    assert_eq!(NavTab::from_cli_str("Models"), Some(NavTab::Models));
    assert_eq!(
        NavTab::from_cli_str("capabilities"),
        Some(NavTab::Capabilities)
    );
    assert_eq!(NavTab::from_cli_str("plugins"), Some(NavTab::Plugins));
    assert_eq!(NavTab::from_cli_str("unknown"), None);

    assert_eq!(parse_orrery_pose("expanded"), Some(CameraPose::Expanded));
    assert_eq!(
        parse_orrery_pose("OPERATIONAL"),
        Some(CameraPose::Operational)
    );
    assert_eq!(parse_orrery_pose("invalid"), None);
}

#[test]
fn orrery_telemetry_timestamps_gateway_health_and_badge_tooltips_are_accurate() {
    assert_eq!(format_timestamp_hms(0), "00:00:00");
    assert_eq!(
        format_timestamp_hms(crate::demo::DEMO_REFERENCE_NOW_MS - 6_500),
        "15:59:53"
    );

    let mut normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    let calls = build_orrery_call_records(&normal);
    assert_eq!(calls.len(), 3);
    for rec in &calls {
        let ts = rec
            .timestamp
            .as_deref()
            .expect("真实追踪应包含 HH:MM:SS 时间戳");
        assert_eq!(ts.len(), 8);
        assert_eq!(&ts[2..3], ":");
        assert_eq!(&ts[5..6], ":");
    }
    assert!(!calls[0].is_tool);
    assert_eq!(calls[0].pool_label.as_ref(), "sonnet-4-6");
    assert!(calls[1].is_tool);
    assert_eq!(calls[1].pool_label.as_ref(), "context7");

    // 平静默认启动态：无 429 限流、无待写入角标、选中 Agent (opencode) 遥测正确
    assert_eq!(latest_ttft_ms(&normal), Some(38));
    assert_eq!(selected_orrery_telemetry(&normal), (44.0, Some(38)));
    assert_eq!(aggregate_key_counts(&normal), Some((7, 8)));

    let (health, limited) = compute_gateway_health(&normal);
    assert_eq!(health, GatewayHealth::Running);
    assert_eq!(limited, 0);

    let calm_badges = normal.nav_badges();
    assert_eq!(calm_badges.workbench, None);
    assert_eq!(calm_badges.models, None);
    assert_eq!(calm_badges.capabilities, None);

    // 按需开启 429 模拟与工具变更后，故障转移状态与角标 Tooltip 精确联动
    assert!(normal.toggle_demo_429_simulation());
    let (failover_health, failover_limited) = compute_gateway_health(&normal);
    assert_eq!(failover_health, GatewayHealth::Failover);
    assert_eq!(failover_limited, 1);

    let first_mcp_id = normal
        .matrix_rows()
        .iter()
        .find(|r| r.capability == Capability::Mcp)
        .expect("normal demo has mcp row")
        .assignment
        .id
        .clone();
    let _ = normal.toggle_tool_assignment("claude", Capability::Mcp, &first_mcp_id);

    let badges = normal.nav_badges();
    let wb_tone = badges.workbench.expect("存在待写入后工作台应有提示点");
    let wb_tip = nav_badge_tooltip(&normal, NavTab::Workbench, wb_tone);
    assert!(
        wb_tip.contains("待写入"),
        "工作台提示点 tooltip 应说明待写入状态，实际：{wb_tip}"
    );
    let models_tone = badges.models.expect("开启 429 模拟后模型页应有告警点");
    let models_tip = nav_badge_tooltip(&normal, NavTab::Models, models_tone);
    assert!(
        models_tip.contains("限流"),
        "模型页提示点 tooltip 应说明限流原因，实际：{models_tip}"
    );
    let caps_tone = badges.capabilities.expect("存在待写入后能力页应有提示点");
    let caps_tip = nav_badge_tooltip(&normal, NavTab::Capabilities, caps_tone);
    assert!(
        caps_tip.contains("待写入"),
        "能力页提示点 tooltip 应说明待写入状态，实际：{caps_tip}"
    );

    let empty = DesktopModel::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench);
    assert_eq!(latest_ttft_ms(&empty), None);
    assert_eq!(aggregate_key_counts(&empty), None);

    let single = DesktopModel::from_demo_dataset(DemoDataset::single_item(), NavTab::Workbench);
    assert_eq!(compute_gateway_health(&single), (GatewayHealth::Running, 0));

    let live_disconnected = DesktopModel::new_live(NavTab::Workbench);
    assert_eq!(
        compute_gateway_health(&live_disconnected),
        (GatewayHealth::Disconnected, 0)
    );
}

#[gpui_kit::test]
async fn app_shell_boots_normal_and_worst_case_across_sizes_and_themes(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
        bind_models_keys(cx);
        bind_capabilities_keys(cx);
    });

    let cases = [
        (
            DemoMode::Normal,
            ThemeMode::Light,
            1400.0,
            880.0,
            CameraPose::Expanded,
        ),
        (
            DemoMode::Normal,
            ThemeMode::Dark,
            960.0,
            640.0,
            CameraPose::Operational,
        ),
        (
            DemoMode::WorstCase,
            ThemeMode::Light,
            960.0,
            640.0,
            CameraPose::Expanded,
        ),
        (
            DemoMode::WorstCase,
            ThemeMode::Dark,
            1400.0,
            880.0,
            CameraPose::Operational,
        ),
    ];

    for (demo_mode, theme_mode, width, height, pose) in cases {
        cx.update(|cx| apply_theme(theme_mode, cx));
        let opts = AppShellOptions::new()
            .with_initial_tab(NavTab::Workbench)
            .demo_mode(true)
            .worst_case(demo_mode == DemoMode::WorstCase)
            .with_orrery_pose(pose);

        let (handle, shell) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(width), px(height)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
                )
            })
            .await
            .expect("open AppShell window");

        cx.update_window(handle, |_, window, cx| {
            // 启用确定性 reduced_motion 以保证无头渲染稳定
            let orrery = shell.read(cx).orrery().clone();
            orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));

            // 1. 渲染工作台页（验证天体仪高度与工作台未塌缩）
            window.render_frame(cx);
            let hero_bounds = window.find("orrery-hero").bounds();
            let wb_bounds = window.find("workbench-page").bounds();
            let expected_hero_h = match pose {
                CameraPose::Expanded => 344.0,
                CameraPose::Operational => 86.0,
            };
            assert!(
                (f32::from(hero_bounds.size.height) - expected_hero_h).abs() < 1.5,
                "hero height mismatch for {pose:?}: got {}",
                f32::from(hero_bounds.size.height)
            );
            assert!(
                f32::from(wb_bounds.size.height) > 200.0,
                "workbench collapsed at {width}x{height}: got {}",
                f32::from(wb_bounds.size.height)
            );

            // 演示模式下顶栏存在品牌标、网关状态指示器与无框数据集切换入口
            assert!(window.try_find("topbar-brand").is_some());
            assert!(window.try_find("topbar-gateway-status").is_some());
            assert!(window.try_find("topbar-demo-mode-slot").is_some());
            assert!(orrery.read(cx).ttft_ms().is_some());
            assert!(orrery.read(cx).key_counts().is_some());

            // 点击网关状态指示器应切换全画布运行控制台，按 Esc 关闭返回原页
            window.click("topbar-gateway-status", cx);
            window.render_frame(cx);
            assert!(
                shell
                    .read(cx)
                    .store()
                    .read(cx)
                    .model()
                    .is_runtime_console_open()
            );
            assert!(window.try_find("shell-page-runtime-console").is_some());
            assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
            window.render_frame(cx);
            assert!(
                !shell
                    .read(cx)
                    .store()
                    .read(cx)
                    .model()
                    .is_runtime_console_open()
            );
            assert!(window.try_find("shell-page-runtime-console").is_none());

            // 2. 点击顶栏模型页签并渲染
            window.click("topbar-tab-models", cx);
            window.render_frame(cx);
            assert_eq!(shell.read(cx).active_tab(cx), NavTab::Models);
            assert!(window.try_find("shell-page-models").is_some());

            // 3. 点击顶栏能力页签并渲染
            window.click("topbar-tab-capabilities", cx);
            window.render_frame(cx);
            assert_eq!(shell.read(cx).active_tab(cx), NavTab::Capabilities);
            assert!(window.try_find("shell-page-capabilities").is_some());
        })
        .expect("update AppShell window");
    }
}

#[gpui_kit::test]
async fn cross_page_flows_and_topmost_first_escape_chain(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
        bind_models_keys(cx);
        bind_capabilities_keys(cx);
    });

    let opts = AppShellOptions::new()
        .with_initial_tab(NavTab::Workbench)
        .demo_mode(true);

    let (handle, shell) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1400.0), px(880.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| AppShell::new(opts, window, cx)),
            )
        })
        .await
        .expect("open AppShell integration window");

    let mut first_pool_id = String::new();

    // 步骤 1：在天体仪画布上真实鼠标点击密钥池行星 → 跳转模型页并打开对应供应商抽屉
    cx.update_window(handle, |_, window, cx| {
        let orrery = shell.read(cx).orrery().clone();
        orrery.update(cx, |h, cx| {
            h.set_reduced_motion(Some(true), cx);
            h.complete_startup(cx);
        });
        window.render_frame(cx);

        let hero_origin = window.find("orrery-hero").bounds().origin;
        let regions = orrery.read(cx).last_hit_regions();
        let pool_region = regions
            .iter()
            .find(|r| matches!(r.target, HitTarget::Pool(_)))
            .expect("orrery exposes clickable pool region");
        if let HitTarget::Pool(id) = &pool_region.target {
            first_pool_id = id.clone();
        }
        let pool_pt = point(
            hero_origin.x + px(pool_region.center.x as f32),
            hero_origin.y + px(pool_region.center.y as f32),
        );
        window.pointer_down(pool_pt, MouseButton::Left, cx);
        window.pointer_up(pool_pt, MouseButton::Left, cx);
        window.render_frame(cx);

        let store = shell.read(cx).store().clone();
        assert_eq!(shell.read(cx).active_tab(cx), NavTab::Models);
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some(first_pool_id.as_str())
        );
    })
    .expect("pool click flow");

    // 步骤 2：切回工作台并在天体仪上真实点击西侧 Agent 节点 → 选中对应 Agent
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
        window.render_frame(cx);

        let orrery = shell.read(cx).orrery().clone();
        let hero_origin = window.find("orrery-hero").bounds().origin;
        let regions = orrery.read(cx).last_hit_regions();
        let agent_region = regions
            .iter()
            .find(|r| matches!(r.target, HitTarget::Agent(_)))
            .expect("orrery exposes clickable agent region");
        let clicked_agent_id = match &agent_region.target {
            HitTarget::Agent(id) => id.clone(),
            _ => unreachable!(),
        };
        let agent_pt = point(
            hero_origin.x + px(agent_region.center.x as f32),
            hero_origin.y + px(agent_region.center.y as f32),
        );
        window.pointer_down(agent_pt, MouseButton::Left, cx);
        window.pointer_up(agent_pt, MouseButton::Left, cx);
        window.render_frame(cx);

        let store = shell.read(cx).store().clone();
        assert_eq!(shell.read(cx).active_tab(cx), NavTab::Workbench);
        assert_eq!(
            store.read(cx).model().selected_agent_id.as_deref(),
            Some(clicked_agent_id.as_str())
        );
    })
    .expect("agent click flow");

    // 步骤 3：工作台工具勾选 → 能力页待同步提示点 → ⌘K 触发 SyncDiffModal 并应用
    cx.update_window(handle, |_, window, cx| {
        let store = shell.read(cx).store().clone();
        store.update(cx, |s, cx| {
            assert!(s.select_agent("claude", cx));
        });
        let first_mcp_id = store
            .read(cx)
            .model()
            .matrix_rows()
            .iter()
            .find(|r| r.capability == Capability::Mcp)
            .expect("demo has mcp row")
            .assignment
            .id
            .clone();
        store.update(cx, |s, cx| {
            let _ = s.toggle_tool_assignment("claude", Capability::Mcp, &first_mcp_id, cx);
        });
        window.render_frame(cx);
        let badges = store.read(cx).model().nav_badges();
        assert_eq!(badges.workbench, Some(StatusTone::Warn));
        assert_eq!(badges.capabilities, Some(StatusTone::Warn));

        shell.update(cx, |s, cx| s.toggle_palette(window, cx));
        window.render_frame(cx);
        assert!(shell.read(cx).is_palette_open(cx));
        assert!(shell.read(cx).filtered_commands(cx).len() >= 13);

        shell.update(cx, |s, cx| s.run_command("preview-diff", window, cx));
        window.render_frame(cx);
        assert!(!shell.read(cx).is_palette_open(cx));
        assert_eq!(
            store
                .read(cx)
                .model()
                .sync_diff_modal
                .as_ref()
                .map(|m| m.agent_id.as_str()),
            Some("claude")
        );
        assert!(window.try_find("sync-diff-modal").is_some());

        let applied = store.update(cx, |s, cx| s.apply_sync_diff(cx));
        assert!(applied);
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_diff_modal.is_none());
        assert_eq!(store.read(cx).model().agent_pending_count("claude"), 0);
    })
    .expect("tool toggle and sync diff flow");

    // 步骤 4：单抽屉互斥 + ⌘K → SystemDrawer → 严格 Topmost-First Escape 逐层关闭链路
    cx.update_window(handle, |_, window, cx| {
        let store = shell.read(cx).store().clone();
        store.update(cx, |s, cx| {
            s.open_pool_in_models(&first_pool_id, cx);
            assert_eq!(
                s.model().models_drawer_pool.as_deref(),
                Some(first_pool_id.as_str())
            );
            // 单抽屉互斥：打开系统抽屉自动关闭模型页抽屉
            s.open_system_drawer(SystemSection::Network, cx);
            s.plan_agent_sync("claude", cx);
        });
        shell.update(cx, |s, cx| s.toggle_palette(window, cx));
        window.render_frame(cx);

        assert!(store.read(cx).model().command_palette_open);
        assert!(store.read(cx).model().sync_diff_modal.is_some());
        assert_eq!(
            store.read(cx).model().system_drawer,
            Some(SystemSection::Network)
        );
        assert!(store.read(cx).model().models_drawer_pool.is_none());
        assert!(window.try_find("shell-system-drawer-overlay").is_some());

        // Esc 1：关闭 CommandPalette
        assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
        window.render_frame(cx);
        assert!(!store.read(cx).model().command_palette_open);
        assert!(store.read(cx).model().sync_diff_modal.is_some());
        assert!(store.read(cx).model().system_drawer.is_some());

        // Esc 2：关闭 SyncDiffModal
        assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_diff_modal.is_none());
        assert!(store.read(cx).model().system_drawer.is_some());

        // Esc 3：关闭 SystemDrawer
        assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
        window.render_frame(cx);
        assert!(store.read(cx).model().system_drawer.is_none());

        // 单独验证 Models 详情抽屉的 Esc 关闭
        store.update(cx, |s, cx| s.open_pool_in_models(&first_pool_id, cx));
        window.render_frame(cx);
        assert!(store.read(cx).model().models_drawer_pool.is_some());
        assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
        window.render_frame(cx);
        assert!(store.read(cx).model().models_drawer_pool.is_none());

        // 步骤 5：命令面板切换主题与 DemoMode 压测切换
        shell.update(cx, |s, cx| s.run_command("toggle-theme", window, cx));
        assert_eq!(zp_mode(cx), ThemeMode::Dark);
        assert!(shell.read(cx).active_toast(cx).is_some());

        shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).store().read(cx).mode(),
            StoreMode::Demo(DemoMode::WorstCase)
        );
    })
    .expect("topmost-first escape and demo toggle");
}

#[gpui_kit::test]
async fn live_mode_hides_demo_toggle_and_persists_theme_prefs(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
    });

    let (cmd_tx, mut cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    let (_upd_tx, upd_rx) = tokio::sync::mpsc::unbounded_channel::<Update>();

    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
    let store_for_win = store.clone();
    let (handle, shell) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1400.0), px(880.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    cx.new(|cx| {
                        AppShell::with_store(
                            store_for_win,
                            AppShellOptions::new().with_initial_tab(NavTab::Workbench),
                            window,
                            cx,
                        )
                    })
                },
            )
        })
        .await
        .expect("open live AppShell window");

    cx.update_window(handle, |_, window, cx| {
        let orrery = shell.read(cx).orrery().clone();
        orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));
        window.render_frame(cx);

        // 实时模式绝不渲染演示数据切换按钮，但展示未连接网关指示器
        assert!(!shell.read(cx).is_demo_mode(cx));
        assert!(window.try_find("topbar-demo-mode-slot").is_none());
        assert!(window.try_find("topbar-gateway-status").is_some());

        // 切换主题后应向实时会话发送 SaveDesktopPrefs
        shell.update(cx, |s, cx| {
            let next = s.toggle_theme(cx);
            assert_eq!(next, ThemeMode::Dark);
        });
        let cmd = cmd_rx.try_recv().expect("SaveDesktopPrefs emitted");
        match cmd {
            Command::SaveDesktopPrefs(prefs) => {
                assert_eq!(prefs.theme_mode(), ThemeMode::Dark);
            }
            other => panic!("unexpected command: {other:?}"),
        }
    })
    .expect("live mode checks");
}
