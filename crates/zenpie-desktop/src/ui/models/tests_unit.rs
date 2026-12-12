//! 模型页纯领域投影单元测试与 960x640 / WorstCase / 空集 / 虚拟化无头渲染测试。

use std::collections::{BTreeMap, BTreeSet};

use gpui_kit::test::TestWindowExt as _;
use gpui_kit::{AppContext as _, Bounds, ScrollStrategy, WindowBounds, WindowOptions, px, size};
use zenpie_api::{PoolKeyStatus, PoolStatus};

use crate::demo::{DemoDataset, DemoMode, WORST_CASE_LONG_MODEL_ID};
use crate::theme::{apply_theme, register_fonts};
use crate::tokens::{MotionTokens, ThemeMode};
use crate::ui::components::{AgentChipState, KeySegmentState};
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore, QUOTA_WARN_REMAINING_PCT};

use super::list_row::{QUOTA_VERNIER_COMPACT_TICKS, QUOTA_VERNIER_TICKS};
use super::quota::{format_latency_compact, format_request_count};
use super::*;

#[test]
fn aggregate_key_counts_rate_limit_and_protocol_summary_cover_all_datasets() {
    let mut normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
    // 平静基线：默认零 429 限流、8/9 密钥可用
    assert_eq!(aggregate_key_counts(&normal), (8, 9));
    assert!(!has_any_rate_limited_key(&normal));
    assert_eq!(normal.active_pools().len(), 3);
    assert_eq!(normal.keypools().len(), 4);
    assert_eq!(
        protocol_engine_summary(normal.protocol_status()).as_ref(),
        "内置 4 协议"
    );
    assert!(
        aggregate_first_token_latency_ms(&normal, &BTreeMap::new(), &BTreeSet::new()).is_some()
    );

    // 按需触发演示 429 限流模拟后再恢复，验证冷静基线与限流态双向切换
    assert!(normal.toggle_demo_429_simulation());
    assert_eq!(aggregate_key_counts(&normal), (7, 9));
    assert!(has_any_rate_limited_key(&normal));
    assert!(normal.toggle_demo_429_simulation());
    assert_eq!(aggregate_key_counts(&normal), (8, 9));
    assert!(!has_any_rate_limited_key(&normal));

    // WorstCase 极限压测数据集仍完整覆盖限流与退化状态
    let worst = DesktopModel::from_demo(DemoMode::WorstCase, NavTab::Models);
    assert!(has_any_rate_limited_key(&worst));

    let mut external_proto = normal.protocol_status().clone();
    external_proto.active_plugin = Some("protocol-acme-custom".to_string());
    assert_eq!(
        protocol_engine_summary(&external_proto).as_ref(),
        "外部插件 protocol-acme-custom"
    );
    assert!(!protocol_engine_summary(&external_proto).contains('·'));

    let empty = DesktopModel::from_demo_dataset(DemoDataset::empty(), NavTab::Models);
    assert_eq!(aggregate_key_counts(&empty), (0, 0));
    assert!(!has_any_rate_limited_key(&empty));
    assert_eq!(
        protocol_engine_summary(empty.protocol_status()).as_ref(),
        "内置 4 协议"
    );

    let single = DesktopModel::from_demo_dataset(DemoDataset::single_item(), NavTab::Models);
    assert_eq!(aggregate_key_counts(&single), (1, 1));
}

