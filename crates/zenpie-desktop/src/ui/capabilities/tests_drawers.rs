//! 能力页抽屉、智能接入、5 引擎联网搜索与双入口集成测试。

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Focusable as _, Pixels, SharedString, WindowBounds, WindowOptions,
    point, px, size,
};
use zenpie_decl::LoadMode;

use crate::demo::DemoMode;
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::{ThemeMode, size as win_size};
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopStore, IntakeTab};

use super::helpers::find_mcp_server;
use super::{
    BATCH_SKIPPED_PREVIEW_CAP, CapabilitiesView, SMART_PASTE_TEMPLATE_GITHUB_SKILL,
    bind_capabilities_keys, search_pool_display_label,
};

#[gpui_kit::test]
fn capabilities_smart_intake_all_four_formats_and_official_catalog_flow(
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
        // (a) mcpServers JSON -> 预览 2 个服务并批量确认导入
        let intake = view.read(cx).intake_input().clone();
        intake.update(cx, |inp, cx| {
            inp.set_value(
                r#"{"mcpServers":{"stripe":{"url":"https://mcp.stripe.example.com/mcp"},"figma":{"url":"https://mcp.figma.example.com/mcp"}}}"#,
                window,
                cx,
            );
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        window.draw(cx).clear(cx);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("intake drawer should open");
            assert_eq!(draft.parsed_mcp_batch.len(), 2);
        }
        let imported = store
            .update(cx, |s, cx| s.confirm_intake_mcp_batch(cx))
            .expect("confirm batch");
        assert_eq!(imported, 2);
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("stripe")
                .is_some()
        );
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("figma")
                .is_some()
        );
        assert!(store.read(cx).model().intake_drawer().is_none());

        // (b) Streamable HTTP MCP URL -> 手动预览 & 添加
        intake.update(cx, |inp, cx| {
            inp.set_value("https://mcp.vercel.example.com/mcp", window, cx);
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| v.confirm_manual_mcp_intake(window, cx))
            .expect("confirm manual mcp");
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("vercel")
                .is_some()
        );

        // (c) GitHub Skill 仓库 -> 展示完整 SKILL.md 审阅、拒绝空 Agent 勾选、勾选 claude 后确认导入
        intake.update(cx, |inp, cx| {
            inp.set_value("ZenAppDev/zenpie-skills", window, cx);
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        window.draw(cx).clear(cx);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("skill review drawer");
            let review = draft.skill_review.as_ref().expect("demo review ready");
            assert!(review.file("SKILL.md").is_some_and(|s| s.contains("Security Audit")));
        }
        // 未勾选任何 Agent 时确认必须被拒绝
        assert!(
            store
                .update(cx, |s, cx| s.confirm_skill_review(cx))
                .is_err()
        );
        // 仅勾选不支持 Skills 的 Zed 仍应被拒绝
        store.update(cx, |s, cx| s.toggle_intake_agent("zed", cx));
        assert!(
            store
                .update(cx, |s, cx| s.confirm_skill_review(cx))
                .is_err()
        );
        // 勾选支持 Skills 的 Claude Code 后成功导入
        store.update(cx, |s, cx| s.toggle_intake_agent("claude", cx));
        let installed_skill = store
            .update(cx, |s, cx| s.confirm_skill_review(cx))
            .expect("confirm github skill");
        assert_eq!(installed_skill, "security-audit");
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("security-audit")
                .is_some()
        );

        // (d) 本地真实技能目录 -> 读取真实 SKILL.md 并确认导入
        let tmp = tempfile::tempdir().expect("temp skill dir");
        std::fs::write(
            tmp.path().join("SKILL.md"),
            "---\nname: local-review-check\ndescription: Verify local skill intake.\n---\n# Local Review\n",
        )
        .expect("write SKILL.md");
        intake.update(cx, |inp, cx| {
            inp.set_value(tmp.path().display().to_string(), window, cx);
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        window.draw(cx).clear(cx);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("local skill review drawer");
            let review = draft.skill_review.as_ref().expect("local review");
            assert_eq!(review.name(), "local-review-check");
        }
        store.update(cx, |s, cx| s.toggle_intake_agent("opencode", cx));
        let local_id = store
            .update(cx, |s, cx| s.confirm_skill_review(cx))
            .expect("confirm local skill");
        assert_eq!(local_id, "local-review-check");
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("local-review-check")
                .is_some()
        );

        // (e) 官方目录浏览器：McpSearch -> McpPreview -> McpConfirm，以及 SkillsSearch
        view.update(cx, |v, cx| {
            v.open_catalog_drawer(IntakeTab::McpRegistry, cx);
        });
        window.draw(cx).clear(cx);
        store.update(cx, |s, cx| s.search_mcp_registry("sentry", false, cx));
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("catalog open");
            assert_eq!(draft.mcp_search_results.len(), 1);
            assert_eq!(draft.mcp_search_results[0].name, "io.sentry/sentry-mcp");
        }
        store.update(cx, |s, cx| {
            s.preview_mcp_listing("io.sentry/sentry-mcp", "0.9.3", cx);
        });
        window.draw(cx).clear(cx);
        view.update(cx, |v, cx| v.confirm_registry_mcp_preview(cx))
            .expect("confirm official registry mcp");
        assert!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("sentry")
                .is_some()
        );

        view.update(cx, |v, cx| v.open_catalog_drawer(IntakeTab::SkillHub, cx));
        store.update(cx, |s, cx| s.search_skills_hub("gpui", false, cx));
        window.draw(cx).clear(cx);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("skill hub open");
            assert_eq!(draft.skill_search_results.len(), 1);
            assert_eq!(draft.skill_search_results[0].skill_id, "gpui-polish");
        }
    });
}

