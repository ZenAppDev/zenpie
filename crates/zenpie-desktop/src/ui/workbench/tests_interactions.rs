//! 工作台边界态、虚拟化滚动、冷启动隐私门禁、主/备模型与窄屏自适应测试。

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Bounds, Keystroke, SharedString, TestAppContext, WindowBounds, WindowOptions, point, px, size,
};

use super::*;
use crate::agent_sync::AgentOwnershipMode;
use crate::demo::{DemoDataset, DemoMode};
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;
use crate::ui::orrery_hero::{OrreryHeroEvent, OrreryHeroView};
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore, RuntimeConsoleTab, SystemSection};
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

#[gpui_kit::test]
async fn workbench_renders_worst_case_virtualized_and_emits_scroll_collapse(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Dark, cx);
    });

    // 1. WorstCase 数据集（120+ 字符名称、200+ 工具、极值数字）在 960x640 暗色模式下单行路由条不溢出且虚拟化滚动触发 Hero 收起
    let worst_store =
        cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
    let (worst_handle, worst_view) = cx
        .update(|cx| {
            let s = worst_store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
            )
        })
        .await
        .expect("open worst-case workbench window");

    let collapse_count = Rc::new(Cell::new(0usize));
    let collapse_counter = collapse_count.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&worst_view, move |_, ev: &WorkbenchEvent, _| {
            if matches!(ev, WorkbenchEvent::RequestCollapseHero) {
                collapse_counter.set(collapse_counter.get() + 1);
            }
        })
    });

    cx.update_window(worst_handle, |_, window, cx| {
        window.render_frame(cx);
        let page_bounds = window.find("workbench-page").bounds();
        let detail_bounds = window.find("workbench-detail").bounds();
        let routing_bounds = window.find("workbench-routing-row").bounds();
        assert!(page_bounds.size.width <= px(960.5));
        assert!(detail_bounds.right() <= px(960.5));
        assert!(
            (f32::from(routing_bounds.size.height) - 48.0).abs() < 1.5,
            "WorstCase 960x640 下路由条不得折行增高，实测高: {:?}",
            routing_bounds.size.height
        );

        // 验证虚拟化生效：200+ 工具在 640px 窗口仅挂载可视窗口内的少量行，尾项尚未渲染
        let last_tool_id = worst_store
            .read(cx)
            .model()
            .matrix_rows()
            .last()
            .expect("worst-case has 200+ tools")
            .assignment
            .id
            .clone();
        let selected_agent_id = worst_store
            .read(cx)
            .model()
            .selected_agent_id
            .clone()
            .expect("worst-case has selected agent");
        let last_slot_id = format!("wb-tool-cell:{selected_agent_id}:skills:{last_tool_id}");
        assert!(
            window.try_find(SharedString::from(last_slot_id)).is_none(),
            "uniform_list 虚拟化后首屏不应渲染第 200+ 项工具"
        );

        // 验证虚拟化工具网格滚动 > 12px 时发出一次 RequestCollapseHero
        assert_eq!(collapse_count.get(), 0);
        worst_view
            .read(cx)
            .tools_scroll_handle()
            .0
            .borrow()
            .base_handle
            .set_offset(point(px(0.0), px(-36.0)));
        window.render_frame(cx);
    })
    .expect("scroll worst-case virtual grid");
    assert_eq!(collapse_count.get(), 1);

    cx.update_window(worst_handle, |_, window, cx| {
        window.render_frame(cx);
    })
    .expect("rerender at same scroll offset");
    assert_eq!(
        collapse_count.get(),
        1,
        "连续帧保持滚动位置时不得重复发射收起事件"
    );

    cx.update_window(worst_handle, |_, window, cx| {
        // WorstCase 下打开 Sync Proof Sheet 也应稳定适配 960x640（468px 右侧滑出）
        let selected_plugin = worst_store
            .read(cx)
            .model()
            .selected_agent()
            .map(|a| a.plugin_id.clone())
            .expect("selected agent");
        worst_store.update(cx, |s, cx| s.plan_agent_sync(&selected_plugin, cx));
        window.render_frame(cx);
        let sheet_bounds = window.find("sync-diff-modal").bounds();
        assert!((f32::from(sheet_bounds.size.width) - 468.0).abs() < 1.5);
        assert!(sheet_bounds.size.height <= px(640.5));
    })
    .expect("verify worst-case sync proof sheet");

    // 2. Empty 空数据集应清晰展示空态且无崩溃
    let empty_store =
        cx.new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench, cx));
    let (empty_handle, _empty_view) = cx
        .update(|cx| {
            let s = empty_store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
            )
        })
        .await
        .expect("open empty workbench window");

    cx.update_window(empty_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("workbench-sidebar").is_some());
        assert!(window.try_find("workbench-cold-start-state").is_some());
        assert!(window.try_find("wb-coldstart-goto-models-slot").is_some());
    })
    .expect("verify empty workbench layout");
}

