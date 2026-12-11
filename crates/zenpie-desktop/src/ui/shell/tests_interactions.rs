use std::time::Duration;

use gpui_kit::test::{TestEventExt as _, TestWindowExt as _};
use gpui_kit::{Bounds, Focusable as _, MouseButton, WindowBounds, WindowOptions, point, px, size};

use super::*;
use crate::matrix::Capability;
use crate::orrery::{CameraPose, HitTarget};
use crate::session::{Command, Update};
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;
use crate::ui::capabilities::bind_capabilities_keys;
use crate::ui::components::StatusTone;
use crate::ui::models::bind_models_keys;
use crate::ui::state::{DesktopStore, SystemSection};
use crate::ui::workbench::{WorkbenchEvent, bind_workbench_keys};

#[gpui_kit::test]
async fn orrery_core_click_toggles_pose_and_workbench_keys_work(cx: &mut gpui_kit::TestAppContext) {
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
        .expect("open AppShell window");

    cx.update_window(handle, |_, window, cx| {
        let orrery = shell.read(cx).orrery().clone();
        orrery.update(cx, |h, cx| {
            h.set_reduced_motion(Some(true), cx);
            h.complete_startup(cx);
        });
        window.render_frame(cx);
        assert_eq!(orrery.read(cx).pose(), CameraPose::Expanded);

        // 点击 ZenPie 点云核心（HitTarget::Core）应切换展开态 ↔ 操作态
        let hero_origin = window.find("orrery-hero").bounds().origin;
        let core_region = orrery
            .read(cx)
            .last_hit_regions()
            .into_iter()
            .find(|r| matches!(r.target, HitTarget::Core))
            .expect("orrery exposes clickable core region");
        let core_pt = point(
            hero_origin.x + px(core_region.center.x as f32),
            hero_origin.y + px(core_region.center.y as f32),
        );
        window.pointer_down(core_pt, MouseButton::Left, cx);
        window.pointer_up(core_pt, MouseButton::Left, cx);
        window.render_frame(cx);
        assert_eq!(orrery.read(cx).pose(), CameraPose::Operational);

        // 再次点击操作态核心应切回展开态
        let core_region_ops = orrery
            .read(cx)
            .last_hit_regions()
            .into_iter()
            .find(|r| matches!(r.target, HitTarget::Core))
            .expect("operational orrery exposes core region");
        let core_pt_ops = point(
            hero_origin.x + px(core_region_ops.center.x as f32),
            hero_origin.y + px(core_region_ops.center.y as f32),
        );
        window.pointer_down(core_pt_ops, MouseButton::Left, cx);
        window.pointer_up(core_pt_ops, MouseButton::Left, cx);
        window.render_frame(cx);
        assert_eq!(orrery.read(cx).pose(), CameraPose::Expanded);

        // 点击顶栏网关状态胶囊直接切换全画布运行控制台（请求记录 | 运行日志），再按 Esc 返回原页面
        window.click("topbar-gateway-status", cx);
        window.render_frame(cx);
        assert!(shell.read(cx).is_runtime_console_open(cx));
        assert!(window.try_find("shell-page-runtime-console").is_some());
        assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
        window.render_frame(cx);
        assert!(!shell.read(cx).is_runtime_console_open(cx));
        assert!(window.try_find("shell-page-workbench").is_some());

        // 打开系统设置抽屉后，点击主内容区外击遮罩应自动弹回抽屉
        let store_h = shell.read(cx).store().clone();
        store_h.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Federation, cx);
        });
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).store().read(cx).model().system_drawer,
            Some(SystemSection::Federation)
        );
        assert!(window.try_find("shell-system-drawer-backdrop").is_some());
        let backdrop_bounds = window.find("shell-system-drawer-backdrop").bounds();
        let outside_pt = point(
            backdrop_bounds.origin.x + px(40.0),
            backdrop_bounds.origin.y + px(80.0),
        );
        window.pointer_down(outside_pt, MouseButton::Left, cx);
        window.pointer_up(outside_pt, MouseButton::Left, cx);
        window.render_frame(cx);
        assert!(
            shell
                .read(cx)
                .store()
                .read(cx)
                .model()
                .system_drawer
                .is_none(),
            "点击主界面任意区域应自动弹回系统设置抽屉"
        );

        // 验证工作台键盘导航（bind_workbench_keys）已接通：聚焦工作台后按 ↓ 切换选中 Agent
        let wb_focus = shell.read(cx).workbench().read(cx).focus_handle(cx);
        let before_agent = shell
            .read(cx)
            .store()
            .read(cx)
            .model()
            .selected_agent_id
            .clone();
        window.focus(&wb_focus, cx);
        window.dispatch_keystroke(gpui_kit::Keystroke::parse("down").expect("down key"), cx);
        window.render_frame(cx);
        let after_agent = shell
            .read(cx)
            .store()
            .read(cx)
            .model()
            .selected_agent_id
            .clone();
        assert_ne!(
            before_agent, after_agent,
            "工作台键盘 ↓ 应切换到下一个 Agent"
        );
    })
    .expect("core click and workbench key flow");
}

