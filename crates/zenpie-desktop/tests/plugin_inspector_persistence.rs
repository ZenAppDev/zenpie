//! 无头 CPUI 通用插件配置持久化与快捷动作回归测试（Task 1A）：
//! 1. 首次打开抽屉 `describe` 先于 `LoadDetail` 到达时，`LoadDetail` 返回后必须覆盖默认值并水合所有表单字段；
//! 2. 底部固定保存栏位于滚动区外（sticky），含未保存脏状态提示、`AllowHosts` 规范化、保存后刷新 `LoadPluginUi`；
//! 3. 关闭抽屉再重开后，保存过的 `FieldKind::Text`（如 `default_image_model = "google/gemini-nano-banana-3"`）与布尔开关完整回显；
//! 4. 非 `"default"` `schema.module` 晚到时自动重拉对应模块配置并正确水合；
//! 5. 执行 `ActionSpec` 前自动保存脏草稿（保存失败即中止且不误发动作），提交强类型 JSON，执行后通用渲染 `PluginActionResult`；
//! 6. 任何入口调用 `open_plugin_inspector` 均统一派发 `LoadPluginUi`。

use cpui::{Context, Offscreen, Theme};
use serde_json::{Value, json};
use tokio::sync::oneshot;
use zenpie_decl::{ActionSpec, ActionStyle, ConfigSchema, FieldKind, FieldSpec, PluginUiDescribe};
use zenpie_desktop::plugins::{
    InstalledPluginRow, LocalPluginsSnapshot, PluginDetailSnapshot, PluginDispatchedEvent,
    PluginDrawerRequest, PluginDrawerResponse, PluginHost, PluginSessionTap,
};
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::ShellView;

struct Harness {
    target: Offscreen,
    ctx: Context,
    shell: ShellView,
}

impl Harness {
    fn new() -> (Self, PluginSessionTap) {
        let mut shell = ShellView::new(PageId::Plugins, ThemeMode::Light, false);
        shell.set_reduce_motion_for_test(true);
        let tap = shell.connect_plugin_test_tap();
        let target = Offscreen::new(1180.0, 760.0, 1.0).expect("offscreen");
        let ctx = Context::new(Theme::light());
        (Self { target, ctx, shell }, tap)
    }

    fn draw(&mut self) {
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
        version: "0.2.0".into(),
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

fn detail_reply(
    id: &str,
    module: &str,
    settings: Value,
    granted_hosts: Vec<String>,
) -> Result<PluginDrawerResponse, String> {
    Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
        id: id.into(),
        host: PluginHost::Gateway,
        module: module.into(),
        granted_hosts,
        settings,
    }))
}

fn drain_events(tap: &mut PluginSessionTap) -> Vec<PluginDispatchedEvent> {
    let mut out = Vec::new();
    while let Some(ev) = tap.try_recv() {
        out.push(ev);
    }
    out
}

fn take_drawer_action(
    events: &mut Vec<PluginDispatchedEvent>,
) -> (
    PluginDrawerRequest,
    oneshot::Sender<Result<PluginDrawerResponse, String>>,
) {
    let pos = events
        .iter()
        .position(|e| matches!(e, PluginDispatchedEvent::DrawerAction { .. }))
        .expect("expected PluginDispatchedEvent::DrawerAction");
    match events.remove(pos) {
        PluginDispatchedEvent::DrawerAction { request, reply } => (request, reply),
        _ => unreachable!(),
    }
}

fn media_gen_describe() -> PluginUiDescribe {
    PluginUiDescribe {
        config_schema: Some(ConfigSchema {
            fields: vec![
                FieldSpec {
                    key: "default_image_model".into(),
                    label: "默认生图模型".into(),
                    kind: FieldKind::Text,
                    default: Some(json!("openai/gpt-image-1")),
                    ..Default::default()
                },
                FieldSpec {
                    key: "auto_upload".into(),
                    label: "自动保存生成结果".into(),
                    kind: FieldKind::Bool,
                    default: Some(json!(false)),
                    ..Default::default()
                },
                FieldSpec {
                    key: "allow_hosts".into(),
                    label: "允许访问的域名".into(),
                    kind: FieldKind::AllowHosts,
                    ..Default::default()
                },
            ],
            ..Default::default()
        }),
        ..Default::default()
    }
}