#[gpui_kit::test]
fn capabilities_five_engine_websearch_drawer_reorder_validate_and_save(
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
        // 打开 5 引擎联网搜索配置抽屉
        view.update(cx, |v, cx| v.open_search_drawer(cx));
        window.draw(cx).clear(cx);
        assert!(store.read(cx).model().is_search_drawer_open());
        assert_eq!(view.read(cx).search_drafts().len(), 5);
        assert_eq!(view.read(cx).search_drafts()[0].source.kind, "anysearch");
        assert_eq!(view.read(cx).search_drafts()[1].source.kind, "tavily");

        // 调整优先级：将 Tavily 移到首位
        view.update(cx, |v, cx| v.move_search_engine(1, -1, cx));
        assert_eq!(view.read(cx).search_drafts()[0].source.kind, "tavily");

        // 启用 SearXNG 但清空 URL -> 保存必须拦截报错
        let searx_idx = view
            .read(cx)
            .search_drafts()
            .iter()
            .position(|d| d.source.kind == "searxng")
            .expect("searxng");
        view.update(cx, |v, cx| v.toggle_search_engine(searx_idx, cx));
        let searx_url = view
            .read(cx)
            .search_url_input("searxng")
            .expect("searxng url input")
            .clone();
        searx_url.update(cx, |inp, cx| inp.set_value("", window, cx));
        window.draw(cx).clear(cx);
        assert!(
            view.update(cx, |v, cx| v.save_search_drawer_config(window, cx))
                .is_err()
        );

        // 填写合法 SearXNG URL 与 Tavily 内联 API Key -> 保存成功并写入 KeyPool
        searx_url.update(cx, |inp, cx| {
            inp.set_value("https://searx.corp.example.com", window, cx);
        });
        let tavily_key = view
            .read(cx)
            .search_key_input("tavily")
            .expect("tavily key input")
            .clone();
        tavily_key.update(cx, |inp, cx| {
            inp.set_value("tvly-demo-secret-9999", window, cx);
        });
        view.update(cx, |v, cx| v.save_search_drawer_config(window, cx))
            .expect("save search config");
        window.draw(cx).clear(cx);

        let model = store.read(cx).model();
        assert_eq!(model.mcp_search().sources[0].id, "tavily");
        assert_eq!(model.search_pool_key_count("tavily"), 1);
        assert!(model.mcp_search().sources.iter().any(|s| s.id == "searxng"
            && s.enabled
            && s.base_url.as_deref() == Some("https://searx.corp.example.com")));
        // 保存后敏感 API Key 输入框自动清空
        assert!(tavily_key.read(cx).value().is_empty());
    });
}

