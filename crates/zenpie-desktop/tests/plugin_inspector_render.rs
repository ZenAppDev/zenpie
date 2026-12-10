//! 无头 GPUI 视觉集成测试：双轴「已安装的插件 / 插件市场」与 7 分类切换、4 卡片核心组件状态栏、
//! 已弃用插件默认折叠、520px `Presence` 滑出式插件详情抽屉重绘复用、滚动保持、40 行表格截断与长中文自动换行。

use std::collections::BTreeMap;
use std::sync::Arc;

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::component::Root;
use gpui_kit::{
    AppContext, Modifiers, ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px,
};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use zenpie_api::{RegistryEntryInfo, RegistrySlot, SourceSyncInfo};
use zenpie_decl::{DeclNode, PluginUiDescribe};
use zenpie_desktop::plugins::{
    CatalogPluginRow, ExclusiveSlotRow, InstalledPluginRow, LocalPluginsSnapshot,
    PluginDetailSnapshot, PluginDispatchedEvent, PluginDrawerRequest, PluginDrawerResponse,
    PluginHost, PluginSessionTap, RemoteCatalogSnapshot,
};
use zenpie_desktop::shell::{PageId, PluginCategory, PluginSection};
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
}

fn scroll(cx: &mut VisualTestContext, x: f32, y: f32, dy: f32) {
    cx.simulate_event(ScrollEvent {
        position: point(px(x), px(y)),
        delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
        ..Default::default()
    });
    draw(cx);
}

fn click_bounds(cx: &mut VisualTestContext, selector: &'static str) {
    let bounds = cx
        .debug_bounds(selector)
        .unwrap_or_else(|| panic!("missing debug_bounds for `{selector}`"));
    let center = point(
        bounds.origin.x + bounds.size.width / 2.0,
        bounds.origin.y + bounds.size.height / 2.0,
    );
    cx.simulate_click(center, Modifiers::none());
    draw(cx);
    cx.run_until_parked();
}

fn sample_installed(id: &str, name: &str, slot: &str) -> InstalledPluginRow {
    let slots = vec![slot.to_string()];
    InstalledPluginRow {
        id: id.into(),
        name: name.into(),
        version: "1.0.0".into(),
        kind: "wasm".into(),
        host: PluginHost::for_slots(&slots),
        slots,
        source: "official".into(),
        enabled: true,
        active: true,
        state_label: "已激活".into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: Value::Null,
    }
}

fn sample_catalog(
    id: &str,
    name: &str,
    slot: &str,
    ver: &str,
    new_in_registry: bool,
    deprecated: Option<Value>,
) -> CatalogPluginRow {
    CatalogPluginRow {
        source_id: "official".into(),
        entry: RegistryEntryInfo {
            id: id.into(),
            name: name.into(),
            description: format!("{name} 平实功能简介，帮助用户判断安装用途。"),
            path: format!("plugins/{id}"),
            version: ver.into(),
            tag: format!("{id}-v{ver}"),
            abi_version: "1.0".into(),
            kind: "wasm".into(),
            targets: vec!["*".into()],
            slots: vec![RegistrySlot {
                slot: slot.into(),
                cardinality: "multi".into(),
            }],
            download_url: format!("https://example.com/{id}.zenpie-plugin"),
            sha256: "0".repeat(64),
            published_at: "2026-12-10T00:00:00Z".into(),
            deprecated,
            ..RegistryEntryInfo::default()
        },
        host: PluginHost::for_slots(&[slot.to_string()]),
        installed: false,
        new_in_registry,
        incompatible: None,
    }
}

fn next_drawer_action(
    tap: &mut PluginSessionTap,
) -> (
    PluginDrawerRequest,
    oneshot::Sender<Result<PluginDrawerResponse, String>>,
) {
    while let Some(ev) = tap.try_recv() {
        if let PluginDispatchedEvent::DrawerAction { request, reply } = ev {
            return (request, reply);
        }
    }
    panic!("expected PluginDispatchedEvent::DrawerAction in PluginSessionTap");
}

fn detail_reply(id: &str, settings: Value) -> Result<PluginDrawerResponse, String> {
    Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
        id: id.into(),
        host: PluginHost::Gateway,
        module: "default".into(),
        granted_hosts: Vec::new(),
        settings,
    }))
}

