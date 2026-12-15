//! 无头 CPUI 交互集成测试：插件详情抽屉读写防覆盖门禁、15 秒加载/保存超时恢复、
//! 切换插件取消在途陈旧响应、原生设置页按需跳转、`zenpie-decl 1.1` `ActionSpec` 确认参数调用、
//! 市场卡片即时反馈以及 `middleware-redact` `试跑脱敏` 前后对比面板与 `180px` 占位符明细表。

use std::time::Duration;

use cpui::{Context, Offscreen, Theme};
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

struct TestHarness {
    target: Offscreen,
    ctx: Context,
    shell: ShellView,
}

impl TestHarness {
    fn new() -> (Self, PluginSessionTap) {
        let mut shell = ShellView::new(PageId::Plugins, ThemeMode::Light, false);
        shell.set_reduce_motion_for_test(true);
        let tap = shell.connect_plugin_test_tap();
        let target = Offscreen::new(1180.0, 840.0, 1.0).expect("offscreen");
        let ctx = Context::new(Theme::light());
        (Self { target, ctx, shell }, tap)
    }

    fn draw(&mut self) {
        // Two frames settle immediate-mode layout rects (`Response::rect()` reports previous layout).
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.shell.pump_plugin_test_tap();
    }

    fn click_bounds(&mut self, selector: &str) {
        let rect = self
            .shell
            .plugin_debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing plugin_debug_bounds for `{selector}`"));
        assert!(
            rect.w > 0.0 && rect.h > 0.0,
            "selector `{selector}` has zero size: {rect:?}"
        );
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        self.ctx.input.pointer = Some((cx, cy));
        self.ctx.input.pressed = true;
        self.ctx.input.down = true;
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.ctx.input.pointer = Some((cx, cy));
        self.ctx.input.down = false;
        self.ctx.input.released = true;
        self.ctx.frame(&mut self.target, &mut self.shell);
        self.draw();
    }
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

#[core::prelude::v1::test]
fn visual_inspector_blocks_save_until_detail_loaded_and_when_raw_json_empty_then_saves() {
    let (mut h, mut tap) = TestHarness::new();
    let local = LocalPluginsSnapshot {
        installed: vec![sample_installed("router-core", "智能路由", "router")],
        ..LocalPluginsSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, None);
    h.shell.open_plugin_inspector("router-core".into());
    h.draw();

    let (_req, load_reply) = next_drawer_action(&mut tap);

    // Expand raw JSON while initial LoadDetail is still pending
    h.click_bounds("inspector-toggle-raw-json");
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-save-blocked")
            .is_some(),
        "save must be blocked with explanation before initial LoadDetail completes"
    );
    h.click_bounds("inspector-save-raw");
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
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-save-blocked")
            .is_none()
    );

    // Clearing raw JSON editor to whitespace blocks accidental empty overwrite
    h.shell.set_plugin_inspector_raw_json_value("   ");
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-save-blocked")
            .is_some(),
        "whitespace-only raw JSON must block save"
    );
    h.click_bounds("inspector-save-raw");
    assert!(!has_pending_save(&mut tap));

    // Writing valid JSON unblocks save and roundtrips through SaveDetail
    h.shell
        .set_plugin_inspector_raw_json_value(r#"{"default_route": "pro"}"#);
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-save-blocked")
            .is_none()
    );

    h.click_bounds("inspector-save-raw");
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
    h.draw();

    let snap = h.shell.plugin_inspector_snapshot().expect("snapshot");
    assert!(!snap.busy);
    assert_eq!(snap.notice.as_deref(), Some("配置已保存并立即生效"));
}

