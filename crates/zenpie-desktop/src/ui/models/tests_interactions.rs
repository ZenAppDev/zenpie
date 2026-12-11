//! 模型页抽屉导航、策略/密钥操作、折叠式搜索与弹簧动画交互集成测试。

use std::collections::BTreeSet;
use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, Focusable as _, WindowBounds, WindowOptions, px, size};

use crate::demo::DemoMode;
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;
use crate::ui::components::KeySegmentState;
use crate::ui::shell::NavTab;
use crate::ui::state::{DangerAction, DangerClickOutcome, DesktopStore};

use super::*;

#[gpui_kit::test]
async fn drawer_open_switch_keyboard_and_blank_area_dismiss_work(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_models_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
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
                move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open models interaction window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // 初始抽屉关闭，无误高亮默认选中行
        assert!(!view.read(cx).is_drawer_open(cx));
        assert_eq!(view.read(cx).selected_pool(), None);

        // 1. 聚焦后按 ↓：先选中首行 anthropic，再按 ↓ 移至 zenmux-builder，不主动打开抽屉
        let fh = view.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.press("down", cx);
        assert_eq!(view.read(cx).selected_pool(), Some("anthropic"));
        assert!(!view.read(cx).is_drawer_open(cx));
        window.press("down", cx);
        assert_eq!(view.read(cx).selected_pool(), Some("zenmux-builder"));
        assert!(!view.read(cx).is_drawer_open(cx));

        // 2. 按 Enter 打开当前选中行（zenmux-builder）抽屉
        window.press("enter", cx);
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some("zenmux-builder")
        );
        assert!(window.try_find("models-drawer-host").is_some());

        // 3. 抽屉打开状态下按 ↓：原地切换抽屉内容为 openai
        window.press("down", cx);
        assert_eq!(view.read(cx).selected_pool(), Some("openai"));
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some("openai")
        );

        // 4. 点击另一行（左侧列表仍可点击，无遮罩）：原地切换到 anthropic
        window.click_at(
            "models-row-anthropic",
            gpui_kit::point(px(80.0), px(28.0)),
            cx,
        );
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some("anthropic")
        );

        // 5. 再次点击同一行（anthropic）：关闭抽屉
        window.click_at(
            "models-row-anthropic",
            gpui_kit::point(px(80.0), px(28.0)),
            cx,
        );
        assert!(!view.read(cx).is_drawer_open(cx));

        // 6. 打开后点击列表空白处关闭抽屉
        window.click_at("models-row-openai", gpui_kit::point(px(80.0), px(28.0)), cx);
        assert!(view.read(cx).is_drawer_open(cx));
        window.click_at(
            "models-list-blank-area",
            gpui_kit::point(px(80.0), px(20.0)),
            cx,
        );
        assert!(!view.read(cx).is_drawer_open(cx));

        // 7. 打开后按 Esc 关闭抽屉并将焦点归还列表；Presence 退场完成后自动卸载抽屉节点
        window.click_at(
            "models-row-anthropic",
            gpui_kit::point(px(80.0), px(28.0)),
            cx,
        );
        assert!(view.read(cx).is_drawer_open(cx));
        window.press("escape", cx);
        assert!(!view.read(cx).is_drawer_open(cx));
        assert!(view.read(cx).focus_handle(cx).is_focused(window));
        cx.background_executor()
            .advance_clock(Duration::from_millis(250));
        window.render_frame(cx);
        assert!(window.try_find("models-drawer-host").is_none());
    })
    .expect("run drawer navigation interactions");
}

