//! Unit and offscreen rendering tests for `ui-decl 1.1` pluginized `PageId::Routing` (`router-core`).

use std::collections::BTreeMap;

use cpui::{Context, Offscreen, Theme};
use serde_json::{Value, json};
use zenpie_api::{RouterCandidateDto, RouterConfigDto, RouterRouteDto, RouterStatus};
use zenpie_decl::{
    ActionSpec, ActionStyle, FieldKind, FieldSpec, PageLayout, PluginUiDescribe, SelectOption,
};

use super::RoutingSection;
use super::catalog::effective_provider_capabilities;
use super::route_catalog::effective_router_config;
use super::route_composer::CandidateDraftRow;
use super::route_editor::{PendingRouterValidationKind, RouteEditorState};
use super::route_schema::{RouterUiSchema, build_validate_alias_call, build_validate_route_call};
use super::routing::{RouterEngineAvailability, resolve_router_engine_availability};
use crate::hub::{Request, Response};
use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn render_routing_offscreen(shell: &mut ShellView, dark: bool) -> Vec<u32> {
    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("cpui offscreen");
    let theme = if dark { Theme::dark() } else { Theme::light() };
    let mut ctx = Context::new(theme);
    ctx.frame(&mut off, shell);
    let snap = off.snapshot();
    assert!(!snap.pixels.is_empty());
    assert!(snap.pixels.iter().any(|&px| px != snap.pixels[0]));
    snap.pixels.clone()
}

fn sample_router_describe() -> PluginUiDescribe {
    PluginUiDescribe {
        layout: Some(PageLayout::GridCards),
        nodes: Vec::new(),
        status: None,
        config_schema: None,
        actions: vec![
            ActionSpec {
                id: "edit_route".into(),
                label: "编辑模型路线".into(),
                description: None,
                style: ActionStyle::Primary,
                confirm: None,
                inputs: vec![
                    FieldSpec {
                        key: "name".into(),
                        label: "模型别名 / 路线名".into(),
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: Some("例如 fast、coding 或 gpt-5".into()),
                        description: Some("供工具调用的逻辑路线名".into()),
                        advanced: false,
                        visible_when: None,
                        group: None,
                    },
                    FieldSpec {
                        key: "strategy".into(),
                        label: "分配方式".into(),
                        kind: FieldKind::Select {
                            options: vec![
                                SelectOption {
                                    value: "failover".into(),
                                    label: "按顺序故障转移".into(),
                                    description: Some("优先第一项，异常自动切下一项".into()),
                                },
                                SelectOption {
                                    value: "round_robin".into(),
                                    label: "轮询分摊".into(),
                                    description: Some("在多个候选之间轮流分配".into()),
                                },
                                SelectOption {
                                    value: "random".into(),
                                    label: "随机分配".into(),
                                    description: Some("从可用候选中随机选取".into()),
                                },
                                SelectOption {
                                    value: "latency_weighted".into(),
                                    label: "低延迟优先".into(),
                                    description: Some("插件扩展策略测试项".into()),
                                },
                            ],
                        },
                        required: true,
                        default: Some(Value::String("failover".into())),
                        placeholder: None,
                        description: None,
                        advanced: false,
                        visible_when: None,
                        group: None,
                    },
                    FieldSpec {
                        key: "allow_cross_zone_fallback".into(),
                        label: "允许切换到远程服务器备用".into(),
                        kind: FieldKind::Bool,
                        required: false,
                        default: Some(Value::Bool(false)),
                        placeholder: None,
                        description: Some("仅在显式开启时允许跨节点切换".into()),
                        advanced: false,
                        visible_when: None,
                        group: None,
                    },
                ],
            },
            ActionSpec {
                id: "edit_alias".into(),
                label: "编辑模型别名".into(),
                description: None,
                style: ActionStyle::Primary,
                confirm: None,
                inputs: vec![
                    FieldSpec {
                        key: "alias".into(),
                        label: "模型别名".into(),
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: Some("例如 default-chat".into()),
                        description: None,
                        advanced: false,
                        visible_when: None,
                        group: None,
                    },
                    FieldSpec {
                        key: "target".into(),
                        label: "目标路线或模型".into(),
                        kind: FieldKind::Text,
                        required: true,
                        default: None,
                        placeholder: Some("例如 claude-sonnet-4".into()),
                        description: None,
                        advanced: false,
                        visible_when: None,
                        group: None,
                    },
                ],
            },
            ActionSpec {
                id: "set_default_route".into(),
                label: "默认路线".into(),
                description: None,
                style: ActionStyle::Primary,
                confirm: None,
                inputs: vec![FieldSpec {
                    key: "default_route".into(),
                    label: "默认模型路线".into(),
                    kind: FieldKind::Text,
                    required: false,
                    default: None,
                    placeholder: Some("未指定模型时使用的默认路线".into()),
                    description: None,
                    advanced: false,
                    visible_when: None,
                    group: None,
                }],
            },
        ],
    }
}