#[gpui_kit::test]
async fn workbench_unprobed_privacy_gate_probes_to_private_and_cold_start_navigates_to_models(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_workbench_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo_unprobed(DemoMode::Normal, cx));
    let (handle, _view) = cx
        .update(|cx| {
            let s = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
            )
        })
        .await
        .expect("open unprobed workbench window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!store.read(cx).model().is_agents_probed());
        assert!(
            window.try_find("wb-probe-gate-card").is_some(),
            "首次启动未探测前，左栏必须展示原位只读确认卡片"
        );
        assert!(window.try_find("wb-probe-local-agents-slot").is_some());
        assert!(window.try_find("wb-agent-row:agent-claude").is_none());
        assert!(window.try_find("workbench-cold-start-state").is_some());

        // 点击「检测本机 Agent」执行只读探测 -> 检出全部 Agent 且默认保持「不接管」
        window.click("wb-probe-local-agents-slot", cx);
        window.render_frame(cx);

        assert!(store.read(cx).model().is_agents_probed());
        assert!(window.try_find("wb-probe-gate-card").is_none());
        assert!(window.try_find("wb-agent-row:agent-claude").is_some());
        assert!(
            store
                .read(cx)
                .model()
                .agents()
                .iter()
                .all(|a| a.policy.mode == AgentOwnershipMode::Private),
            "新探测的 Agent 必须默认保持不接管"
        );
        assert!(window.try_find("workbench-unmanaged-state").is_some());
    })
    .expect("verify unprobed privacy gate flow");

    // 0 密钥冷启动引导点击「前往模型页添加密钥」跳转模型页
    let empty_store =
        cx.new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench, cx));
    let (empty_handle, _) = cx
        .update(|cx| {
            let s = empty_store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
            )
        })
        .await
        .expect("open zero-key workbench window");

    cx.update_window(empty_handle, |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(empty_store.read(cx).model().total_configured_key_count(), 0);
        window.click("wb-coldstart-goto-models-slot", cx);
        window.render_frame(cx);
        assert_eq!(empty_store.read(cx).model().active_tab, NavTab::Models);
    })
    .expect("verify cold-start models jump");
}

