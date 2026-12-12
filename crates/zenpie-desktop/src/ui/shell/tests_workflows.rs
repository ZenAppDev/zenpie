use gpui_kit::base::IndexPath;
use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{Bounds, Focusable as _, WindowBounds, WindowOptions, px, size};

use super::*;
use crate::demo::DemoMode;
use crate::orrery::CameraPose;
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;
use crate::ui::capabilities::bind_capabilities_keys;
use crate::ui::models::bind_models_keys;
use crate::ui::orrery_hero::OrreryHeroEvent;
use crate::ui::state::{RuntimeConsoleTab, StoreMode, SystemSection};
use crate::ui::workbench::bind_workbench_keys;

#[gpui_kit::test]
async fn command_palette_includes_updated_terminology_and_navigation_commands(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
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
        .expect("open command palette shell");

    cx.update_window(handle, |_, window, cx| {
        let items = shell.read(cx).filtered_commands(cx);
        let labels: Vec<&str> = items.iter().map(|i| i.title.as_ref()).collect();
        for required in [
            "管理远程节点",
            "打开请求记录",
            "打开高级路由",
            "配置搜索源",
            "检测本机 Agent",
        ] {
            assert!(
                labels.contains(&required),
                "⌘K 命令面板应包含 `{required}`，当前列表：{labels:?}"
            );
        }
        for forbidden in ["联邦", "备援", "对等节点"] {
            assert!(
                !labels.iter().any(|l| l.contains(forbidden)),
                "⌘K 命令面板不得出现禁用术语 `{forbidden}`：{labels:?}"
            );
        }
        assert!(
            !items.iter().any(|i| i.id.as_ref() == "system-plugins"),
            "⌘K 命令面板不得保留重复的 system-plugins 项"
        );
        assert_eq!(
            items
                .iter()
                .find(|i| i.id.as_ref() == "preview-diff")
                .and_then(|i| i.shortcut.as_deref()),
            Some("⌘⇧D"),
            "preview-diff 应展示 ⌘⇧D 快捷键"
        );

        let store = shell.read(cx).store().clone();
        shell.update(cx, |s, cx| s.run_command("open-traces", window, cx));
        assert!(store.read(cx).model().is_runtime_console_open());
        assert_eq!(
            store.read(cx).model().runtime_console_tab(),
            RuntimeConsoleTab::Traces
        );

        shell.update(cx, |s, cx| {
            s.run_command("open-advanced-routing", window, cx);
        });
        assert!(!store.read(cx).model().is_runtime_console_open());
        assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
        assert!(store.read(cx).model().is_advanced_routing_drawer_open());

        shell.update(cx, |s, cx| {
            s.run_command("open-search-sources", window, cx);
        });
        assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
        assert!(store.read(cx).model().is_search_drawer_open());
        assert!(store.update(cx, |s, cx| s.handle_escape(cx)));
        assert!(!store.read(cx).model().is_search_drawer_open());

        shell.update(cx, |s, cx| s.run_command("nav-plugins", window, cx));
        assert_eq!(store.read(cx).model().active_tab, NavTab::Plugins);

        shell.update(cx, |s, cx| s.run_command("probe-local-agents", window, cx));
        assert_eq!(store.read(cx).model().active_tab, NavTab::Workbench);
        assert!(store.read(cx).model().is_agents_probed());

        // ⌘K 打开运行日志应进入全画布运行控制台的 Logs 页签
        shell.update(cx, |s, cx| s.run_command("system-logs", window, cx));
        assert!(store.read(cx).model().is_runtime_console_open());
        assert_eq!(
            store.read(cx).model().runtime_console_tab(),
            RuntimeConsoleTab::Logs
        );
        // ⌘K 打开系统分区应标记 system_drawer_instant_swap = true（0ms 直切）
        shell.update(cx, |s, cx| s.run_command("system-network", window, cx));
        assert_eq!(
            store.read(cx).model().system_drawer,
            Some(SystemSection::Network)
        );
        assert!(store.read(cx).model().system_drawer_instant_swap());

        // ⌘K 粘贴任意 API Key / MCP URL：打开面板 -> 输入/粘贴 -> 渲染帧自动刷新 KitCommand 列表并置顶“识别并导入粘贴的配置…”
        shell.update(cx, |s, cx| s.toggle_palette(window, cx));
        window.render_frame(cx);
        assert!(shell.read(cx).is_palette_open(cx));
        shell.update(cx, |s, cx| {
            s.command_state.update(cx, |st, cx| {
                st.set_query("sk-ant-api03-pasteanywhere9999", window, cx);
            });
        });
        window.render_frame(cx);
        // 校验已渲染的 CommandState 顶部命中项即为动态注入的“智能识别”组（section 0, row 0）
        assert_eq!(
            shell.read(cx).command_state().read(cx).selected_index(),
            Some(IndexPath::new(0).section(0))
        );
        let paste_items = shell.read(cx).filtered_commands(cx);
        assert_eq!(
            paste_items.first().map(|i| i.title.as_ref()),
            Some("识别并导入粘贴的配置…")
        );
        shell.update(cx, |s, cx| {
            s.run_command("paste-import-config", window, cx);
        });
        assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
        assert_eq!(
            store.read(cx).model().queued_paste_payload(),
            Some("sk-ant-api03-pasteanywhere9999")
        );

        // 开发期数据集切换 4 态循环：Normal -> WorstCase -> Empty -> Single -> Normal
        shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
        assert_eq!(
            shell.read(cx).store().read(cx).mode(),
            StoreMode::Demo(DemoMode::WorstCase)
        );
        shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
        assert_eq!(
            shell.read(cx).store().read(cx).mode(),
            StoreMode::Demo(DemoMode::Empty)
        );
        shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
        assert_eq!(
            shell.read(cx).store().read(cx).mode(),
            StoreMode::Demo(DemoMode::Single)
        );
        shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
        assert_eq!(
            shell.read(cx).store().read(cx).mode(),
            StoreMode::Demo(DemoMode::Normal)
        );
    })
    .expect("verify command palette items and actions");
}