fn active_router_status() -> RouterStatus {
    RouterStatus {
        plugin_id: Some("router-core".into()),
        ..RouterStatus::default()
    }
}

#[core::prelude::v1::test]
fn missing_router_plugin_always_shows_install_card_even_with_saved_routes() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    // No router plugin installed, yet saved routes exist in gateway config:
    live.local_plugins = Some(LocalPluginsSnapshot::default());
    live.router_status = None;
    live.router_config = RouterConfigDto {
        default_route: Some("coding".into()),
        aliases: BTreeMap::from([("fast".into(), "coding".into())]),
        routes: vec![RouterRouteDto {
            name: "coding".into(),
            strategy: "failover".into(),
            candidates: vec![RouterCandidateDto {
                model: "gpt-5".into(),
                ..RouterCandidateDto::default()
            }],
            ..RouterRouteDto::default()
        }],
    };

    assert_eq!(
        resolve_router_engine_availability(
            live.router_status.as_ref(),
            live.local_plugins.as_ref()
        ),
        RouterEngineAvailability::Uninstalled
    );

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.routing_section = RoutingSection::Routes;
    let uninstalled_px = render_routing_offscreen(&mut shell, false);

    // Activating `router-core` replaces the empty-state install card with the live route editor.
    if let Some(l) = shell.live.as_mut() {
        l.router_status = Some(active_router_status());
        l.plugin_ui_cache
            .insert("router-core".into(), sample_router_describe());
    }
    let active_px = render_routing_offscreen(&mut shell, false);
    assert_ne!(
        uninstalled_px, active_px,
        "uninstalled router-core must render install gate instead of route forms"
    );

    // Disabled router plugin must also block and render the gate card.
    if let Some(l) = shell.live.as_mut() {
        l.router_status = None;
        l.local_plugins = Some(LocalPluginsSnapshot {
            installed: vec![InstalledPluginRow {
                id: "router-core".into(),
                name: "智能路由".into(),
                version: "0.0.5".into(),
                kind: "wasm".into(),
                slots: vec!["router".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: false,
                active: false,
                state_label: "已停用".into(),
                sha256: None,
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: vec![],
                capabilities: Value::Null,
            }],
            ..LocalPluginsSnapshot::default()
        });
    }
    let disabled_px = render_routing_offscreen(&mut shell, false);
    assert_ne!(disabled_px, active_px);
}