#[gpui_kit::test]
async fn capabilities_mcp_writable_loop_hub_toggles_and_monochrome_remote_node(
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
        .expect("open capabilities writable loop window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. 远程节点行（peer:hk-gpu）必须渲染单色节点标记（无彩色来源徽标）
        assert!(
            window.try_find("cap-peer-marker-hk-gpu").is_some(),
            "远程节点工具应展示单色服务器图标与节点名"
        );

        // 2. 点击内置 MCP Hub 与 Skills Hub 总控开关（SetMcpEnabled / SetSkillsEnabled）
        assert!(store.read(cx).model().is_mcp_enabled());
        window.click("cap-toggle-mcp-hub", cx);
        assert!(!store.read(cx).model().is_mcp_enabled());
        window.click("cap-toggle-mcp-hub", cx);
        assert!(store.read(cx).model().is_mcp_enabled());

        assert!(store.read(cx).model().is_skills_enabled());
        window.click("cap-toggle-skills-hub", cx);
        assert!(!store.read(cx).model().is_skills_enabled());
        window.click("cap-toggle-skills-hub", cx);
        assert!(store.read(cx).model().is_skills_enabled());

        // 3. 联网搜索仅在分组头保留唯一「配置搜索源」入口（页头不再重复渲染），点击分组头入口或 Web Search 行均可打开配置抽屉
        assert!(
            window
                .try_find("capabilities-open-search-config-wrap")
                .is_none(),
            "页头不得重复渲染「配置搜索源」按钮"
        );
        assert!(
            window.try_find("cap-group-config-search").is_some(),
            "联网搜索分组头应保留唯一「配置搜索源」入口"
        );
        window.click_at(
            "cap-row-mcp-tool:tools-web-search::web_search",
            point(px(80.0), px(28.0)),
            cx,
        );
        assert!(
            store.read(cx).model().is_search_drawer_open(),
            "点击 Web Search 行应直接打开联网搜索配置抽屉"
        );
        window.click_at(
            "capabilities-list-blank-area",
            point(px(80.0), px(20.0)),
            cx,
        );
        assert!(!store.read(cx).model().is_search_drawer_open());

        // 4. 打开 context7 单选抽屉：编辑名称、URL 与 Header: Value 鉴权头 -> 保存更新
        window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
        window.render_frame(cx);

        let label_inp = view.read(cx).mcp_edit_label_input().clone();
        let url_inp = view.read(cx).mcp_edit_url_input().clone();
        let headers_inp = view.read(cx).mcp_edit_headers_input().clone();
        label_inp.update(cx, |i, cx| i.set_value("Context7 Docs", window, cx));
        url_inp.update(cx, |i, cx| {
            i.set_value("https://mcp.context7.example.com/v2/mcp", window, cx);
        });
        headers_inp.update(cx, |ta, cx| {
            ta.set_value("Authorization: Bearer ctx7-new-token-9876", window, cx);
        });
        view.update(cx, |v, cx| v.save_mcp_server_edit("context7", window, cx))
            .expect("save mcp edit");
        window.render_frame(cx);

        {
            let model = store.read(cx).model();
            let updated = find_mcp_server(model, "context7").expect("context7");
            assert_eq!(updated.label, "Context7 Docs");
            assert_eq!(updated.url, "https://mcp.context7.example.com/v2/mcp");
            assert_eq!(updated.auth_headers.len(), 1);
            assert!(updated.auth_headers[0].bearer);
            assert!(headers_inp.read(cx).value().is_empty());
        }

        // 5. 测活展示延迟与工具数，并验证不可达报错展示路径
        view.update(cx, |v, cx| v.trigger_mcp_test("context7", cx));
        window.render_frame(cx);
        {
            let res = store
                .read(cx)
                .model()
                .mcp_test_result("context7")
                .expect("test result");
            assert!(res.ok);
            assert!(res.tool_count.is_some());
            assert!(res.latency_ms > 0);
        }

        // 6. 切换按需加载持久落入 DesktopModel
        view.update(cx, |v, cx| {
            v.set_load_mode("context7", LoadMode::Dynamic, cx)
        });
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_matrix_row_by_id("context7")
                .expect("context7 row")
                .assignment
                .load_mode,
            LoadMode::Dynamic
        );
    })
    .expect("run capabilities writable loop test");
}

