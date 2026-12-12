//! 能力页核心单元测试与列表/多选交互集成测试。

use gpui_kit::test::{ClickOptions, TestWindowExt as _};
use gpui_kit::{
    AppContext as _, Bounds, Focusable as _, Modifiers, Pixels, SharedString, WindowBounds,
    WindowOptions, point, px, size,
};
use zenpie_decl::LoadMode;

use crate::demo::{AssignmentSyncState, DemoDataset, DemoMode};
use crate::matrix::Capability;
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::{ThemeMode, size as win_size};
use crate::ui::components::{AgentChipState, StatusTone};
use crate::ui::shell::NavTab;
use crate::ui::state::{
    AssignmentToggleOutcome, DangerAction, DangerClickOutcome, DesktopModel, DesktopStore,
};

use super::helpers::{
    capability_drawer_subtitle, format_batch_subtitle, primary_pending_agent_id,
    responsive_agent_strip_cap,
};
use super::{
    CapabilitiesView, CapabilityFilter, CapabilityGroup, GROUP_HEADER_HEIGHT_PX,
    agent_write_location, bind_capabilities_keys, capability_assigned_counts, capability_group,
    capability_row_subtitle, compact_skill_path, filter_capability_rows, grouped_capability_rows,
    smart_truncate_key_path,
};

#[test]
fn filter_groups_and_subtitles_preserve_order_and_distinguish_paths() {
    let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
    let (assigned, total) = capability_assigned_counts(&model);
    assert!(total >= 8);
    assert!(assigned > 0 && assigned < total);

    let all = filter_capability_rows(&model, CapabilityFilter::All, "");
    assert_eq!(all.len(), total);

    let mcp = filter_capability_rows(&model, CapabilityFilter::Mcp, "");
    let search = filter_capability_rows(&model, CapabilityFilter::Search, "");
    let skills = filter_capability_rows(&model, CapabilityFilter::Skills, "");
    assert!(!mcp.is_empty());
    assert!(!search.is_empty());
    assert!(!skills.is_empty());
    assert_eq!(mcp.len() + search.len() + skills.len(), total);
    assert!(
        mcp.iter()
            .all(|r| capability_group(r) == CapabilityGroup::Mcp)
    );
    assert!(
        search
            .iter()
            .all(|r| capability_group(r) == CapabilityGroup::Search)
    );
    assert!(
        skills
            .iter()
            .all(|r| capability_group(r) == CapabilityGroup::Skills)
    );

    // 分组顺序固定为 MCP -> 联网搜索 -> Skills
    let groups = grouped_capability_rows(&all);
    let group_kinds: Vec<CapabilityGroup> = groups.iter().map(|(g, _)| *g).collect();
    assert_eq!(
        group_kinds,
        vec![
            CapabilityGroup::Mcp,
            CapabilityGroup::Search,
            CapabilityGroup::Skills
        ]
    );

    // 技能路径压缩后保留唯一目录名，避免截断成相同前缀
    assert_eq!(
        compact_skill_path("~/.zenpie/data/skills/rust-review/SKILL.md"),
        "skills/rust-review"
    );
    let skill_sub = capability_row_subtitle(&skills[0], &model);
    assert!(skill_sub.starts_with("skills/"), "实际副标题: {skill_sub}");

    // 写入位置准确映射不同 Agent 的配置键
    let claude = model.find_agent("claude").expect("claude agent");
    let zed = model.find_agent("zed").expect("zed agent");
    let codex = model.find_agent("codex").expect("codex agent");
    let ctx_row = model.find_matrix_row_by_id("context7").expect("context7");
    assert_eq!(
        agent_write_location(claude, ctx_row).1,
        "mcpServers.context7"
    );
    assert_eq!(
        agent_write_location(zed, ctx_row).1,
        "context_servers.context7"
    );
    assert_eq!(
        agent_write_location(codex, ctx_row).1,
        "mcp_servers.context7"
    );

    let filtered = filter_capability_rows(&model, CapabilityFilter::All, "context7");
    assert_eq!(filtered.len(), 1);
    assert_eq!(filtered[0].assignment.id, "context7");

    let miss = filter_capability_rows(&model, CapabilityFilter::All, "__no_such_tool__");
    assert!(miss.is_empty());

    // 批量副标题使用顿号分隔（绝不出现 `·` 中点拼接）
    let sub_short = format_batch_subtitle(&["context7".into(), "github".into()]);
    assert_eq!(sub_short, "context7、github");
    assert!(!sub_short.contains('·'));
    let sub_long = format_batch_subtitle(&[
        "a".into(),
        "b".into(),
        "c".into(),
        "d".into(),
        "e".into(),
        "f".into(),
    ]);
    assert_eq!(sub_long, "a、b、c、d、e 等 6 项");
    assert!(!sub_long.contains('·'));

    // 键路径智能截断：保留完整末级键名，绝不截掉尾部标识
    assert_eq!(
        smart_truncate_key_path("mcpServers.context7", 36),
        "mcpServers.context7"
    );
    let long_key = "context_servers.acme-enterprise-observability-server-042";
    let truncated_key = smart_truncate_key_path(long_key, 36);
    assert!(truncated_key.chars().count() <= 36);
    assert!(
        truncated_key.ends_with("-042"),
        "截断后应保留尾部区分标识，实际: {truncated_key}"
    );
    let dotted_key = "very_long_section_namespace.my-target-mcp";
    let truncated_dotted = smart_truncate_key_path(dotted_key, 24);
    assert!(truncated_dotted.chars().count() <= 24);
    assert!(
        truncated_dotted.ends_with(".my-target-mcp"),
        "点分键路径应保留完整末级键名，实际: {truncated_dotted}"
    );

    // 响应式 AgentStrip 槽位上限：>=1320 为 8，>=760 为 6，620..760 为 4，<620 为 3
    assert_eq!(responsive_agent_strip_cap(1400.0, false), 8);
    assert_eq!(responsive_agent_strip_cap(1400.0, true), 6);
    assert_eq!(responsive_agent_strip_cap(960.0, false), 6);
    assert_eq!(responsive_agent_strip_cap(700.0, false), 4);
    assert_eq!(responsive_agent_strip_cap(960.0, true), 3);
}