#[core::prelude::v1::test]
fn visual_inspector_load_and_save_timeouts_clear_busy_and_require_reload() {
    let (mut h, mut tap) = TestHarness::new();
    let local = LocalPluginsSnapshot {
        installed: vec![sample_installed("router-core", "智能路由", "router")],
        ..LocalPluginsSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, None);
    h.shell.open_plugin_inspector("router-core".into());
    h.draw();

    // 1. Hold initial LoadDetail past timeout
    let (_load_req, _held_load_reply) = next_drawer_action(&mut tap);
    assert!(h.shell.plugin_inspector_snapshot().expect("snapshot").busy);
    h.shell.advance_plugin_inspector_clock(
        ShellView::plugin_detail_action_timeout() + Duration::from_secs(1),
    );
    h.draw();

    let after_load_timeout = h.shell.plugin_inspector_snapshot().expect("snapshot");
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
    h.click_bounds("inspector-reload-ui");
    let (_retry_req, retry_reply) = next_drawer_action(&mut tap);
    retry_reply
        .send(detail_reply(
            "router-core",
            json!({"default_route": "fast"}),
        ))
        .expect("deliver retry LoadDetail");
    h.draw();

    h.click_bounds("inspector-toggle-raw-json");
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-save-blocked")
            .is_none()
    );

    h.click_bounds("inspector-save-raw");
    let (save_req, _held_save_reply) = next_drawer_action(&mut tap);
    assert!(matches!(save_req, PluginDrawerRequest::SaveDetail { .. }));

    h.shell.advance_plugin_inspector_clock(
        ShellView::plugin_detail_action_timeout() + Duration::from_secs(1),
    );
    h.draw();

    let after_save_timeout = h.shell.plugin_inspector_snapshot().expect("snapshot");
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
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-save-blocked")
            .is_some()
    );
}

#[core::prelude::v1::test]
fn visual_inspector_plugin_switch_cancels_inflight_and_ignores_stale_reply() {
    let (mut h, mut tap) = TestHarness::new();
    let local = LocalPluginsSnapshot {
        installed: vec![
            sample_installed("router-a", "路由 A", "router"),
            sample_installed("router-b", "路由 B", "router"),
        ],
        ..LocalPluginsSnapshot::default()
    };
    h.shell.seed_plugin_test_state(local, None);
    h.shell.open_plugin_inspector("router-a".into());
    h.draw();

    let (req_a, reply_a) = next_drawer_action(&mut tap);
    assert!(matches!(
        req_a,
        PluginDrawerRequest::LoadDetail { ref id, .. } if id == "router-a"
    ));

    // Switch to router-b before router-a finishes loading
    h.shell.open_plugin_inspector("router-b".into());
    h.draw();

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
    h.draw();

    let snap = h.shell.plugin_inspector_snapshot().expect("snapshot");
    assert_eq!(snap.loaded_plugin_id, "router-b");
    assert!(snap.detail_loaded);
    assert!(snap.raw_json_text.contains("fresh-from-b"));
    assert!(
        !snap.raw_json_text.contains("stale-from-a"),
        "stale reply from router-a must never overwrite router-b settings"
    );
}

#[core::prelude::v1::test]
fn visual_inspector_native_page_jump_decl_actions_and_marketplace_cta_feedback() {
    let (mut h, mut tap) = TestHarness::new();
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
        icons: Default::default(),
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

    h.shell.set_plugin_test_capabilities(
        vec![CapabilityPlugin {
            plugin_id: "mcp-hub".into(),
            slot: "mcp".into(),
            label: "MCP 工具".into(),
            layout: PageLayout::MasterDetail,
        }],
        false,
        true,
    );
    h.shell.seed_plugin_test_state(local, Some(remote));
    h.shell
        .set_plugin_test_ui("tools-cleaner", Some(cleaner_describe), None, None);
    h.shell.open_plugin_inspector("mcp-hub".into());
    h.draw();

    // 1. When mcp_enabled == false, MCP native page jump button is strictly omitted
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-open-native-page")
            .is_none(),
        "disabled MCP capability must hide native page jump button"
    );

    // 2. Tools slot has no dedicated native page, and renders ActionSpec confirm+inputs workflow
    h.shell.open_plugin_inspector("tools-cleaner".into());
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-open-native-page")
            .is_none()
    );

    while tap.try_recv().is_some() {}
    h.draw();
    h.click_bounds("decl-action-btn-clean_cache");
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-pending-action-panel")
            .is_some(),
        "ActionSpec with confirm/inputs must open inline confirmation panel"
    );
    h.click_bounds("decl-act-confirm");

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

    // 3. Middleware native page jump navigates to PageId::Gateway (Pipeline tab) and closes drawer
    h.shell.open_plugin_inspector("middleware-redact".into());
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-open-native-page")
            .is_some()
    );
    h.click_bounds("inspector-open-native-page");
    assert_eq!(h.shell.current_page(), PageId::Gateway);
    assert!(h.shell.inspected_plugin_id().is_none());

    // 4. Marketplace primary CTA dispatches PreviewInstall and sets immediate user feedback
    h.shell
        .open_plugins(PluginSection::Marketplace, PluginCategory::Tools);
    h.draw();
    while tap.try_recv().is_some() {}
    h.click_bounds("marketplace-cta-tools-doctor");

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
        h.shell
            .live_status_message()
            .as_deref()
            .is_some_and(|m| m.contains("配置诊断助手")),
        "clicking 查看并安装 must set immediate loading feedback message"
    );
}