#[test]
fn command_palette_paste_classifier_routes_models_and_capabilities() {
    assert_eq!(
        classify_command_palette_paste("sk-ant-api03-secretvalue1234"),
        Some(NavTab::Models)
    );
    assert_eq!(
        classify_command_palette_paste("OPENAI_API_KEY=sk-test-00000000"),
        Some(NavTab::Models)
    );
    assert_eq!(
        classify_command_palette_paste(
            r#"{"mcpServers":{"context7":{"url":"https://mcp.context7.com/mcp"}}}"#
        ),
        Some(NavTab::Capabilities)
    );
    assert_eq!(
        classify_command_palette_paste("https://mcp.notion.com/mcp"),
        Some(NavTab::Capabilities)
    );
    assert_eq!(
        classify_command_palette_paste("ZenAppDev/zenpie-skills"),
        Some(NavTab::Capabilities)
    );
    assert_eq!(classify_command_palette_paste("工作台"), None);
}

/// 端到端双起点 KLM 集成测试（session 29517f0c 客观验收门禁）：
/// - **Loop A（工作台 Agent 优先 → 原位补货 → 仅预绑来源 Agent → 1 次点击弹出 SyncDiffModal，全程 ≤ 3 次点击、0 次重复选 Agent）**；
/// - **Loop B（货架 / ⌘K 全局粘贴直通 → 0 预选 → 1 次点击行内 AgentStrip 绑定 → 1 次点击页头预览 Diff 弹出 SyncDiffModal，全程 ≤ 3 次点击、0 折返）**。
#[gpui_kit::test]
async fn dual_entry_klm_loop_a_and_loop_b_complete_within_three_clicks(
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

    let opts = AppShellOptions::new()
        .demo_mode(true)
        .with_initial_tab(NavTab::Workbench)
        .with_orrery_pose(CameraPose::Operational);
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
        .expect("open dual-entry KLM integration window");

    // ----------------------------------------------------------------
    // Loop A-1（能力原位补货）：工作台选中 codex -> 点击「+ 添加能力」-> 粘贴 MCP URL 提交 -> 仅预绑 codex -> 1 次点击页头预览 Diff
    // ----------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        let store = shell.read(cx).store().clone();
        store.update(cx, |s, cx| {
            assert!(s.select_agent("codex", cx));
        });
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Workbench);
        assert_eq!(
            store
                .read(cx)
                .model()
                .selected_agent()
                .map(|a| a.agent_id.as_str()),
            Some("codex")
        );
        assert_eq!(store.read(cx).model().pending_write_count(), 0);

        // 点击 1：在工作台点击「+ 添加能力」原位跳入能力页，携带 intake_origin_agent = codex 并自动聚焦 44px 输入条
        window.click("wb-tools-add-capability-slot", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
        assert_eq!(store.read(cx).model().intake_origin_agent(), Some("codex"));
        let cap_view = shell.read(cx).capabilities().clone();
        assert!(
            cap_view
                .read(cx)
                .intake_input()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "Loop A 跳入能力页后必须自动聚焦 44px 智能输入条"
        );

        // 粘贴（不计点击）并点击 2：提交 MCP 地址 -> 仅预选 codex（0 其它 Agent 受影响），确认接入
        let cap_input = cap_view.read(cx).intake_input().clone();
        cap_input.update(cx, |inp, cx| {
            inp.set_value("https://mcp.linear.example.com/mcp", window, cx);
        });
        cap_view.update(cx, |v, cx| v.submit_intake(window, cx));
        window.render_frame(cx);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("intake drawer should open for MCP URL");
            assert_eq!(draft.selected_agents.len(), 1);
            assert!(draft.selected_agents.contains("codex"));
        }
        window.click("cap-intake-confirm-manual-wrap", cx);
        window.render_frame(cx);

        // 校验仅 codex 产生待写入（0 其它 Agent 被触碰）
        assert_eq!(store.read(cx).model().agent_pending_count("codex"), 1);
        assert_eq!(store.read(cx).model().agent_pending_count("claude"), 0);
        assert_eq!(store.read(cx).model().agent_pending_count("opencode"), 0);
        assert_eq!(store.read(cx).model().agent_pending_count("pi"), 0);
        assert_eq!(store.read(cx).model().agent_pending_count("zed"), 0);

        // 点击 3：1 次点击全局悬浮暂存条「预览 Diff」就地弹出 codex 的 SyncDiffModal
        window.click("shell-staging-preview", cx);
        window.render_frame(cx);
        assert_eq!(
            store
                .read(cx)
                .model()
                .sync_diff_modal
                .as_ref()
                .map(|m| m.agent_id.as_str()),
            Some("codex")
        );
        assert!(window.try_find("sync-diff-modal").is_some());
        assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().pending_write_count(), 0);
    })
    .expect("Loop A capabilities flow");

    // ----------------------------------------------------------------
    // Loop A-2（模型原位补货）：回到工作台选中 codex -> 打开模型选择器点击「+ 接入新密钥」-> 粘贴密钥提交 -> 仅预绑 codex -> 1 次点击页头预览 Diff
    // ----------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        let store = shell.read(cx).store().clone();
        shell.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
        store.update(cx, |s, cx| {
            assert!(s.select_agent("codex", cx));
        });
        window.render_frame(cx);

        // 打开模型选择器并点击「+ 接入新密钥」
        window.click("wb-model-picker-trigger", cx);
        window.render_frame(cx);
        window.click("wb-model-picker-add-key-slot", cx);
        window.render_frame(cx);

        assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
        assert_eq!(store.read(cx).model().intake_origin_agent(), Some("codex"));
        let models_view = shell.read(cx).models().clone();
        assert!(
            models_view
                .read(cx)
                .intake_input()
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "Loop A 跳入模型页后必须自动聚焦 44px 智能输入条"
        );

        // 粘贴 MiniMax 密钥并提交 -> 自动仅绑定 codex，不触碰其它 Agent
        let models_input = models_view.read(cx).intake_input().clone();
        models_input.update(cx, |inp, cx| {
            inp.set_value("mm-cn-loopatest0001", window, cx);
        });
        window.render_frame(cx);
        window.click("models-intake-submit-wrap", cx);
        window.render_frame(cx);

        assert_eq!(store.read(cx).model().intake_origin_agent(), None);
        assert!(
            store
                .read(cx)
                .model()
                .find_agent("codex")
                .is_some_and(|a| a.pending_sync)
        );
        assert!(
            !store
                .read(cx)
                .model()
                .find_agent("claude")
                .is_some_and(|a| a.pending_sync)
        );
        assert!(
            !store
                .read(cx)
                .model()
                .find_agent("opencode")
                .is_some_and(|a| a.pending_sync)
        );

        // 1 次点击全局悬浮暂存台「预览 Diff」就地打开 codex 的 SyncDiffModal
        window.click("shell-staging-preview", cx);
        window.render_frame(cx);
        assert_eq!(
            store
                .read(cx)
                .model()
                .sync_diff_modal
                .as_ref()
                .map(|m| m.agent_id.as_str()),
            Some("codex")
        );
        assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().total_pending_write_count(), 0);
    })
    .expect("Loop A models flow");

    // ----------------------------------------------------------------
    // Loop B-1（⌘K 全局粘贴直通能力页）：⌘K 粘贴 mcpServers JSON -> 0 预选确认接入 -> 1 次点击行内 AgentStrip 绑定 claude -> 1 次点击页头预览 Diff
    // ----------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        let store = shell.read(cx).store().clone();
        shell.update(cx, |s, cx| s.toggle_palette(window, cx));
        window.render_frame(cx);
        shell.update(cx, |s, cx| {
            s.command_state.update(cx, |st, cx| {
                st.set_query(
                    r#"{"mcpServers":{"stripe-k":{"url":"https://mcp.stripe.example.com/mcp"}}}"#,
                    window,
                    cx,
                );
            });
        });
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).command_state().read(cx).selected_index(),
            Some(IndexPath::new(0).section(0))
        );

        // 点击/回车 1：确认「识别并导入粘贴的配置…」-> 自动跳转能力页并打开批量导入预览，0 预选
        shell.update(cx, |s, cx| {
            s.run_command("paste-import-config", window, cx);
        });
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
        {
            let draft = store
                .read(cx)
                .model()
                .intake_drawer()
                .expect("⌘K paste should open capabilities intake drawer");
            assert!(
                draft.selected_agents.is_empty(),
                "Loop B 全局粘贴直通不得擅自预选任何 Agent"
            );
        }

        // 确认接入（0 绑定）
        window.click("cap-intake-confirm-manual-wrap", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().pending_write_count(), 0);

        // 点击 2：1 次点击新增行上的行内 AgentStrip 芯片将 stripe-k 分配给 claude
        window.click(
            (
                gpui_kit::ElementId::from("cap-strip-mcp-stripe-k"),
                "claude",
            ),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().agent_pending_count("claude"), 1);

        // 点击 3：1 次点击全局悬浮暂存条「预览 Diff」就地打开 claude 的 SyncDiffModal（0 折返）
        window.click("shell-staging-preview", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Capabilities);
        assert_eq!(
            store
                .read(cx)
                .model()
                .sync_diff_modal
                .as_ref()
                .map(|m| m.agent_id.as_str()),
            Some("claude")
        );
        assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().total_pending_write_count(), 0);
    })
    .expect("Loop B capabilities ⌘K paste flow");

    // ----------------------------------------------------------------
    // Loop B-2（⌘K 全局粘贴直通模型页）：⌘K 粘贴 API Key -> 入池且 0 自动绑定 -> 1 次点击行内 AgentStrip 绑定 codex -> 1 次点击页头预览 Diff
    // ----------------------------------------------------------------
    cx.update_window(handle, |_, window, cx| {
        let store = shell.read(cx).store().clone();
        let ant_keys_before = store
            .read(cx)
            .model()
            .find_pool("anthropic")
            .expect("anthropic pool")
            .keys
            .len();

        shell.update(cx, |s, cx| s.toggle_palette(window, cx));
        window.render_frame(cx);
        shell.update(cx, |s, cx| {
            s.command_state.update(cx, |st, cx| {
                st.set_query("sk-ant-api03-loopbtest0000", window, cx);
            });
        });
        window.render_frame(cx);
        assert_eq!(
            shell.read(cx).command_state().read(cx).selected_index(),
            Some(IndexPath::new(0).section(0))
        );

        // 点击/回车 1：确认导入 -> 自动转入模型页并真实入池，不擅自改动任何 Agent 绑定
        shell.update(cx, |s, cx| {
            s.run_command("paste-import-config", window, cx);
        });
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic pool")
                .keys
                .len(),
            ant_keys_before + 1
        );
        assert_eq!(store.read(cx).model().total_pending_write_count(), 0);

        // 点击 2：1 次点击行内 AgentStrip 芯片将 anthropic 绑定给 codex
        window.click(
            (
                gpui_kit::ElementId::from("models-agents-anthropic"),
                "codex",
            ),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().total_pending_write_count(), 1);

        // 点击 3：1 次点击全局悬浮暂存台「预览 Diff」就地弹出 codex 的 SyncDiffModal（0 折返）
        window.click("shell-staging-preview", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
        assert_eq!(
            store
                .read(cx)
                .model()
                .sync_diff_modal
                .as_ref()
                .map(|m| m.agent_id.as_str()),
            Some("codex")
        );
        assert!(window.try_find("sync-diff-modal").is_some());
    })
    .expect("Loop B models ⌘K paste flow");
}