#[test]
fn derive_pool_quota_handles_normal_low_overlimit_and_unsupported() {
    let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

    // 平静基线：ZenMux 5 小时窗口剩余 66%、本月窗口剩余 58%，均为健康充裕态（>= 45%）
    let zenmux = normal
        .find_pool("zenmux-builder")
        .expect("normal 数据集应含 zenmux-builder");
    match derive_pool_quota(&normal, zenmux) {
        PoolQuotaDisplay::Ok {
            remaining_pct,
            is_low,
            is_over_limit,
            readout,
            ..
        } => {
            assert!(remaining_pct >= QUOTA_WARN_REMAINING_PCT);
            assert!((remaining_pct - 58.0).abs() < 0.1);
            assert!(!is_low);
            assert!(!is_over_limit);
            assert_eq!(readout, "58%");
            assert!(!readout.contains('·'));
        }
        other => panic!("期望 zenmux-builder 健康充裕配额 Ok，实际得到：{other:?}"),
    }

    // 低配额边界（< 45%）仍正确标为 is_low
    let mut low_ds = DemoDataset::for_mode(DemoMode::Normal);
    if let Some(entry) = low_ds
        .provider_quotas
        .entries
        .iter_mut()
        .find(|e| e.provider_id == "zenmux-builder")
        && let Some(quota) = entry.quota.as_mut()
        && let Some(win) = quota.windows.first_mut()
    {
        win.usage_percent = Some(68.0);
    }
    let low_model = DesktopModel::from_demo_dataset(low_ds, NavTab::Models);
    let low_zenmux = low_model
        .find_pool("zenmux-builder")
        .expect("low 数据集应含 zenmux-builder");
    match derive_pool_quota(&low_model, low_zenmux) {
        PoolQuotaDisplay::Ok {
            remaining_pct,
            is_low,
            is_over_limit,
            readout,
            ..
        } => {
            assert!((remaining_pct - 32.0).abs() < 0.1);
            assert!(is_low);
            assert!(!is_over_limit);
            assert_eq!(readout, "32%");
        }
        other => panic!("期望低配额场景 Ok，实际得到：{other:?}"),
    }

    let openai = normal
        .find_pool("openai")
        .expect("normal 数据集应含 openai");
    match derive_pool_quota(&normal, openai) {
        PoolQuotaDisplay::Ok {
            remaining_pct,
            is_low,
            balance_display,
            ..
        } => {
            assert!(remaining_pct > 70.0);
            assert!(!is_low);
            assert_eq!(balance_display.as_deref(), Some("$78.40"));
        }
        other => panic!("期望 openai 正常配额 Ok，实际得到：{other:?}"),
    }

    let anthropic = normal
        .find_pool("anthropic")
        .expect("normal 数据集应含 anthropic");
    assert!(matches!(
        derive_pool_quota(&normal, anthropic),
        PoolQuotaDisplay::Unsupported(_)
    ));
    assert_eq!(pool_host(&normal, anthropic), "api.anthropic.com");
    assert_eq!(
        pool_protocol_label(&normal, anthropic),
        "Anthropic Messages"
    );

    let worst = DesktopModel::from_demo(DemoMode::WorstCase, NavTab::Models);
    let enterprise = worst
        .find_pool("enterprise-primary")
        .expect("worst_case 应含 enterprise-primary");
    match derive_pool_quota(&worst, enterprise) {
        PoolQuotaDisplay::Ok {
            remaining_pct,
            is_low,
            is_over_limit,
            readout,
            ..
        } => {
            assert_eq!(remaining_pct, 0.0);
            assert!(is_low);
            assert!(is_over_limit);
            assert_eq!(readout, "已用 142%（超限）");
        }
        other => panic!("期望 enterprise-primary 超限 Ok，实际得到：{other:?}"),
    }

    let empty_pool = worst
        .find_pool("unconfigured-empty-pool")
        .expect("worst_case 应含 unconfigured-empty-pool");
    assert!(matches!(
        derive_pool_quota(&worst, empty_pool),
        PoolQuotaDisplay::Unconfigured(_)
    ));
}