#[core::prelude::v1::test]
fn plugin_inspector_renders_generic_decl_action_result_below_actions() {
    let (mut h, mut tap) = TestHarness::new();
    let redact_row = sample_installed("middleware-redact", "脱敏与还原中间件", "middleware");
    h.shell.seed_plugin_test_state(
        LocalPluginsSnapshot {
            installed: vec![redact_row],
            ..LocalPluginsSnapshot::default()
        },
        None,
    );
    h.shell.set_plugin_test_ui(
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
    );
    h.shell.open_plugin_inspector("middleware-redact".into());
    h.draw();

    while let Some(ev) = tap.try_recv() {
        if let PluginDispatchedEvent::DrawerAction {
            request: PluginDrawerRequest::LoadDetail { id, .. },
            reply,
        } = ev
        {
            let _ = reply.send(detail_reply(&id, json!({"enabled": true})));
        }
    }
    h.draw();

    assert!(
        h.shell
            .plugin_debug_bounds("decl-action-btn-test_redact")
            .is_some()
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-action-result-panel")
            .is_none(),
        "action result panel must stay hidden until action runs"
    );

    h.shell.set_plugin_action_result(
        "middleware-redact",
        "test_redact",
        json!({
            "ok": true,
            "message": "命中 2 处敏感信息，还原校验通过",
            "decl": {
                "type": "section",
                "title": "脱敏对照预览",
                "children": [
                    {
                        "type": "key_value",
                        "label": "脱敏前",
                        "value": "Bearer sk-demo1234567890, email alice@example.com"
                    },
                    {
                        "type": "key_value",
                        "label": "脱敏后",
                        "value": "Bearer {{API_KEY_11112222}}, email {{EMAIL_33334444}}"
                    },
                    {
                        "type": "table",
                        "columns": ["占位符", "类别", "原始值"],
                        "rows": [
                            ["{{API_KEY_11112222}}", "API 密钥", "sk-demo1234567890"],
                            ["{{EMAIL_33334444}}", "邮箱", "alice@example.com"]
                        ]
                    }
                ]
            }
        }),
    );
    h.draw();

    let action_btn = h
        .shell
        .plugin_debug_bounds("decl-action-btn-test_redact")
        .expect("test_redact action button");
    let result_panel = h
        .shell
        .plugin_debug_bounds("inspector-action-result-panel")
        .expect("generic action result panel must render");
    assert!(
        result_panel.y >= action_btn.bottom(),
        "action result panel ({result_panel:?}) must render below action button ({action_btn:?})"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-decl-kv-row")
            .is_some(),
        "generic DeclNode key_value inside action result must render"
    );

    // Graceful fallback when an action returns plain message/JSON without `"decl"`.
    h.shell.set_plugin_action_result(
        "middleware-redact",
        "test_redact",
        json!({
            "ok": true,
            "message": "已执行诊断完成",
            "checked": 2
        }),
    );
    h.draw();
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-action-result-panel")
            .is_some(),
        "plain JSON fallback result must still render"
    );
}