#[gpui_kit::test]
fn capabilities_view_renders_normal_worst_case_and_min_window_cleanly(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    // 1. Normal 数据集 + 960x640 最小窗口
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
    let store_for_win = store.clone();
    let min_size = size(
        Pixels::from(win_size::MIN_WINDOW.0),
        Pixels::from(win_size::MIN_WINDOW.1),
    );
    let win = cx.open_window(min_size, |window, cx| {
        CapabilitiesView::new(store_for_win, window, cx)
    });

    let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
    let view = win.root(&mut vcx).expect("capabilities root entity");

    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).filter(), CapabilityFilter::All);
        assert!(view.read(cx).visible_rows(cx).len() >= 8);
    });

    // 2. WorstCase 压力数据集 + 深色主题
    cx.update(|cx| {
        apply_theme(ThemeMode::Dark, cx);
    });
    let worst_store =
        cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
    let (worst_view, worst_vcx) =
        cx.add_window_view(|window, cx| CapabilitiesView::new(worst_store.clone(), window, cx));
    worst_vcx.update(|window, cx| {
        let first_id = worst_view.read(cx).visible_ids(cx)[0].clone();
        worst_store.update(cx, |s, cx| s.click_capability_row(&first_id, cx));
        window.draw(cx).clear(cx);
        assert!(worst_store.read(cx).model().capabilities_drawer_open);
    });
}