#[gpui_kit::test]
async fn toast_auto_dismiss_hover_pause_and_exit_animation_work(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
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
        .expect("open AppShell toast window");

    // 1. 非错误 Store Toast：3.5s 后触发 Presence 140ms 退场态，退场完毕后彻底卸载
    cx.update_window(handle, |_, window, cx| {
        let orrery = shell.read(cx).orrery().clone();
        orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));
        let first_mcp_id = shell
            .read(cx)
            .store()
            .read(cx)
            .model()
            .matrix_rows()
            .iter()
            .find(|r| r.capability == Capability::Mcp)
            .expect("demo has mcp row")
            .assignment
            .id
            .clone();
        shell.update(cx, |s, cx| {
            s.set_reduced_motion(Some(false), cx);
            s.store().update(cx, |st, cx| {
                let _ = st.toggle_tool_assignment("claude", Capability::Mcp, &first_mcp_id, cx);
            });
        });
        window.render_frame(cx);
        assert!(shell.read(cx).store().read(cx).model().toast.is_some());
        assert!(shell.read(cx).active_toast(cx).is_some());
        assert!(window.try_find("shell-toast-wrap").is_some());
        assert!(!shell.read(cx).is_toast_closing());
    })
    .expect("show store toast");

    // 完成 220ms 进场后再推进至 3.5s 自动关闭点
    cx.background_executor
        .advance_clock(Duration::from_millis(300));
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("toast entered frame");

    cx.background_executor
        .advance_clock(Duration::from_millis(3_300));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        assert!(shell.read(cx).store().read(cx).model().toast.is_none());
        window.render_frame(cx);
        assert!(
            shell.read(cx).is_toast_closing(),
            "3.5s 到期后应由 Presence 驱动 140ms 退场动画"
        );
        assert!(
            window.try_find("shell-toast-wrap").is_some(),
            "140ms 退场期间 Toast 仍应挂载渲染"
        );
    })
    .expect("toast closing frame");

    cx.background_executor
        .advance_clock(Duration::from_millis(160));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).active_toast(cx).is_none());
        assert!(!shell.read(cx).is_toast_closing());
        assert!(window.try_find("shell-toast-wrap").is_none());
        assert!(shell.read(cx).store().read(cx).model().toast.is_none());
    })
    .expect("toast cleared after 140ms presence exit");

    // 2. 悬停暂停自动淡出，移开后恢复计时
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.show_toast("悬停测试", StatusTone::Live, cx);
            s.set_toast_hovered(true, cx);
        });
        window.render_frame(cx);
    })
    .expect("hover toast");

    cx.background_executor
        .advance_clock(Duration::from_millis(5_000));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).active_toast(cx).is_some(),
            "悬停期间 Toast 不得自动淡出"
        );
        assert!(!shell.read(cx).is_toast_closing());
        shell.update(cx, |s, cx| s.set_toast_hovered(false, cx));
    })
    .expect("unhover toast");

    cx.background_executor
        .advance_clock(Duration::from_millis(3_600));
    cx.run_until_parked();
    cx.update_window(handle, |_, window, cx| window.render_frame(cx))
        .expect("unhover exit start");
    cx.background_executor
        .advance_clock(Duration::from_millis(160));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).active_toast(cx).is_none());
        assert!(window.try_find("shell-toast-wrap").is_none());
    })
    .expect("toast dismissed after unhover");

    // 3. reduced_motion 下 3.5s 到期直接卸载，不等待 140ms 动画
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.set_reduced_motion(Some(true), cx);
            s.show_toast("直切关闭测试", StatusTone::Neutral, cx);
        });
        window.render_frame(cx);
    })
    .expect("reduced motion toast");

    cx.background_executor
        .advance_clock(Duration::from_millis(3_500));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(shell.read(cx).active_toast(cx).is_none());
        assert!(!shell.read(cx).is_toast_closing());
        assert!(window.try_find("shell-toast-wrap").is_none());
    })
    .expect("reduced motion instant clear");

    // 4. 错误 Toast 永不自动淡出，必须手动关闭
    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| {
            s.set_reduced_motion(Some(false), cx);
            s.show_toast("写入失败：权限不足", StatusTone::Err, cx);
        });
        window.render_frame(cx);
    })
    .expect("error toast");

    cx.background_executor
        .advance_clock(Duration::from_millis(10_000));
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            shell.read(cx).active_toast(cx).is_some(),
            "错误级 Toast 不应自动淡出"
        );
        assert!(!shell.read(cx).is_toast_closing());
        shell.update(cx, |s, cx| s.dismiss_toast(cx));
        assert!(shell.read(cx).active_toast(cx).is_none());
    })
    .expect("error toast manual dismiss");
}

