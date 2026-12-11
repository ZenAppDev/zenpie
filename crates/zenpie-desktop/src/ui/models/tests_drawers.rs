//! OAuth 授权、自定义供应商 CRUD、高级路由抽屉与双入口实时链路无头集成测试。

use std::time::Duration;

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{
    AppContext as _, Bounds, Focusable as _, SharedString, WindowBounds, WindowOptions, px, size,
};
use zenpie_api::{PoolKeyStatus, PoolStatus};

use crate::demo::{DemoDataset, DemoMode};
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::ThemeMode;
use crate::ui::components::AgentChipState;
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopStore, OAuthFlowStage};

use super::*;

#[gpui_kit::test]
async fn oauth_custom_provider_crud_key_rotate_and_advanced_routing_drawer_work(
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
        .expect("open batch 3 models test window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. OAuth 设备码授权流（Normal 夹具中的 github-copilot 在主列表可见）
        assert!(window.try_find("models-row-github-copilot").is_some());
        window.click_at(
            "models-row-github-copilot",
            gpui_kit::point(px(80.0), px(28.0)),
            cx,
        );
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        assert!(window.try_find("models-oauth-start-wrap").is_some());

        // 点击「浏览器授权登录」-> 展示等宽 user_code、一键复制与验证链接
        window.click("models-oauth-start-wrap", cx);
        window.render_frame(cx);
        assert!(window.try_find("models-oauth-user-code").is_some());
        assert!(window.try_find("models-oauth-copy-code-wrap").is_some());
        assert!(window.try_find("models-oauth-open-link-wrap").is_some());
        window.click("models-oauth-copy-code-wrap", cx);
        assert!(view.read(cx).oauth_copied_feedback);

        // 点击「完成授权入池」-> 授权成功并写入 github-copilot KeyPool
        window.click("models-oauth-finish-wrap", cx);
        window.render_frame(cx);
        assert_eq!(
            store.read(cx).model().oauth_flow().map(|f| f.stage),
            Some(OAuthFlowStage::Succeeded)
        );
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("github-copilot")
                .map(|p| p.keys.len()),
            Some(1)
        );

        // Topmost First Esc：先关闭 OAuth 状态，再按一次才关闭详情抽屉
        let fh = view.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        window.press("escape", cx);
        assert!(store.read(cx).model().oauth_flow().is_none());
        assert!(view.read(cx).is_drawer_open(cx));
        window.press("escape", cx);
        assert!(!view.read(cx).is_drawer_open(cx));

        // 2. 自定义 provider-std 供应商 CRUD：从页头按钮打开 468px 抽屉 -> 新增（带首把 Key）-> 编辑 -> 二次确认删除
        window.click("models-add-custom-provider-wrap", cx);
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        let custom_drawer = window.find("models-custom-drawer-host");
        assert!(custom_drawer.visible());
        assert!(custom_drawer.bounds().size.width > px(460.0));

        view.update(cx, |v, cx| {
            v.custom_label_input
                .update(cx, |i, cx| i.set_value("OpenRouter 网关", window, cx));
            v.custom_id_input
                .update(cx, |i, cx| i.set_value("openrouter-custom", window, cx));
            v.custom_protocol_draft = "anthropic".to_string();
            v.custom_url_input.update(cx, |i, cx| {
                i.set_value("https://openrouter.example.com/api/v1", window, cx)
            });
            v.custom_key_input.update(cx, |i, cx| {
                i.set_value("sk-or-v1-secretkey4321", window, cx)
            });
        });
        window.render_frame(cx);
        window.click("models-custom-save-wrap", cx);
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);

        assert!(
            store
                .read(cx)
                .model()
                .is_custom_provider_std_pool("openrouter-custom")
        );
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("openrouter-custom")
                .map(|p| p.keys.len()),
            Some(1)
        );
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some("openrouter-custom")
        );

        // 点击「编辑配置」修改展示名并二次确认删除
        window.click("models-drawer-edit-custom-wrap", cx);
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        assert!(window.try_find("models-custom-delete-wrap").is_some());
        view.update(cx, |v, cx| {
            v.custom_label_input
                .update(cx, |i, cx| i.set_value("OpenRouter 更新名", window, cx));
        });
        window.click("models-custom-save-wrap", cx);
        window.render_frame(cx);
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_provider_std_instance("openrouter-custom")
                .map(|i| i.label),
            Some("OpenRouter 更新名".to_string())
        );

        // 在详情抽屉底部两段确认删除自定义供应商（DeleteProviderStdInstance）
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        window.click("models-drawer-remove-provider-wrap", cx);
        window.click("models-drawer-remove-provider-wrap", cx);
        window.render_frame(cx);
        assert!(
            !store
                .read(cx)
                .model()
                .is_custom_provider_std_pool("openrouter-custom")
        );

        // 3. 单把密钥行内「编辑备注」与「轮换密钥」（验证 429 冷却重置为 healthy）+「刷新模型目录」
        store.update(cx, |s, cx| {
            s.toggle_demo_429_simulation(cx);
            s.open_pool_in_models("anthropic", cx);
        });
        window.render_frame(cx);
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic")
                .keys[0]
                .health,
            "cooldown"
        );

        // 编辑备注
        window.click("models-key-edit-label-1", cx);
        window.render_frame(cx);
        assert!(view.read(cx).key_inline_editor.is_some());
        view.update(cx, |v, cx| {
            v.key_editor_input
                .update(cx, |i, cx| i.set_value("主力生产账号", window, cx));
        });
        window.click("models-key-editor-save-wrap", cx);
        window.render_frame(cx);
        assert_eq!(view.read(cx).key_inline_editor, None);
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic")
                .keys[0]
                .label,
            "主力生产账号"
        );

        // 轮换密钥 -> 自动重置 429 冷却为 healthy
        window.click("models-key-rotate-1", cx);
        window.render_frame(cx);
        view.update(cx, |v, cx| {
            v.key_editor_input.update(cx, |i, cx| {
                i.set_value("sk-ant-api03-freshrotated8w2p", window, cx)
            });
        });
        window.click("models-key-editor-save-wrap", cx);
        window.render_frame(cx);
        {
            let pool = store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic");
            assert_eq!(pool.keys[0].health, "healthy");
            assert_eq!(pool.keys[0].cooldown_secs, None);
            assert!(pool.keys[0].masked.ends_with("8w2p"));
        }

        // 刷新模型目录按钮可触发
        window.click("models-drawer-refresh-models-wrap", cx);
        assert!(view.read(cx).watched_lit_intensity("models", cx) > 0.5);

        // 4. 低频 468px「高级路由」抽屉：别名增删、全局默认路由、跨安全域与协议转换开关、全局上下文上限保存与 Esc 关闭
        window.click("models-open-advanced-routing-wrap", cx);
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        let adv_drawer = window.find("models-advanced-drawer-host");
        assert!(adv_drawer.visible());
        assert!(adv_drawer.bounds().size.width > px(460.0));
        // 远程节点模型 hk-gpu/deepseek-r1 在高级路由抽屉中展示
        assert!(
            window
                .try_find("models-adv-default-pick-hk-gpu/deepseek-r1")
                .is_some()
        );

        // 添加指向远程节点模型的虚拟别名 + 移除旧别名 default
        view.update(cx, |v, cx| {
            v.adv_alias_key_input
                .update(cx, |i, cx| i.set_value("reasoning", window, cx));
            v.adv_alias_target_input
                .update(cx, |i, cx| i.set_value("hk-gpu/deepseek-r1", window, cx));
        });
        window.click("models-adv-alias-add-wrap", cx);
        window.click("models-adv-alias-remove-default", cx);
        window.click("models-adv-default-pick-hk-gpu/deepseek-r1", cx);
        window.click("models-adv-cross-zone-claude-opus-4-6", cx);
        window.click("models-adv-proto-trans-claude-opus-4-6", cx);
        window.click("models-adv-cap-preset-200K", cx);
        window.render_frame(cx);

        // 保存设置 -> 同步写入 RouterConfigDto 与 ModelPolicyDto 并关闭抽屉
        window.click("models-adv-save-wrap", cx);
        window.render_frame(cx);
        assert!(!store.read(cx).model().is_advanced_routing_drawer_open());
        {
            let model = store.read(cx).model();
            assert_eq!(
                model.router_config().default_route.as_deref(),
                Some("hk-gpu/deepseek-r1")
            );
            assert_eq!(
                model
                    .router_config()
                    .aliases
                    .get("reasoning")
                    .map(String::as_str),
                Some("hk-gpu/deepseek-r1")
            );
            assert!(!model.router_config().aliases.contains_key("default"));
            let opus_route = model
                .router_config()
                .routes
                .iter()
                .find(|r| r.name == "claude-opus-4-6")
                .expect("claude-opus-4-6 route");
            assert!(opus_route.allow_cross_zone_fallback);
            assert!(!opus_route.allow_protocol_translation);
            assert_eq!(
                model.model_policy().global_max_context_tokens,
                Some(200_000)
            );
        }

        // 重新打开「高级路由」抽屉并用 Esc 顶层关闭
        window.click("models-open-advanced-routing-wrap", cx);
        window.render_frame(cx);
        assert!(store.read(cx).model().is_advanced_routing_drawer_open());
        window.focus(&fh, cx);
        window.press("escape", cx);
        assert!(!store.read(cx).model().is_advanced_routing_drawer_open());
        assert!(view.read(cx).focus_handle(cx).is_focused(window));
    })
    .expect("run batch 3 models integration test");
}