#[gpui_kit::test]
fn capabilities_inline_intake_load_mode_and_fade_intensity_work(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
    let (view, vcx) =
        cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

    vcx.update(|window, cx| {
        // 1. 行内 JSON 导入校验：无效 JSON 给出错误反馈，合法 mcpServers JSON 识别并清空输入框
        let intake = view.read(cx).intake_input().clone();
        intake.update(cx, |state, cx| {
            state.set_value("{invalid", window, cx);
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        assert_eq!(
            view.read(cx).intake_feedback().map(|(_, t)| t),
            Some(StatusTone::Err)
        );
        window.draw(cx).clear(cx);

        intake.update(cx, |state, cx| {
            state.set_value(
                r#"{"mcpServers":{"notion":{"url":"https://mcp.notion.com/mcp"}}}"#,
                window,
                cx,
            );
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        assert_eq!(
            view.read(cx).intake_feedback().map(|(_, t)| t),
            Some(StatusTone::Live)
        );
        assert!(view.read(cx).intake_input().read(cx).value().is_empty());

        // 2. 加载方式（常驻 / 按需）交互切换
        let ctx_row = store
            .read(cx)
            .model()
            .find_matrix_row_by_id("context7")
            .expect("context7")
            .clone();
        assert_eq!(
            view.read(cx).effective_load_mode(&ctx_row),
            LoadMode::Static
        );
        view.update(cx, |v, cx| {
            v.set_load_mode("context7", LoadMode::Dynamic, cx)
        });
        let ctx_row_after = store
            .read(cx)
            .model()
            .find_matrix_row_by_id("context7")
            .expect("context7")
            .clone();
        assert_eq!(
            view.read(cx).effective_load_mode(&ctx_row_after),
            LoadMode::Dynamic
        );

        // 3. 测试连通点亮 1.4s 褪色强度读数
        store.update(cx, |s, cx| s.click_capability_row("context7", cx));
        view.update(cx, |v, cx| v.trigger_mcp_test("context7", cx));
        let initial_intensity = {
            let model = store.read(cx).model();
            view.read(cx).event_lit_intensity_for(model, "mcp:context7")
        };
        assert!(
            initial_intensity > 0.8,
            "刚测试连通时亮起强度应接近 1.0，实际 {initial_intensity}"
        );
        window.draw(cx).clear(cx);
    });
}

#[gpui_kit::test]
fn capabilities_agent_strip_toggle_and_unsupported_reason_sync_with_store(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
    let (_view, vcx) =
        cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

    vcx.update(|window, cx| {
        let initial_pending = store.read(cx).model().pending_write_count();

        // 1. 切换 pi 对 github (MCP) 的分配 -> 进入 PendingWrite，与工作台共享真源
        let toggled = store.update(cx, |s, cx| {
            s.toggle_tool_assignment("pi", Capability::Mcp, "github", cx)
        });
        assert!(matches!(
            toggled,
            AssignmentToggleOutcome::Toggled {
                assigned: true,
                sync_state: AssignmentSyncState::PendingWrite,
                ..
            }
        ));
        assert_eq!(
            store.read(cx).model().pending_write_count(),
            initial_pending + 1
        );

        // 2. Zed 对 Skills 必须显式给出不支持原因（绝不静默禁用/修改）
        let skill_row = store
            .read(cx)
            .model()
            .find_matrix_row_by_id("rust-review")
            .expect("normal 数据集应包含 rust-review")
            .clone();
        let chips = store.read(cx).model().capability_agent_chips(&skill_row);
        let zed_chip = chips
            .iter()
            .find(|chip| chip.id.as_ref() == "zed")
            .expect("已接管 Agent 条应包含 zed");
        match &zed_chip.state {
            AgentChipState::Unsupported(reason) => {
                assert!(reason.contains("Zed"), "应显式包含 Zed 不支持原因");
            }
            other => panic!("期望 Zed Skill 芯片为 Unsupported，实际为 {other:?}"),
        }
        // 未接管的 dsh 不应占 AgentStrip 位置（Interaction Convention #7）
        assert!(!chips.iter().any(|chip| chip.id.as_ref() == "dsh"));

        // 打开 rust-review 单选抽屉渲染不支持原因
        store.update(cx, |s, cx| s.click_capability_row("rust-review", cx));
        window.draw(cx).clear(cx);
        assert!(store.read(cx).model().capabilities_drawer_open);

        // 3. 测试 MCP 连通点亮 1.4s live 延迟 + 二次点击删除远程 MCP 服务
        store.update(cx, |s, cx| {
            s.click_capability_row("context7", cx);
            s.test_mcp_server("context7", cx);
        });
        {
            let model = store.read(cx).model();
            assert!(model.mcp_test_result("context7").is_some_and(|r| r.ok));
            assert!(model.is_event_lit("mcp:context7", model.now_ms()));
        }
        window.draw(cx).clear(cx);

        let del = DangerAction::DeleteMcpServer {
            id: "context7".to_string(),
        };
        let first = store.update(cx, |s, cx| s.trigger_danger_action(del.clone(), cx));
        assert!(matches!(first, DangerClickOutcome::Armed(_)));
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("context7")
                .is_some()
        );
        window.draw(cx).clear(cx);

        let second = store.update(cx, |s, cx| s.trigger_danger_action(del, cx));
        assert!(matches!(second, DangerClickOutcome::Confirmed(_)));
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("context7")
                .is_none()
        );
        window.draw(cx).clear(cx);
    });
}

#[gpui_kit::test]
fn capabilities_multi_select_batch_drawer_never_preselects_and_lists_skipped(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
    let (view, vcx) =
        cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

    vcx.update(|window, cx| {
        let visible = view.read(cx).visible_ids(cx);
        let pending_before = store.read(cx).model().pending_write_count();

        // 多选 MCP + Skill 进入批量抽屉：绝不预选或自动改动分配状态
        store.update(cx, |s, cx| {
            s.select_single("context7", cx);
            s.select_range("rust-review", &visible, cx);
        });
        window.draw(cx).clear(cx);

        {
            let model = store.read(cx).model();
            assert!(model.is_capabilities_batch_mode());
            assert!(model.capabilities_drawer_open);
            assert_eq!(
                model.pending_write_count(),
                pending_before,
                "进入批量模式绝不能预选或自动修改任何分配"
            );
            let summaries = model.capabilities_batch_summary();
            let zed = summaries
                .iter()
                .find(|row| row.agent_id == "zed")
                .expect("批量汇总应包含 Zed");
            assert!(
                !zed.eligibility.skipped.is_empty(),
                "批量抽屉必须显式列出 Zed 跳过的 Skills 及原因"
            );
        }

        // 显式点击一次后执行批量分配，跳过组合被报告
        let report = store.update(cx, |s, cx| {
            s.batch_assign_selected_to_agent("zed", true, cx)
        });
        assert!(!report.skipped.is_empty());
        window.draw(cx).clear(cx);

        // 点击预览变更跨页跳转至工作台并打开对应 Agent 的 Sync Diff 模态
        let target_agent =
            primary_pending_agent_id(store.read(cx).model()).expect("应存在待写入 Agent");
        store.update(cx, |s, cx| s.open_agent_diff(&target_agent, cx));
        {
            let model = store.read(cx).model();
            assert_eq!(model.active_tab, NavTab::Workbench);
            assert!(model.sync_diff_modal.is_some());
        }
    });
}

#[gpui_kit::test]
fn capabilities_empty_filter_clears_and_empty_dataset_renders(cx: &mut gpui_kit::TestAppContext) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
    let (view, vcx) =
        cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

    vcx.update(|window, cx| {
        let input = view.read(cx).search_input().clone();
        input.update(cx, |state, cx| {
            state.set_value("zzzz-nonexistent", window, cx);
        });
        view.update(cx, |v, cx| v.set_filter(CapabilityFilter::Skills, cx));
        window.draw(cx).clear(cx);
        assert!(view.read(cx).visible_rows(cx).is_empty());

        // 点击「清除筛选」后恢复全部能力
        view.update(cx, |v, cx| v.clear_filters(window, cx));
        window.draw(cx).clear(cx);
        assert_eq!(view.read(cx).filter(), CapabilityFilter::All);
        assert!(view.read(cx).search_input().read(cx).value().is_empty());
        assert!(!view.read(cx).visible_rows(cx).is_empty());
    });

    // 零数据空状态渲染验证
    let empty_store = cx
        .new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Capabilities, cx));
    let (empty_view, empty_vcx) =
        cx.add_window_view(|window, cx| CapabilitiesView::new(empty_store.clone(), window, cx));
    empty_vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        assert!(empty_view.read(cx).visible_rows(cx).is_empty());
    });
}