#[gpui_kit::test]
async fn workbench_events_drive_orrery_vernier_collapse_and_demo_routes(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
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
        .expect("open AppShell window");

    let (orrery, wb, store) = cx
        .update_window(handle, |_, window, cx| {
            let orrery = shell.read(cx).orrery().clone();
            let wb = shell.read(cx).workbench().clone();
            let store = shell.read(cx).store().clone();
            orrery.update(cx, |h, cx| {
                h.set_reduced_motion(Some(false), cx);
                h.complete_startup(cx);
            });
            window.render_frame(cx);

            // 默认选中 opencode：游标目标 44.0 TPS，TTFT 38ms
            assert!((orrery.read(cx).tps_target() - 44.0).abs() < 1e-6);
            assert_eq!(orrery.read(cx).ttft_ms(), Some(38));

            // 1. 真实鼠标悬停工作台侧栏 codex 行 -> 发出 WorkbenchEvent::HoverAgent
            window.hover("wb-agent-row:agent-codex", cx);
            (orrery, wb, store)
        })
        .expect("hover codex row");

    // 1. 验证 codex 悬停驱动游标预览目标切至 58.0 TPS，TTFT 29ms
    cx.update_window(handle, |_, window, cx| {
        assert!((orrery.read(cx).tps_target() - 58.0).abs() < 1e-6);
        assert_eq!(orrery.read(cx).preview_ttft(), Some(29));
        assert_eq!(orrery.read(cx).effective_ttft_ms(), Some(29));

        // 2. 真实鼠标悬停不接管 Agent (dsh) 行 -> 游标归零显示 '—'，TTFT 归空
        window.hover("wb-agent-row:agent-dsh", cx);
    })
    .expect("hover dsh row");

    cx.update_window(handle, |_, _, cx| {
        assert_eq!(orrery.read(cx).tps_target(), 0.0);
        assert_eq!(orrery.read(cx).preview_ttft(), None);
        assert_eq!(orrery.read(cx).effective_ttft_ms(), None);

        // 3. 移出侧栏悬停 -> 回到选中 Agent (opencode) 44.0 TPS / 38ms
        wb.update(cx, |_, cx| {
            cx.emit(WorkbenchEvent::HoverAgent(None));
        });
    })
    .expect("unhover sidebar");

    cx.update_window(handle, |_, _, cx| {
        assert!((orrery.read(cx).tps_target() - 44.0).abs() < 1e-6);
        assert_eq!(orrery.read(cx).preview_ttft(), None);
        assert_eq!(orrery.read(cx).effective_ttft_ms(), Some(38));

        // 4. 选中不接管 Agent (dsh) -> 游标目标归零 '—'
        store.update(cx, |s, cx| {
            assert!(s.select_agent("dsh", cx));
        });
    })
    .expect("select dsh");

    cx.update_window(handle, |_, _, cx| {
        assert_eq!(orrery.read(cx).tps_target(), 0.0);
        assert_eq!(orrery.read(cx).ttft_ms(), None);

        // 切回 claude -> 31.0 TPS / 52ms
        store.update(cx, |s, cx| {
            assert!(s.select_agent("claude", cx));
        });
    })
    .expect("select claude");

    cx.update_window(handle, |_, _, cx| {
        assert!((orrery.read(cx).tps_target() - 31.0).abs() < 1e-6);
        assert_eq!(orrery.read(cx).ttft_ms(), Some(52));

        // 5. RequestCollapseHero -> 展开态平滑切至操作态 86px
        assert_eq!(orrery.read(cx).pose(), CameraPose::Expanded);
        wb.update(cx, |_, cx| {
            cx.emit(WorkbenchEvent::RequestCollapseHero);
        });
    })
    .expect("emit collapse hero");

    let before_routes = cx
        .update_window(handle, |_, _, cx| {
            assert_eq!(orrery.read(cx).pose(), CameraPose::Operational);
            let before = orrery.read(cx).active_route_count();
            // 6. DemoActionTriggered -> 仅演示模式下发射一条真实天体仪路由
            wb.update(cx, |_, cx| {
                cx.emit(WorkbenchEvent::DemoActionTriggered {
                    agent_id: "claude".into(),
                    tool_id: Some("context7".into()),
                });
            });
            before
        })
        .expect("emit demo action");

    cx.update_window(handle, |_, _, cx| {
        assert!(
            orrery.read(cx).active_route_count() > before_routes,
            "Demo 交互应发射天体仪路由光点"
        );
    })
    .expect("workbench <-> orrery bidirectional wiring");
}

