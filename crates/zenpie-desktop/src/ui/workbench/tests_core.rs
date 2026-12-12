//! 工作台核心单元测试（纯辅助函数、正常态交互闭环、跨视图事件与选择器键盘导航）。

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    Bounds, ElementId, Keystroke, TestAppContext, WindowBounds, WindowOptions, px, size,
};
use zenpie_api::{LoadMode, ModelPolicyDto};

use super::*;
use crate::agent_sync::AgentOwnershipMode;
use crate::demo::DemoMode;
use crate::prefs::WorkbenchToolsViewMode;
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;
use crate::ui::components::AgentChipState;
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore};

#[test]
fn pure_helpers_handle_policy_mutations_filtering_and_mode_mapping() {
    assert_eq!(
        takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::FullTakeover)),
        Some(AgentOwnershipMode::FullTakeover)
    );
    assert_eq!(
        takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::Merge)),
        Some(AgentOwnershipMode::Merge)
    );
    assert_eq!(
        takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::Private)),
        Some(AgentOwnershipMode::Private)
    );
    assert_eq!(takeover_mode_from_segment_id("unknown"), None);

    // F20 语义校验：Merge 必须为「合并接管」，严禁回退为「只读监控」
    assert_eq!(
        takeover_mode_label(AgentOwnershipMode::FullTakeover),
        "完全接管"
    );
    assert_eq!(takeover_mode_label(AgentOwnershipMode::Merge), "合并接管");
    assert_eq!(takeover_mode_label(AgentOwnershipMode::Private), "不接管");

    assert_eq!(tool_load_mode_label(LoadMode::Static), "常驻");
    assert_eq!(tool_load_mode_label(LoadMode::Dynamic), "按需");

    assert_eq!(format_context_tokens(128_000), "128K");
    assert_eq!(format_context_tokens(200_000), "200K");
    assert_eq!(format_context_tokens(524_288), "512K");
    assert_eq!(format_context_tokens(1_000_000), "1M");

    // 全局默认统一文案校验（全角括号 / 跟随全局）
    assert_eq!(
        format_global_default_label(Some("claude-opus-4-6")),
        "全局默认（claude-opus-4-6）"
    );
    assert_eq!(
        format_global_default_label(Some("200K")),
        "全局默认（200K）"
    );
    assert_eq!(format_global_default_label(None), "跟随全局");

    let base = ModelPolicyDto::default();
    let capped = apply_agent_context_cap(&base, "claude", Some(200_000));
    assert_eq!(
        capped.per_agent_max_context_tokens.get("claude"),
        Some(&200_000)
    );
    let cleared_cap = apply_agent_context_cap(&capped, "claude", None);
    assert!(
        !cleared_cap
            .per_agent_max_context_tokens
            .contains_key("claude")
    );

    let reasoned = apply_agent_reasoning_effort(&base, "claude", Some("high"));
    assert_eq!(
        reasoned.reasoning_effort_for_agent(Some("claude")),
        Some("high")
    );
    let cleared_effort = apply_agent_reasoning_effort(&reasoned, "claude", None);
    assert_eq!(
        cleared_effort.reasoning_effort_for_agent(Some("claude")),
        None
    );

    // 4 分类筛选互斥完备：All == Mcp + Search + Skills
    let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
    let all = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::All, "");
    let mcp = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Mcp, "");
    let search = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Search, "");
    let skills = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Skills, "");
    assert_eq!(all.len(), mcp.len() + search.len() + skills.len());
    assert!(!mcp.is_empty());
    assert!(!search.is_empty());
    assert!(!skills.is_empty());
    assert!(
        search
            .iter()
            .any(|r| r.assignment.id == "tool:tools-web-search::web_search")
    );
    assert!(
        !mcp.iter()
            .any(|r| r.assignment.id == "tool:tools-web-search::web_search")
    );

    let matched = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::All, "github");
    assert!(matched.iter().any(|r| r.assignment.id == "github"));
    let empty = filter_tool_rows(
        model.matrix_rows(),
        ToolCategoryFilter::All,
        "no-such-tool-xyz",
    );
    assert!(empty.is_empty());

    // 模型选择器数据：供应商快筛、搜索与真实延迟
    let models = available_models_for_agent(&model);
    assert!(models.iter().any(|m| m == "claude-opus-4-6"));
    assert!(models.iter().any(|m| m == "gpt-5.4"));

    let options = available_model_options(&model);
    let providers = model_picker_providers(&model, &options);
    assert!(
        providers.len() >= 2,
        "Normal 数据集应至少包含 2 个模型供应商"
    );
    let anthropic_only = filter_model_options(&options, Some("anthropic"), "");
    assert!(!anthropic_only.is_empty());
    assert!(
        anthropic_only
            .iter()
            .all(|opt| opt.provider_id == "anthropic")
    );
    assert!(
        options.iter().any(|opt| opt.latency_ms.is_some()),
        "真实追踪或密钥池测活延迟应透传到模型选择器"
    );
}