#[core::prelude::v1::test]
fn universal_plugin_config_save_and_reload_persists_text_bool_and_sticky_save_bar() {
    let (mut h, mut tap) = Harness::new();
    h.shell.seed_plugin_test_state(
        LocalPluginsSnapshot {
            installed: vec![sample_installed(
                "tools-media-gen",
                "生图与生视频工具",
                "tools",
            )],
            ..LocalPluginsSnapshot::default()
        },
        None,
    );
    // Pre-seed describe BEFORE opening drawer to trigger the classic first-frame `{}` race.
    h.shell
        .set_plugin_test_ui("tools-media-gen", Some(media_gen_describe()), None, None);

    h.shell.open_plugin_inspector("tools-media-gen".into());
    h.draw();

    let mut open_events = drain_events(&mut tap);
    assert!(
        open_events
            .iter()
            .any(|e| matches!(e, PluginDispatchedEvent::LoadUi(id) if id == "tools-media-gen")),
        "open_plugin_inspector must uniformly dispatch Command::LoadPluginUi"
    );
    let (load_req, load_reply) = take_drawer_action(&mut open_events);
    assert!(matches!(
        load_req,
        PluginDrawerRequest::LoadDetail { ref id, ref module, .. }
            if id == "tools-media-gen" && module == "default"
    ));

    // Sticky save bar must sit strictly OUTSIDE (below) the scrollable inspector body.
    let body_rect = h
        .shell
        .plugin_debug_bounds("inspector-body")
        .expect("inspector-body bounds");
    let sticky_rect = h
        .shell
        .plugin_debug_bounds("inspector-sticky-save-bar")
        .expect("inspector-sticky-save-bar bounds");
    assert!(
        sticky_rect.y >= body_rect.bottom() - 1.0,
        "sticky save bar ({sticky_rect:?}) must be outside scrollable body ({body_rect:?})"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-schema-save-blocked")
            .is_some(),
        "sticky save bar must report loading gate before LoadDetail completes"
    );

    // Deliver persisted settings: MUST hydrate over first-frame defaults!
    load_reply
        .send(detail_reply(
            "tools-media-gen",
            "default",
            json!({
                "default_image_model": "existing/saved-model",
                "auto_upload": true
            }),
            vec!["api.existing.com".into()],
        ))
        .expect("deliver LoadDetail");
    h.draw();

    assert_eq!(
        h.shell
            .plugin_inspector_text_field("default_image_model")
            .as_deref(),
        Some("existing/saved-model"),
        "LoadDetail must re-populate FieldKind::Text from persisted settings"
    );
    assert_eq!(
        h.shell.plugin_inspector_bool_field("auto_upload"),
        Some(true),
        "LoadDetail must re-populate FieldKind::Bool from persisted settings"
    );
    assert!(!h.shell.plugin_inspector_has_unsaved_changes());

    // Edit text model, toggle bool, and enter URL-formatted host to test normalization.
    h.shell
        .set_plugin_inspector_text_field("default_image_model", "google/gemini-nano-banana-3");
    h.shell
        .set_plugin_inspector_bool_field("auto_upload", false);
    h.shell
        .set_plugin_inspector_hosts_text("https://API.ZenMux.ai/v1/images\n");
    h.draw();

    assert!(h.shell.plugin_inspector_has_unsaved_changes());
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-dirty-indicator")
            .is_some(),
        "sticky save bar must show unsaved dirty indicator when draft differs from saved state"
    );

    // Click sticky save button.
    let _ = drain_events(&mut tap);
    h.click_bounds("inspector-save-schema");
    let mut save_events = drain_events(&mut tap);
    let (save_req, save_reply) = take_drawer_action(&mut save_events);
    let persisted_settings = match save_req {
        PluginDrawerRequest::SaveDetail {
            id,
            module,
            granted_hosts,
            settings,
            ..
        } => {
            assert_eq!(id, "tools-media-gen");
            assert_eq!(module, "default");
            assert_eq!(granted_hosts, Some(vec!["api.zenmux.ai".to_string()]));
            assert_eq!(
                settings["default_image_model"],
                "google/gemini-nano-banana-3"
            );
            assert_eq!(settings["auto_upload"], false);
            settings
        }
        other => panic!("expected SaveDetail, got {other:?}"),
    };

    save_reply
        .send(detail_reply(
            "tools-media-gen",
            "default",
            persisted_settings.clone(),
            vec!["api.zenmux.ai".into()],
        ))
        .expect("deliver SaveDetail");
    h.draw();

    let post_save_events = drain_events(&mut tap);
    assert!(
        post_save_events
            .iter()
            .any(|e| matches!(e, PluginDispatchedEvent::LoadUi(id) if id == "tools-media-gen")),
        "SaveDetail success must refresh PluginUiDescribe via LoadPluginUi"
    );
    assert!(!h.shell.plugin_inspector_has_unsaved_changes());
    let snap = h.shell.plugin_inspector_snapshot().expect("snapshot");
    assert_eq!(snap.notice.as_deref(), Some("配置已保存并立即生效"));

    // Close and reopen drawer: persisted values must reload cleanly intact.
    h.shell.clear_plugin_inspector();
    h.draw();
    assert!(h.shell.plugin_inspector_snapshot().is_none());

    h.shell.open_plugin_inspector("tools-media-gen".into());
    h.draw();
    let mut reopen_events = drain_events(&mut tap);
    let (_reopen_req, reopen_reply) = take_drawer_action(&mut reopen_events);
    reopen_reply
        .send(detail_reply(
            "tools-media-gen",
            "default",
            persisted_settings,
            vec!["api.zenmux.ai".into()],
        ))
        .expect("deliver reopened LoadDetail");
    h.draw();

    assert_eq!(
        h.shell
            .plugin_inspector_text_field("default_image_model")
            .as_deref(),
        Some("google/gemini-nano-banana-3"),
        "reopened drawer must reload persisted text field intact"
    );
    assert_eq!(
        h.shell.plugin_inspector_bool_field("auto_upload"),
        Some(false),
        "reopened drawer must reload persisted bool field intact"
    );
    assert!(!h.shell.plugin_inspector_has_unsaved_changes());
}