#[gpui_kit::test]
async fn command_palette_popover_429_toggle_and_fixed_position_guards(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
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
        .expect("open AppShell window");

    cx.update_window(handle, |_, window, cx| {
        let orrery = shell.read(cx).orrery().clone();
        orrery.update(cx, |h, cx| h.set_reduced_motion(Some(true), cx));
        shell.update(cx, |s, cx| s.set_reduced_motion(Some(true), cx));
        window.render_frame(cx);

        // 记录平静态下顶栏页签与网关按钮精确坐标（验证 Fixed Position Rule）
        let models_tab_before = window.find("topbar-tab-models").bounds();
        let caps_tab_before = window.find("topbar-tab-capabilities").bounds();
        let gw_btn_before = window.find("topbar-gateway-status").bounds();
        assert!(
            (f32::from(gw_btn_before.size.width) - 86.0).abs() < 1.5,
            "网关状态按钮应锁定 86px 宽度，实际 {}",
            f32::from(gw_btn_before.size.width)
        );

        // 1. 打开 ⌘K 命令面板：校验 480px 宽度、原生 FocusTrap 与 CommandState 检索
        shell.update(cx, |s, cx| s.toggle_palette(window, cx));
        window.render_frame(cx);
        let palette_bounds = window.find("shell-command-palette").bounds();
        assert!((f32::from(palette_bounds.size.width) - 480.0).abs() < 1.5);
        assert!(gpui_kit::base::active_focus_trap(window, cx).is_some());

        let cmd_state = shell.read(cx).command_state().clone();
        cmd_state.update(cx, |st, cx| st.set_query("429", window, cx));
        window.render_frame(cx);
        let filtered = shell.read(cx).filtered_commands(cx);
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].id.as_ref(), "toggle-demo-429");
        assert_eq!(filtered[0].title.as_ref(), "模拟 429 限流故障转移");

        // 2. 执行 429 限流模拟：校验状态切换且顶栏按钮/页签零位移
        shell.update(cx, |s, cx| s.run_command("toggle-demo-429", window, cx));
        window.render_frame(cx);
        assert!(!shell.read(cx).is_palette_open(cx));
        assert!(
            shell
                .read(cx)
                .store()
                .read(cx)
                .model()
                .is_demo_429_simulated()
        );

        let models_tab_after = window.find("topbar-tab-models").bounds();
        let caps_tab_after = window.find("topbar-tab-capabilities").bounds();
        let gw_btn_after = window.find("topbar-gateway-status").bounds();
        assert_eq!(models_tab_before.origin.x, models_tab_after.origin.x);
        assert_eq!(caps_tab_before.origin.x, caps_tab_after.origin.x);
        assert_eq!(gw_btn_before.origin.x, gw_btn_after.origin.x);
        assert!((f32::from(gw_btn_after.size.width) - 86.0).abs() < 1.5);

        // 3. 点击顶栏网关状态按钮切换全画布运行控制台并支持 Esc 返回
        window.click("topbar-gateway-status", cx);
        window.render_frame(cx);
        assert!(shell.read(cx).is_runtime_console_open(cx));
        assert!(window.try_find("shell-page-runtime-console").is_some());
        assert!(shell.update(cx, |s, cx| s.handle_escape(window, cx)));
        window.render_frame(cx);
        assert!(!shell.read(cx).is_runtime_console_open(cx));

        // 4. 再次执行 toggle-demo-429 应恢复正常路由状态
        shell.update(cx, |s, cx| s.run_command("toggle-demo-429", window, cx));
        assert!(
            !shell
                .read(cx)
                .store()
                .read(cx)
                .model()
                .is_demo_429_simulated()
        );
    })
    .expect("command palette, popover, and fixed position checks");
}