#[gpui_kit::test]
fn capabilities_worst_case_long_urls_and_names_render_cleanly_in_all_drawers(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        apply_theme(ThemeMode::Dark, cx);
        bind_capabilities_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
    let store_for_win = store.clone();
    let min_size = size(
        Pixels::from(win_size::MIN_WINDOW.0),
        Pixels::from(win_size::MIN_WINDOW.1),
    );
    let win = cx.open_window(min_size, |window, cx| {
        CapabilitiesView::new(store_for_win, window, cx)
    });
    let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
    let view = win.root(&mut vcx).expect("root");

    vcx.update(|window, cx| {
        // 1. 极端超长不可断行 URL MCP 详情抽屉
        let first_id = view.read(cx).visible_ids(cx)[0].clone();
        store.update(cx, |s, cx| s.click_capability_row(&first_id, cx));
        window.draw(cx).clear(cx);

        // 2. 5 引擎搜索配置抽屉
        view.update(cx, |v, cx| v.open_search_drawer(cx));
        window.draw(cx).clear(cx);

        // 3. 超长 URL 智能入库预览抽屉
        let intake = view.read(cx).intake_input().clone();
        intake.update(cx, |inp, cx| {
            inp.set_value(crate::demo::WORST_CASE_UNBREAKABLE_MCP_URL, window, cx);
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        window.draw(cx).clear(cx);
        assert!(store.read(cx).model().intake_drawer().is_some());
    });
}

#[gpui_kit::test]
async fn capabilities_intake_drawer_sticky_footer_and_inline_smart_paste_at_1400_and_960(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    for (win_w, win_h) in [(1400.0_f32, 880.0_f32), (960.0_f32, 640.0_f32)] {
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(win_w), px(win_h)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open intake sticky footer window");

        cx.update_window(handle, |_, window, cx| {
            // 1. 打开智能导入空态：抽屉内自带多行粘贴框 + 4 个一键格式模板
            view.update(cx, |v, cx| v.open_catalog_drawer(IntakeTab::Smart, cx));
            window.render_frame(cx);
            assert!(window.try_find("cap-intake-smart-paste-wrap").is_some());
            assert!(window.try_find("cap-intake-tpl-mcp-json-wrap").is_some());
            assert!(window.try_find("cap-intake-tpl-mcp-url-wrap").is_some());
            assert!(window.try_find("cap-intake-tpl-github-skill-wrap").is_some());
            assert!(window.try_find("cap-intake-tpl-local-skill-wrap").is_some());

            // 2. 点击「GitHub Skill」模板并点击吸底「识别并继续」进入 SKILL.md 审阅
            window.click("cap-intake-tpl-github-skill-wrap", cx);
            assert_eq!(
                view.read(cx).smart_paste_input().read(cx).value().as_ref(),
                SMART_PASTE_TEMPLATE_GITHUB_SKILL
            );
            window.click("cap-intake-drawer-submit-wrap", cx);
            window.render_frame(cx);

            // 3. 断言「确认导入技能」吸底按钮无需滚动即可完整落于视口内
            let confirm_bounds = window.find("cap-intake-confirm-skill-wrap").bounds();
            assert!(
                confirm_bounds.bottom() <= px(win_h),
                "视口 {win_w}x{win_h} 下「确认导入技能」必须吸底可见（bottom={:?}）",
                confirm_bounds.bottom()
            );
            assert!(
                confirm_bounds.origin.y >= px(0.0),
                "吸底按钮纵坐标必须非负（y={:?}）",
                confirm_bounds.origin.y
            );

            // 4. 批量 MCP 导入确认按钮同样吸底可见
            store
                .update(cx, |s, cx| {
                    s.start_smart_intake(
                        r#"{"mcpServers":{"s1":{"url":"https://s1.example.com/mcp"},"s2":{"url":"https://s2.example.com/mcp"}}}"#,
                        cx,
                    )
                })
                .expect("batch mcp");
            window.render_frame(cx);
            let batch_bounds = window.find("cap-intake-confirm-batch-wrap").bounds();
            assert!(
                batch_bounds.bottom() <= px(win_h),
                "视口 {win_w}x{win_h} 下「确认批量导入」必须吸底可见"
            );

            // 5. 单条手动 MCP 添加确认按钮吸底可见
            store
                .update(cx, |s, cx| {
                    s.start_smart_intake("https://mcp.single.example.com/mcp", cx)
                })
                .expect("single mcp");
            window.render_frame(cx);
            let manual_bounds = window.find("cap-intake-confirm-manual-wrap").bounds();
            assert!(
                manual_bounds.bottom() <= px(win_h),
                "视口 {win_w}x{win_h} 下「添加远程 MCP」必须吸底可见"
            );

            // 6. MCP 官方目录审阅确认按钮吸底可见
            store.update(cx, |s, cx| {
                s.open_intake_drawer(IntakeTab::McpRegistry, cx);
                s.preview_mcp_listing("io.sentry/sentry-mcp", "0.9.3", cx);
            });
            window.render_frame(cx);
            let reg_bounds = window.find("cap-catalog-mcp-confirm-wrap").bounds();
            assert!(
                reg_bounds.bottom() <= px(win_h),
                "视口 {win_w}x{win_h} 下「确认添加 MCP」必须吸底可见"
            );
        })
        .expect("verify intake sticky footer");
    }
}

#[gpui_kit::test]
async fn capabilities_dual_entry_loops_clickable_page_head_diff_and_zero_shift(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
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
                        size(px(1400.0), px(880.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open dual entry loop window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. 能力页页头不再重复渲染局部「预览 Diff」按钮（已收敛至 AppShell 全局悬浮暂存条）
        assert!(
            window.try_find("capabilities-pending-diff-btn").is_none(),
            "能力页页头不得再重复渲染局部预览 Diff 按钮"
        );

        // 2. 双入口 Loop A：从工作台 claude 的「+ 添加能力」跳入能力页 -> 自动聚焦 44px 输入条
        store.update(cx, |s, cx| {
            s.jump_to_intake_for_agent("claude", NavTab::Capabilities, cx);
        });
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .intake_input()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "从工作台跳入能力页后必须自动聚焦 44px 智能输入条"
        );

        // 提交 MCP URL -> 仅预选 claude -> 确认后写入待同步并高亮新行
        let intake = view.read(cx).intake_input().clone();
        intake.update(cx, |inp, cx| {
            inp.set_value("https://mcp.linear.example.com/mcp", window, cx);
        });
        view.update(cx, |v, cx| v.submit_intake(window, cx));
        window.render_frame(cx);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("intake drawer");
            assert_eq!(draft.selected_agents.len(), 1);
            assert!(draft.selected_agents.contains("claude"));
        }
        view.update(cx, |v, cx| v.confirm_manual_mcp_intake(window, cx))
            .expect("confirm manual mcp");
        window.render_frame(cx);
        assert!(store.read(cx).model().intake_origin_agent().is_none());
        assert_eq!(
            store.read(cx).model().newly_added_highlight_id(),
            Some("linear")
        );
        assert!(
            window.try_find("cap-new-highlight-linear").is_some(),
            "新增服务行应展示高亮标记"
        );

        // 全局暂存模型准确汇聚待写入 Agent，调用统一入口直接弹出 SyncDiffModal
        assert!(
            !store.read(cx).model().dirty_agents_summary().is_empty(),
            "新增服务分配后全局暂存汇总应包含待同步 Agent"
        );
        store.update(cx, |s, cx| {
            s.open_pending_sync_diff(None, cx);
        });
        assert!(
            store.read(cx).model().sync_diff_modal.is_some(),
            "调用统一待同步 Diff 入口必须弹出 SyncDiffModal"
        );
        store.update(cx, |s, cx| s.close_sync_diff_modal(cx));

        // 3. 双入口 Loop B：⌘K 粘贴直通 -> 自动填充并立即触发识别，且保持 0 预选
        store.update(cx, |s, cx| {
            s.queue_paste_payload(
                r#"{"mcpServers":{"stripe-k":{"url":"https://mcp.stripe.example.com/mcp"}}}"#
                    .into(),
                NavTab::Capabilities,
                cx,
            );
        });
        window.render_frame(cx);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("⌘K 粘贴直通应立即打开智能入库抽屉");
            assert_eq!(draft.parsed_mcp_batch.len(), 1);
            assert_eq!(draft.parsed_mcp_batch[0].id.as_deref(), Some("stripe-k"));
            assert!(
                draft.selected_agents.is_empty(),
                "⌘K 直接进货必须保持 0 预选"
            );
        }
    })
    .expect("verify dual entry loops and clickable page head diff");
}