fn route_table_describe(rows: usize) -> PluginUiDescribe {
    let table_rows = (0..rows)
        .map(|idx| {
            vec![
                format!("glm-{idx:02}"),
                "故障转移".into(),
                "provider-std/zhipu:glm-4.5 → provider-zenmux/zenmux:glm-4.5".into(),
                "禁止（默认）".into(),
            ]
        })
        .collect();
    PluginUiDescribe {
        nodes: vec![DeclNode::Section {
            title: "路由组".into(),
            children: vec![DeclNode::Table {
                columns: vec![
                    "模型别名".into(),
                    "策略".into(),
                    "候选路线".into(),
                    "跨安全域回退".into(),
                ],
                rows: table_rows,
            }],
        }],
        ..Default::default()
    }
}

fn init_headless_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx);
    });
}

#[test]
fn visual_plugins_two_axis_section_and_seven_category_switching() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut app_cx = TestAppContext::build(dispatcher.clone(), None);
            init_headless_app(&mut app_cx);

            let shell = app_cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
            let _tap = shell.update(&mut app_cx, |s, cx| s.connect_plugin_test_tap(cx));
            let shell_for_root = shell.clone();
            let (_root, cx) =
                app_cx.add_window_view(move |window, cx| Root::new(shell_for_root, window, cx));

            let mut descriptions = BTreeMap::new();
            descriptions.insert("mcp-hub".into(), "内置 MCP 工具与网页搜索能力。".into());
            descriptions.insert("router-core".into(), "多供应商备用路线与智能选路。".into());
            descriptions.insert("provider-glm".into(), "接入智谱 GLM 系列模型。".into());

            let local = LocalPluginsSnapshot {
                installed: vec![
                    sample_installed("mcp-hub", "MCP 工具", "mcp"),
                    sample_installed("router-core", "智能路由", "router"),
                    sample_installed("provider-glm", "智谱 GLM", "provider"),
                    sample_installed("agent-claude", "Claude Code", "agent"),
                    sample_installed("middleware-redact", "敏感信息保护", "middleware"),
                    sample_installed("observer-usage", "本地用量记录", "observer"),
                ],
                exclusive_slots: vec![
                    ExclusiveSlotRow {
                        slot: "mcp".into(),
                        host: PluginHost::Gateway,
                        active_id: Some("mcp-hub".into()),
                        candidates: vec!["mcp-hub".into()],
                    },
                    ExclusiveSlotRow {
                        slot: "skills".into(),
                        host: PluginHost::Local,
                        active_id: None,
                        candidates: Vec::new(),
                    },
                    ExclusiveSlotRow {
                        slot: "router".into(),
                        host: PluginHost::Gateway,
                        active_id: Some("router-core".into()),
                        candidates: vec!["router-core".into()],
                    },
                    ExclusiveSlotRow {
                        slot: "protocol".into(),
                        host: PluginHost::Gateway,
                        active_id: None,
                        candidates: Vec::new(),
                    },
                ],
                update_count: 0,
                diagnostics: BTreeMap::new(),
                descriptions,
            };
            let remote = RemoteCatalogSnapshot {
                catalog: vec![
                    sample_catalog("mcp-hub", "MCP 工具", "mcp", "1.0.0", false, None),
                    sample_catalog("provider-glm", "智谱 GLM", "provider", "1.1.0", false, None),
                    sample_catalog("provider-zenmux", "ZenMux", "provider", "1.0.0", true, None),
                    sample_catalog("agent-claude", "Claude Code", "agent", "1.0.0", false, None),
                    sample_catalog(
                        "protocol-hub",
                        "旧版协议转换",
                        "protocol",
                        "0.9.0",
                        false,
                        Some(json!({"replacement": "protocol-bridge"})),
                    ),
                ],
                new_count: 1,
                last_synced_at: Some(1_700_000_000),
                stale: false,
                sources: vec![SourceSyncInfo {
                    source: "official".into(),
                    outcome: "updated".into(),
                    ..SourceSyncInfo::default()
                }],
            };

            shell.update(cx, |s, cx| {
                s.seed_plugin_test_state(local, Some(remote), cx)
            });
            draw(cx);

            assert!(cx.debug_bounds("plugins-header-row1").is_some());
            assert!(cx.debug_bounds("plugins-header-row2").is_some());
            assert!(cx.debug_bounds("plugins-installed-section").is_some());
            assert!(cx.debug_bounds("plugins-marketplace-section").is_none());
            assert!(
                cx.debug_bounds("installed-plugin-row-provider-glm")
                    .is_some()
            );

            // Cycle all 7 categories on Installed
            for &cat in PluginCategory::ALL {
                shell.update(cx, |s, cx| s.set_plugin_category(cat, cx));
                draw(cx);
                assert_eq!(
                    shell.read_with(cx, |s, _| s.installed_plugin_category()),
                    cat
                );

                if cat == PluginCategory::Core {
                    assert!(cx.debug_bounds("plugins-core-status-strip").is_some());
                    for sel in [
                        "core-slot-card-mcp",
                        "core-slot-card-skills",
                        "core-slot-card-router",
                        "core-slot-card-protocol",
                    ] {
                        assert!(
                            cx.debug_bounds(sel).is_some(),
                            "Core category must render 4-card core status strip card `{sel}`"
                        );
                    }
                }
                if cat == PluginCategory::Tools {
                    assert!(
                        cx.debug_bounds("installed-plugin-row-mcp-hub").is_none(),
                        "Tools category with 0 installed items must render empty state without MCP rows"
                    );
                }
            }

            // Switch primary section: Installed -> Marketplace
            shell.update(cx, |s, cx| {
                s.open_plugins(PluginSection::Marketplace, PluginCategory::All, cx);
            });
            draw(cx);

            assert!(cx.debug_bounds("plugins-marketplace-section").is_some());
            assert!(cx.debug_bounds("plugins-installed-section").is_none());
            assert!(cx.debug_bounds("marketplace-card-provider-glm").is_some());
            assert!(
                cx.debug_bounds("marketplace-card-provider-zenmux")
                    .is_some()
            );
            assert!(
                cx.debug_bounds("marketplace-card-protocol-hub").is_none(),
                "deprecated plugins must be folded by default"
            );
            assert!(cx.debug_bounds("marketplace-toggle-deprecated").is_some());

            // Unfold deprecated section and verify card renders
            click_bounds(cx, "marketplace-toggle-deprecated");
            assert!(
                cx.debug_bounds("marketplace-card-protocol-hub").is_some(),
                "clicking deprecated disclosure must unfold deprecated plugin cards"
            );

            // Cycle all 7 categories on Marketplace and return to Installed
            for &cat in PluginCategory::ALL {
                shell.update(cx, |s, cx| s.set_plugin_category(cat, cx));
                draw(cx);
                assert_eq!(
                    shell.read_with(cx, |s, _| s.marketplace_plugin_category()),
                    cat
                );
            }
            shell.update(cx, |s, cx| {
                s.set_plugin_section(PluginSection::Installed, cx)
            });
            draw(cx);
            assert!(cx.debug_bounds("plugins-installed-section").is_some());

            drop(exec);
        },
        None,
    );
}

