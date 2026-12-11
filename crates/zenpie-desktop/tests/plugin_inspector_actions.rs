//! 无头 GPUI 交互集成测试：插件详情抽屉读写防覆盖门禁、15 秒加载/保存超时恢复、
//! 切换插件取消在途陈旧响应、原生设置页按需跳转、`zenpie-decl 1.1` `ActionSpec` 确认参数调用及市场卡片即时反馈。

use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::{ReduceMotionPreference, set_reduce_motion_preference};
use gpui_kit::component::Root;
use gpui_kit::{AppContext, Modifiers, TestAppContext, VisualTestContext, point};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use zenpie_api::{RegistryEntryInfo, RegistrySlot};
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, FieldSpec, PageLayout, PluginUiDescribe};
use zenpie_desktop::plugins::{
    CatalogPluginRow, InstalledPluginRow, LocalPluginsSnapshot, PluginDetailSnapshot,
    PluginDispatchedEvent, PluginDrawerRequest, PluginDrawerResponse, PluginHost, PluginSessionTap,
    RemoteCatalogSnapshot,
};
use zenpie_desktop::shell::{CapabilityPlugin, PageId, PluginCategory, PluginSection};
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

fn draw(cx: &mut VisualTestContext) {
    cx.run_until_parked();
    cx.update(|window, cx| {
        _ = window.draw(cx);
    });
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

fn has_pending_save(tap: &mut PluginSessionTap) -> bool {
    while let Some(ev) = tap.try_recv() {
        if matches!(
            ev,
            PluginDispatchedEvent::DrawerAction {
                request: PluginDrawerRequest::SaveDetail { .. },
                ..
            }
        ) {
            return true;
        }
    }
    false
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

fn init_headless_app(cx: &mut TestAppContext) {
    cx.update(|cx| {
        gpui_kit::component::init(cx);
        set_reduce_motion_preference(ReduceMotionPreference::Reduce, cx);
    });
}

#[test]
fn visual_inspector_blocks_save_until_detail_loaded_and_when_raw_json_empty_then_saves() {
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
                s.open_plugin_inspector("router-core".into());
                cx.notify();
            });
            draw(cx);

            let (_req, load_reply) = next_drawer_action(&mut tap);

            // Expand raw JSON while initial LoadDetail is still pending
            click_bounds(cx, "inspector-toggle-raw-json");
            assert!(
                cx.debug_bounds("inspector-save-blocked").is_some(),
                "save must be blocked with explanation before initial LoadDetail completes"
            );
            click_bounds(cx, "inspector-save-raw");
            assert!(
                !has_pending_save(&mut tap),
                "SaveDetail must never fire before current settings are loaded"
            );

            // Deliver initial settings: save becomes enabled
            load_reply
                .send(detail_reply(
                    "router-core",
                    json!({"default_route": "fast"}),
                ))
                .expect("deliver LoadDetail");
            draw(cx);
            assert!(cx.debug_bounds("inspector-save-blocked").is_none());

            // Clearing raw JSON editor to whitespace blocks accidental empty overwrite
            let shell_for_clear = shell.clone();
            cx.update(|window, cx| {
                shell_for_clear.update(cx, |s, cx| {
                    s.set_plugin_inspector_raw_json_value("   ", window, cx);
                });
            });
            draw(cx);
            assert!(
                cx.debug_bounds("inspector-save-blocked").is_some(),
                "whitespace-only raw JSON must block save"
            );
            click_bounds(cx, "inspector-save-raw");
            assert!(!has_pending_save(&mut tap));

            // Writing valid JSON unblocks save and roundtrips through SaveDetail
            let shell_for_edit = shell.clone();
            cx.update(|window, cx| {
                shell_for_edit.update(cx, |s, cx| {
                    s.set_plugin_inspector_raw_json_value(
                        r#"{"default_route": "pro"}"#,
                        window,
                        cx,
                    );
                });
            });
            draw(cx);
            assert!(cx.debug_bounds("inspector-save-blocked").is_none());

            click_bounds(cx, "inspector-save-raw");
            let (save_req, save_reply) = next_drawer_action(&mut tap);
            match save_req {
                PluginDrawerRequest::SaveDetail { id, settings, .. } => {
                    assert_eq!(id, "router-core");
                    assert_eq!(settings["default_route"], "pro");
                }
                other => panic!("expected SaveDetail, got {other:?}"),
            }
            save_reply
                .send(detail_reply("router-core", json!({"default_route": "pro"})))
                .expect("deliver Saved detail");
            draw(cx);

            let snap = shell
                .read_with(cx, |s, cx| s.plugin_inspector_snapshot(cx))
                .expect("snapshot");
            assert!(!snap.busy);
            assert_eq!(snap.notice.as_deref(), Some("配置已保存并立即生效"));

            drop(exec);
        },
        None,
    );
}