#[gpui_kit::test]
async fn plugins_tab_orrery_call_drilldown_and_global_staging_bar_state_machine(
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
        crate::ui::plugins_view::bind_plugins_keys(cx);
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
        .expect("open AppShell");

    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.set_reduced_motion(Some(true), cx));
        let store = shell.read(cx).store().clone();
        window.render_frame(cx);

        // 1. 顶层「插件」页签点击即切至 PluginsView（⌘4 同级独立视图）
        assert!(window.try_find("topbar-tab-plugins").is_some());
        window.click("topbar-tab-plugins", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().active_tab, NavTab::Plugins);
        assert!(window.try_find("shell-page-plugins").is_some());

        // 2. 切回工作台并发射一条演示合成路由，触发 CallRecordClicked 应直达运行控制台并支持 ⌘[ 返回
        window.click("topbar-tab-workbench", cx);
        window.render_frame(cx);
        assert!(shell.update(cx, |s, cx| s.emit_demo_route(Some("claude"), None, cx)));
        let synthetic_id = format!("demo-route-{}", shell.read(cx).demo_route_seq);
        assert!(
            store
                .read(cx)
                .model()
                .trace_rows()
                .iter()
                .any(|r| r.request_id == synthetic_id),
            "演示合成路由必须同步写入 trace_rows 以便点击后立即聚焦瀑布流"
        );
        let orrery_h = shell.read(cx).orrery().clone();
        orrery_h.update(cx, |_, cx| {
            cx.emit(OrreryHeroEvent::CallRecordClicked(synthetic_id.clone()));
        });
    })
    .expect("emit CallRecordClicked from orrery");

    cx.update_window(handle, |_, window, cx| {
        let store = shell.read(cx).store().clone();
        window.render_frame(cx);
        assert!(store.read(cx).model().is_runtime_console_open());
        assert_eq!(
            store.read(cx).model().runtime_console_tab(),
            RuntimeConsoleTab::Traces
        );
        assert!(window.try_find("shell-page-runtime-console").is_some());

        // NavigateBack 原路返回工作台
        store.update(cx, |s, cx| {
            assert!(s.navigate_back(cx));
        });
        window.render_frame(cx);
        assert!(!store.read(cx).model().is_runtime_console_open());
        assert_eq!(store.read(cx).model().active_tab, NavTab::Workbench);

        // 3. 全局悬浮暂存台 5 态：Clean 隐藏 -> Dirty 出现 -> Reviewing 隐藏 -> Applied 展示并可关闭 -> Discard 清零
        assert!(window.try_find("shell-staging-bar").is_none());
        store.update(cx, |s, cx| {
            assert!(s.toggle_agent_global_rules_sync("opencode", cx));
        });
        window.render_frame(cx);
        assert!(window.try_find("shell-staging-bar").is_some());
        assert!(window.try_find("shell-staging-preview").is_some());
        assert!(window.try_find("shell-staging-discard").is_some());

        // Reviewing 态：打开 SyncDiffModal 时隐藏悬浮条
        window.click("shell-staging-preview", cx);
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_diff_modal.is_some());
        assert!(window.try_find("shell-staging-bar").is_none());

        // Applied 态：应用落盘后转为完成态并展示「还原快照」
        assert!(store.update(cx, |s, cx| s.apply_sync_diff(cx)));
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_diff_modal.is_none());
        assert!(window.try_find("shell-staging-bar").is_some());
        assert!(window.try_find("shell-staging-rollback").is_some());

        // 点击关闭按钮回到 Clean 态
        window.click("shell-staging-dismiss", cx);
        window.render_frame(cx);
        assert!(window.try_find("shell-staging-bar").is_none());

        // 再次制造脏态并点「撤销暂存」应一键清零
        store.update(cx, |s, cx| {
            assert!(s.toggle_agent_global_rules_sync("opencode", cx));
        });
        window.render_frame(cx);
        assert!(window.try_find("shell-staging-discard").is_some());
        window.click("shell-staging-discard", cx);
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().total_staged_changes_count(), 0);
        assert!(window.try_find("shell-staging-bar").is_none());
    })
    .expect("plugins tab, orrery drilldown, and staging bar state machine");
}