#[test]
fn visual_inspector_survives_rerenders_scrolls_and_unmounts_on_close_and_navigation() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut app_cx = TestAppContext::build(dispatcher.clone(), None);
            init_headless_app(&mut app_cx);

            let shell = app_cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
            let mut tap = shell.update(&mut app_cx, |s, cx| s.connect_plugin_test_tap(cx));
            let shell_for_root = shell.clone();
            let (_root, cx) =
                app_cx.add_window_view(move |window, cx| Root::new(shell_for_root, window, cx));

            let local = LocalPluginsSnapshot {
                installed: vec![sample_installed("router-core", "智能路由", "router")],
                ..LocalPluginsSnapshot::default()
            };
            shell.update(cx, |s, cx| {
                s.seed_plugin_test_state(local, None, cx);
                s.set_plugin_test_ui(
                    "router-core",
                    Some(route_table_describe(30)),
                    None,
                    None,
                    cx,
                );
                s.open_plugin_inspector("router-core".into());
                cx.notify();
            });
            draw(cx);

            let panel = cx
                .debug_bounds("inspector-panel")
                .expect("520px inspector panel must mount");
            assert_eq!(panel.size.width, px(520.));

            let initial_entity_id = shell
                .read_with(cx, |s, _| s.plugin_inspector_entity_id())
                .expect("inspector entity retained on ShellView");
            let (req, load_reply) = next_drawer_action(&mut tap);
            assert!(matches!(
                req,
                PluginDrawerRequest::LoadDetail { ref id, ref module, .. }
                    if id == "router-core" && module == "default"
            ));
            assert!(
                shell
                    .read_with(cx, |s, cx| s.plugin_inspector_snapshot(cx))
                    .expect("snapshot")
                    .busy
            );

            // Parent ShellView re-renders must reuse the same entity without re-triggering LoadDetail
            shell.update(cx, |_, cx| cx.notify());
            draw(cx);
            assert_eq!(
                shell.read_with(cx, |s, _| s.plugin_inspector_entity_id()),
                Some(initial_entity_id)
            );
            assert!(
                tap.try_recv().is_none(),
                "parent re-render must not dispatch duplicate LoadDetail"
            );

            load_reply
                .send(detail_reply(
                    "router-core",
                    json!({"default_route": "glm-00"}),
                ))
                .expect("deliver LoadDetail");
            draw(cx);

            let body = cx.debug_bounds("inspector-body").expect("inspector-body");
            let y0 = cx
                .debug_bounds("inspector-raw-json-section")
                .expect("raw json disclosure")
                .origin
                .y;
            let sx = f32::from(panel.origin.x + panel.size.width / 2.0);
            let sy = f32::from(body.origin.y + body.size.height / 2.0);
            scroll(cx, sx, sy, -260.0);

            let y_scrolled = cx
                .debug_bounds("inspector-raw-json-section")
                .expect("raw json disclosure after scroll")
                .origin
                .y;
            assert!(
                y_scrolled < y0,
                "overflowing 520px inspector must scroll upward: before={y0:?}, after={y_scrolled:?}"
            );

            // Scroll offset must persist across parent ShellView re-renders
            shell.update(cx, |_, cx| cx.notify());
            draw(cx);
            let y_after_rerender = cx
                .debug_bounds("inspector-raw-json-section")
                .expect("raw json disclosure after rerender")
                .origin
                .y;
            assert_eq!(
                y_after_rerender, y_scrolled,
                "scroll offset must persist across parent ShellView re-renders"
            );

            // Close button clears ShellView state and unmounts panel
            click_bounds(cx, "inspector-close");
            assert!(
                shell
                    .read_with(cx, |s, _| s.inspected_plugin_id())
                    .is_none()
            );
            assert!(
                shell
                    .read_with(cx, |s, _| s.plugin_inspector_entity_id())
                    .is_none()
            );
            assert!(
                cx.debug_bounds("inspector-panel").is_none(),
                "Presence drawer must unmount completely at Absent"
            );

            // Navigating to another page also clears the retained inspector entity
            shell.update(cx, |s, cx| {
                s.open_plugin_inspector("router-core".into());
                cx.notify();
            });
            draw(cx);
            assert!(
                shell
                    .read_with(cx, |s, _| s.plugin_inspector_entity_id())
                    .is_some()
            );
            shell.update(cx, |s, cx| s.navigate_to(PageId::Overview, cx));
            draw(cx);
            assert!(
                shell
                    .read_with(cx, |s, _| s.inspected_plugin_id())
                    .is_none()
            );
            assert!(
                shell
                    .read_with(cx, |s, _| s.plugin_inspector_entity_id())
                    .is_none()
            );

            drop(exec);
        },
        None,
    );
}