#[gpui_kit::test]
async fn workbench_renders_normal_toggles_tool_jumps_to_models_and_applies_diff(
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
            let store_for_win = store.clone();
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(store_for_win, window, cx)),
            )
        })
        .await
        .expect("open workbench window at 960x640");

    let initial_order: Vec<String> = cx.read_entity(&store, |s, _| {
        s.model()
            .agents()
            .iter()
            .map(|a| a.plugin_id.clone())
            .collect()
    });
    assert_eq!(initial_order.len(), 6);

    let initial_pending = cx.read_entity(&store, |s, _| s.model().pending_write_count());

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 验证侧栏宽度 256px、底栏存在、单行 48px 路由条不换行且无水平溢出
        let sidebar_bounds = window.find("workbench-sidebar").bounds();
        let detail_bounds = window.find("workbench-detail").bounds();
        let routing_bounds = window.find("workbench-routing-row").bounds();
        let tools_origin_before = window.find("workbench-tools-section").bounds().origin;
        assert!((f32::from(sidebar_bounds.size.width) - 256.0).abs() < 1.0);
        assert!(detail_bounds.size.width > px(600.0));
        assert!(detail_bounds.right() <= px(960.5));
        assert!((f32::from(routing_bounds.size.height) - 48.0).abs() < 1.5);
        assert!(window.try_find("workbench-sidebar-footer").is_some());
        assert!(
            window.try_find("workbench-priv-foot").is_none(),
            "已移除底部常驻「保留本机」杂项栏，信息转由接管方式提示与 Diff 摘要按需呈现"
        );
        assert!(
            window.try_find("wb-global-rules-btn").is_none(),
            "全局规则已归位至「规则」能力分类，不再占用侧栏左下角"
        );
        assert!(window.try_find("workbench-policy-panel").is_none());

        // 遵循接近性原则：搜索框紧邻分类页签位于工具栏左侧，三档视图切换器位于右侧
        let cat_bounds = window.find("wb-tool-category-slot").bounds();
        let filter_bounds = window.find("wb-tool-filter-slot").bounds();
        let view_switcher_bounds = window.find("wb-tools-view-switcher").bounds();
        assert!(
            filter_bounds.origin.x >= cat_bounds.right() - px(1.0)
                && filter_bounds.origin.x < view_switcher_bounds.origin.x,
            "筛选搜索框应紧邻分类页签放置于左侧，而非隔离到最右端"
        );

        // 打开悬浮「策略」Popover：绝不推挤下方工具网格（Zero Page Push）
        window.click("wb-policy-toggle-slot", cx);
        window.render_frame(cx);
        assert!(window.try_find("workbench-policy-panel").is_some());
        assert_eq!(
            window.find("workbench-tools-section").bounds().origin,
            tools_origin_before,
            "策略悬浮 Popover 不得下推工具网格"
        );
        window.click("wb-policy-toggle-slot", cx);
        window.render_frame(cx);
        assert!(window.try_find("workbench-policy-panel").is_none());

        // 打开悬浮 408px 二维主/备模型选择器 Popover：绝不推挤下方工具网格，并验证维度切换 + 搜索 + 供应商轨 + 选择模型
        window.click("wb-model-picker-primary-seg", cx);
        window.render_frame(cx);
        let picker_bounds = window.find("wb-model-picker-panel").bounds();
        assert!(
            (f32::from(picker_bounds.size.width) - 408.0).abs() < 1.5,
            "二维模型选择器浮层应为 408px，实测 {:?}",
            picker_bounds.size.width
        );
        assert_eq!(
            window.find("workbench-tools-section").bounds().origin,
            tools_origin_before,
            "模型选择器悬浮 Popover 不得下推工具网格"
        );
        assert!(window.try_find("wb-model-picker-dim-bar").is_some());
        assert!(window.try_find("wb-model-picker-rail").is_some());
        assert!(window.try_find("wb-model-picker-search-bar").is_some());

        // 点击供应商轨筛选 OpenAI，仅剩 OpenAI 模型，再点选 gpt-5.4
        window.click("wb-picker-provider:openai", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-option:gpt-5.4").is_some());
        assert!(window.try_find("wb-model-option:claude-opus-4-6").is_none());
        window.click("wb-model-option:gpt-5.4", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_none());

        // 验证三档视图切换（Grid -> List -> Tiles -> Grid）与「规则」分类开关 global-rules
        window.click("wb-tools-view-list", cx);
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().workbench_tools_view(),
            WorkbenchToolsViewMode::List
        );
        window.click("wb-tools-view-tiles", cx);
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().workbench_tools_view(),
            WorkbenchToolsViewMode::Tiles
        );
        window.click("wb-tools-view-grid", cx);
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().workbench_tools_view(),
            WorkbenchToolsViewMode::Grid
        );

        // 切换到「规则」分类可看到 global-rules 并原地勾选切换 sync_rules
        view.update(cx, |v, cx| {
            v.set_tool_category(ToolCategoryFilter::Rules, cx);
        });
        window.render_frame(cx);
        let before_rules = store
            .read(cx)
            .model()
            .find_agent("opencode")
            .is_some_and(|a| a.policy.sync_rules);
        window.click("wb-tool-cell:opencode:rules:global-rules", cx);
        window.render_frame(cx);
        let after_rules = store
            .read(cx)
            .model()
            .find_agent("opencode")
            .is_some_and(|a| a.policy.sync_rules);
        assert_ne!(before_rules, after_rules);
        // 还原回 All 分类继续后续交互测试
        window.click("wb-tool-cell:opencode:rules:global-rules", cx);
        view.update(cx, |v, cx| {
            v.set_tool_category(ToolCategoryFilter::All, cx);
        });
        window.render_frame(cx);
    })
    .expect("verify unified 2D picker, proximity toolbar, 3 views, and rules category");

    cx.update_window(handle, |_, window, cx| {
        // 键盘 ↑ / ↓ 切换侧栏 Agent（不重排列表）
        let moved_down = view.update(cx, |v, cx| v.move_agent_selection(1, cx));
        assert!(moved_down.is_some());
        let moved_up = view.update(cx, |v, cx| v.move_agent_selection(-1, cx));
        assert!(moved_up.is_some());

        // 切换到 Pi 并在工作台勾选未分配的 github（MCP），验证待写入计数 +1、原地勾选不跳行且侧栏顺序不变
        window.click("wb-agent-row:agent-pi", cx);
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().selected_agent_id.as_deref(),
            Some("pi")
        );
        let github_bounds_before = window.find("wb-tool-cell:pi:mcp:github").bounds();
        window.click("wb-tool-cell:pi:mcp:github", cx);
        window.render_frame(cx);
        let github_bounds_after = window.find("wb-tool-cell:pi:mcp:github").bounds();
        assert_eq!(
            github_bounds_before.origin, github_bounds_after.origin,
            "原地勾选能力时行序必须保持冻结，绝不在光标下跳走"
        );

        let after_toggle_pending = store.read(cx).model().pending_write_count();
        assert_eq!(after_toggle_pending, initial_pending + 1);

        // 双向同步到能力页 AgentStrip
        let github_row = store
            .read(cx)
            .model()
            .find_matrix_row_by_id("github")
            .expect("github row exists")
            .clone();
        let pi_chip = store
            .read(cx)
            .model()
            .capability_agent_chips(&github_row)
            .into_iter()
            .find(|c| c.id.as_ref() == "pi")
            .expect("pi chip exists");
        assert_eq!(pi_chip.state, AgentChipState::PendingWrite);

        // 侧栏 Agent 顺序保持稳定（Fixed Position Rule）
        let order_after_toggle: Vec<String> = store
            .read(cx)
            .model()
            .agents()
            .iter()
            .map(|a| a.plugin_id.clone())
            .collect();
        assert_eq!(order_after_toggle, initial_order);

        // 通过统一状态打开 Sync Proof Sheet 并确认写入落盘
        store.update(cx, |s, cx| {
            assert!(s.open_pending_sync_diff(Some("pi"), cx));
        });
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_diff_modal.is_some());
        assert!(window.try_find("sync-diff-modal").is_some());

        window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().agent_pending_count("pi"), 0);
        // 前序步骤修改过 opencode 主模型，因此落盘 pi 后应无缝切至 opencode 供连续审阅
        assert_eq!(
            store
                .read(cx)
                .model()
                .sync_diff_modal
                .as_ref()
                .map(|m| m.agent_id.as_str()),
            Some("opencode")
        );
        store.update(cx, |s, cx| s.close_sync_diff_modal(cx));
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_diff_modal.is_none());

        // 通过详情头「还原快照」两段确认还原接入前快照（首次点击武装，二次点击执行）
        assert!(window.try_find("wb-rollback-snapshot-slot").is_some());
        window.click("wb-rollback-snapshot-slot", cx);
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().agent_pending_count("pi"),
            0,
            "首次点击「还原快照」应进入二次确认武装态，不得立即写回"
        );
        window.click("wb-rollback-snapshot-slot", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().agent_pending_count("pi"), 1);

        // 切换到 Zed，确认不支持的 Skills 格子点击不产生误变更
        window.click("wb-agent-row:agent-zed", cx);
        window.render_frame(cx);
        let zed_pending_before = store.read(cx).model().agent_pending_count("zed");
        window.click("wb-tool-cell:zed:skills:rust-review", cx);
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().agent_pending_count("zed"),
            zed_pending_before
        );

        // 切换到 Claude 并点击路由条上的主密钥池计量竖条 -> 跳转模型页并打开对应抽屉
        window.click("wb-agent-row:agent-claude", cx);
        window.render_frame(cx);
        window.click("wb-pool-meter:zenmux-builder", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some("zenmux-builder")
        );

        // 验证筛选空态与“清除筛选”出路
        store.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
        view.update(cx, |v, cx| {
            v.filter_input.update(cx, |input, cx| {
                input.set_value("nonexistent-xyz", window, cx)
            });
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("workbench-tools-empty").is_some());
        window.click("wb-clear-filter-slot", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).filter_query(cx), "");
        assert!(window.try_find("workbench-tools-empty").is_none());

        // 切换到未接管的 Dsh 应渲染清晰的未接管状态与接管按钮
        window.click("wb-agent-row:agent-dsh", cx);
        window.render_frame(cx);
        assert!(window.try_find("workbench-unmanaged-state").is_some());

        // 验证 Harness 键盘重排（⌥↑/⌥↓）触发「恢复默认排序」入口，点击即可还原初始顺序
        window.click("wb-agent-row:agent-claude", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-reset-agent-order-slot").is_none());
        assert!(view.update(cx, |v, cx| v.move_selected_agent_order(-1, cx)));
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().agents()[0].agent_id,
            "claude",
            "⌥↑ 应将 claude 移至首位"
        );
        assert!(window.try_find("wb-reset-agent-order-slot").is_some());
        window.click("wb-reset-agent-order-slot", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-reset-agent-order-slot").is_none());
        let restored_order: Vec<String> = store
            .read(cx)
            .model()
            .agents()
            .iter()
            .map(|a| a.plugin_id.clone())
            .collect();
        assert_eq!(restored_order, initial_order);

        // 验证 ModelPolicyDto 按 Agent 保存后立即更新仓库并重绘无误
        store.update(cx, |s, cx| {
            let next = apply_agent_context_cap(s.model().model_policy(), "claude", Some(400_000));
            let next = apply_agent_reasoning_effort(&next, "claude", Some("xhigh"));
            s.save_model_policy(next, cx);
        });
        window.click("wb-agent-row:agent-claude", cx);
        window.render_frame(cx);
        assert_eq!(
            store
                .read(cx)
                .model()
                .model_policy()
                .effective_context_cap(Some("claude")),
            Some(400_000)
        );
        assert_eq!(
            store
                .read(cx)
                .model()
                .model_policy()
                .reasoning_effort_for_agent(Some("claude")),
            Some("xhigh")
        );
    })
    .expect("run workbench interaction flow");
}