#[test]
fn visual_inspector_load_and_save_timeouts_clear_busy_and_require_reload() {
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
                s.open_plugin_inspector("router-core".into());
                cx.notify();
            });
            draw(cx);

            // 1. Hold initial LoadDetail past timeout
            let (_load_req, _held_load_reply) = next_drawer_action(&mut tap);
            assert!(
                shell
                    .read_with(cx, |s, cx| s.plugin_inspector_snapshot(cx))
                    .expect("snapshot")
                    .busy
            );
            cx.background_executor
                .advance_clock(ShellView::plugin_detail_action_timeout() + Duration::from_secs(1));
            draw(cx);

            let after_load_timeout = shell
                .read_with(cx, |s, cx| s.plugin_inspector_snapshot(cx))
                .expect("snapshot");
            assert!(
                !after_load_timeout.busy,
                "LoadDetail timeout must clear busy"
            );
            assert!(
                after_load_timeout
                    .error
                    .as_deref()
                    .is_some_and(|m| m.contains("超时")),
                "LoadDetail timeout must surface plain-Chinese timeout error, got {:?}",
                after_load_timeout.error
            );

            // 2. Retry load via header refresh, complete load, then time out SaveDetail
            click_bounds(cx, "inspector-reload-ui");
            let (_retry_req, retry_reply) = next_drawer_action(&mut tap);
            retry_reply
                .send(detail_reply(
                    "router-core",
                    json!({"default_route": "fast"}),
                ))
                .expect("deliver retry LoadDetail");
            draw(cx);

            click_bounds(cx, "inspector-toggle-raw-json");
            assert!(cx.debug_bounds("inspector-save-blocked").is_none());

            click_bounds(cx, "inspector-save-raw");
            let (save_req, _held_save_reply) = next_drawer_action(&mut tap);
            assert!(matches!(save_req, PluginDrawerRequest::SaveDetail { .. }));

            cx.background_executor
                .advance_clock(ShellView::plugin_detail_action_timeout() + Duration::from_secs(1));
            draw(cx);

            let after_save_timeout = shell
                .read_with(cx, |s, cx| s.plugin_inspector_snapshot(cx))
                .expect("snapshot");
            assert!(
                !after_save_timeout.busy,
                "SaveDetail timeout must clear busy"
            );
            assert!(
                !after_save_timeout.detail_loaded,
                "SaveDetail timeout has unknown outcome and must require reload before saving again"
            );
            assert!(
                after_save_timeout
                    .error
                    .as_deref()
                    .is_some_and(|m| m.contains("超时")),
                "SaveDetail timeout must explain unknown save outcome, got {:?}",
                after_save_timeout.error
            );
            assert!(cx.debug_bounds("inspector-save-blocked").is_some());

            drop(exec);
        },
        None,
    );
}

#[test]
fn visual_inspector_plugin_switch_cancels_inflight_and_ignores_stale_reply() {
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
                installed: vec![
                    sample_installed("router-a", "路由 A", "router"),
                    sample_installed("router-b", "路由 B", "router"),
                ],
                ..LocalPluginsSnapshot::default()
            };
            shell.update(cx, |s, cx| {
                s.seed_plugin_test_state(local, None, cx);
                s.open_plugin_inspector("router-a".into());
                cx.notify();
            });
            draw(cx);

            let (req_a, reply_a) = next_drawer_action(&mut tap);
            assert!(matches!(
                req_a,
                PluginDrawerRequest::LoadDetail { ref id, .. } if id == "router-a"
            ));

            // Switch to router-b before router-a finishes loading
            shell.update(cx, |s, cx| {
                s.open_plugin_inspector("router-b".into());
                cx.notify();
            });
            draw(cx);

            let (req_b, reply_b) = next_drawer_action(&mut tap);
            assert!(matches!(
                req_b,
                PluginDrawerRequest::LoadDetail { ref id, .. } if id == "router-b"
            ));

            // Deliver stale reply A and fresh reply B
            let _ = reply_a.send(detail_reply("router-a", json!({"marker": "stale-from-a"})));
            reply_b
                .send(detail_reply("router-b", json!({"marker": "fresh-from-b"})))
                .expect("deliver fresh reply B");
            draw(cx);

            let snap = shell
                .read_with(cx, |s, cx| s.plugin_inspector_snapshot(cx))
                .expect("snapshot");
            assert_eq!(snap.loaded_plugin_id, "router-b");
            assert!(snap.detail_loaded);
            assert!(snap.raw_json_text.contains("fresh-from-b"));
            assert!(
                !snap.raw_json_text.contains("stale-from-a"),
                "stale reply from router-a must never overwrite router-b settings"
            );

            drop(exec);
        },
        None,
    );
}