#[test]
fn visual_inspector_long_settings_keep_drawer_scrollable_from_middle_band() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut app_cx = TestAppContext::build(dispatcher.clone(), None);
            init_headless_app(&mut app_cx);

            let shell = app_cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
            let mut tap = shell.update(&mut app_cx, |s, cx| s.connect_plugin_test_tap(cx));
            let shell_for_root = shell.clone();
            let (_root, cx) =
                app_cx.add_window_view(move |window, cx| Root::new(shell_for_root, window, cx));

            let routes: Vec<Value> = (0..60)
                .map(|idx| {
                    json!({
                        "name": format!("glm-{idx:02}"),
                        "strategy": "failover",
                        "candidates": [{"plugin": "provider-std", "provider": "zhipu", "model": "glm-4.5"}]
                    })
                })
                .collect();
            let local = LocalPluginsSnapshot {
                installed: vec![sample_installed("router-core", "智能路由", "router")],
                ..LocalPluginsSnapshot::default()
            };
            shell.update(cx, |s, cx| {
                s.seed_plugin_test_state(local, None, cx);
                s.set_plugin_test_ui(
                    "router-core",
                    Some(route_table_describe(18)),
                    None,
                    None,
                    cx,
                );
                s.open_plugin_inspector("router-core".into());
                cx.notify();
            });
            draw(cx);

            let (_req, load_reply) = next_drawer_action(&mut tap);
            load_reply
                .send(detail_reply(
                    "router-core",
                    json!({ "routes": routes, "default_route": "glm-00" }),
                ))
                .expect("deliver long settings");
            draw(cx);

            assert!(cx.debug_bounds("inspector-guide").is_some());
            assert!(
                !shell
                    .read_with(cx, |s, cx| s.plugin_inspector_snapshot(cx))
                    .expect("snapshot")
                    .show_raw_json,
                "raw JSON must start collapsed so long JSON never traps middle-band wheel scrolling"
            );

            let panel = cx.debug_bounds("inspector-panel").expect("inspector-panel");
            let body = cx.debug_bounds("inspector-body").expect("inspector-body");
            let sx = f32::from(panel.origin.x + panel.size.width / 2.0);
            for ratio in [0.2_f32, 0.4, 0.6, 0.8] {
                let before = cx
                    .debug_bounds("inspector-raw-json-section")
                    .expect("raw json section")
                    .origin
                    .y;
                let sy = f32::from(body.origin.y) + f32::from(body.size.height) * ratio;
                scroll(cx, sx, sy, -90.0);
                let after = cx
                    .debug_bounds("inspector-raw-json-section")
                    .expect("raw json section")
                    .origin
                    .y;
                assert!(
                    after < before,
                    "inspector must scroll at vertical ratio {ratio}: before={before:?}, after={after:?}"
                );
            }

            drop(exec);
        },
        None,
    );
}