#[core::prelude::v1::test]
fn late_arriving_non_default_schema_module_refetches_and_hydrates_persisted_values() {
    let (mut h, mut tap) = Harness::new();
    h.shell.seed_plugin_test_state(
        LocalPluginsSnapshot {
            installed: vec![sample_installed(
                "tools-web-search",
                "联网搜索工具",
                "tools",
            )],
            ..LocalPluginsSnapshot::default()
        },
        None,
    );

    // Open BEFORE describe has arrived: initial load targets "default".
    h.shell.open_plugin_inspector("tools-web-search".into());
    h.draw();
    let mut first_events = drain_events(&mut tap);
    let (first_req, first_reply) = take_drawer_action(&mut first_events);
    assert!(matches!(
        first_req,
        PluginDrawerRequest::LoadDetail { ref module, .. } if module == "default"
    ));
    first_reply
        .send(detail_reply(
            "tools-web-search",
            "default",
            json!({}),
            vec![],
        ))
        .expect("deliver default module");
    h.draw();

    // Now describe arrives with non-default schema.module = "search".
    h.shell.set_plugin_test_ui(
        "tools-web-search",
        Some(PluginUiDescribe {
            config_schema: Some(ConfigSchema {
                module: Some("search".into()),
                fields: vec![
                    FieldSpec {
                        key: "tavily_enabled".into(),
                        label: "启用 Tavily".into(),
                        kind: FieldKind::Bool,
                        default: Some(json!(false)),
                        ..Default::default()
                    },
                    FieldSpec {
                        key: "default_provider".into(),
                        label: "默认搜索引擎".into(),
                        kind: FieldKind::Text,
                        default: Some(json!("duckduckgo")),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }),
            ..Default::default()
        }),
        None,
        None,
    );
    h.draw();

    let mut refetch_events = drain_events(&mut tap);
    let (refetch_req, refetch_reply) = take_drawer_action(&mut refetch_events);
    assert!(
        matches!(
            refetch_req,
            PluginDrawerRequest::LoadDetail { ref id, ref module, .. }
                if id == "tools-web-search" && module == "search"
        ),
        "drawer must re-fetch non-default schema.module when describe arrives later"
    );
    refetch_reply
        .send(detail_reply(
            "tools-web-search",
            "search",
            json!({
                "tavily_enabled": true,
                "default_provider": "tavily"
            }),
            vec![],
        ))
        .expect("deliver search module");
    h.draw();

    assert_eq!(
        h.shell.plugin_inspector_bool_field("tavily_enabled"),
        Some(true)
    );
    assert_eq!(
        h.shell
            .plugin_inspector_text_field("default_provider")
            .as_deref(),
        Some("tavily")
    );
    assert!(!h.shell.plugin_inspector_has_unsaved_changes());
}

#[core::prelude::v1::test]
fn invoke_action_autosaves_dirty_draft_aborts_on_failure_and_renders_generic_result() {
    let (mut h, mut tap) = Harness::new();
    h.shell.seed_plugin_test_state(
        LocalPluginsSnapshot {
            installed: vec![sample_installed(
                "tools-web-search",
                "联网搜索工具",
                "tools",
            )],
            ..LocalPluginsSnapshot::default()
        },
        None,
    );
    h.shell.set_plugin_test_ui(
        "tools-web-search",
        Some(PluginUiDescribe {
            config_schema: Some(ConfigSchema {
                fields: vec![FieldSpec {
                    key: "tavily_enabled".into(),
                    label: "启用 Tavily".into(),
                    kind: FieldKind::Bool,
                    default: Some(json!(false)),
                    ..Default::default()
                }],
                ..Default::default()
            }),
            actions: vec![ActionSpec {
                id: "test_search".into(),
                label: "测试联网搜索".into(),
                style: ActionStyle::Primary,
                confirm: Some("确认发起测试搜索？".into()),
                inputs: vec![
                    FieldSpec {
                        key: "query".into(),
                        label: "关键词".into(),
                        kind: FieldKind::Text,
                        default: Some(json!("zenpie")),
                        required: true,
                        ..Default::default()
                    },
                    FieldSpec {
                        key: "limit".into(),
                        label: "返回条数".into(),
                        kind: FieldKind::Integer {
                            min: Some(1),
                            max: Some(10),
                        },
                        default: Some(json!(5)),
                        ..Default::default()
                    },
                ],
                ..Default::default()
            }],
            ..Default::default()
        }),
        None,
        None,
    );

    h.shell.open_plugin_inspector("tools-web-search".into());
    h.draw();
    let mut open_events = drain_events(&mut tap);
    let (_req, reply) = take_drawer_action(&mut open_events);
    reply
        .send(detail_reply(
            "tools-web-search",
            "default",
            json!({"tavily_enabled": false}),
            vec![],
        ))
        .expect("deliver LoadDetail");
    h.draw();

    // Dirty the draft before running action.
    h.shell
        .set_plugin_inspector_bool_field("tavily_enabled", true);
    h.draw();
    assert!(h.shell.plugin_inspector_has_unsaved_changes());

    // Case 1: Save failure aborts action dispatch and surfaces clear error.
    let _ = drain_events(&mut tap);
    h.click_bounds("decl-action-btn-test_search");
    h.click_bounds("decl-act-confirm");
    let mut fail_events = drain_events(&mut tap);
    assert!(
        !fail_events
            .iter()
            .any(|e| matches!(e, PluginDispatchedEvent::InvokeAction { .. })),
        "InvokeAction must wait for auto-save before dispatching"
    );
    let (save_req, save_fail_reply) = take_drawer_action(&mut fail_events);
    assert!(matches!(
        save_req,
        PluginDrawerRequest::SaveDetail { ref settings, .. } if settings["tavily_enabled"] == true
    ));
    assert!(
        h.shell
            .plugin_inspector_snapshot()
            .and_then(|s| s.notice)
            .is_none(),
        "must not display premature green notice before action completes"
    );
    save_fail_reply
        .send(Err("磁盘写入失败".into()))
        .expect("deliver save error");
    h.draw();

    let after_fail = drain_events(&mut tap);
    assert!(
        !after_fail
            .iter()
            .any(|e| matches!(e, PluginDispatchedEvent::InvokeAction { .. })),
        "failed auto-save must abort InvokeAction"
    );
    let snap = h.shell.plugin_inspector_snapshot().expect("snapshot");
    assert!(
        snap.error
            .as_deref()
            .is_some_and(|e| e.contains("保存设置失败") && e.contains("磁盘写入失败")),
        "expected auto-save abort error, got {:?}",
        snap.error
    );

    // Case 2: Save succeeds -> typed InvokeAction dispatches -> running banner -> generic result panel.
    h.click_bounds("decl-action-btn-test_search");
    h.click_bounds("decl-act-confirm");
    let mut ok_events = drain_events(&mut tap);
    let (_save_req2, save_ok_reply) = take_drawer_action(&mut ok_events);
    save_ok_reply
        .send(detail_reply(
            "tools-web-search",
            "default",
            json!({"tavily_enabled": true}),
            vec![],
        ))
        .expect("deliver save success");
    h.draw();

    let after_save = drain_events(&mut tap);
    let invoked = after_save.iter().find_map(|e| match e {
        PluginDispatchedEvent::InvokeAction {
            plugin_id,
            action_id,
            payload,
        } => Some((plugin_id.clone(), action_id.clone(), payload.clone())),
        _ => None,
    });
    assert_eq!(
        invoked,
        Some((
            "tools-web-search".to_string(),
            "test_search".to_string(),
            json!({"query": "zenpie", "limit": 5})
        )),
        "auto-save success must dispatch InvokeAction with typed JSON payload"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-action-running")
            .is_some(),
        "running indicator must be visible while action is in flight"
    );

    // Deliver generic action result and verify generic result panel renders inside the drawer.
    h.shell.set_plugin_action_result(
        "tools-web-search",
        "test_search",
        json!({
            "ok": true,
            "message": "Tavily 返回 2 条结果",
            "provider": "tavily",
            "latency_ms": 182,
            "results": [
                {"title": "ZenPie Docs", "url": "https://zenpie.dev/docs"},
                {"title": "Rust WASM", "url": "https://rust-lang.org"}
            ]
        }),
    );
    h.draw();

    assert!(
        h.shell
            .plugin_debug_bounds("inspector-action-running")
            .is_none(),
        "running indicator must clear once result arrives"
    );
    assert!(
        h.shell
            .plugin_debug_bounds("inspector-action-result-panel")
            .is_some(),
        "generic action result panel must render for any plugin action result"
    );
}