#[core::prelude::v1::test]
fn router_schema_drives_edit_route_edit_alias_and_triggers_describe_load() {
    let describe = sample_router_describe();
    let schema = RouterUiSchema::from_describe(Some("router-core".into()), Some(&describe));

    assert!(schema.describe_loaded);
    assert_eq!(schema.edit_route_title, "编辑模型路线");
    assert_eq!(schema.edit_alias_title, "编辑模型别名");
    assert_eq!(schema.alias_key_label, "模型别名");
    assert_eq!(schema.alias_key_placeholder, "例如 default-chat");
    assert_eq!(schema.alias_target_label, "目标路线或模型");
    assert_eq!(schema.alias_target_placeholder, "例如 claude-sonnet-4");
    assert_eq!(schema.default_route_label, "默认模型路线");
    assert_eq!(
        schema.default_route_placeholder,
        "未指定模型时使用的默认路线"
    );
    assert_eq!(schema.strategy_options().len(), 4);
    assert_eq!(schema.strategy_label("failover"), "按顺序故障转移");
    assert_eq!(schema.strategy_label("round_robin"), "轮询分摊");
    assert_eq!(schema.strategy_label("random"), "随机分配");
    assert_eq!(schema.strategy_label("latency_weighted"), "低延迟优先");
    assert_eq!(
        schema.route_field_description("allow_cross_zone_fallback"),
        Some("仅在显式开启时允许跨节点切换")
    );

    // Entering `PageId::Routing` with active `router-core` triggers `Command::LoadPluginUi`.
    let (mut live, mut rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Dark, true);
    shell.live = Some(live);
    let _ = render_routing_offscreen(&mut shell, true);

    let mut requested_load = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, Command::LoadPluginUi(ref id) if id == "router-core") {
            requested_load = true;
        }
    }
    assert!(
        requested_load,
        "active router-core without cached describe must dispatch Command::LoadPluginUi"
    );

    // Once describe arrives, composer initializes and renders all schema-declared fields cleanly.
    if let Some(l) = shell.live.as_mut() {
        l.plugin_ui_cache
            .insert("router-core".into(), sample_router_describe());
    }
    let snap = {
        let live_ref = shell.live.as_ref().expect("live");
        let caps = effective_provider_capabilities(live_ref);
        let cfg = effective_router_config(&live_ref.router_config, &live_ref.router_settings);
        RouteEditorState::build_snapshot(live_ref, &caps, &cfg)
    };
    shell.models_ui.route_editor.open_new_composer(&snap);
    assert_eq!(
        shell
            .models_ui
            .route_editor
            .composer_form
            .select
            .get("strategy")
            .map(String::as_str),
        Some("failover")
    );
    let _ = render_routing_offscreen(&mut shell, true);
}