#[test]
fn visual_inspector_table_caps_at_40_rows_and_key_value_wraps_within_520px() {
    gpui_kit::run_test(
        1,
        &[],
        0,
        &mut |dispatcher, _seed| {
            let exec = Arc::new(dispatcher.clone());
            let mut app_cx = TestAppContext::build(dispatcher.clone(), None);
            init_headless_app(&mut app_cx);

            let shell = app_cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
            let _tap = shell.update(&mut app_cx, |s, cx| s.connect_plugin_test_tap(cx));
            let shell_for_root = shell.clone();
            let (_root, cx) =
                app_cx.add_window_view(move |window, cx| Root::new(shell_for_root, window, cx));

            let local = LocalPluginsSnapshot {
                installed: vec![
                    sample_installed("router-core", "智能路由", "router"),
                    sample_installed("provider-zenmux", "ZenMux", "provider"),
                ],
                ..LocalPluginsSnapshot::default()
            };
            shell.update(cx, |s, cx| {
                s.seed_plugin_test_state(local, None, cx);
                s.set_plugin_test_ui(
                    "router-core",
                    Some(route_table_describe(45)),
                    None,
                    None,
                    cx,
                );
                s.open_plugin_inspector("router-core".into());
                cx.notify();
            });
            draw(cx);

            assert!(cx.debug_bounds("inspector-table-row-39").is_some());
            assert!(
                cx.debug_bounds("inspector-table-row-40").is_none(),
                "DeclNode::Table must cap visible rows at 40"
            );
            assert!(
                cx.debug_bounds("inspector-table-more").is_some(),
                "45-row table must show remaining-row count hint"
            );

            // Exact 40 rows omits the overflow hint
            shell.update(cx, |s, cx| {
                s.set_plugin_test_ui(
                    "router-core",
                    Some(route_table_describe(40)),
                    None,
                    None,
                    cx,
                );
            });
            draw(cx);
            assert!(cx.debug_bounds("inspector-table-more").is_none());

            // Long Chinese KeyValue value wraps strictly inside the 520px panel right edge
            let kv_describe = PluginUiDescribe {
                nodes: vec![DeclNode::Section {
                    title: "订阅额度说明".into(),
                    children: vec![DeclNode::KeyValue {
                        label: "管理密钥".into(),
                        value: "sk-mgmt- 开头，仅用于查询套餐额度与账单明细，不参与模型对话请求；如误填普通推理密钥会返回鉴权失败".into(),
                    }],
                }],
                ..Default::default()
            };
            shell.update(cx, |s, cx| {
                s.set_plugin_test_ui("provider-zenmux", Some(kv_describe), None, None, cx);
                s.open_plugin_inspector("provider-zenmux".into());
                cx.notify();
            });
            draw(cx);

            let panel = cx.debug_bounds("inspector-panel").expect("inspector-panel");
            let kv_val = cx
                .debug_bounds("inspector-decl-kv-value")
                .expect("inspector-decl-kv-value");
            let panel_right = panel.origin.x + panel.size.width;
            let val_right = kv_val.origin.x + kv_val.size.width;
            assert!(
                val_right <= panel_right,
                "KeyValue value right edge ({val_right:?}) must not overflow 520px panel right edge ({panel_right:?})"
            );
            assert!(
                kv_val.size.height > px(24.),
                "long Chinese KeyValue description must wrap onto multiple lines, got height {:?}",
                kv_val.size.height
            );

            drop(exec);
        },
        None,
    );
}