#[gpui_kit::test]
async fn worst_case_long_provider_and_model_names_render_cleanly_in_new_drawers_at_960x640(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Dark, cx);
        bind_models_keys(cx);
    });

    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Models, cx));
    let store_clone = store.clone();
    let (handle, _) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open 960x640 worst-case batch 3 window");

    cx.update_window(handle, |_, window, cx| {
        // 1. WorstCase 中 enterprise-primary 支持 OAuth + 120+ 字符超长模型名 + 16 把密钥
        store.update(cx, |s, cx| s.open_pool_in_models("enterprise-primary", cx));
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        assert!(window.try_find("models-oauth-start-wrap").is_some());
        window.click("models-oauth-start-wrap", cx);
        window.render_frame(cx);
        assert!(window.try_find("models-oauth-user-code").is_some());

        // 2. WorstCase 中 960x640 下打开「高级路由」抽屉（含 120+ 字符超长路由名）无 panic 且保持 468px 宽
        window.click("models-open-advanced-routing-wrap", cx);
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        let adv_drawer = window.find("models-advanced-drawer-host");
        assert!(adv_drawer.visible());
        assert!(adv_drawer.bounds().size.width >= px(360.0));
        assert!(adv_drawer.bounds().size.width <= px(468.0));
    })
    .expect("run worst-case batch 3 drawers test");
}