#[gpui_kit::test]
async fn plugins_and_traces_keyboard_navigation_and_escape_close_topmost_layer_first(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_shell_keys(cx);
        crate::ui::plugins_view::bind_plugins_keys(cx);
        crate::ui::bind_runtime_console_keys(cx);
    });

    let opts = AppShellOptions::new()
        .with_initial_tab(NavTab::Plugins)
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
        .expect("open AppShell");
    let key = |name: &'static str| gpui_kit::Keystroke::parse(name).expect("keystroke");

    cx.update_window(handle, |_, window, cx| {
        shell.update(cx, |s, cx| s.set_reduced_motion(Some(true), cx));
        let store = shell.read(cx).store().clone();
        let drawer_id = |cx: &gpui_kit::App| {
            store
                .read(cx)
                .model()
                .plugins_drawer_id()
                .map(ToString::to_string)
        };
        window.render_frame(cx);
        let plugins_focus = shell.read(cx).plugins().read(cx).focus_handle(cx);
        window.focus(&plugins_focus, cx);

        // 插件页：↓ 只移动选中，回车打开抽屉，抽屉开着时 ↓/↑ 原地切换。
        window.dispatch_keystroke(key("down"), cx);
        window.render_frame(cx);
        assert_eq!(drawer_id(cx), None, "↓ 不应直接打开抽屉");
        window.dispatch_keystroke(key("enter"), cx);
        window.render_frame(cx);
        let first = drawer_id(cx).expect("回车应打开选中行的抽屉");
        window.dispatch_keystroke(key("down"), cx);
        window.render_frame(cx);
        let second = drawer_id(cx).expect("抽屉开着时 ↓ 应切到下一行");
        assert_ne!(first, second);
        window.dispatch_keystroke(key("up"), cx);
        window.render_frame(cx);
        assert_eq!(drawer_id(cx).as_deref(), Some(first.as_str()));

        // 权限分区只列出插件声明过的权限。
        store.update(cx, |s, cx| s.click_plugin_row("provider-zenmux", cx));
        window.render_frame(cx);
        assert!(
            window
                .try_find("plugins-perm-provider-zenmux-net")
                .is_some()
        );
        assert!(
            window
                .try_find("plugins-perm-provider-zenmux-lan")
                .is_none()
        );

        // Esc 先关审批面板，抽屉保留；再按一次才关抽屉。
        store.update(cx, |s, cx| {
            s.preview_plugin_update_flow(
                "provider-zenmux".into(),
                crate::plugins::PluginHost::Gateway,
                cx,
            );
        });
        window.render_frame(cx);
        assert!(store.read(cx).model().pending_approval.is_some());
        window.focus(&plugins_focus, cx);
        window.dispatch_keystroke(key("escape"), cx);
        window.render_frame(cx);
        assert!(store.read(cx).model().pending_approval.is_none());
        assert_eq!(drawer_id(cx).as_deref(), Some("provider-zenmux"));
        window.dispatch_keystroke(key("escape"), cx);
        window.render_frame(cx);
        assert_eq!(drawer_id(cx), None);

        // 运行控制台请求记录：同样的 ↓/回车/↑ 约定，回车在抽屉开着时收起。
        store.update(cx, |s, cx| {
            s.open_runtime_console(RuntimeConsoleTab::Traces, None, cx);
        });
        window.render_frame(cx);
        let trace_id = |cx: &gpui_kit::App| {
            store
                .read(cx)
                .model()
                .expanded_trace_id()
                .map(ToString::to_string)
        };
        let console_focus = shell.read(cx).runtime_console().read(cx).focus_handle(cx);
        window.focus(&console_focus, cx);
        window.dispatch_keystroke(key("down"), cx);
        window.render_frame(cx);
        assert_eq!(trace_id(cx), None);
        window.dispatch_keystroke(key("enter"), cx);
        window.render_frame(cx);
        let first_trace = trace_id(cx).expect("回车应展开选中的请求");
        window.dispatch_keystroke(key("down"), cx);
        window.render_frame(cx);
        let second_trace = trace_id(cx).expect("抽屉开着时 ↓ 应切到下一条");
        assert_ne!(first_trace, second_trace);
        window.dispatch_keystroke(key("up"), cx);
        window.render_frame(cx);
        assert_eq!(trace_id(cx).as_deref(), Some(first_trace.as_str()));
        window.dispatch_keystroke(key("enter"), cx);
        window.render_frame(cx);
        assert_eq!(trace_id(cx), None);
    })
    .expect("plugins and traces keyboard navigation");
}