#[gpui_kit::test]
async fn capabilities_search_accordion_five_compact_rows_and_batch_skipped_cap(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        cx.set_reduce_motion(true);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_capabilities_keys(cx);
    });

    assert_eq!(search_pool_display_label("Tavily"), "Tavily 密钥池");

    // 1. 5 引擎搜索手风琴：默认全部折叠（5 行 48px 摘要），点击单行仅展开该 1 家
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
    let store_clone = store.clone();
    let (handle, view) = cx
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
                move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open search accordion window");

    cx.update_window(handle, |_, window, cx| {
        view.update(cx, |v, cx| v.open_search_drawer(cx));
        window.render_frame(cx);

        for id in ["anysearch", "tavily", "exa", "brave", "searxng"] {
            let summary_bounds = window
                .find(SharedString::from(format!(
                    "cap-search-engine-summary-{id}"
                )))
                .bounds();
            assert_eq!(
                summary_bounds.size.height,
                px(48.0),
                "搜索手风琴摘要行 {id} 必须为紧凑 48px"
            );
            assert!(
                window
                    .try_find(SharedString::from(format!("cap-search-engine-detail-{id}")))
                    .is_none(),
                "搜索手风琴初始应折叠 {id} 详情表单"
            );
        }

        // 点击 Tavily 摘要行 -> 仅展开 Tavily
        window.click_at(
            "cap-search-engine-summary-tavily",
            point(px(80.0), px(24.0)),
            cx,
        );
        assert_eq!(view.read(cx).expanded_search_engine_id(), Some("tavily"));
        assert!(window.try_find("cap-search-engine-detail-tavily").is_some());
        assert!(window.try_find("cap-search-engine-detail-exa").is_none());

        // 点击 Exa 摘要行 -> 自动折叠 Tavily 并仅展开 Exa
        window.click_at(
            "cap-search-engine-summary-exa",
            point(px(80.0), px(24.0)),
            cx,
        );
        assert_eq!(view.read(cx).expanded_search_engine_id(), Some("exa"));
        assert!(window.try_find("cap-search-engine-detail-exa").is_some());
        assert!(window.try_find("cap-search-engine-detail-tavily").is_none());
    })
    .expect("verify search config accordion");

    // 2. WorstCase 批量跳过列表 > 50 项时封顶 50 行并提供「展开全部」切换按钮
    let worst_store =
        cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
    let worst_store_clone = worst_store.clone();
    let (worst_handle, worst_view) = cx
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
                move |window, cx| cx.new(|cx| CapabilitiesView::new(worst_store_clone, window, cx)),
            )
        })
        .await
        .expect("open worst-case batch skipped window");

    cx.update_window(worst_handle, |_, window, cx| {
        let all_visible = worst_view.read(cx).visible_ids(cx);
        assert!(all_visible.len() > 100);
        let first = all_visible[0].clone();
        let last = all_visible.last().expect("last").clone();
        worst_store.update(cx, |s, cx| {
            s.select_single(&first, cx);
            s.select_range(&last, &all_visible, cx);
        });
        window.render_frame(cx);
        let skipped_total: usize = worst_store
            .read(cx)
            .model()
            .capabilities_batch_summary()
            .iter()
            .map(|s| s.eligibility.skipped.len())
            .sum();
        assert!(
            skipped_total > BATCH_SKIPPED_PREVIEW_CAP,
            "WorstCase 全选跳过项应超过 50 项（实际 {skipped_total}）"
        );
        assert!(
            window.try_find("cap-batch-skip-row-49").is_some(),
            "默认应挂载第 50 项跳过记录"
        );
        assert!(
            window.try_find("cap-batch-skip-row-50").is_none(),
            "未展开前应严格封顶 50 项跳过记录"
        );
        assert!(
            window.try_find("cap-batch-skipped-toggle-wrap").is_some(),
            "超过 50 项跳过原因时必须提供「展开全部」切换按钮"
        );
        assert!(!worst_view.read(cx).batch_skipped_expanded);
        window.click("cap-batch-skipped-toggle-wrap", cx);
        assert!(worst_view.read(cx).batch_skipped_expanded);
        assert!(
            window.try_find("cap-batch-skip-row-50").is_some(),
            "点击「展开全部」后应展开第 51 项及后续跳过记录"
        );
    })
    .expect("verify batch skipped cap");
}