#[test]
fn pool_row_column_budget_fits_960px_and_1400px_without_overflow() {
    let narrow = PoolRowColumnBudget::for_viewport(960.0);
    assert!(
        narrow.total_row_width_px() <= 960.0,
        "960px 最小窗口总行宽应 <= 960px，实际为 {}",
        narrow.total_row_width_px()
    );
    assert_eq!(narrow.quota_col_px, 148.0);
    assert_eq!(narrow.vernier_ticks, QUOTA_VERNIER_COMPACT_TICKS);
    assert!(narrow.compact_models_count);

    let wide = PoolRowColumnBudget::for_viewport(1400.0);
    assert!(wide.total_row_width_px() <= 1400.0);
    assert_eq!(wide.vernier_ticks, QUOTA_VERNIER_TICKS);
    assert!(!wide.compact_models_count);

    // 验证去噪模型预览与窄列计数降级
    let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
    let anthropic = normal.find_pool("anthropic").expect("anthropic 池应存在");
    let (wide_preview, wide_tip) = pool_models_preview_for_budget(&normal, anthropic, false);
    assert_eq!(wide_preview, "opus-4-6  sonnet-4-6");
    assert_eq!(
        wide_tip.as_deref(),
        Some("claude-opus-4-6, claude-sonnet-4-6")
    );

    let (narrow_preview, narrow_tip) = pool_models_preview_for_budget(&normal, anthropic, true);
    assert_eq!(narrow_preview, "2 模型");
    assert_eq!(
        narrow_tip.as_deref(),
        Some("claude-opus-4-6, claude-sonnet-4-6")
    );

    // 验证紧凑延迟、限流冷却时长与大请求数格式化永不截断
    assert_eq!(format_latency_compact(340), "340ms");
    assert_eq!(format_latency_compact(12_500), "12.5s");
    assert_eq!(format_request_count(9_999_999), "10.0M 次");
    assert_eq!(
        key_segment_cue(KeySegmentState::RateLimited, Some(45))
            .0
            .as_ref(),
        "429 限流 45s"
    );
    assert_eq!(
        key_segment_cue(KeySegmentState::RateLimited, Some(60))
            .0
            .as_ref(),
        "429 限流 1m"
    );
    assert_eq!(
        key_segment_cue(KeySegmentState::RateLimited, Some(95))
            .0
            .as_ref(),
        "429 限流 1m35s"
    );
    assert_eq!(
        key_segment_cue(KeySegmentState::RateLimited, Some(3600))
            .0
            .as_ref(),
        "429 限流 1h"
    );
    assert_eq!(
        key_segment_cue(KeySegmentState::RateLimited, Some(5400))
            .0
            .as_ref(),
        "429 限流 1h30m"
    );
    assert_eq!(
        key_segment_cue(KeySegmentState::RateLimited, None)
            .0
            .as_ref(),
        "429 限流"
    );
}

#[test]
fn filter_pools_routed_only_agent_chips_routes_and_intake_parser_work() {
    let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

    // 筛选模型 ID（大小写不敏感）
    let by_model = filter_pools(&normal, "GPT-5.4");
    assert_eq!(by_model.len(), 1);
    assert_eq!(by_model[0].pool, "openai");

    // 筛选 host
    let by_host = filter_pools(&normal, "api.anthropic.com");
    assert_eq!(by_host.len(), 1);
    assert_eq!(by_host[0].pool, "anthropic");

    // 筛选策略中文名
    let by_strategy = filter_pools(&normal, "均衡轮询");
    assert_eq!(by_strategy.len(), 1);
    assert_eq!(by_strategy[0].pool, "openai");

    // 无匹配返回空列表
    assert!(filter_pools(&normal, "non-existent-provider-xyz").is_empty());

    // Routed-only AgentStrip：仅包含真正路由至此池的已接管 Agent，且全部带单色 SVG icon_path
    let anthropic_chips = pool_routed_agent_chips(&normal, "anthropic");
    assert!(!anthropic_chips.is_empty());
    assert!(!anthropic_chips.iter().any(|c| c.id.as_ref() == "dsh"));
    assert!(
        anthropic_chips
            .iter()
            .all(|c| c.state == AgentChipState::Assigned && c.icon_path.is_some())
    );

    // 未使用的 minimax-cn 返回空列表（行内渲染纯文本「未使用」）
    assert!(!normal.is_pool_used("minimax-cn"));
    assert!(pool_routed_agent_chips(&normal, "minimax-cn").is_empty());

    // 路由到这里：至少包含模型与备用信息
    let anthropic_routes = pool_routed_routes(&normal, "anthropic");
    assert!(!anthropic_routes.is_empty());
    let impact = build_remove_provider_impact(&anthropic_routes);
    assert!(!impact.is_empty());

    // 44px 页面内输入条解析（脱敏且识别供应商）
    let parsed = parse_intake_input("ANTHROPIC_API_KEY=sk-ant-api03-secretvalue9f2a")
        .expect("应成功解析 .env 片段");
    assert_eq!(parsed.provider_hint.as_deref(), Some("anthropic"));
    assert!(!parsed.masked_key.contains("secretvalue"));
    assert!(parsed.masked_key.ends_with("9f2a"));

    assert!(parse_intake_input("   ").is_none());

    // 事件褪色曲线校验
    let motion = MotionTokens::new();
    let light = crate::tokens::ColorTokens::light();
    let at_start = blend_event_lit_color(light.ink_2, light.live_fg, 1.0, &motion, false);
    let at_end = blend_event_lit_color(light.ink_2, light.live_fg, 0.0, &motion, false);
    let reduced = blend_event_lit_color(light.ink_2, light.live_fg, 0.8, &motion, true);
    assert_eq!(at_start, light.live_fg);
    assert_eq!(at_end, light.ink_2);
    assert_eq!(reduced, light.ink_2);
}