#[gpui_kit::test]
async fn workbench_backup_model_remote_node_and_four_dim_policy_popover(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_workbench_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    let (handle, _view) = cx
        .update(|cx| {
            let s = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1080.0), px(700.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
            )
        })
        .await
        .expect("open workbench window for backup and policy tests");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. 点击一体化触发器右半区「备用」，直接在同一二维弹层的「备用模型」维度打开，选择远程节点模型 hk-gpu/deepseek-r1
        window.click("wb-model-picker-backup-seg", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_some());
        assert!(window.try_find("wb-model-picker-dim-bar").is_some());
        assert!(window.try_find("wb-backup-option:auto").is_some());
        assert!(
            window
                .try_find("wb-backup-option:hk-gpu/deepseek-r1")
                .is_some()
        );

        window.click("wb-backup-option:hk-gpu/deepseek-r1", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_none());
        assert!(
            window.try_find("wb-backup-remote-node").is_some(),
            "远程节点备用模型应显示单色服务器图标与 mono 节点名"
        );

        let managed_route_name = DesktopModel::managed_agent_route_name("opencode");
        {
            let model = store.read(cx).model();
            let opencode = model.find_agent("agent-opencode").expect("opencode exists");
            assert_eq!(
                opencode.policy.backup_model.as_deref(),
                Some("hk-gpu/deepseek-r1")
            );
            let route = model
                .router_config()
                .routes
                .iter()
                .find(|r| r.name == managed_route_name)
                .expect("managed backup route compiled into RouterConfigDto");
            assert!(route.allow_protocol_translation);
            assert_eq!(route.strategy, "failover");
            assert_eq!(
                route.candidates.last().and_then(|c| c.peer_id.as_deref()),
                Some("hk-gpu")
            );
        }

        // 2. 切回「自动（同名跨供应商）」清理显式备用模型与托管路由组
        window.click("wb-model-picker-backup-seg", cx);
        window.render_frame(cx);
        window.click("wb-backup-option:auto", cx);
        window.render_frame(cx);
        {
            let model = store.read(cx).model();
            let opencode = model.find_agent("agent-opencode").expect("opencode exists");
            assert_eq!(opencode.policy.backup_model, None);
            assert!(
                !model
                    .router_config()
                    .routes
                    .iter()
                    .any(|r| r.name == managed_route_name)
            );
        }

        // 3. 打开「策略」浮层验证全部 4 维度同步开关持久化与跳转能力页全局规则抽屉
        window.click("wb-policy-toggle-slot", cx);
        window.render_frame(cx);
        assert!(window.try_find("workbench-policy-panel").is_some());
        assert!(window.try_find("wb-policy-sync-models").is_some());
        assert!(window.try_find("wb-policy-sync-mcp").is_some());
        assert!(window.try_find("wb-policy-sync-skills").is_some());
        assert!(window.try_find("wb-policy-sync-rules").is_some());
        assert!(window.try_find("wb-policy-open-global-rules").is_some());

        window.click("wb-policy-sync-models", cx);
        window.render_frame(cx);
        window.click("wb-policy-sync-mcp", cx);
        window.render_frame(cx);
        window.click("wb-policy-sync-skills", cx);
        window.render_frame(cx);
        window.click("wb-policy-sync-rules", cx);
        window.render_frame(cx);
        {
            let opencode = store
                .read(cx)
                .model()
                .find_agent("agent-opencode")
                .expect("opencode exists");
            assert!(!opencode.policy.sync_models);
            assert!(!opencode.policy.sync_mcp);
            assert!(!opencode.policy.sync_skills);
            assert!(!opencode.policy.sync_rules);
        }

        // 点击策略浮层内「编辑全局规则（AGENTS.md）」关闭策略浮层并跳转至能力页打开 global-rules 抽屉
        window.click("wb-policy-open-global-rules", cx);
        window.render_frame(cx);
        assert!(window.try_find("workbench-policy-panel").is_none());
        assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
        assert_eq!(
            store
                .read(cx)
                .model()
                .capabilities_selected_ids
                .first()
                .map(String::as_str),
            Some(GLOBAL_RULES_CAPABILITY_ID)
        );
        assert!(store.read(cx).model().capabilities_drawer_open);
    })
    .expect("verify backup picker and 4-dim policy popover");
}