#[gpui_kit::test]
async fn workbench_emits_cross_view_events_and_supports_picker_keyboard_and_fixed_slots(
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
                        size(px(1100.0), px(720.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
            )
        })
        .await
        .expect("open workbench event test window");

    let events: Rc<RefCell<Vec<WorkbenchEvent>>> = Rc::new(RefCell::new(Vec::new()));
    let events_sub = events.clone();
    let _sub = cx.update(|cx| {
        cx.subscribe(&view, move |_, ev: &WorkbenchEvent, _| {
            events_sub.borrow_mut().push(ev.clone());
        })
    });

    // 1. 侧栏悬停事件去重验证：连续 hover 同一行仅发一次，旧行离开不得误清当前悬停行
    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.handle_sidebar_row_hover("claude", true, cx);
            v.handle_sidebar_row_hover("claude", true, cx);
            v.handle_sidebar_row_hover("codex", true, cx);
            v.handle_sidebar_row_hover("claude", false, cx);
            v.handle_sidebar_row_hover("codex", false, cx);
        });
    })
    .expect("emit sidebar hover events");
    assert_eq!(
        events.borrow().as_slice(),
        &[
            WorkbenchEvent::HoverAgent(Some("claude".to_string())),
            WorkbenchEvent::HoverAgent(Some("codex".to_string())),
            WorkbenchEvent::HoverAgent(None),
        ]
    );
    events.borrow_mut().clear();

    // 2. 路由条弹性槽位宽度校验：在短模型名与长模型名之间切换时，双维度触发器宽度在 [356px, 520px] 内稳定且与右侧密钥池计量条零漂移
    cx.update_window(handle, |_, window, cx| {
        let meter_x_initial = window.find("wb-pool-meter:anthropic").bounds().origin.x;
        let trigger_w_initial = window.find("wb-model-picker-trigger").bounds().size.width;
        assert!(
            f32::from(trigger_w_initial) >= 355.0 && f32::from(trigger_w_initial) <= 521.0,
            "双维度触发器宽度应在 [356, 520]px 弹性范围内，实测 {:?}",
            trigger_w_initial
        );

        store.update(cx, |s, cx| {
            if let Some(cur) = s.model().find_agent("agent-opencode").cloned() {
                let mut next = cur.policy.clone();
                next.default_model = Some("m".to_string());
                next.backup_model = None;
                s.save_agent_sync_policy("agent-opencode", next, cx);
            }
        });
        window.render_frame(cx);
        let trigger_w_short = window.find("wb-model-picker-trigger").bounds().size.width;
        let empty_pool_x = window.find("wb-pool-meter-empty").bounds().origin.x;
        assert!(
            (f32::from(trigger_w_short) - f32::from(trigger_w_initial)).abs() < 1.0,
            "切换短模型名后双维度触发器宽度不得漂移"
        );
        assert!(
            (f32::from(empty_pool_x) - f32::from(meter_x_initial)).abs() < 1.0,
            "切换短模型名后主密钥池槽位左缘不得漂移"
        );
        assert!(
            window.try_find("wb-model-picker-backup-seg").is_some(),
            "未指定备用模型时复合触发器右半区仍应保留固定备用槽位"
        );

        // 3. 打开模型选择器 -> 发出 RequestCollapseHero
        window.click("wb-model-picker-primary-seg", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_some());
    })
    .expect("verify fixed routing slots and open picker");
    assert!(
        events
            .borrow()
            .contains(&WorkbenchEvent::RequestCollapseHero),
        "打开模型选择器应发出 RequestCollapseHero"
    );
    events.borrow_mut().clear();

    // 4. 模型选择器搜索 + 键盘 ↑/↓/Enter 选中 + Esc 关闭验证
    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| {
            v.model_picker_search
                .update(cx, |input, cx| input.set_value("gpt-5.4", window, cx));
        });
        window.render_frame(cx);
        assert!(window.try_find("wb-model-option:gpt-5.4").is_some());
        assert!(window.try_find("wb-model-option:claude-opus-4-6").is_none());

        window.dispatch_keystroke(Keystroke::parse("enter").expect("enter"), cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_none());
        assert_eq!(
            store
                .read(cx)
                .model()
                .selected_agent()
                .and_then(|a| a.policy.default_model.as_deref()),
            Some("gpt-5.4")
        );

        // 再次打开并验证 ↓ / ↑ 键盘导航 + Enter 选中「跟随全局」清除覆盖 + Esc 关闭
        window.click("wb-model-picker-trigger", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_some());
        assert!(
            view.read(cx)
                .model_picker_search
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "打开悬浮模型选择器时搜索输入框应自动获得焦点"
        );

        // 点击供应商轨筛选后点「全部」恢复完整列表
        window.click("wb-picker-provider:openai", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-option:claude-opus-4-6").is_none());
        window.click("wb-picker-provider:all", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-option:inherit").is_some());
        assert!(window.try_find("wb-model-option:claude-opus-4-6").is_some());

        // 键盘 ↓ / ↑ 移动高亮，再按 Escape 关闭
        let hi_before = view.read(cx).model_picker_highlighted_ix;
        window.dispatch_keystroke(Keystroke::parse("down").expect("down"), cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).model_picker_highlighted_ix, hi_before + 1);
        window.dispatch_keystroke(Keystroke::parse("up").expect("up"), cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).model_picker_highlighted_ix, hi_before);

        // 点击「全局默认（…）」一键清除单 Agent 模型覆盖
        window.click("wb-model-option:inherit", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_none());
        assert_eq!(
            store
                .read(cx)
                .model()
                .selected_agent()
                .and_then(|a| a.policy.default_model.as_deref()),
            None
        );

        // 再次打开并按 Escape 关闭
        window.click("wb-model-picker-trigger", cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_some());
        window.dispatch_keystroke(Keystroke::parse("escape").expect("escape"), cx);
        window.render_frame(cx);
        assert!(window.try_find("wb-model-picker-panel").is_none());

        // 侧栏所有 Agent 行均保留固定 6×6px 状态圆点槽位（零行内变宽待写入文字挤占）
        let claude_dot = window.find("wb-agent-dot:agent-claude").bounds();
        let dsh_dot = window.find("wb-agent-dot:agent-dsh").bounds();
        assert!((f32::from(claude_dot.size.width) - 16.0).abs() < 1.0);
        assert!((f32::from(dsh_dot.size.width) - 16.0).abs() < 1.0);
        assert!(
            (f32::from(claude_dot.origin.x) - f32::from(dsh_dot.origin.x)).abs() < 1.0,
            "受管与未接管 Agent 行的右侧状态点槽位 X 坐标应完全对齐"
        );
    })
    .expect("verify picker search, arrows, inherit, escape, and calm sidebar");
    events.borrow_mut().clear();

    // 4b. 激活窗口后聚焦工具筛选框 -> 发出 RequestCollapseHero
    cx.update_window(handle, |_, window, cx| {
        window.activate_window();
        let filter_fh = view.read(cx).filter_input.read(cx).focus_handle(cx);
        window.focus(&filter_fh, cx);
        window.render_frame(cx);
    })
    .expect("focus tool filter input");
    assert!(
        events
            .borrow()
            .contains(&WorkbenchEvent::RequestCollapseHero),
        "聚焦工具筛选框应发出 RequestCollapseHero"
    );
    events.borrow_mut().clear();

    // 5. Demo 模式下点击 Agent 行 -> 发出 DemoActionTriggered { tool_id: None }
    cx.update_window(handle, |_, window, cx| {
        window.click("wb-agent-row:agent-pi", cx);
        window.render_frame(cx);
    })
    .expect("select pi agent in demo");
    assert!(events.borrow().iter().any(|ev| {
        matches!(
            ev,
            WorkbenchEvent::DemoActionTriggered {
                agent_id,
                tool_id: None
            } if agent_id == "pi"
        )
    }));
    events.borrow_mut().clear();

    // 6. Demo 模式下切换工具 -> 发出 RequestCollapseHero + DemoActionTriggered { tool_id: Some("github") }
    cx.update_window(handle, |_, window, cx| {
        window.click("wb-tool-cell:pi:mcp:github", cx);
        window.render_frame(cx);
    })
    .expect("toggle github tool in demo");
    assert!(
        events
            .borrow()
            .contains(&WorkbenchEvent::RequestCollapseHero)
    );
    assert!(events.borrow().iter().any(|ev| {
        matches!(
            ev,
            WorkbenchEvent::DemoActionTriggered {
                agent_id,
                tool_id: Some(tool)
            } if agent_id == "pi" && tool == "github"
        )
    }));
}