#[test]
fn parse_context_cap_input_handles_empty_plain_k_m_and_invalid_values() {
    assert_eq!(parse_context_cap_input(""), Ok(None));
    assert_eq!(parse_context_cap_input("   "), Ok(None));
    assert_eq!(parse_context_cap_input("524288"), Ok(Some(524_288)));
    assert_eq!(parse_context_cap_input("200K"), Ok(Some(200_000)));
    assert_eq!(parse_context_cap_input("1m"), Ok(Some(1_000_000)));
    assert!(parse_context_cap_input("0").is_err());
    assert!(parse_context_cap_input("-100").is_err());
    assert!(parse_context_cap_input("abc").is_err());
}

#[gpui_kit::test]
async fn models_view_renders_normal_worst_case_empty_and_960x640(
    cx: &mut gpui_kit::TestAppContext,
) {
    cx.update(|cx| {
        gpui_kit::init(cx);
        register_fonts(cx);
        apply_theme(ThemeMode::Light, cx);
        bind_models_keys(cx);
    });

    // 1. 960x640 最小窗口 + Normal 数据集 + 浅/深双主题 + 抽屉打开
    let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
    let store_clone = store.clone();
    let (handle, view) = cx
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
        .expect("open 960x640 normal models window");

    cx.update_window(handle, |_, window, cx| {
        window.render_frame(cx);
        // 抽屉关闭时不应存在误高亮的默认选中行（F3 / P1-1）
        assert!(!view.read(cx).is_drawer_open(cx));
        assert_eq!(view.read(cx).selected_pool(), None);
        assert!(window.try_find("models-intake-submit-wrap").is_some());
        assert!(window.try_find("models-global-strategy").is_some());
        assert!(window.try_find("models-row-anthropic").is_some());
        assert!(window.try_find("models-row-zenmux-builder").is_some());
        assert!(window.try_find("models-row-minimax-cn").is_some());
        // 960px 最小窗口下每行宽度严格不溢出 960px 且统一 56px 行高
        let row_bounds = window.find("models-row-anthropic").bounds();
        assert!(row_bounds.size.width <= px(960.0));
        assert!((f32::from(row_bounds.size.height) - 56.0).abs() < 1.0);

        // 每池 VernierSpring 已按真实配额初始化
        assert!(view.read(cx).quota_spring("zenmux-builder").is_some());
        assert!(view.read(cx).quota_spring("openai").is_some());

        // 切深色主题并打开抽屉，验证 960x640 下无 panic 且抽屉正确渲染
        apply_theme(ThemeMode::Dark, cx);
        store.update(cx, |s, cx| s.open_pool_in_models("zenmux-builder", cx));
        window.render_frame(cx);
        assert!(view.read(cx).is_drawer_open(cx));
        let drawer = window.find("models-drawer-host");
        assert!(drawer.visible());
        assert!(drawer.bounds().size.width >= px(360.0));
        assert!(drawer.bounds().size.width <= px(468.0));
        assert!(window.try_find("models-drawer-probe-wrap").is_some());
        assert!(
            window
                .try_find("models-drawer-remove-provider-wrap")
                .is_some()
        );
    })
    .expect("update 960x640 normal window");

    // 2. WorstCase 极限压测数据集（16 把 Key 截断为 8 + +8、120+ 字符模型 ID、142% 超限配额、空池）
    let worst_store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Models, cx));
    let worst_clone = worst_store.clone();
    let (worst_handle, _worst_view) = cx
        .update(|cx| {
            apply_theme(ThemeMode::Light, cx);
            gpui_kit::open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                        Default::default(),
                        size(px(960.0), px(640.0)),
                    ))),
                    ..Default::default()
                },
                cx,
                move |window, cx| cx.new(|cx| ModelsView::new(worst_clone, window, cx)),
            )
        })
        .await
        .expect("open 960x640 worst-case models window");

    cx.update_window(worst_handle, |_, window, cx| {
        worst_store.update(cx, |s, cx| s.open_pool_in_models("enterprise-primary", cx));
        window.render_frame(cx);
        assert!(window.try_find("models-drawer-host").is_some());
        // 多协议 + 超限 WorstCase 下顶部两行分栏 meta_strip 高度恒定且绝不折行挤压
        let meta_bounds = window.find("models-drawer-meta-strip").bounds();
        assert!(
            meta_bounds.size.height < px(112.0),
            "meta_strip 不应异常折行，实际高度 {:?}",
            meta_bounds.size.height
        );
        // 首字延迟「测试连通」在第一行，配额「刷新」在第二行，纵向无重叠
        let probe_bounds = window.find("models-drawer-probe-wrap").bounds();
        let refresh_bounds = window.find("models-drawer-refresh-quotas-wrap").bounds();
        assert!(
            probe_bounds.bottom() <= refresh_bounds.top() + px(1.0),
            "测试连通 ({probe_bounds:?}) 不应与配额行 ({refresh_bounds:?}) 重叠"
        );
        assert!(
            worst_store
                .read(cx)
                .model()
                .provider_models()
                .providers
                .iter()
                .any(|p| p.models.iter().any(|m| m.id == WORST_CASE_LONG_MODEL_ID))
        );
        // 切换到空密钥池抽屉也能干净渲染
        worst_store.update(cx, |s, cx| {
            s.open_pool_in_models("unconfigured-empty-pool", cx)
        });
        window.render_frame(cx);
        assert!(window.try_find("models-drawer-host").is_some());
    })
    .expect("update worst-case window");

    // 3. 空数据集（0 个密钥池）
    let empty_store =
        cx.new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Models, cx));
    let empty_clone = empty_store.clone();
    let (empty_handle, _) = cx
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
                move |window, cx| cx.new(|cx| ModelsView::new(empty_clone, window, cx)),
            )
        })
        .await
        .expect("open empty dataset models window");

    cx.update_window(empty_handle, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("models-empty-refresh-wrap").is_some());
    })
    .expect("update empty dataset window");

    // 4. 虚拟化压力验证（60 个供应商行在 960x640 uniform_list 中只挂载可见窗口子集，不溢出且无 panic）
    let mut large_ds = DemoDataset::for_mode(DemoMode::Normal);
    for i in 0..60usize {
        large_ds.keypools.push(PoolStatus {
            plugin: "provider-std".into(),
            pool: format!("virtual-pool-{i:03}"),
            strategy: "failover".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: format!("Key {i}"),
                masked: format!("sk-v••••{i:04}"),
                health: "healthy".into(),
                cooldown_secs: None,
                weight: 1,
                priority: 0,
            }],
        });
    }
    let large_store = cx.new(|cx| DesktopStore::from_demo_dataset(large_ds, NavTab::Models, cx));
    let large_clone = large_store.clone();
    let (large_handle, large_view) = cx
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
                move |window, cx| cx.new(|cx| ModelsView::new(large_clone, window, cx)),
            )
        })
        .await
        .expect("open large virtualized models window");

    cx.update_window(large_handle, |_, window, cx| {
        window.render_frame(cx);
        // 首屏前几行可见，尾部第 59 行被 uniform_list 延迟虚拟化未挂载
        assert!(window.try_find("models-row-anthropic").is_some());
        assert!(window.try_find("models-row-virtual-pool-059").is_none());
        // 滚到底部后仅挂载底部可见行，首行被回收卸载
        large_view.update(cx, |v, cx| {
            v.pool_list_scroll_handle
                .scroll_to_item(63, ScrollStrategy::Bottom);
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("models-row-virtual-pool-059").is_some());
        assert!(window.try_find("models-row-anthropic").is_none());
    })
    .expect("update large virtualized window");
}