#[gpui_kit::test]
async fn workbench_orrery_call_record_click_opens_full_canvas_runtime_console(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_workbench_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    let orrery = cx.new(|cx| OrreryHeroView::with_reduced_motion(true, cx));
    let (handle, _view) = cx
        .update(|cx| {
            let s = store.clone();
            let o = orrery.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| {
                    cx.new(|cx| {
                        let mut wb = WorkbenchView::new(s, window, cx);
                        wb.bind_orrery(&o, cx);
                        wb
                    })
                },
            )
        })
        .await
        .expect("open workbench orrery bind window");

    // 点击天体仪调用记录行直接打开全画布运行控制台并定位该请求 ID
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!store.read(cx).model().is_runtime_console_open());

        orrery.update(cx, |_, cx| {
            cx.emit(OrreryHeroEvent::CallRecordClicked(
                "req_demo_fallback_08".to_string(),
            ));
        });
    })
    .expect("emit orrery call record click event");
    cx.run_until_parked();

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(store.read(cx).model().is_runtime_console_open());
        assert_eq!(
            store.read(cx).model().runtime_console_tab(),
            RuntimeConsoleTab::Traces
        );
        assert_eq!(
            store.read(cx).model().expanded_trace_id(),
            Some("req_demo_fallback_08")
        );
        assert!(store.update(cx, |s, cx| s.navigate_back(cx)));
        assert!(!store.read(cx).model().is_runtime_console_open());
    })
    .expect("verify full-canvas runtime console drilldown and back");
}