#[test]
fn visual_inspector_native_page_jump_decl_actions_and_marketplace_cta_feedback() {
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
                installed: vec![
                    sample_installed("middleware-redact", "敏感信息保护", "middleware"),
                    sample_installed("mcp-hub", "MCP 工具", "mcp"),
                    sample_installed("tools-cleaner", "缓存清理助手", "tools"),
                ],
                ..LocalPluginsSnapshot::default()
            };
            let remote = RemoteCatalogSnapshot {
                catalog: vec![CatalogPluginRow {
                    source_id: "official".into(),
                    entry: RegistryEntryInfo {
                        id: "tools-doctor".into(),
                        name: "配置诊断助手".into(),
                        description: "检查本地配置与迁移历史残留。".into(),
                        path: "plugins/tools-doctor".into(),
                        version: "1.0.0".into(),
                        tag: "tools-doctor-v1.0.0".into(),
                        abi_version: "1.0".into(),
                        kind: "wasm".into(),
                        targets: vec!["*".into()],
                        slots: vec![RegistrySlot {
                            slot: "tools".into(),
                            cardinality: "multi".into(),
                        }],
                        download_url: "https://example.com/tools-doctor.zenpie-plugin".into(),
                        sha256: "0".repeat(64),
                        published_at: "2026-12-10T00:00:00Z".into(),
                        ..RegistryEntryInfo::default()
                    },
                    host: PluginHost::Gateway,
                    installed: false,
                    new_in_registry: true,
                    incompatible: None,
                }],
                new_count: 1,
                last_synced_at: Some(1_700_000_000),
                stale: false,
                sources: Vec::new(),
            };

            let cleaner_describe = PluginUiDescribe {
                actions: vec![ActionSpec {
                    id: "clean_cache".into(),
                    label: "清理过期缓存".into(),
                    style: ActionStyle::Primary,
                    confirm: Some("确认清理超过指定天数的本地缓存？".into()),
                    inputs: vec![FieldSpec {
                        key: "days".into(),
                        label: "保留天数".into(),
                        kind: FieldKind::Text,
                        default: Some(json!("7")),
                        ..Default::default()
                    }],
                    ..Default::default()
                }],
                ..Default::default()
            };

            shell.update(cx, |s, cx| {
                s.set_plugin_test_capabilities(
                    vec![CapabilityPlugin {
                        plugin_id: "mcp-hub".into(),
                        slot: "mcp".into(),
                        label: "MCP 工具".into(),
                        layout: PageLayout::MasterDetail,
                    }],
                    false,
                    true,
                    cx,
                );
                s.seed_plugin_test_state(local, Some(remote), cx);
                s.set_plugin_test_ui("tools-cleaner", Some(cleaner_describe), None, None, cx);
                s.open_plugin_inspector("mcp-hub".into());
                cx.notify();
            });
            draw(cx);

            // 1. When mcp_enabled == false, MCP native page jump button is strictly omitted
            assert!(
                cx.debug_bounds("inspector-open-native-page").is_none(),
                "disabled MCP capability must hide native page jump button"
            );

            // 2. Tools slot has no dedicated native page, and renders ActionSpec confirm+inputs workflow
            shell.update(cx, |s, cx| {
                s.open_plugin_inspector("tools-cleaner".into());
                cx.notify();
            });
            draw(cx);
            assert!(cx.debug_bounds("inspector-open-native-page").is_none());

            while tap.try_recv().is_some() {}
            draw(cx);
            click_bounds(cx, "decl-action-btn-clean_cache");
            assert!(
                cx.debug_bounds("inspector-pending-action-panel").is_some(),
                "ActionSpec with confirm/inputs must open inline confirmation panel"
            );
            click_bounds(cx, "decl-act-confirm");

            let mut invoked = None;
            while let Some(ev) = tap.try_recv() {
                if let PluginDispatchedEvent::InvokeAction {
                    plugin_id,
                    action_id,
                    payload,
                } = ev
                {
                    invoked = Some((plugin_id, action_id, payload));
                }
            }
            assert_eq!(
                invoked,
                Some((
                    "tools-cleaner".to_string(),
                    "clean_cache".to_string(),
                    json!({"days": "7"}),
                ))
            );

            // 3. Middleware native page jump navigates to PageId::Routing and closes drawer
            shell.update(cx, |s, cx| {
                s.open_plugin_inspector("middleware-redact".into());
                cx.notify();
            });
            draw(cx);
            assert!(cx.debug_bounds("inspector-open-native-page").is_some());
            click_bounds(cx, "inspector-open-native-page");
            assert_eq!(
                shell.read_with(cx, |s, _| s.current_page()),
                PageId::Routing
            );
            assert!(
                shell
                    .read_with(cx, |s, _| s.inspected_plugin_id())
                    .is_none()
            );

            // 4. Marketplace primary CTA dispatches PreviewInstall and sets immediate user feedback
            shell.update(cx, |s, cx| {
                s.open_plugins(PluginSection::Marketplace, PluginCategory::Tools, cx);
            });
            draw(cx);
            while tap.try_recv().is_some() {}
            click_bounds(cx, "marketplace-cta-tools-doctor");

            let mut saw_preview = false;
            while let Some(ev) = tap.try_recv() {
                if matches!(
                    ev,
                    PluginDispatchedEvent::PreviewInstall { ref id, .. } if id == "tools-doctor"
                ) {
                    saw_preview = true;
                }
            }
            assert!(
                saw_preview,
                "clicking 查看并安装 must dispatch PreviewInstall"
            );
            assert!(
                shell
                    .read_with(cx, |s, _| s.live_status_message())
                    .as_deref()
                    .is_some_and(|m| m.contains("配置诊断助手")),
                "clicking 查看并安装 must set immediate loading feedback message"
            );

            drop(exec);
        },
        None,
    );
}