#[gpui_kit::test]
async fn strategy_toggle_key_reorder_danger_remove_intake_probe_and_filter_clear(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_models_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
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
                move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open models actions window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. 44px 页面内输入条提交 Anthropic 密钥 -> 真实入池写入并打开 anthropic 抽屉，且浮动提示胶囊不挤压输入框
        let intake_w_before = window.find("models-intake-input").bounds().size.width;
        view.update(cx, |v, cx| {
            v.intake_input.update(cx, |input, cx| {
                input.set_value("sk-ant-api03-demokey1234", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("models-intake-submit-wrap", cx);
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some("anthropic")
        );
        {
            let pool = store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic 池应存在");
            assert_eq!(pool.keys.len(), 4, "输入条提交应真实写入第 4 把密钥");
            assert!(pool.keys[3].masked.ends_with("1234"));
        }
        assert!(view.read(cx).intake_feedback.is_some());
        assert!(window.try_find("models-intake-feedback-pill").is_some());
        let intake_w_after = window.find("models-intake-input").bounds().size.width;
        assert_eq!(
            intake_w_before, intake_w_after,
            "提交输入后反馈浮层不得挤压输入框宽度（The Fixed Position Rule）"
        );
        // 点击浮动提示胶囊可主动关闭且不关闭抽屉
        window.click("models-intake-feedback-pill", cx);
        assert!(view.read(cx).intake_feedback.is_none());
        assert!(view.read(cx).is_drawer_open(cx));

        // 等待抽屉 240ms 滑入动画停稳，保证右侧操作按钮完整落入窗口视口
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);

        // 验证演示模式 Anthropic 抽屉内置「模拟限流」幽灵按钮可按需切换 429 与恢复
        assert!(!store.read(cx).model().is_demo_429_simulated());
        window.click("models-drawer-demo-429-wrap", cx);
        assert!(store.read(cx).model().is_demo_429_simulated());
        window.click("models-drawer-demo-429-wrap", cx);
        assert!(!store.read(cx).model().is_demo_429_simulated());

        // 验证 failover 初始计量竖条：[Active, Standby, Disabled, Standby]
        {
            let model = store.read(cx).model();
            let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
            assert_eq!(
                model.pool_meter_segments(pool),
                vec![
                    KeySegmentState::Active,
                    KeySegmentState::Standby,
                    KeySegmentState::Disabled,
                    KeySegmentState::Standby,
                ]
            );
        }

        // 2. 点击「上移」将 Key #2 持久化移到第 1 位（真实更新 pool.keys 优先级而非视图覆盖）
        window.click("models-key-up-2", cx);
        {
            let model = store.read(cx).model();
            let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
            let ordered_ids: Vec<u64> = pool.keys.iter().map(|k| k.id).collect();
            assert_eq!(ordered_ids, vec![2, 1, 3, 4]);
            assert_eq!(pool.keys[0].priority, 0);
            assert_eq!(pool.keys[1].priority, 1);
        }

        // 3. 点击抽屉「测试连通」触发 1.4s live 亮起强度
        window.click("models-drawer-probe-wrap", cx);
        assert!(view.read(cx).watched_lit_intensity("probe:anthropic", cx) > 0.5);

        // 4. 切换路由策略为均衡轮询（round_robin）-> 计量竖条立刻变为 [Active, Active, Disabled, Active]
        store.update(cx, |s, cx| {
            s.set_pool_strategy("provider-std", "anthropic", "round_robin", cx);
        });
        window.render_frame(cx);
        {
            let model = store.read(cx).model();
            let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
            assert_eq!(pool.strategy, "round_robin");
            assert_eq!(
                model.pool_meter_segments(pool),
                vec![
                    KeySegmentState::Active,
                    KeySegmentState::Active,
                    KeySegmentState::Disabled,
                    KeySegmentState::Active,
                ]
            );
        }

        // 5. 诚实移除无后端字段支撑的内存假「停用/启用」按钮
        assert!(
            window.try_find("models-key-toggle-2").is_none(),
            "无后端 API 支撑的停用/启用按钮必须彻底移除"
        );

        // 6. 不可逆删除密钥两段点击确认（Topmost First：第一次点击武装，按 Esc 解除而不关抽屉）
        let action = DangerAction::RemovePoolKey {
            plugin: "provider-std".to_string(),
            pool: "anthropic".to_string(),
            key_id: 3,
        };
        window.click("models-key-remove-3", cx);
        assert!(store.read(cx).model().is_danger_armed(&action));
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic 池应存在")
                .keys
                .len(),
            4
        );

        // 按 Esc 仅解除危险二次确认，抽屉保持打开
        let fh = view.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.press("escape", cx);
        assert!(!store.read(cx).model().is_danger_armed(&action));
        assert!(view.read(cx).is_drawer_open(cx));

        // 再次连续点击两次完成移除
        window.click("models-key-remove-3", cx);
        assert!(store.read(cx).model().is_danger_armed(&action));
        window.click("models-key-remove-3", cx);
        assert!(!store.read(cx).model().is_danger_armed(&action));
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic 池应存在")
                .keys
                .len(),
            3
        );

        // 验证 store.trigger_danger_action 返回值语义
        let dummy = DangerAction::RemovePoolKey {
            plugin: "provider-std".to_string(),
            pool: "anthropic".to_string(),
            key_id: 999,
        };
        let armed = store.update(cx, |s, cx| s.trigger_danger_action(dummy.clone(), cx));
        assert_eq!(armed, DangerClickOutcome::Armed(dummy.clone()));
        let confirmed = store.update(cx, |s, cx| s.trigger_danger_action(dummy.clone(), cx));
        assert_eq!(confirmed, DangerClickOutcome::Confirmed(dummy));

        // 7. 抽屉底部「移除供应商」两段确认 + Esc 优先解除武装
        window.click("models-drawer-remove-provider-wrap", cx);
        assert_eq!(
            view.read(cx).armed_remove_provider.as_deref(),
            Some("anthropic")
        );
        window.focus(&fh, cx);
        window.press("escape", cx);
        assert_eq!(view.read(cx).armed_remove_provider, None);
        assert!(view.read(cx).is_drawer_open(cx));

        // 8. 模型可见性过滤点击切换（复用共享 ZpCheckbox，真实点击关闭 claude-sonnet-4-6）
        window.click("models-visibility-row-anthropic:claude-sonnet-4-6", cx);
        {
            let entry = store
                .read(cx)
                .model()
                .provider_models()
                .providers
                .iter()
                .find(|p| p.provider_id == "anthropic")
                .expect("anthropic 模型目录应存在");
            assert_eq!(entry.enabled_count, 1);
        }

        // 9. 无配额接口（anthropic）隐藏刷新按钮；切换至支持配额的 zenmux-builder 后刷新配额触发 1.4s live 亮起标记
        assert!(
            window
                .try_find("models-drawer-refresh-quotas-wrap")
                .is_none(),
            "无配额接口的供应商抽屉不应显示无效的刷新按钮"
        );
        store.update(cx, |s, cx| s.open_pool_in_models("zenmux-builder", cx));
        window.render_frame(cx);
        window.click("models-drawer-refresh-quotas-wrap", cx);
        {
            let model = store.read(cx).model();
            let now = model.now_ms();
            assert!(model.is_event_lit("quotas", now));
            assert!(model.is_event_lit("quota:zenmux-builder", now));
        }
        assert!(view.read(cx).watched_lit_intensity("quotas", cx) > 0.5);

        // 10. 筛选空状态与「清除筛选」按钮
        view.update(cx, |v, cx| {
            v.filter_input
                .update(cx, |input, cx| input.set_value("no-match-999", window, cx));
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("models-clear-filter-wrap").is_some());
        assert!(window.try_find("models-row-anthropic").is_none());

        window.click("models-clear-filter-wrap", cx);
        assert_eq!(view.read(cx).filter_query(cx).as_ref(), "");
        assert!(window.try_find("models-row-anthropic").is_some());

        // 11. 全局策略切换更新全部供应商，且二次确认「移除供应商」在离线演示中移除行并关抽屉
        view.update(cx, |v, cx| v.apply_global_strategy("round_robin", cx));
        assert_eq!(
            derive_global_strategy(store.read(cx).model(), &BTreeSet::new()),
            "round_robin"
        );

        store.update(cx, |s, cx| s.open_pool_in_models("minimax-cn", cx));
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        window.click("models-drawer-remove-provider-wrap", cx);
        assert_eq!(
            view.read(cx).armed_remove_provider.as_deref(),
            Some("minimax-cn")
        );
        window.click("models-drawer-remove-provider-wrap", cx);
        assert!(!view.read(cx).is_drawer_open(cx));
        assert!(window.try_find("models-row-minimax-cn").is_none());

        // 12. VernierSpring 正常模式过冲收敛 + reduced_motion 直接吸附
        view.update(cx, |v, cx| {
            cx.set_reduce_motion(false);
            if let Some(spring) = v.quota_springs.get_mut("openai") {
                spring.set_target(30.0, false);
                assert!(!spring.is_settled());
                spring.step(0.60, false);
                assert!(spring.is_settled());
                assert_eq!(spring.position(), 30.0);
            }
            cx.set_reduce_motion(true);
            if let Some(spring) = v.quota_springs.get_mut("openai") {
                spring.set_target(80.0, true);
                assert!(spring.is_settled());
                assert_eq!(spring.position(), 80.0);
            }
        });
    })
    .expect("run models actions integration test");
}