#[gpui_kit::test]
async fn stage2_live_intake_add_key_unmatched_prefill_inline_form_and_priority_persistence(
    cx: &mut gpui_kit::TestAppContext,
) {
    use crate::hub::Request as HubRequest;
    use crate::session::{Command, Update};
    use tokio::sync::mpsc::unbounded_channel;
    use zenpie_api::UpdatePoolKeyRequest;

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_models_keys(cx);
    });

    let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
    let (upd_tx, upd_rx) = unbounded_channel::<Update>();
    let store = cx.new(|cx| DesktopStore::from_live_channel(NavTab::Models, cmd_tx, upd_rx, cx));

    upd_tx
        .send(Update::KeyPools(vec![
            PoolStatus {
                plugin: "provider-std".into(),
                pool: "anthropic".into(),
                strategy: "failover".into(),
                keys: vec![
                    PoolKeyStatus {
                        id: 1,
                        label: "Primary".into(),
                        masked: "sk-a••••1111".into(),
                        health: "healthy".into(),
                        cooldown_secs: None,
                        weight: 1,
                        priority: 0,
                    },
                    PoolKeyStatus {
                        id: 2,
                        label: "Backup".into(),
                        masked: "sk-a••••2222".into(),
                        health: "healthy".into(),
                        cooldown_secs: None,
                        weight: 1,
                        priority: 1,
                    },
                ],
            },
            PoolStatus {
                plugin: "provider-std".into(),
                pool: "openai".into(),
                strategy: "failover".into(),
                keys: Vec::new(),
            },
        ]))
        .expect("send live keypools");
    cx.run_until_parked();

    let store_clone = store.clone();
    let (handle, view) = cx
        .update(|cx| {
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(1280.0), px(800.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
            )
        })
        .await
        .expect("open live models window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 1. Live 模式输入条命中已知前缀 -> 真实派发 HubRequest::AddPoolKey 到 zenpied
        view.update(cx, |v, cx| {
            v.intake_input.update(cx, |input, cx| {
                input.set_value("sk-ant-api03-livekey8899", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("models-intake-submit-wrap", cx);
        assert!(matches!(
            cmd_rx.try_recv().expect("AddPoolKey cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(
                    **request,
                    HubRequest::AddPoolKey {
                        ref plugin,
                        ref pool,
                        ref req,
                    } if plugin == "provider-std"
                        && pool == "anthropic"
                        && req.secret == "sk-ant-api03-livekey8899"
                )
        ));
        assert_eq!(
            store.read(cx).model().models_drawer_pool.as_deref(),
            Some("anthropic")
        );

        // 等待抽屉进场停稳，验证 Live 优先级上移真实派发 UpdatePoolKey { priority: Some(..), .. }
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        window.click("models-key-up-2", cx);
        let mut saw_prio_zero = false;
        let mut saw_prio_one = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            if let Command::HubRequest { request, .. } = cmd
                && let HubRequest::UpdatePoolKey {
                    key_id,
                    req:
                        UpdatePoolKeyRequest {
                            priority: Some(p), ..
                        },
                    ..
                } = *request
            {
                if key_id == 2 && p == 0 {
                    saw_prio_zero = true;
                }
                if key_id == 1 && p == 1 {
                    saw_prio_one = true;
                }
            }
        }
        assert!(
            saw_prio_zero && saw_prio_one,
            "上移应持久化交换两把密钥的 priority"
        );

        // 2. 抽屉内点击 `+ 添加密钥` 展开行内表单并写入密钥
        window.click("models-drawer-add-key-toggle-wrap", cx);
        window.render_frame(cx);
        assert!(view.read(cx).add_key_open);
        view.update(cx, |v, cx| {
            v.add_key_secret_input.update(cx, |input, cx| {
                input.set_value("sk-ant-inline-3344", window, cx);
            });
            v.add_key_label_input.update(cx, |input, cx| {
                input.set_value("行内新增 Key", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("models-add-key-submit-wrap", cx);
        assert!(matches!(
            cmd_rx.try_recv().expect("inline AddPoolKey cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(
                    **request,
                    HubRequest::AddPoolKey { ref pool, ref req, .. }
                        if pool == "anthropic"
                            && req.label == "行内新增 Key"
                            && req.secret == "sk-ant-inline-3344"
                )
        ));
        assert!(!view.read(cx).add_key_open);

        // 3. 未命中已知前缀的密钥 -> 绝不丢失明文，自动预填至抽屉表单并允许切换目标供应商后提交
        view.update(cx, |v, cx| {
            v.intake_input.update(cx, |input, cx| {
                input.set_value("opaque-custom-secret-7788", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("models-intake-submit-wrap", cx);
        window.render_frame(cx);
        assert!(view.read(cx).add_key_open);
        assert!(view.read(cx).add_key_from_unmatched_intake);
        assert_eq!(
            view.read(cx).add_key_secret_input.read(cx).value().as_ref(),
            "opaque-custom-secret-7788"
        );
        window.click("models-add-key-pick-openai", cx);
        window.render_frame(cx);
        assert_eq!(
            view.read(cx).add_key_secret_input.read(cx).value().as_ref(),
            "opaque-custom-secret-7788",
            "切换目标供应商不得丢失已粘贴明文"
        );
        window.click("models-add-key-submit-wrap", cx);
        assert!(matches!(
            cmd_rx.try_recv().expect("unmatched picked AddPoolKey cmd"),
            Command::HubRequest { ref request, .. }
                if matches!(
                    **request,
                    HubRequest::AddPoolKey { ref pool, ref req, .. }
                        if pool == "openai" && req.secret == "opaque-custom-secret-7788"
                )
        ));
    })
    .expect("run live intake/inline/priority test");
}

#[gpui_kit::test]
async fn stage2_dual_entry_loop_a_b_diff_cta_virtualization_and_keyboard_a11y(
    cx: &mut gpui_kit::TestAppContext,
) {
    use zenpie_api::{ProviderModelItem, ProviderModelsEntry};

    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_models_keys(cx);
    });

    let mut ds = DemoDataset::for_mode(DemoMode::Normal);
    // 为 anthropic 注入 200 个模型以校验抽屉「模型可见性」uniform_list 虚拟化
    if let Some(entry) = ds
        .provider_models
        .providers
        .iter_mut()
        .find(|p| p.provider_id == "anthropic")
    {
        for i in 0..200usize {
            entry.models.push(ProviderModelItem {
                id: format!("claude-virtual-model-{i:03}"),
                name: format!("Claude Virtual {i:03}"),
                owned_by: Some("anthropic".into()),
                protocols: vec!["anthropic".into()],
                enabled: i % 2 == 0,
                ..ProviderModelItem::default()
            });
        }
        entry.enabled_count = entry.models.iter().filter(|m| m.enabled).count();
    } else {
        ds.provider_models
            .providers
            .push(ProviderModelsEntry::default());
    }

    let store = cx.new(|cx| DesktopStore::from_demo_dataset(ds, NavTab::Models, cx));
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
        .expect("open stage2 dual-entry window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);

        // 记录 pending == 0 时策略分段的 X 坐标，确保待写入按钮显隐 0.0px 偏移
        let strategy_x_before = window.find("models-global-strategy").bounds().origin.x;
        assert!(
            window
                .try_find("models-page-head-preview-diff-wrap")
                .is_none()
        );

        // 1. Loop A：从工作台带来源 Agent (claude) 跳入模型页 -> 自动聚焦 44px 输入条
        store.update(cx, |s, cx| {
            s.jump_to_intake_for_agent("claude", NavTab::Models, cx);
        });
        window.render_frame(cx);
        assert!(
            view.read(cx)
                .intake_input
                .read(cx)
                .focus_handle(cx)
                .is_focused(window),
            "jump_to_intake_for_agent 应自动聚焦模型页 44px 输入条"
        );

        // 粘贴 MiniMax 密钥 -> 真实入池并自动绑定至来源 Agent (claude)，清空 intake_origin_agent，页头亮起「待写入 1 处 · 预览 Diff」
        view.update(cx, |v, cx| {
            v.intake_input.update(cx, |input, cx| {
                input.set_value("mm-cn-autokey5566", window, cx);
            });
        });
        window.render_frame(cx);
        window.click("models-intake-submit-wrap", cx);
        window.render_frame(cx);

        assert_eq!(store.read(cx).model().intake_origin_agent(), None);
        assert_eq!(store.read(cx).model().total_pending_write_count(), 1);
        assert!(
            window
                .try_find("models-page-head-preview-diff-wrap")
                .is_none(),
            "模型页页头不再重复渲染局部预览 Diff 按钮，统一收拢至全局暂存条"
        );

        // 验证右侧策略分段在待写入变化前后 0.0px 偏移
        let strategy_x_after = window.find("models-global-strategy").bounds().origin.x;
        assert_eq!(
            strategy_x_before, strategy_x_after,
            "待写入状态变化不得引发页头控件水平偏移"
        );

        // 验证可交互 AgentStrip 芯片已将 minimax-cn 上的 claude 标记为 PendingWrite
        let minimax_chips = pool_interactive_agent_chips(store.read(cx).model(), "minimax-cn");
        assert!(
            minimax_chips
                .iter()
                .any(|c| c.id.as_ref() == "claude" && c.state == AgentChipState::PendingWrite)
        );
        assert!(!minimax_chips.iter().any(|c| c.id.as_ref() == "dsh"));

        // 验证全局暂存汇总感知本次变更，调用统一待同步入口一步打开 SyncDiffModal
        assert!(!store.read(cx).model().dirty_agents_summary().is_empty());
        store.update(cx, |s, cx| s.open_pending_sync_diff(None, cx));
        window.render_frame(cx);
        assert!(store.read(cx).model().sync_diff_modal.is_some());
        store.update(cx, |s, cx| s.close_sync_diff_modal(cx));

        // 2. Loop B：`⌘K` 粘贴直通载荷在 ModelsView::render 中自动填入并提交入池
        let ant_keys_before = store
            .read(cx)
            .model()
            .find_pool("anthropic")
            .expect("anthropic")
            .keys
            .len();
        store.update(cx, |s, cx| {
            s.queue_paste_payload("sk-ant-api03-cmdkpaste4455".into(), NavTab::Models, cx);
        });
        window.render_frame(cx);
        assert_eq!(store.read(cx).model().queued_paste_payload(), None);
        assert_eq!(
            store
                .read(cx)
                .model()
                .find_pool("anthropic")
                .expect("anthropic")
                .keys
                .len(),
            ant_keys_before + 1
        );

        // 3. 200+ 模型可见性 uniform_list 虚拟化验证：首屏行挂载，尾部第 199 项未挂载
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        assert!(
            window
                .try_find("models-visibility-row-anthropic:claude-sonnet-4-6")
                .is_some()
        );
        assert!(
            window
                .try_find("models-visibility-row-anthropic:claude-virtual-model-199")
                .is_none(),
            "200+ 模型可见性列表经 uniform_list 虚拟化后首屏不应挂载第 199 项"
        );

        // 键盘无障碍验证：通过真实 Tab 键序抵达可见性行并按 Space 切换启用态
        let enabled_before = store
            .read(cx)
            .model()
            .provider_models()
            .providers
            .iter()
            .find(|p| p.provider_id == "anthropic")
            .and_then(|e| e.models.iter().find(|m| m.id == "claude-sonnet-4-6"))
            .expect("claude-sonnet-4-6")
            .enabled;
        let root_fh = view.read(cx).focus_handle(cx);
        window.focus(&root_fh, cx);
        let mut reached_vis_row = false;
        for _ in 0..80 {
            window.press("tab", cx);
            if window
                .find("models-visibility-row-anthropic:claude-sonnet-4-6")
                .focused()
                == Some(true)
            {
                reached_vis_row = true;
                break;
            }
        }
        assert!(
            reached_vis_row,
            "模型可见性行必须位于真实键盘 Tab 链上（tab_stop(true)）"
        );
        window.press("space", cx);
        let enabled_after = store
            .read(cx)
            .model()
            .provider_models()
            .providers
            .iter()
            .find(|p| p.provider_id == "anthropic")
            .and_then(|e| e.models.iter().find(|m| m.id == "claude-sonnet-4-6"))
            .expect("claude-sonnet-4-6")
            .enabled;
        assert_ne!(enabled_before, enabled_after, "Space 键应切换模型可见性");

        // 4. 高级路由目标芯片键盘无障碍：从默认路由输入框按 Tab 抵达芯片，按 Enter 填入全局默认路由
        window.click("models-open-advanced-routing-wrap", cx);
        cx.background_executor()
            .advance_clock(Duration::from_millis(300));
        window.render_frame(cx);
        let target_model = store
            .read(cx)
            .model()
            .available_route_targets()
            .into_iter()
            .next()
            .expect("至少存在一个可选路由目标");
        view.update(cx, |v, cx| {
            v.adv_default_route_input
                .update(cx, |input, cx| input.set_value("", window, cx));
        });
        let default_input_fh = view
            .read(cx)
            .adv_default_route_input
            .read(cx)
            .focus_handle(cx);
        window.focus(&default_input_fh, cx);
        let chip_id = SharedString::from(format!("models-adv-default-pick-{target_model}"));
        let mut reached_chip = false;
        for _ in 0..10 {
            window.press("tab", cx);
            if window.find(chip_id.clone()).focused() == Some(true) {
                reached_chip = true;
                break;
            }
        }
        assert!(
            reached_chip,
            "高级路由目标芯片必须位于真实键盘 Tab 链上（tab_stop(true)）"
        );
        window.press("enter", cx);
        assert_eq!(
            view.read(cx)
                .adv_default_route_input
                .read(cx)
                .value()
                .as_ref(),
            target_model.as_str()
        );
    })
    .expect("run stage2 dual-entry, virtualization & a11y test");
}