#[gpui_kit::test]
async fn demo_periodic_route_timer_pauses_properly_and_never_runs_in_live_mode(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
        bind_workbench_keys(cx);
    });

    // 1. Live 模式严格不挂载演示路由定时器（Real Event Rule）
    let (cmd_tx, _cmd_rx) = tokio::sync::mpsc::unbounded_channel::<Command>();
    let (_upd_tx, upd_rx) = tokio::sync::mpsc::unbounded_channel::<Update>();
    let live_store =
        cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));
    let live_store_win = live_store.clone();
    let (live_handle, live_shell) = cx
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
                            live_store_win,
                            AppShellOptions::new().with_initial_tab(NavTab::Workbench),
                            window,
                            cx,
                        )
                    })
                },
            )
        })
        .await
        .expect("open live shell");
    cx.update_window(live_handle, |_, _, cx| {
        assert!(
            !live_shell.read(cx).has_demo_route_timer(),
            "实时模式绝不得启动演示路由定时器"
        );
    })
    .expect("live check");

    // 2. Demo 模式下：切离工作台暂停，回到工作台且非 reduced_motion 后 4.6s 触发路由
    let opts = AppShellOptions::new()
        .with_initial_tab(NavTab::Models)
        .demo_mode(true);
    let (demo_handle, demo_shell) = cx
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
        .expect("open demo shell");

    cx.update_window(demo_handle, |_, _, cx| {
        assert!(demo_shell.read(cx).has_demo_route_timer());
        assert_eq!(
            demo_shell.read(cx).orrery().read(cx).active_route_count(),
            0
        );
    })
    .expect("demo initial models tab");

    // 在模型页等待 4.6s：定时器暂停发射，路由计数保持 0
    cx.background_executor
        .advance_clock(Duration::from_millis(4_700));
    cx.run_until_parked();
    cx.update_window(demo_handle, |_, _, cx| {
        assert_eq!(
            demo_shell.read(cx).orrery().read(cx).active_route_count(),
            0,
            "离开工作台页签时演示路由定时器必须暂停"
        );
        // 切回工作台、完成开场并关闭 reduced_motion
        demo_shell.update(cx, |s, cx| {
            s.set_reduced_motion(Some(false), cx);
            s.orrery().update(cx, |h, cx| {
                h.set_reduced_motion(Some(false), cx);
                h.complete_startup(cx);
            });
            s.set_active_tab(NavTab::Workbench, cx);
        });
    })
    .expect("switch to workbench");

    let before = cx
        .update_window(demo_handle, |_, _, cx| {
            demo_shell.read(cx).orrery().read(cx).active_route_count()
        })
        .expect("read before count");

    cx.background_executor
        .advance_clock(Duration::from_millis(4_700));
    cx.run_until_parked();

    cx.update_window(demo_handle, |_, _, cx| {
        assert!(
            demo_shell.read(cx).orrery().read(cx).active_route_count() > before,
            "工作台激活且无遮罩时 4.6s 演示定时器应发射平静路由"
        );
    })
    .expect("demo periodic route fired");
}