#[gpui_kit::test]
async fn page_head_collapsible_search_toggles_via_icon_slash_esc_and_blur(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_models_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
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
                move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open models search test window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. 默认静息态：仅显示无边框放大镜图标按钮，不渲染带边框筛选框；记录策略分段坐标
        assert!(!view.read(cx).is_search_expanded(cx));
        assert!(window.try_find("models-search-toggle").is_some());
        assert!(window.try_find("models-filter-input").is_none());
        let strategy_x_collapsed = window.find("models-global-strategy").bounds().origin.x;

        // 2. 点击放大镜图标 -> 0ms 展开并自动聚焦筛选输入框，策略分段坐标偏移严格为 0.0px
        window.click("models-search-toggle", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_search_expanded(cx));
        assert!(window.try_find("models-filter-input").is_some());
        assert!(window.try_find("models-search-toggle").is_none());
        let strategy_x_expanded = window.find("models-global-strategy").bounds().origin.x;
        assert!(
            (f32::from(strategy_x_expanded) - f32::from(strategy_x_collapsed)).abs() < 0.5,
            "展开搜索框不得推挤右侧策略分段控件: before={strategy_x_collapsed:?}, after={strategy_x_expanded:?}"
        );
        assert!(
            view.read(cx)
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "点击搜索图标后应自动聚焦 models-filter-input"
        );

        // 3. 按 Esc -> 收起回静息图标并归还焦点给列表视图，策略分段仍零位移
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(!view.read(cx).is_search_expanded(cx));
        assert!(window.try_find("models-search-toggle").is_some());
        assert!(window.try_find("models-filter-input").is_none());
        let strategy_x_restored = window.find("models-global-strategy").bounds().origin.x;
        assert!(
            (f32::from(strategy_x_restored) - f32::from(strategy_x_collapsed)).abs() < 0.5,
            "收起搜索框不得引起策略分段回弹位移"
        );
        assert!(view.read(cx).focus_handle(cx).is_focused(window));

        // 4. 按 `/` 快捷键 -> 展开并自动聚焦筛选框
        window.press("/", cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_search_expanded(cx));
        assert!(window.try_find("models-filter-input").is_some());
        assert!(
            view.read(cx)
                .filter_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "按 `/` 后应自动聚焦 models-filter-input"
        );

        // 5. 输入为空时失焦 -> 自动折叠回静息放大镜图标
        let root_fh = view.read(cx).focus_handle(cx);
        window.focus(&root_fh, cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).is_search_expanded(cx),
            "空搜索框失焦后应自动折叠回安静放大镜图标"
        );
        assert!(window.try_find("models-search-toggle").is_some());

        // 6. 聚焦页面内输入条时按 `/` 不得劫持焦点（允许正常输入 URL/路径）
        let intake_fh = view.read(cx).intake_input.read(cx).focus_handle(cx);
        window.focus(&intake_fh, cx);
        window.render_frame(cx);
        window.press("/", cx);
        window.render_frame(cx);
        assert!(
            !view.read(cx).is_search_expanded(cx),
            "在 intake_input 中按 `/` 不得劫持展开页头筛选框"
        );

        // 7. 非空筛选词失焦时保持展开，清空后自动折叠回图标
        window.focus(&root_fh, cx);
        window.press("/", cx);
        view.update(cx, |v, cx| {
            v.filter_input
                .update(cx, |input, cx| input.set_value("anthropic", window, cx));
        });
        window.focus(&root_fh, cx);
        window.render_frame(cx);
        assert!(view.read(cx).is_search_expanded(cx));
        assert!(window.try_find("models-filter-input").is_some());

        view.update(cx, |v, cx| v.clear_filter(window, cx));
        window.render_frame(cx);
        assert!(!view.read(cx).is_search_expanded(cx));
        assert!(window.try_find("models-search-toggle").is_some());
    })
    .expect("run collapsible search test");
}