#[gpui_kit::test]
async fn capabilities_real_click_opens_drawer_supports_multiselect_and_blank_area_closes(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
    let store_clone = store.clone();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1400.0), px(960.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open capabilities real-click test window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(!store.read(cx).model().capabilities_drawer_open);
        assert!(window.try_find("cap-drawer-host").is_none());
        // 静止态零活跃褪色事件，不会请求持续动画帧或后台计时器
        assert!(!view.read(cx).has_any_active_lit(cx));

        // 1. 真实鼠标点击渲染出的 cap-row-mcp-context7：必须打开 468px 详情抽屉，严禁冒泡到空白区自杀关闭
        window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
        {
            let model = store.read(cx).model();
            assert!(
                model.capabilities_drawer_open,
                "真实点击能力行后抽屉必须保持打开（不得被父容器冒泡关闭）"
            );
            assert_eq!(model.capabilities_selected_ids, vec!["context7"]);
        }
        assert!(
            window.try_find("cap-drawer-host").is_some(),
            "468px 抽屉宿主元素应在点击后渲染"
        );

        // 2. 抽屉打开状态下真实点击另一行：原地切换且抽屉继续保持打开
        window.click_at("cap-row-mcp-github", point(px(80.0), px(28.0)), cx);
        {
            let model = store.read(cx).model();
            assert!(model.capabilities_drawer_open);
            assert_eq!(model.capabilities_selected_ids, vec!["github"]);
        }

        // 3. Shift + 真实点击第三行：进入多选批量抽屉，抽屉仍保持打开
        window.click_with_options(
            "cap-row-mcp-postgres-ro",
            ClickOptions::new()
                .with_offset(point(px(80.0), px(28.0)))
                .with_modifiers(Modifiers::shift()),
            cx,
        );
        {
            let model = store.read(cx).model();
            assert!(
                model.capabilities_drawer_open,
                "Shift 多选真实点击后批量抽屉必须保持打开"
            );
            assert!(model.is_capabilities_batch_mode());
            assert!(model.capabilities_selected_ids.len() >= 2);
        }

        // 4. 真实点击列表下方兄弟空白区：干净关闭抽屉并将焦点归还视图
        window.click_at(
            "capabilities-list-blank-area",
            point(px(80.0), px(20.0)),
            cx,
        );
        assert!(
            !store.read(cx).model().capabilities_drawer_open,
            "点击列表空白区后抽屉应关闭"
        );
        assert!(view.read(cx).focus_handle(cx).is_focused(window));

        // 5. 再次单击打开，再单击同一行可原地切换关闭
        window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
        assert!(store.read(cx).model().capabilities_drawer_open);
        window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
        assert!(!store.read(cx).model().capabilities_drawer_open);

        // 6. 分组头严格对齐 4px 网格 32px，且行内导入反馈悬浮药丸绝不挤动输入框宽度（Fixed Position P10）
        let mcp_group_bounds = window.find("cap-group-mcp").bounds();
        assert_eq!(
            mcp_group_bounds.size.height,
            px(GROUP_HEADER_HEIGHT_PX),
            "分组头高度应对齐 4px 网格 32px"
        );
        let input_width_before = window
            .find("capabilities-intake-input-wrap")
            .bounds()
            .size
            .width;
        window.click("capabilities-intake-submit-wrap", cx);
        assert!(view.read(cx).intake_feedback().is_some());
        assert!(window.try_find("capabilities-intake-feedback").is_some());
        let input_width_after = window
            .find("capabilities-intake-input-wrap")
            .bounds()
            .size
            .width;
        assert_eq!(
            input_width_before, input_width_after,
            "展示导入反馈悬浮药丸前后输入框宽度不得变化"
        );
        window.click("capabilities-intake-feedback", cx);
        assert!(view.read(cx).intake_feedback().is_none());
        assert!(window.try_find("capabilities-intake-feedback").is_none());

        // 7. Cmd/Ctrl + 真实点击多选增减，批量抽屉保持打开
        window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
        assert!(store.read(cx).model().capabilities_drawer_open);
        window.click_with_options(
            "cap-row-mcp-linear-docs",
            ClickOptions::new()
                .with_offset(point(px(80.0), px(28.0)))
                .with_modifiers(Modifiers::secondary_key(cx)),
            cx,
        );
        {
            let model = store.read(cx).model();
            assert!(model.capabilities_drawer_open);
            assert!(model.is_capabilities_batch_mode());
            assert_eq!(model.capabilities_selected_ids.len(), 2);
        }
        window.click_at(
            "capabilities-list-blank-area",
            point(px(80.0), px(20.0)),
            cx,
        );
        assert!(!store.read(cx).model().capabilities_drawer_open);
    })
    .expect("run capabilities real-click integration test");

    // 8. WorstCase（210+ 项）虚拟化验证：仅挂载可见视口行，尾部离屏行不渲染，且首行真实点击打开抽屉
    let worst_store =
        cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
    let worst_store_clone = worst_store.clone();
    let (worst_handle, worst_view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1200.0), px(720.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| CapabilitiesView::new(worst_store_clone, window, cx)),
            )
        })
        .await
        .expect("open worst-case virtualized capabilities window");

    cx.update_window(worst_handle, |_, window, cx| {
        window.render_frame(cx);
        let rows = worst_view.read(cx).visible_rows(cx);
        assert!(rows.len() > 100, "WorstCase 应包含 100+ 项能力以验证虚拟化");
        let first = &rows[0];
        let last = rows.last().expect("non-empty worst-case rows");
        let first_id = format!(
            "cap-row-{}-{}",
            first.capability.slot(),
            first.assignment.id
        );
        let last_id = format!("cap-row-{}-{}", last.capability.slot(), last.assignment.id);
        assert!(
            window
                .try_find(SharedString::from(first_id.clone()))
                .is_some(),
            "可见首行应挂载在虚拟列表中"
        );
        assert!(
            window.try_find(SharedString::from(last_id)).is_none(),
            "离屏尾行不应被虚拟列表提前渲染"
        );

        window.click_at(SharedString::from(first_id), point(px(80.0), px(28.0)), cx);
        assert!(
            worst_store.read(cx).model().capabilities_drawer_open,
            "虚拟化列表真实点击首行后抽屉应打开"
        );
    })
    .expect("run worst-case virtualization real-click test");
}