#[gpui_kit::test]
async fn capabilities_mcp_name_and_url_commit_on_enter_or_blur_only_when_changed(
    cx: &mut gpui_kit::TestAppContext,
) {
    use gpui_kit::component::input::InputEvent;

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
        .expect("open capabilities window");

    let enter = InputEvent::PressEnter {
        secondary: false,
        shift: false,
    };
    // 输入框事件在每次 update_window 结束时才分发给订阅者，所以触发和断言分在相邻两次调用里。
    let (original, label_inp, url_inp, headers_inp) = cx
        .update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            window.render_frame(cx);

            let original = find_mcp_server(store.read(cx).model(), "context7")
                .expect("context7")
                .clone();
            let label_inp = view.read(cx).mcp_edit_label_input().clone();
            let url_inp = view.read(cx).mcp_edit_url_input().clone();
            let headers_inp = view.read(cx).mcp_edit_headers_input().clone();
            headers_inp.update(cx, |ta, cx| {
                ta.set_value("Authorization: Bearer draft-token", window, cx);
            });
            // 名称和地址都没改：失焦和回车都不写入，鉴权头草稿保持原样。
            label_inp.update(cx, |_, cx| cx.emit(InputEvent::Blur));
            url_inp.update(cx, |_, cx| cx.emit(enter.clone()));
            (original, label_inp, url_inp, headers_inp)
        })
        .expect("open drawer and emit unchanged events");

    cx.update_window(handle, |_, window, cx| {
        assert_eq!(
            find_mcp_server(store.read(cx).model(), "context7").expect("context7"),
            &original
        );
        assert_eq!(
            headers_inp.read(cx).value().as_ref(),
            "Authorization: Bearer draft-token"
        );

        // 改了名称后失焦：立即写入。
        label_inp.update(cx, |i, cx| i.set_value("Context7 Docs", window, cx));
        label_inp.update(cx, |_, cx| cx.emit(InputEvent::Blur));
    })
    .expect("assert unchanged, emit label blur");

    cx.update_window(handle, |_, window, cx| {
        assert_eq!(
            find_mcp_server(store.read(cx).model(), "context7")
                .expect("context7")
                .label,
            "Context7 Docs"
        );

        // 改了地址后回车：立即写入。
        url_inp.update(cx, |i, cx| {
            i.set_value("https://mcp.context7.example.com/v2/mcp", window, cx);
        });
        url_inp.update(cx, |_, cx| cx.emit(enter.clone()));
    })
    .expect("assert label commit, emit url enter");

    cx.update_window(handle, |_, _, cx| {
        assert_eq!(
            find_mcp_server(store.read(cx).model(), "context7")
                .expect("context7")
                .url,
            "https://mcp.context7.example.com/v2/mcp"
        );
    })
    .expect("verify mcp field commit");
}