#[test]
fn plugin_inspector_renders_redact_before_after_diff_preview_below_actions() {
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

            let redact_row =
                sample_installed("middleware-redact", "脱敏与还原中间件", "middleware");
            shell.update(cx, |s, cx| {
                s.seed_plugin_test_state(
                    LocalPluginsSnapshot {
                        installed: vec![redact_row],
                        ..LocalPluginsSnapshot::default()
                    },
                    None,
                    cx,
                );
                s.set_plugin_test_ui(
                    "middleware-redact",
                    Some(PluginUiDescribe {
                        actions: vec![ActionSpec {
                            id: "test_redact".into(),
                            label: "试跑脱敏".into(),
                            style: ActionStyle::Primary,
                            ..Default::default()
                        }],
                        ..Default::default()
                    }),
                    None,
                    None,
                    cx,
                );
                s.open_plugin_inspector("middleware-redact".into());
                cx.notify();
            });
            draw(cx);

            while let Some(ev) = tap.try_recv() {
                if let PluginDispatchedEvent::DrawerAction {
                    request: PluginDrawerRequest::LoadDetail { id, .. },
                    reply,
                } = ev
                {
                    let _ = reply.send(detail_reply(&id, json!({"enabled": true})));
                }
            }
            draw(cx);

            assert!(cx.debug_bounds("decl-action-btn-test_redact").is_some());
            assert!(
                cx.debug_bounds("inspector-redact-diff-panel").is_none(),
                "diff preview must stay hidden until test_redact runs"
            );

            shell.update(cx, |s, cx| {
                s.set_plugin_action_result(
                    "middleware-redact",
                    "test_redact",
                    json!({
                        "ok": true,
                        "message": "命中 2 处敏感信息，还原校验通过",
                        "original_text": "Bearer sk-demo1234567890, email alice@example.com",
                        "redacted_text": "Bearer {{API_KEY_11112222}}, email {{EMAIL_33334444}}",
                        "restored_text": "Bearer sk-demo1234567890, email alice@example.com",
                        "placeholder_count": 2,
                        "unrestored_count": 0,
                        "replaced_counts": { "API 密钥": 1, "邮箱": 1 },
                        "replacements": [
                            {
                                "placeholder": "{{API_KEY_11112222}}",
                                "kind": "API 密钥",
                                "original": "sk-demo1234567890"
                            },
                            {
                                "placeholder": "{{EMAIL_33334444}}",
                                "kind": "邮箱",
                                "original": "alice@example.com"
                            }
                        ]
                    }),
                    cx,
                );
            });
            draw(cx);

            let action_btn = cx
                .debug_bounds("decl-action-btn-test_redact")
                .expect("test_redact action button");
            let diff_panel = cx
                .debug_bounds("inspector-redact-diff-panel")
                .expect("redact diff panel must render");
            assert!(
                diff_panel.origin.y >= action_btn.bottom(),
                "redact diff panel ({diff_panel:?}) must render below action button ({action_btn:?})"
            );
            assert!(cx.debug_bounds("inspector-redact-diff-table").is_some());
            assert!(cx.debug_bounds("redact-diff-row-0").is_some());
            assert!(cx.debug_bounds("redact-diff-row-1").is_some());

            drop(exec);
        },
        None,
    );
}