#[gpui_kit::test]
async fn capabilities_empty_state_guides_to_plugins_and_reflected_tools_render_cleanly(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    // 1. 空状态：存在全局规则行但无能力行时，All 视图应在空白区展示安装引导，而切到 Rules 过滤时不显示该空白提示；点击「前往插件页」可跳到插件页
    let empty_store =
        cx.new(|cx| DesktopStore::new_demo(DemoMode::Empty, NavTab::Capabilities, cx));
    let empty_store_win = empty_store.clone();
    let (empty_handle, empty_view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1100.0), px(720.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| CapabilitiesView::new(empty_store_win, window, cx)),
            )
        })
        .await
        .expect("open empty capabilities window");

    cx.update_window(empty_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("capabilities-empty-catalog").is_some(),
            "空状态下 All 视图应在空白区展示前往插件页安装提示"
        );
        empty_view.update(cx, |v, cx| {
            v.filter = CapabilityFilter::Rules;
            cx.notify();
        });
        window.render_frame(cx);
        assert!(
            window.try_find("capabilities-empty-catalog").is_none(),
            "Rules 过滤下不应在空白区误显示全量空态提示"
        );
        empty_view.update(cx, |v, cx| {
            v.filter = CapabilityFilter::All;
            cx.notify();
        });
        window.render_frame(cx);
        window.click("capabilities-open-plugins", cx);
        assert_eq!(empty_store.read(cx).model().active_tab, NavTab::Plugins);
    })
    .expect("empty state navigation check");

    // 2. WorstCase 中反射插件工具（启用 & 未启用）与远程节点技能的副标题与详情抽屉均正常渲染
    let worst_store =
        cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
    cx.update(|cx| {
        let worst_model = worst_store.read(cx).model();
        let active_tool = worst_model
            .find_matrix_row_by_id("tool:tools-media::generate_image")
            .expect("active reflected tool");
        assert_eq!(
            capability_row_subtitle(active_tool, worst_model),
            "tools-media::generate_image"
        );
        let remote_skill = worst_model
            .find_matrix_row_by_id("peer-skill:hk-gpu::remote-review")
            .expect("remote node skill");
        assert_eq!(
            capability_row_subtitle(remote_skill, worst_model),
            "hk-gpu::remote-review"
        );
        assert_eq!(
            capability_drawer_subtitle(remote_skill, worst_model),
            "hk-gpu::remote-review"
        );
    });

    let worst_store_win = worst_store.clone();
    let (worst_handle, _) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1100.0), px(720.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| CapabilitiesView::new(worst_store_win, window, cx)),
            )
        })
        .await
        .expect("open worst capabilities window for reflected/remote drawers");

    cx.update_window(worst_handle, |_, window, cx| {
        worst_store.update(cx, |s, cx| {
            s.click_capability_row("tool:tools-legacy::old_action", cx)
        });
        window.render_frame(cx);
        assert!(worst_store.read(cx).model().capabilities_drawer_open);

        worst_store.update(cx, |s, cx| {
            s.click_capability_row("peer-skill:hk-gpu::remote-review", cx)
        });
        window.render_frame(cx);
        assert!(worst_store.read(cx).model().capabilities_drawer_open);
    })
    .expect("reflected and remote skill drawer render check");
}