#[core::prelude::v1::test]
fn route_and_alias_submissions_validate_via_router_plugin_and_surface_errors() {
    let (mut live, mut rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    live.router_config = RouterConfigDto {
        default_route: Some("existing".into()),
        aliases: BTreeMap::from([("a1".into(), "existing".into())]),
        routes: vec![RouterRouteDto {
            name: "existing".into(),
            strategy: "failover".into(),
            candidates: vec![RouterCandidateDto {
                model: "gpt-5".into(),
                ..RouterCandidateDto::default()
            }],
            ..RouterRouteDto::default()
        }],
    };
    let caps = effective_provider_capabilities(&live);
    let cfg = effective_router_config(&live.router_config, &live.router_settings);
    let snap = RouteEditorState::build_snapshot(&live, &caps, &cfg);

    let mut editor = RouteEditorState::default();
    editor.open_new_composer(&snap);
    editor
        .composer_form
        .text
        .insert("name".into(), " coding-new ".into());
    editor
        .composer_form
        .select
        .insert("strategy".into(), "random".into());
    editor
        .composer_form
        .bools
        .insert("allow_cross_zone_fallback".into(), true);
    editor.composer_candidates = vec![CandidateDraftRow {
        dto: RouterCandidateDto {
            target: Some("provider".into()),
            plugin: Some("provider-openai".into()),
            provider: Some("openai".into()),
            model: "gpt-5".into(),
            ..RouterCandidateDto::default()
        },
    }];

    // 1. Submitting dispatches `validate_route` plugin action (does NOT save directly yet).
    editor.save_composed_route(&live.tx, &snap);
    assert!(editor.is_validating_route());
    match rx.try_recv().expect("hub command") {
        Command::Hub { request, .. } => match *request {
            Request::PluginUiAction {
                plugin_id,
                module,
                call,
            } => {
                assert_eq!(plugin_id, "router-core");
                assert_eq!(module, "default");
                assert_eq!(call["action"], "validate_route");
                assert_eq!(call["input"]["name"], "coding-new");
                assert_eq!(call["input"]["strategy"], "random");
                assert_eq!(call["input"]["allow_cross_zone_fallback"], true);
                assert_eq!(call["input"]["existing_names"], json!(["existing"]));
            }
            other => panic!("expected Request::PluginUiAction, got {other:?}"),
        },
        other => panic!("expected Command::Hub, got {other:?}"),
    }
    assert!(
        rx.try_recv().is_err(),
        "must not save before plugin validates"
    );

    // 2. Plugin validation error keeps composer open, sets error, and never saves.
    let err_kind = PendingRouterValidationKind::Route {
        next_cfg: snap.router_cfg.clone(),
        editing_original: None,
        fallback_name: "coding-new".into(),
        legacy_persisted: false,
    };
    editor.apply_validation_result(err_kind, Err("路线名已存在".into()), &live.tx);
    assert!(editor.composer_open);
    assert_eq!(editor.composer_error.as_deref(), Some("路线名已存在"));
    assert!(rx.try_recv().is_err());

    // 3. Plugin validation success applies normalized values and dispatches SaveRouterConfig.
    let mut staged_cfg = snap.router_cfg.clone();
    staged_cfg.routes.insert(
        0,
        RouterRouteDto {
            name: "coding-new".into(),
            strategy: "failover".into(),
            allow_cross_zone_fallback: false,
            ..RouterRouteDto::default()
        },
    );
    let ok_kind = PendingRouterValidationKind::Route {
        next_cfg: staged_cfg,
        editing_original: None,
        fallback_name: "coding-new".into(),
        legacy_persisted: false,
    };
    editor.apply_validation_result(
        ok_kind,
        Ok(Response::PluginUiAction(json!({
            "name": "coding-normalized",
            "strategy": "random",
            "allow_cross_zone_fallback": true
        }))),
        &live.tx,
    );
    assert!(!editor.composer_open);
    assert!(editor.composer_error.is_none());
    match rx.try_recv().expect("save router config") {
        Command::SaveRouterConfig(saved) => {
            assert_eq!(saved.routes[0].name, "coding-normalized");
            assert_eq!(saved.routes[0].strategy, "random");
            assert!(saved.routes[0].allow_cross_zone_fallback);
        }
        other => panic!("expected Command::SaveRouterConfig, got {other:?}"),
    }

    // 4. Alias submission validates via `validate_alias` and handles both error and success.
    editor.alias_key_text = "fast".into();
    editor.alias_target_text = "a1".into();
    editor.save_alias(&live.tx, &snap);
    assert!(editor.is_validating_alias());
    match rx.try_recv().expect("alias validation hub command") {
        Command::Hub { request, .. } => match *request {
            Request::PluginUiAction {
                plugin_id, call, ..
            } => {
                assert_eq!(plugin_id, "router-core");
                assert_eq!(call["action"], "validate_alias");
                assert_eq!(call["input"]["alias"], "fast");
                assert_eq!(call["input"]["target"], "a1");
                assert_eq!(call["input"]["existing_aliases"]["a1"], "existing");
            }
            other => panic!("expected Request::PluginUiAction, got {other:?}"),
        },
        other => panic!("expected Command::Hub, got {other:?}"),
    }

    let alias_err_kind = PendingRouterValidationKind::Alias {
        next_cfg: snap.router_cfg.clone(),
        editing_original: None,
        fallback_alias: "fast".into(),
        fallback_target: "a1".into(),
        legacy_persisted: false,
    };
    editor.apply_validation_result(alias_err_kind, Err("检测到循环别名".into()), &live.tx);
    assert_eq!(editor.alias_error.as_deref(), Some("检测到循环别名"));
    assert_eq!(editor.alias_key_text, "fast");
    assert!(rx.try_recv().is_err());

    let alias_ok_kind = PendingRouterValidationKind::Alias {
        next_cfg: snap.router_cfg.clone(),
        editing_original: None,
        fallback_alias: "fast".into(),
        fallback_target: "a1".into(),
        legacy_persisted: false,
    };
    editor.apply_validation_result(
        alias_ok_kind,
        Ok(Response::PluginUiAction(json!({
            "alias": "fast-chat",
            "target": "existing"
        }))),
        &live.tx,
    );
    assert!(editor.alias_error.is_none());
    assert!(editor.alias_key_text.is_empty());
    match rx.try_recv().expect("save alias config") {
        Command::SaveRouterConfig(saved) => {
            assert_eq!(
                saved.aliases.get("fast-chat").map(String::as_str),
                Some("existing")
            );
        }
        other => panic!("expected Command::SaveRouterConfig, got {other:?}"),
    }

    // 5. Payload builders exclude `editing_original` when updating in place.
    let edit_route_call = build_validate_route_call(
        "existing",
        "failover",
        false,
        &[],
        &snap.router_cfg.routes,
        Some("existing"),
    );
    assert_eq!(edit_route_call["input"]["existing_names"], json!([]));
    let edit_alias_call =
        build_validate_alias_call("a1", "coding", &snap.router_cfg.aliases, Some("a1"));
    assert_eq!(edit_alias_call["input"]["existing_aliases"], json!({}));
}

#[core::prelude::v1::test]
fn master_detail_routes_and_protocol_workspace_interactions_update_frames() {
    use zenpie_api::{ProtocolCapabilities, ProtocolPair};

    use super::route_editor::ROUTE_RAIL_W;

    assert!((ROUTE_RAIL_W - 260.0).abs() < f32::EPSILON);

    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    live.router_config = RouterConfigDto {
        default_route: Some("coding".into()),
        aliases: BTreeMap::from([
            ("default-chat".into(), "coding".into()),
            ("cheap".into(), "fast".into()),
        ]),
        routes: vec![
            RouterRouteDto {
                name: "coding".into(),
                strategy: "failover".into(),
                candidates: vec![
                    RouterCandidateDto {
                        target: Some("provider".into()),
                        provider: Some("anthropic".into()),
                        model: "claude-sonnet-4".into(),
                        protocol: Some("anthropic".into()),
                        ..RouterCandidateDto::default()
                    },
                    RouterCandidateDto {
                        target: Some("provider".into()),
                        provider: Some("openrouter".into()),
                        model: "claude-sonnet-4".into(),
                        protocol: Some("openai_chat".into()),
                        ..RouterCandidateDto::default()
                    },
                ],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "fast".into(),
                strategy: "round_robin".into(),
                candidates: vec![RouterCandidateDto {
                    target: Some("provider".into()),
                    provider: Some("openai".into()),
                    model: "gpt-4.1-mini".into(),
                    protocol: Some("openai_chat".into()),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
    };

    let protos = ["openai_chat", "openai_responses", "anthropic", "gemini"];
    let mut pairs = Vec::new();
    for from in protos {
        for to in protos {
            if from != to {
                pairs.push(ProtocolPair {
                    from: from.into(),
                    to: to.into(),
                    streaming: true,
                });
            }
        }
    }
    live.protocol.active_plugin = Some("builtin".into());
    live.protocol.capabilities = Some(ProtocolCapabilities {
        schema_version: 1,
        protocols: protos.iter().map(|s| (*s).into()).collect(),
        pairs,
        supports_strict: true,
        endpoints: Vec::new(),
        ..ProtocolCapabilities::default()
    });

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.routing_section = RoutingSection::Routes;

    // 1. Master-Detail route selection changes rendered detail canvas
    let coding_px = render_routing_offscreen(&mut shell, false);
    shell.models_ui.route_editor.selected_item = Some("route::fast".into());
    let fast_px = render_routing_offscreen(&mut shell, false);
    assert_ne!(
        coding_px, fast_px,
        "selecting another custom route in left rail must update right detail canvas"
    );

    // 2. Expanding inline route-scoped alias composer updates canvas
    shell.models_ui.route_editor.route_alias_add_open = true;
    let alias_open_px = render_routing_offscreen(&mut shell, false);
    assert_ne!(
        fast_px, alias_open_px,
        "opening route-scoped inline alias input must update detail canvas"
    );

    // 3. Consolidated Master-Detail protocol & quickstart selection + engine drawer on `PageId::Gateway`
    shell.open_protocol_details();
    shell.models_ui.protocol_ui.selected_protocol = Some("openai_chat".into());
    let proto_openai_px = render_routing_offscreen(&mut shell, false);

    shell.models_ui.protocol_ui.selected_protocol = Some("anthropic".into());
    let proto_anthropic_px = render_routing_offscreen(&mut shell, false);
    assert_ne!(
        proto_openai_px, proto_anthropic_px,
        "selecting another protocol in left rail must update 1×N mapping and quickstart workspace"
    );

    shell.models_ui.protocol_ui.matrix_drawer_open = true;
    let drawer_px = render_routing_offscreen(&mut shell, false);
    assert_ne!(
        proto_anthropic_px, drawer_px,
        "opening protocol engine & telemetry drawer must overlay the quickstart workspace"
    );

    if let Ok(dump_dir) = std::env::var("ZENPIE_DUMP_ROUTING_PNG") {
        let dir = std::path::PathBuf::from(dump_dir);
        let _ = std::fs::create_dir_all(&dir);
        let fonts = crate::ui::build_font_set(None, None);
        let dump_frame = |sh: &mut ShellView, dark: bool, filename: &str| {
            let preset = if dark {
                crate::tokens::ThemePreset::GraphiteDark
            } else {
                crate::tokens::ThemePreset::GraphiteLight
            };
            let appearance = if dark {
                crate::tokens::AppearanceMode::Dark
            } else {
                crate::tokens::AppearanceMode::Light
            };
            let palette =
                crate::tokens::Palette::for_preset(preset, crate::tokens::AccentPreset::Graphite);
            sh.theme_preset = preset;
            sh.appearance_mode = appearance;
            sh.palette = palette;
            let mut off = Offscreen::with_fonts(1280.0, 820.0, 2.0, &fonts).expect("offscreen");
            let mut ctx = Context::new(crate::ui::palette_to_cpui_theme(&palette, true));
            ctx.set_locale(cpui::Locale::zh_cn());
            ctx.frame(&mut off, sh);
            ctx.frame(&mut off, sh);
            let snap = off.snapshot();
            let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
            for &px in &snap.pixels {
                rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
            }
            let bmp = cpui::Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bmp");
            let png = cpui::ClipboardImage::from_bitmap(&bmp)
                .expect("png")
                .into_png();
            std::fs::write(dir.join(filename), png).expect("write png");
        };

        if let Some(l) = shell.live.as_mut() {
            l.protocol_catalog = serde_json::from_value(json!({
                "base_url": "http://127.0.0.1:8787",
                "supports_strict": true,
                "protocols": [
                    {
                        "id": "openai_chat", "category": "chat",
                        "label": "OpenAI Chat", "short_label": "OpenAI Chat",
                        "method": "POST", "endpoint_path": "/v1/chat/completions",
                        "method_path": "POST /v1/chat/completions",
                        "typical_clients": "Cursor · ChatBox · OpenCode",
                        "usage_note": "最通用的对话接口协议"
                    },
                    {
                        "id": "anthropic", "category": "chat",
                        "label": "Anthropic Messages", "short_label": "Anthropic",
                        "method": "POST", "endpoint_path": "/v1/messages",
                        "method_path": "POST /v1/messages",
                        "typical_clients": "Claude Code · Cline",
                        "usage_note": "Claude 原生工具调用协议"
                    },
                    {
                        "id": "openai_responses", "category": "chat",
                        "label": "OpenAI Responses", "short_label": "Responses",
                        "method": "POST", "endpoint_path": "/v1/responses",
                        "method_path": "POST /v1/responses",
                        "typical_clients": "Codex CLI · OpenAI 新版 SDK",
                        "usage_note": "支持推理与多模态响应流"
                    },
                    {
                        "id": "gemini", "category": "chat",
                        "label": "Google Gemini", "short_label": "Gemini",
                        "method": "POST", "endpoint_path": "/v1beta/models/{model}:generateContent",
                        "method_path": "POST /v1beta/models/...",
                        "typical_clients": "Gemini CLI · Google SDK",
                        "usage_note": "Gemini 原生接口协议"
                    },
                    {
                        "id": "embeddings", "category": "passthrough",
                        "label": "向量 Embeddings", "short_label": "Embeddings",
                        "method": "POST", "endpoint_path": "/v1/embeddings",
                        "method_path": "POST /v1/embeddings",
                        "typical_clients": "向量检索与知识库客户端",
                        "usage_note": "按原协议直接转发"
                    }
                ]
            }))
            .ok();
            l.protocol_snippets = serde_json::from_value(json!({
                "base_url": "http://127.0.0.1:8787",
                "snippets": [
                    {
                        "protocol_id": "anthropic",
                        "label": "Anthropic Messages",
                        "short_label": "Anthropic",
                        "curl": "curl -X POST {base_url}/v1/messages \\\n  -H \"x-api-key: $ZENPIE_API_KEY\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{\"model\":\"coding\",\"max_tokens\":1024,\"messages\":[{\"role\":\"user\",\"content\":\"你好\"}]}'",
                        "python_sdk": "from anthropic import Anthropic\nclient = Anthropic(base_url=\"{base_url}\", api_key=\"$ZENPIE_API_KEY\")"
                    }
                ]
            })).ok();
        }

        shell.goto(PageId::Routing);
        shell.models_ui.routing_section = RoutingSection::Routes;
        shell.models_ui.route_editor.selected_item = Some("route::coding".into());
        shell.models_ui.route_editor.route_alias_add_open = false;
        dump_frame(&mut shell, false, "actual-routes-light.png");

        shell.open_protocol_details();
        shell.models_ui.protocol_ui.selected_protocol = Some("anthropic".into());
        shell.models_ui.protocol_ui.matrix_drawer_open = false;
        dump_frame(&mut shell, false, "actual-protocol-light.png");

        shell.models_ui.protocol_ui.matrix_drawer_open = true;
        dump_frame(&mut shell, true, "actual-protocol-drawer-dark.png");
    }
}

#[core::prelude::v1::test]
fn route_rail_copy_icons_copy_custom_and_auto_names_without_changing_selection() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    live.router_config = RouterConfigDto {
        default_route: Some("coding-main".into()),
        aliases: BTreeMap::new(),
        routes: vec![
            RouterRouteDto {
                name: "coding-main".into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "claude-sonnet-4".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "fast-backup".into(),
                strategy: "round_robin".into(),
                candidates: vec![RouterCandidateDto {
                    model: "gpt-4.1-mini".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: "openai/gpt-5.4".into(),
                strategy: "failover".into(),
                auto_discovered: true,
                candidates: vec![RouterCandidateDto {
                    model: "gpt-5.4".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
    };

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.routing_section = RoutingSection::Routes;
    shell.models_ui.route_editor.selected_item = Some("route::coding-main".into());
    shell.models_ui.route_editor.show_auto_routes = true;

    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let click_copy = |ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, name: &str| {
        let buttons = super::route_rail::LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow().clone());
        let rect = buttons
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected copy icon for {name:?} in {buttons:?}"));
        assert!(
            rect.w > 0.0 && rect.h > 0.0 && rect.x + rect.w <= 490.0,
            "copy icon must render inside left rail: {rect:?}"
        );
        let cx = rect.x + rect.w * 0.5;
        let cy = rect.y + rect.h * 0.5;
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(off, shell);
        ctx.input.pressed = false;
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(off, shell);
        ctx.input.released = false;
        ctx.frame(off, shell);
    };

    // Clicking copy on an unselected custom route copies it without switching selection.
    click_copy(&mut ctx, &mut off, &mut shell, "fast-backup");
    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some("route::coding-main")
    );
    assert_eq!(
        shell
            .models_ui
            .route_editor
            .copied_route
            .as_ref()
            .map(|(n, _)| n.as_str()),
        Some("fast-backup")
    );
    assert_eq!(
        shell.toast_last_text.as_deref(),
        Some("已复制「fast-backup」")
    );

    // Clicking copy on an auto-synced model copies it without switching selection.
    click_copy(&mut ctx, &mut off, &mut shell, "openai/gpt-5.4");
    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some("route::coding-main")
    );
    assert_eq!(
        shell
            .models_ui
            .route_editor
            .copied_route
            .as_ref()
            .map(|(n, _)| n.as_str()),
        Some("openai/gpt-5.4")
    );
    assert_eq!(
        shell.toast_last_text.as_deref(),
        Some("已复制「openai/gpt-5.4」")
    );
}

#[core::prelude::v1::test]
fn custom_route_rail_items_render_visible_name_and_select_on_click() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.router_status = Some(active_router_status());
    live.plugin_ui_cache
        .insert("router-core".into(), sample_router_describe());
    let long_name = "deepseek-v4-1-flash-very-long-custom-route-name";
    let short_name = "deepseek-v4-1-flash";
    live.router_config = RouterConfigDto {
        default_route: Some(long_name.into()),
        aliases: BTreeMap::from([("ds".into(), short_name.into())]),
        routes: vec![
            RouterRouteDto {
                name: short_name.into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "deepseek/deepseek-v4.1-flash".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
            RouterRouteDto {
                name: long_name.into(),
                strategy: "failover".into(),
                candidates: vec![RouterCandidateDto {
                    model: "deepseek-flash".into(),
                    ..RouterCandidateDto::default()
                }],
                ..RouterRouteDto::default()
            },
        ],
    };

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.routing_section = RoutingSection::Routes;
    shell.models_ui.route_editor.selected_item = Some(format!("route::{short_name}"));

    let fonts = crate::ui::build_font_set(None, None);
    let mut off = Offscreen::with_fonts(1280.0, 820.0, 1.0, &fonts).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let rows = super::route_rail::LAST_CUSTOM_ROUTE_ROWS.with(|slot| slot.borrow().clone());
    let copies = super::route_rail::LAST_ROUTE_COPY_BUTTONS.with(|slot| slot.borrow().clone());
    let snap = off.snapshot();

    for name in [short_name, long_name] {
        let row_rect = rows
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected custom route row rect for {name:?}"));
        let copy_rect = copies
            .iter()
            .find_map(|(n, r)| (n == name).then_some(*r))
            .unwrap_or_else(|| panic!("expected copy button rect for {name:?}"));

        assert!(
            row_rect.w >= 160.0 && row_rect.h >= 44.0,
            "custom route {name:?} row must fit title + subtitle without collapsing: {row_rect:?}"
        );
        assert!(
            copy_rect.x > row_rect.x + 100.0 && copy_rect.x + copy_rect.w <= 490.0,
            "custom route {name:?} copy icon must stay aligned on right inside left rail: row={row_rect:?}, copy={copy_rect:?}"
        );

        let x0 = ((row_rect.x + 8.0).max(0.0) as usize).min(snap.width as usize);
        let x1 = ((copy_rect.x - 4.0).max(0.0) as usize).min(snap.width as usize);
        let y0 = ((row_rect.y + 4.0).max(0.0) as usize).min(snap.height as usize);
        let y1 = ((row_rect.y + row_rect.h - 4.0).max(0.0) as usize).min(snap.height as usize);
        let mut distinct = std::collections::HashSet::new();
        for y in y0..y1 {
            let row = y * snap.width as usize;
            for x in x0..x1 {
                distinct.insert(snap.pixels[row + x]);
            }
        }
        assert!(
            distinct.len() > 4,
            "custom route {name:?} text area left of copy icon must paint visible glyphs, got only {} colors in x={x0}..{x1}, y={y0}..{y1}",
            distinct.len()
        );
    }

    // Clicking the text area of the unselected custom route switches selection.
    let target = rows
        .iter()
        .find_map(|(n, r)| (n == long_name).then_some(*r))
        .expect("long_name row rect");
    ctx.input.pointer = Some((target.x + 24.0, target.y + target.h * 0.5));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.released = false;
    ctx.frame(&mut off, &mut shell);

    assert_eq!(
        shell.models_ui.route_editor.selected_item.as_deref(),
        Some(format!("route::{long_name}").as_str())
    );
}