#[gpui_kit::test]
async fn workbench_stage2_loop_a_narrow_adaptivity_keyboard_and_exit_snapshots(
    cx: &mut TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_workbench_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
    let (handle, view) = cx
        .update(|cx| {
            let s = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
            )
        })
        .await
        .expect("open 960x640 stage 2 workbench window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. 960x640 无抽屉时：视口 < 1100px，配置路径收敛为复制图标按钮避免被压成 ".."，
        // 同时详情区有效宽 >= 560px，工具网格保持 2 列
        assert!(
            window.try_find("wb-agent-config-path-copy-slot").is_some(),
            "960x640 无抽屉时配置路径必须收敛为复制图标按钮，不得被右侧控件压成 .."
        );
        let selected_plugin_id = store
            .read(cx)
            .model()
            .selected_agent()
            .map(|a| a.plugin_id.clone())
            .expect("selected agent plugin_id");
        assert!(
            window
                .try_find(SharedString::from(format!(
                    "wb-agent-config-path-text:{selected_plugin_id}"
                )))
                .is_none(),
            "960x640 无抽屉时不得渲染内联路径文本"
        );
        assert!(window.try_find("wb-tools-add-capability-slot").is_some());
        {
            let agent_id = store
                .read(cx)
                .model()
                .selected_agent_id
                .clone()
                .expect("selected agent");
            let first_two: Vec<String> = view
                .read(cx)
                .frozen_tool_keys
                .iter()
                .take(2)
                .cloned()
                .collect();
            assert_eq!(first_two.len(), 2);
            let b0 = window
                .find(SharedString::from(format!(
                    "wb-tool-cell:{agent_id}:{}",
                    first_two[0]
                )))
                .bounds();
            let b1 = window
                .find(SharedString::from(format!(
                    "wb-tool-cell:{agent_id}:{}",
                    first_two[1]
                )))
                .bounds();
            assert!(
                (f32::from(b0.origin.y) - f32::from(b1.origin.y)).abs() < 1.5
                    && b1.origin.x > b0.origin.x,
                "960x640 无抽屉时工具网格仍应保持 2 列，实测 {:?} vs {:?}",
                b0.origin,
                b1.origin
            );
        }

        // 打开系统抽屉后，有效详情宽 960 - 256 - 422.4 = 281.6px < 560px：
        // 详情头配置路径收敛为复制图标按钮，工具网格降为 1 列
        store.update(cx, |s, cx| {
            s.open_system_drawer(SystemSection::Network, cx);
        });
        window.render_frame(cx);
        assert!(
            window.try_find("wb-agent-config-path-copy-slot").is_some(),
            "窄详情区（< 560px）必须隐藏压扁的内联路径并改用复制图标按钮"
        );
        let agent_id = store
            .read(cx)
            .model()
            .selected_agent_id
            .clone()
            .expect("selected agent");
        let first_two: Vec<String> = view
            .read(cx)
            .frozen_tool_keys
            .iter()
            .take(2)
            .cloned()
            .collect();
        assert_eq!(first_two.len(), 2);
        let cell0_id = format!("wb-tool-cell:{agent_id}:{}", first_two[0]);
        let cell1_id = format!("wb-tool-cell:{agent_id}:{}", first_two[1]);
        let b0 = window.find(SharedString::from(cell0_id)).bounds();
        let b1 = window.find(SharedString::from(cell1_id)).bounds();
        assert!(
            (f32::from(b0.origin.x) - f32::from(b1.origin.x)).abs() < 1.5,
            "窄详情区工具网格应降为 1 列（首两项左缘对齐），实测 {:?} vs {:?}",
            b0.origin,
            b1.origin
        );
        assert!(b1.origin.y > b0.origin.y, "1 列网格第二项应位于第一项下方");
    })
    .expect("verify narrow detail header and 1-col tools grid");

    cx.update_window(handle, |_, window, cx| {
        store.update(cx, |s, cx| s.close_system_drawer(cx));
        window.render_frame(cx);

        let agent_id = store
            .read(cx)
            .model()
            .selected_agent_id
            .clone()
            .expect("selected agent");

        // 2. 双入口闭环 A：工具栏「+ 添加能力」携带当前 Agent 跳往能力页并聚焦输入条
        window.click("wb-tools-add-capability-slot", cx);
        window.render_frame(cx);
        {
            let m = store.read(cx).model();
            assert_eq!(m.active_tab, NavTab::Capabilities);
            assert_eq!(m.intake_origin_agent.as_deref(), Some(agent_id.as_str()));
            assert_eq!(m.focus_intake_tab, Some(NavTab::Capabilities));
        }
        store.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
        window.render_frame(cx);

        // 3. 键盘 Enter 打开一体化二维模型选择器（主模型维度）
        let primary_focus = view.read(cx).model_picker_trigger_focus.clone();
        window.focus(&primary_focus, cx);
        window.dispatch_keystroke(Keystroke::parse("enter").expect("enter"), cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_some());
        assert!(window.try_find("wb-model-picker-add-key-slot").is_some());
    })
    .expect("verify loop A tools-add-cap and primary picker Enter trigger");

    // 推进 180ms 待模型选择器入场落定，再点击「+ 接入新密钥」验证退场快照缓存与原位补货闭环
    cx.background_executor
        .advance_clock(Duration::from_millis(180));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        let agent_id = store
            .read(cx)
            .model()
            .selected_agent_id
            .clone()
            .expect("selected agent");
        window.click("wb-model-picker-add-key-slot", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_none());
        assert!(
            view.read(cx).model_picker_last_snapshot.is_some(),
            "模型选择器退场期应保留末帧快照，零白框"
        );
        {
            let m = store.read(cx).model();
            assert_eq!(m.active_tab, NavTab::Models);
            assert_eq!(m.intake_origin_agent.as_deref(), Some(agent_id.as_str()));
            assert_eq!(m.focus_intake_tab, Some(NavTab::Models));
        }
    })
    .expect("verify primary picker add-key loop A and exit snapshot");

    cx.background_executor
        .advance_clock(Duration::from_millis(160));
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(view.read(cx).model_picker_last_snapshot.is_none());

        // 4. 密钥池计量条支持键盘 Enter 直跳对应模型页密钥池抽屉
        store.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
        window.render_frame(cx);
        let meter_focus = view.read(cx).pool_meter_focus.clone();
        window.focus(&meter_focus, cx);
        window.dispatch_keystroke(Keystroke::parse("enter").expect("enter"), cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
        assert!(store.read(cx).model().models_drawer_pool.is_some());
    })
    .expect("verify stage 2 pool meter keyboard Enter and exit cleanup");
}
