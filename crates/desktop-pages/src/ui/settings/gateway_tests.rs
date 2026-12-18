use cpui::{Bitmap, ClipboardImage, Context, Locale, Offscreen, Snapshot};
use serde_json::json;
use zenpie_api::{
    MiddlewareRuntimeStatus, ObserverRuntimeStatus, PipelineStatus, ProtocolCapabilities,
    ProtocolPair,
};

use super::gateway::{GatewayTab, LAST_GATEWAY_PROBE};
use super::gateway_quickstart::customize_protocol_snippet;
use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
use crate::session::{Command, IssuedKeyBanner};
use crate::shell::PageId;
use crate::tokens::{AccentPreset, AppearanceMode, ThemeMode};
use crate::ui::ShellView;
use crate::ui::protocol::{
    ProtocolCatalogItem, ProtocolCatalogMeta, ProtocolSnippetItem, ProtocolSnippetsMeta,
};
use crate::ui::theme_sync::{build_font_set, palette_to_cpui_theme};

fn click_point(ctx: &mut Context, off: &mut Offscreen, app: &mut ShellView, x: f32, y: f32) {
    ctx.input.pointer = Some((x, y));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(off, app);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.input.down = false;
    ctx.frame(off, app);
    ctx.input.released = false;
    ctx.frame(off, app);
}

fn find_bounds_containing(ctx: &Context, needle: &str) -> Option<cpui::Rect> {
    ctx.accessibility().nodes.iter().find_map(|(_, node)| {
        let text = node.label().or_else(|| node.value())?;
        if text.contains(needle) {
            node.bounds().map(|b| {
                cpui::Rect::new(
                    b.x0 as f32,
                    b.y0 as f32,
                    (b.x1 - b.x0) as f32,
                    (b.y1 - b.y0) as f32,
                )
            })
        } else {
            None
        }
    })
}

fn encode_png(snap: &Snapshot) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
        rgba.extend_from_slice(&[r, g, b, 0xFF]);
    }
    let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
    ClipboardImage::from_bitmap(&bmp)
        .expect("png encode")
        .into_png()
}

fn rich_gateway_shell() -> (ShellView, tokio::sync::mpsc::UnboundedReceiver<Command>) {
    let mut app = ShellView::new(PageId::Gateway, ThemeMode::Light, false)
        .with_preview_live()
        .with_preview_appearance(
            ThemeMode::Light.default_preset(),
            AppearanceMode::Light,
            AccentPreset::Graphite,
            true,
        );
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    if let Some(live) = app.live.as_mut() {
        live.tx = tx;
        live.issued_key = Some(IssuedKeyBanner {
            kind: "AI 调用密钥".into(),
            id: "key_claude_local".into(),
            label: "Claude Code 本地调用".into(),
            secret: "zp-sk-live-9f8a2c••••••e41b".into(),
        });
        if let Some(first_key) = live.api_keys.first_mut() {
            first_key.profile = Some("corp-intranet".into());
        }
        live.api_keys.push(zenpie_api::KeySummary {
            id: "key_sync_pi".into(),
            label: "Desktop Sync (pi)".into(),
            agent: Some("pi".into()),
            allowed_zones: Vec::new(),
            allowed_envs: Vec::new(),
            profile: None,
            created_at: 1_700_000_100,
        });
        live.protocol_catalog = Some(ProtocolCatalogMeta {
            base_url: "http://127.0.0.1:3625".into(),
            protocols: vec![
                ProtocolCatalogItem {
                    id: "openai_chat".into(),
                    category: "chat".into(),
                    label: "OpenAI Chat".into(),
                    short_label: "Chat".into(),
                    method: "POST".into(),
                    endpoint_path: Some("/v1/chat/completions".into()),
                    stream_endpoint_path: None,
                    method_path: "POST /v1/chat/completions".into(),
                    typical_clients: "OpenAI SDK / 通用客户端".into(),
                    usage_note: "标准对话接口".into(),
                    full_url: None,
                },
                ProtocolCatalogItem {
                    id: "openai_responses".into(),
                    category: "chat".into(),
                    label: "OpenAI Responses".into(),
                    short_label: "Responses".into(),
                    method: "POST".into(),
                    endpoint_path: Some("/v1/responses".into()),
                    stream_endpoint_path: None,
                    method_path: "POST /v1/responses".into(),
                    typical_clients: "Codex / Responses SDK".into(),
                    usage_note: "新一代工具调用接口".into(),
                    full_url: None,
                },
                ProtocolCatalogItem {
                    id: "anthropic".into(),
                    category: "chat".into(),
                    label: "Anthropic Messages".into(),
                    short_label: "Anthropic".into(),
                    method: "POST".into(),
                    endpoint_path: Some("/v1/messages".into()),
                    stream_endpoint_path: None,
                    method_path: "POST /v1/messages".into(),
                    typical_clients: "Claude Code / Anthropic SDK".into(),
                    usage_note: "Claude 原生接口".into(),
                    full_url: None,
                },
                ProtocolCatalogItem {
                    id: "gemini".into(),
                    category: "chat".into(),
                    label: "Google Gemini".into(),
                    short_label: "Gemini".into(),
                    method: "POST".into(),
                    endpoint_path: Some("/v1beta/models/{model}:generateContent".into()),
                    stream_endpoint_path: None,
                    method_path: "POST /v1beta/models/{model}:generateContent".into(),
                    typical_clients: "Gemini SDK".into(),
                    usage_note: "Gemini 生成接口".into(),
                    full_url: None,
                },
            ],
            supports_strict: true,
            matrix_summary: "4×4 全向流式互转".into(),
            matrix_note: "协议相同时优先直接转发，协议不同时自动互转请求与流式响应。".into(),
            strict_note: String::new(),
        });
        live.protocol_snippets = Some(ProtocolSnippetsMeta {
            base_url: "http://127.0.0.1:3625".into(),
            snippets: vec![
                ProtocolSnippetItem {
                    protocol_id: "openai_chat".into(),
                    label: "OpenAI Chat".into(),
                    short_label: "OpenAI Chat".into(),
                    curl: "curl -X POST {base_url}/v1/chat/completions \\\n  -H \"Authorization: Bearer <YOUR_API_KEY>\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{\n    \"model\": \"claude-sonnet-4\",\n    \"messages\": [\n      {\"role\": \"user\", \"content\": \"你好，请介绍一下 ZenPie\"}\n    ]\n  }'".into(),
                    python_sdk: "from openai import OpenAI\n\nclient = OpenAI(base_url=\"{base_url}/v1\", api_key=\"<YOUR_API_KEY>\")\nresp = client.chat.completions.create(\n    model=\"claude-sonnet-4\",\n    messages=[{\"role\": \"user\", \"content\": \"你好，请介绍一下 ZenPie\"}],\n)\nprint(resp.choices[0].message.content)".into(),
                },
                ProtocolSnippetItem {
                    protocol_id: "openai_responses".into(),
                    label: "OpenAI Responses".into(),
                    short_label: "OpenAI Responses".into(),
                    curl: "curl -X POST {base_url}/v1/responses \\\n  -H \"Authorization: Bearer <YOUR_API_KEY>\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{\"model\": \"gpt-5.3-codex\", \"input\": \"你好\"}'".into(),
                    python_sdk: "from openai import OpenAI\nclient = OpenAI(base_url=\"{base_url}/v1\", api_key=\"<YOUR_API_KEY>\")\nresp = client.responses.create(model=\"gpt-5.3-codex\", input=\"你好\")".into(),
                },
                ProtocolSnippetItem {
                    protocol_id: "anthropic".into(),
                    label: "Anthropic".into(),
                    short_label: "Anthropic".into(),
                    curl: "curl -X POST {base_url}/v1/messages \\\n  -H \"x-api-key: <YOUR_API_KEY>\" \\\n  -H \"Content-Type: application/json\" \\\n  -d '{\"model\": \"claude-sonnet-4\", \"max_tokens\": 256, \"messages\": [{\"role\": \"user\", \"content\": \"你好\"}]}'".into(),
                    python_sdk: "import anthropic\nclient = anthropic.Anthropic(base_url=\"{base_url}\", api_key=\"<YOUR_API_KEY>\")\nmsg = client.messages.create(model=\"claude-sonnet-4\", max_tokens=256, messages=[{\"role\": \"user\", \"content\": \"你好\"}])".into(),
                },
                ProtocolSnippetItem {
                    protocol_id: "gemini".into(),
                    label: "Gemini".into(),
                    short_label: "Gemini".into(),
                    curl: "curl -X POST {base_url}/v1beta/models/claude-sonnet-4:generateContent \\\n  -H \"x-goog-api-key: <YOUR_API_KEY>\" \\\n  -d '{\"contents\": [{\"parts\": [{\"text\": \"你好\"}]}]}'".into(),
                    python_sdk: "from google import genai\nclient = genai.Client(api_key=\"<YOUR_API_KEY>\")".into(),
                },
            ],
        });
        let protos: Vec<String> = ["openai_chat", "openai_responses", "anthropic", "gemini"]
            .into_iter()
            .map(String::from)
            .collect();
        let mut pairs = Vec::new();
        for f in &protos {
            for t in &protos {
                if f != t {
                    pairs.push(ProtocolPair {
                        from: f.clone(),
                        to: t.clone(),
                        streaming: true,
                    });
                }
            }
        }
        live.protocol.capabilities = Some(ProtocolCapabilities {
            schema_version: 1,
            protocols: protos,
            pairs,
            supports_strict: true,
            ..Default::default()
        });
        live.pipeline = PipelineStatus {
            middlewares: vec![
                MiddlewareRuntimeStatus {
                    plugin_id: "middleware-redact".into(),
                    active: true,
                    enabled: true,
                    requests_processed: 128,
                    short_circuited: 0,
                    error_count: 0,
                    timeout_ms: 500,
                    ..Default::default()
                },
                MiddlewareRuntimeStatus {
                    plugin_id: "middleware-ratelimit".into(),
                    active: true,
                    enabled: true,
                    requests_processed: 128,
                    short_circuited: 3,
                    error_count: 0,
                    timeout_ms: 200,
                    ..Default::default()
                },
            ],
            observers: vec![
                ObserverRuntimeStatus {
                    plugin_id: "obs-local".into(),
                    active: true,
                    enabled: true,
                    queue_capacity: 1024,
                    queued: 3,
                    delivered_events: 42,
                    dropped_events: 0,
                    error_count: 0,
                    ..Default::default()
                },
                ObserverRuntimeStatus {
                    plugin_id: "obs-remote".into(),
                    active: true,
                    enabled: true,
                    queue_capacity: 1024,
                    queued: 1,
                    delivered_events: 18,
                    dropped_events: 2,
                    error_count: 0,
                    ..Default::default()
                },
            ],
            live_body_handles: 0,
        };
        live.local_plugins = Some(LocalPluginsSnapshot {
            installed: vec![
                InstalledPluginRow {
                    id: "middleware-redact".into(),
                    name: "敏感信息脱敏".into(),
                    version: "0.1.0".into(),
                    kind: "wasm".into(),
                    slots: vec!["middleware".into()],
                    host: PluginHost::Gateway,
                    source: "official".into(),
                    enabled: true,
                    active: true,
                    state_label: "已激活".into(),
                    sha256: None,
                    update: None,
                    can_rollback: false,
                    pinned: false,
                    pending_reasons: Vec::new(),
                    capabilities: json!({}),
                },
                InstalledPluginRow {
                    id: "middleware-ratelimit".into(),
                    name: "请求限流保护".into(),
                    version: "0.1.0".into(),
                    kind: "wasm".into(),
                    slots: vec!["middleware".into()],
                    host: PluginHost::Gateway,
                    source: "official".into(),
                    enabled: true,
                    active: true,
                    state_label: "已激活".into(),
                    sha256: None,
                    update: None,
                    can_rollback: false,
                    pinned: false,
                    pending_reasons: Vec::new(),
                    capabilities: json!({}),
                },
                InstalledPluginRow {
                    id: "obs-local".into(),
                    name: "用量记录与上下文分析".into(),
                    version: "0.1.0".into(),
                    kind: "wasm".into(),
                    slots: vec!["observer".into()],
                    host: PluginHost::Gateway,
                    source: "official".into(),
                    enabled: true,
                    active: true,
                    state_label: "已激活".into(),
                    sha256: None,
                    update: None,
                    can_rollback: false,
                    pinned: false,
                    pending_reasons: Vec::new(),
                    capabilities: json!({ "storage": true }),
                },
                InstalledPluginRow {
                    id: "obs-remote".into(),
                    name: "远端异步上报".into(),
                    version: "0.1.0".into(),
                    kind: "wasm".into(),
                    slots: vec!["observer".into()],
                    host: PluginHost::Gateway,
                    source: "official".into(),
                    enabled: true,
                    active: true,
                    state_label: "已激活".into(),
                    sha256: None,
                    update: None,
                    can_rollback: false,
                    pinned: false,
                    pending_reasons: Vec::new(),
                    capabilities: json!({ "declared_hosts": ["otel.example.com"] }),
                },
            ],
            ..Default::default()
        });
    }
    (app, rx)
}

#[core::prelude::v1::test]
fn customize_protocol_snippet_replaces_model_and_preserves_key_placeholder() {
    let curl = "curl -X POST http://127.0.0.1:3625/v1/chat/completions -H \"Authorization: Bearer <YOUR_API_KEY>\" -d '{\"model\": \"old-model\"}'";
    let updated = customize_protocol_snippet(curl, Some("gpt-5.3-codex"));
    assert!(updated.contains("Bearer <YOUR_API_KEY>"));
    assert!(updated.contains("\"model\": \"gpt-5.3-codex\""));

    let py = "client = OpenAI(api_key=\"<YOUR_API_KEY>\")\nclient.chat.completions.create(model=\"old-model\")";
    let updated_py = customize_protocol_snippet(py, Some("mimo-v2-pro"));
    assert!(updated_py.contains("api_key=\"<YOUR_API_KEY>\""));
    assert!(updated_py.contains("model=\"mimo-v2-pro\""));
}

#[core::prelude::v1::test]
fn gateway_three_tabs_render_layout_order_and_actions_cleanly() {
    let (mut app, mut rx) = rich_gateway_shell();
    let fonts = build_font_set(None, None);
    let theme = palette_to_cpui_theme(app.palette(), true);
    let mut ctx = Context::new(theme);
    ctx.set_locale(Locale::zh_cn());
    let mut off = Offscreen::with_fonts(1440.0, 900.0, 1.0, &fonts).expect("offscreen");

    ctx.frame(&mut off, &mut app);
    ctx.frame(&mut off, &mut app);

    let probe1 = LAST_GATEWAY_PROBE.with(|slot| slot.borrow().clone());
    assert_eq!(probe1.active_tab, GatewayTab::KeysAndRules);
    let tab1_rect = probe1.tab_rects[0].expect("tab1 bounds");
    let tab2_rect = probe1.tab_rects[1].expect("tab2 bounds");
    let tab3_rect = probe1.tab_rects[2].expect("tab3 bounds");
    let endpoint_rect = probe1.endpoint_strip_rect.expect("endpoint strip bounds");
    let create_key_rect = find_bounds_containing(&ctx, "创建密钥").expect("create key button");
    let delete_key_rect = find_bounds_containing(&ctx, "删除").expect("delete key row button");
    let add_rule_rect = find_bounds_containing(&ctx, "新增规则").expect("add rule button");
    let create_admin_rect =
        find_bounds_containing(&ctx, "创建管理密钥").expect("create admin key button");
    let restart_rect =
        find_bounds_containing(&ctx, "重启服务").expect("gateway instance card restart icon");
    let stop_rect =
        find_bounds_containing(&ctx, "停止服务").expect("gateway instance card stop icon");
    let header_rect = probe1
        .endpoint_identity_rect
        .expect("gateway instance card header bounds");
    assert!(
        restart_rect.y >= header_rect.y - 1.0
            && restart_rect.y + restart_rect.h <= header_rect.y + header_rect.h + 1.0
            && stop_rect.y >= header_rect.y - 1.0
            && stop_rect.y + stop_rect.h <= header_rect.y + header_rect.h + 1.0
            && restart_rect.x < stop_rect.x
            && restart_rect.x > header_rect.x + header_rect.w * 0.6,
        "restart and stop icon buttons must sit on the right side of the 网关实例 card header (header={header_rect:?}, restart={restart_rect:?}, stop={stop_rect:?})"
    );
    assert!(
        find_bounds_containing(&ctx, "网关实例").is_some(),
        "gateway instance card must display main title 网关实例"
    );
    assert!(
        find_bounds_containing(&ctx, "实例版本").is_some()
            && find_bounds_containing(&ctx, "网关地址").is_some()
            && find_bounds_containing(&ctx, "管理地址").is_some(),
        "gateway instance card must render 3 columns: 实例版本, 网关地址, 管理地址"
    );
    let col0 = probe1.endpoint_col_rects[0].expect("实例版本 col");
    let col1 = probe1.endpoint_col_rects[1].expect("网关地址 col");
    let col2 = probe1.endpoint_col_rects[2].expect("管理地址 col");
    assert!(
        (col0.y - col1.y).abs() <= 4.0
            && (col1.y - col2.y).abs() <= 4.0
            && col0.x < col1.x
            && col1.x < col2.x,
        "gateway instance card must lay out 实例版本 / 网关地址 / 管理地址 in a single 3-column row (cols={:?})",
        probe1.endpoint_col_rects
    );
    assert!(
        find_bounds_containing(&ctx, "复制编号").is_none(),
        "right-side 复制编号 button must be removed in favor of inline compact copy icon"
    );

    assert!(
        endpoint_rect.h >= 44.0,
        "gateway node strip must not collapse (endpoint={endpoint_rect:?})"
    );
    assert!(
        tab1_rect.y < endpoint_rect.y,
        "endpoint strip must sit inside Tab 1 below the tab bar (tab1={tab1_rect:?}, endpoint={endpoint_rect:?})"
    );
    assert!(
        endpoint_rect.y < create_key_rect.y && create_key_rect.y < delete_key_rect.y,
        "create key button must sit inside AI 调用密钥 card header below endpoint strip (endpoint={endpoint_rect:?}, create={create_key_rect:?}, row={delete_key_rect:?})"
    );
    assert!(
        (add_rule_rect.y - create_admin_rect.y).abs() <= 6.0
            && add_rule_rect.x < create_admin_rect.x,
        "zone rules and admin keys cards must align side-by-side at 1440px (rules={add_rule_rect:?}, admin={create_admin_rect:?})"
    );

    let dump_dir = std::env::var("ZENPIE_DUMP_GATEWAY_SHOTS").ok();
    if let Some(dir) = &dump_dir {
        let _ = std::fs::create_dir_all(dir);
        let _ = std::fs::write(
            format!("{dir}/cpui-tab1-keys.png"),
            encode_png(off.snapshot()),
        );
    }

    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        tab2_rect.x + tab2_rect.w * 0.5,
        tab2_rect.y + tab2_rect.h * 0.5,
    );
    let probe2 = LAST_GATEWAY_PROBE.with(|slot| slot.borrow().clone());
    assert_eq!(probe2.active_tab, GatewayTab::QuickStart);
    assert!(
        probe2.endpoint_strip_rect.is_none(),
        "Tab 2 must NOT render the Tab 1 endpoint strip"
    );
    let qs_rect = probe2
        .quickstart_card_rect
        .expect("Tab 2 unified quickstart card bounds");
    let matrix_rect = probe2
        .matrix_card_rect
        .expect("Tab 2 4x4 matrix card bounds");
    let policy_rect = probe2
        .policy_card_rect
        .expect("Tab 2 compatibility policy card bounds");
    assert!(
        qs_rect.h >= 240.0,
        "Tab 2 unified master-detail card must not collapse (qs={qs_rect:?})"
    );
    assert!(
        qs_rect.y < matrix_rect.y
            && (matrix_rect.y - policy_rect.y).abs() <= 6.0
            && matrix_rect.x < policy_rect.x,
        "Tab 2 bottom 4x4 matrix and compatibility policy cards must align side-by-side below quickstart card at 1440px (qs={qs_rect:?}, matrix={matrix_rect:?}, policy={policy_rect:?})"
    );
    assert!(
        find_bounds_containing(&ctx, "复制示例").is_some(),
        "Tab 2 must render snippets copy action"
    );
    assert!(
        find_bounds_containing(&ctx, "复制地址").is_some(),
        "Tab 2 must render selected protocol endpoint copy action"
    );
    assert!(
        find_bounds_containing(&ctx, "Harness 同步").is_some(),
        "Tab 2 must render AI tool sync shortcut"
    );
    assert!(
        find_bounds_containing(&ctx, "管理引擎").is_some(),
        "Tab 2 must render protocol engine drawer trigger"
    );
    if let Some(dir) = &dump_dir {
        let _ = std::fs::write(
            format!("{dir}/cpui-tab2-quickstart.png"),
            encode_png(off.snapshot()),
        );
    }

    let engine_btn = find_bounds_containing(&ctx, "管理引擎").expect("engine drawer button");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        engine_btn.x + engine_btn.w * 0.5,
        engine_btn.y + engine_btn.h * 0.5,
    );
    assert!(
        app.models_ui.protocol_ui.matrix_drawer_open,
        "clicking 管理引擎 must open the slide-over engine drawer"
    );
    assert!(
        find_bounds_containing(&ctx, "前往插件市场安装").is_some(),
        "protocol engine drawer must render core protocol plugin slot controls"
    );
    if let Some(dir) = &dump_dir {
        let _ = std::fs::write(
            format!("{dir}/cpui-tab2-engine-drawer.png"),
            encode_png(off.snapshot()),
        );
    }
    app.models_ui.protocol_ui.matrix_drawer_open = false;
    ctx.frame(&mut off, &mut app);

    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        tab3_rect.x + tab3_rect.w * 0.5,
        tab3_rect.y + tab3_rect.h * 0.5,
    );
    let probe3 = LAST_GATEWAY_PROBE.with(|slot| slot.borrow().clone());
    assert_eq!(probe3.active_tab, GatewayTab::Pipeline);
    assert!(
        probe3.endpoint_strip_rect.is_none(),
        "Tab 3 must NOT render the Tab 1 endpoint strip"
    );
    assert!(
        find_bounds_containing(&ctx, "管理插件").is_some(),
        "Tab 3 must render middleware card actions"
    );
    assert!(
        find_bounds_containing(&ctx, "立即保存").is_some(),
        "Tab 3 must render observer flush actions"
    );
    assert!(
        find_bounds_containing(&ctx, "立即刷盘").is_none(),
        "Tab 3 must not expose raw engineering jargon 刷盘"
    );
    if let Some(dir) = &dump_dir {
        let _ = std::fs::write(
            format!("{dir}/cpui-tab3-pipeline.png"),
            encode_png(off.snapshot()),
        );
    }

    let adv_btn = find_bounds_containing(&ctx, "高级设置").expect("advanced policy toggle");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        adv_btn.x + adv_btn.w * 0.5,
        adv_btn.y + adv_btn.h * 0.5,
    );
    if let Some(dir) = &dump_dir {
        let _ = std::fs::write(
            format!("{dir}/cpui-tab3-pipeline-advanced.png"),
            encode_png(off.snapshot()),
        );
    }
    let chat_only = find_bounds_containing(&ctx, "仅 AI 对话").expect("chat only surface pill");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        chat_only.x + chat_only.w * 0.5,
        chat_only.y + chat_only.h * 0.5,
    );
    let fail_closed =
        find_bounds_containing(&ctx, "阻止本次请求").expect("fail-closed error policy pill");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        fail_closed.x + fail_closed.w * 0.5,
        fail_closed.y + fail_closed.h * 0.5,
    );
    let mut saved_surfaces = None;
    let mut saved_err_policy = None;
    while let Ok(cmd) = rx.try_recv() {
        if let Command::SavePipeline(cfg) = cmd
            && let Some(first) = cfg.middlewares.first()
        {
            if first.surfaces == vec![zenpie_api::PipelineSurface::Inference] {
                saved_surfaces = Some(first.surfaces.clone());
            }
            if first.on_error == zenpie_api::MiddlewareErrorPolicy::FailClosed {
                saved_err_policy = Some(first.on_error);
            }
        }
    }
    assert_eq!(
        saved_surfaces,
        Some(vec![zenpie_api::PipelineSurface::Inference]),
        "selecting 仅 AI 对话 must persist Inference-only surface"
    );
    assert_eq!(
        saved_err_policy,
        Some(zenpie_api::MiddlewareErrorPolicy::FailClosed),
        "selecting 阻止本次请求 must persist FailClosed policy"
    );

    let flush_all_rect = find_bounds_containing(&ctx, "全部立即保存").expect("flush all button");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        flush_all_rect.x + flush_all_rect.w * 0.5,
        flush_all_rect.y + flush_all_rect.h * 0.5,
    );
    let mut flushed = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        if let Command::FlushObserver { id } = cmd {
            flushed.push(id);
        }
    }
    assert_eq!(
        flushed,
        vec!["obs-local".to_string(), "obs-remote".to_string()]
    );
}

#[core::prelude::v1::test]
fn gateway_compact_viewports_stack_full_width_without_squeezing_or_clipping() {
    use zenpie_api::KeySummary;

    let fonts = build_font_set(None, None);
    let dump_dir = std::env::var("ZENPIE_DUMP_GATEWAY_SHOTS").ok();

    for &(vw, vh, tag) in &[(1080.0_f32, 920.0_f32, "1080"), (960.0, 860.0, "960")] {
        let (mut empty_app, _rx_empty) = rich_gateway_shell();
        if let Some(live) = empty_app.live.as_mut() {
            live.issued_key = None;
            live.api_keys.clear();
            live.zone_profiles.clear();
            live.admin_keys = vec![KeySummary {
                id: "adm_desktop_default".into(),
                label: "desktop".into(),
                agent: None,
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 1_700_000_000,
            }];
        }
        let theme = palette_to_cpui_theme(empty_app.palette(), true);
        let mut ctx = Context::new(theme);
        ctx.set_locale(Locale::zh_cn());
        let mut off = Offscreen::with_fonts(vw, vh, 1.0, &fonts).expect("offscreen compact");
        ctx.frame(&mut off, &mut empty_app);
        ctx.frame(&mut off, &mut empty_app);

        if let Some(dir) = &dump_dir {
            let _ = std::fs::create_dir_all(dir);
            let _ = std::fs::write(
                format!("{dir}/cpui-compact-{tag}-tab1-empty.png"),
                encode_png(off.snapshot()),
            );
        }

        let probe = LAST_GATEWAY_PROBE.with(|slot| slot.borrow().clone());
        let strip_rect = probe.endpoint_strip_rect.expect("compact endpoint strip");
        let id_rect = probe.endpoint_identity_rect.expect("compact identity band");
        let addr_rect = probe.endpoint_addrs_rect.expect("compact address band");
        let rules_rect = probe.zone_rules_card_rect.expect("compact rules card");
        let admin_rect = probe.admin_keys_card_rect.expect("compact admin card");
        let desktop_rect = probe
            .admin_row_left_rect
            .expect("desktop admin key left col");
        let keep_last_rect = probe
            .admin_row_right_rect
            .expect("keep-last admin right pill");

        let col0 = probe.endpoint_col_rects[0].expect("compact 实例版本 col");
        let col1 = probe.endpoint_col_rects[1].expect("compact 网关地址 col");
        let col2 = probe.endpoint_col_rects[2].expect("compact 管理地址 col");
        assert!(
            (id_rect.w - strip_rect.w).abs() <= 2.5
                && (addr_rect.w - strip_rect.w).abs() <= 2.5
                && id_rect.y < addr_rect.y,
            "[{tag}] gateway instance card must stack full-width header over full-width 3-column body (strip={strip_rect:?}, id={id_rect:?}, addr={addr_rect:?})"
        );
        assert!(
            (col0.y - col1.y).abs() <= 4.0
                && (col1.y - col2.y).abs() <= 4.0
                && col0.x < col1.x
                && col1.x < col2.x,
            "[{tag}] gateway instance card body must stay single-row 3 columns at compact width (cols={:?})",
            probe.endpoint_col_rects
        );
        assert!(
            rules_rect.y < admin_rect.y
                && (rules_rect.w - strip_rect.w).abs() <= 2.0
                && (admin_rect.w - strip_rect.w).abs() <= 2.0
                && admin_rect.w >= 740.0,
            "[{tag}] compact zone rules and admin keys cards must stack at 100% full width (strip={strip_rect:?}, rules={rules_rect:?}, admin={admin_rect:?})"
        );

        let desktop_cy = desktop_rect.y + desktop_rect.h * 0.5;
        let keep_cy = keep_last_rect.y + keep_last_rect.h * 0.5;
        assert!(
            desktop_rect.x < keep_last_rect.x && (desktop_cy - keep_cy).abs() <= 6.0,
            "[{tag}] admin key row must keep label and '保留最后一把' pill horizontally aligned without wrapping/clipping (desktop={desktop_rect:?}, pill={keep_last_rect:?})"
        );

        let (mut rich_app, _rx_rich) = rich_gateway_shell();
        ctx.frame(&mut off, &mut rich_app);
        ctx.frame(&mut off, &mut rich_app);
        if let Some(dir) = &dump_dir {
            let _ = std::fs::write(
                format!("{dir}/cpui-compact-{tag}-tab1-rich.png"),
                encode_png(off.snapshot()),
            );
        }
        let rich_probe = LAST_GATEWAY_PROBE.with(|slot| slot.borrow().clone());
        let tab2 = rich_probe.tab_rects[1].expect("compact tab2");
        let tab3 = rich_probe.tab_rects[2].expect("compact tab3");

        click_point(
            &mut ctx,
            &mut off,
            &mut rich_app,
            tab2.x + tab2.w * 0.5,
            tab2.y + tab2.h * 0.5,
        );
        if let Some(dir) = &dump_dir {
            let _ = std::fs::write(
                format!("{dir}/cpui-compact-{tag}-tab2.png"),
                encode_png(off.snapshot()),
            );
        }

        click_point(
            &mut ctx,
            &mut off,
            &mut rich_app,
            tab3.x + tab3.w * 0.5,
            tab3.y + tab3.h * 0.5,
        );
        if let Some(dir) = &dump_dir {
            let _ = std::fs::write(
                format!("{dir}/cpui-compact-{tag}-tab3.png"),
                encode_png(off.snapshot()),
            );
        }
    }
}

#[core::prelude::v1::test]
fn format_api_key_display_humanizes_system_and_desktop_sync_labels() {
    let base = zenpie_api::KeySummary {
        id: "key_1".into(),
        label: "initial-api".into(),
        agent: None,
        allowed_zones: Vec::new(),
        allowed_envs: Vec::new(),
        profile: None,
        created_at: 1,
    };
    assert_eq!(
        super::keys_zones::format_api_key_display(&base),
        ("默认通用密钥".to_string(), Some("系统初始"))
    );

    let pi_sync = zenpie_api::KeySummary {
        label: "Desktop Sync (pi)".into(),
        agent: Some("pi".into()),
        ..base.clone()
    };
    assert_eq!(
        super::keys_zones::format_api_key_display(&pi_sync),
        ("Pi 自动接入密钥".to_string(), Some("自动同步"))
    );

    let zed_sync = zenpie_api::KeySummary {
        label: "Desktop Sync (zed)".into(),
        agent: Some("zed".into()),
        ..base.clone()
    };
    assert_eq!(
        super::keys_zones::format_api_key_display(&zed_sync),
        ("Zed 自动接入密钥".to_string(), Some("自动同步"))
    );

    let custom = zenpie_api::KeySummary {
        label: "CI 脚本专用".into(),
        ..base
    };
    assert_eq!(
        super::keys_zones::format_api_key_display(&custom),
        ("CI 脚本专用".to_string(), None)
    );
}

#[core::prelude::v1::test]
fn gateway_zone_label_reports_remote_when_managing_remote_instance() {
    use zenpie_api::NetworkZone;

    use crate::session::WorkspaceTarget;

    assert_eq!(
        super::gateway::resolve_gateway_zone_label(false, Some(NetworkZone::Local)),
        "本机"
    );
    assert_eq!(
        super::gateway::resolve_gateway_zone_label(false, None),
        "本机"
    );
    assert_eq!(
        super::gateway::resolve_gateway_zone_label(true, Some(NetworkZone::Local)),
        "远程"
    );
    assert_eq!(
        super::gateway::resolve_gateway_zone_label(true, Some(NetworkZone::Intranet)),
        "远程"
    );
    assert_eq!(
        super::gateway::resolve_gateway_zone_label(true, None),
        "远程"
    );

    let (mut remote_app, _rx) = rich_gateway_shell();
    if let Some(live) = remote_app.live.as_mut() {
        live.active_workspace = WorkspaceTarget::Remote("corp-gpu".into());
    }
    let fonts = build_font_set(None, None);
    let theme = palette_to_cpui_theme(remote_app.palette(), true);
    let mut ctx = Context::new(theme);
    ctx.set_locale(Locale::zh_cn());
    let mut off = Offscreen::with_fonts(1280.0, 820.0, 1.0, &fonts).expect("offscreen remote");
    ctx.frame(&mut off, &mut remote_app);
    ctx.frame(&mut off, &mut remote_app);
    assert!(
        find_bounds_containing(&ctx, "重启服务").is_none()
            && find_bounds_containing(&ctx, "停止服务").is_none(),
        "remote workspace must not display local restart/stop icon buttons in 网关实例 card"
    );

    let (mut app, _rx) = rich_gateway_shell();
    if let Some(live) = app.live.as_mut() {
        live.active_workspace = WorkspaceTarget::Remote("vm-us-0-5".into());
    }
    let fonts = build_font_set(None, None);
    let theme = palette_to_cpui_theme(app.palette(), true);
    let mut ctx = Context::new(theme);
    ctx.set_locale(Locale::zh_cn());
    let mut off = Offscreen::with_fonts(1200.0, 820.0, 1.0, &fonts).expect("offscreen remote");
    ctx.frame(&mut off, &mut app);
    ctx.frame(&mut off, &mut app);
    assert!(!off.snapshot().pixels.is_empty());
}

fn find_all_bounds_exact(ctx: &Context, exact: &str) -> Vec<cpui::Rect> {
    let mut rects: Vec<cpui::Rect> = ctx
        .accessibility()
        .nodes
        .iter()
        .filter_map(|(_, node)| {
            let text = node.label().or_else(|| node.value())?;
            if text == exact {
                node.bounds().map(|b| {
                    cpui::Rect::new(
                        b.x0 as f32,
                        b.y0 as f32,
                        (b.x1 - b.x0) as f32,
                        (b.y1 - b.y0) as f32,
                    )
                })
            } else {
                None
            }
        })
        .collect();
    rects.sort_by(|a, b| a.y.total_cmp(&b.y).then_with(|| a.x.total_cmp(&b.x)));
    rects
}

#[core::prelude::v1::test]
fn gateway_key_deletion_requires_confirm_and_cancel() {
    use zenpie_api::KeySummary;

    let (mut app, mut rx) = rich_gateway_shell();
    let (expected_api_id, expected_admin_id) = {
        let live = app.live.as_mut().expect("live");
        live.issued_key = None;
        live.zone_profiles.clear();
        live.admin_keys = vec![
            KeySummary {
                id: "adm_desktop_primary".into(),
                label: "Desktop 主控".into(),
                agent: None,
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 1_700_000_000,
            },
            KeySummary {
                id: "adm_script_secondary".into(),
                label: "自动化脚本".into(),
                agent: None,
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: 1_700_000_200,
            },
        ];
        (
            live.api_keys
                .first()
                .expect("at least one api key")
                .id
                .clone(),
            "adm_desktop_primary".to_string(),
        )
    };

    let fonts = build_font_set(None, None);
    let theme = palette_to_cpui_theme(app.palette(), true);
    let mut ctx = Context::new(theme);
    ctx.set_locale(Locale::zh_cn());
    let mut off = Offscreen::with_fonts(1440.0, 900.0, 1.0, &fonts).expect("offscreen");

    ctx.frame(&mut off, &mut app);
    ctx.frame(&mut off, &mut app);

    assert!(
        find_all_bounds_exact(&ctx, "确认删除").is_empty()
            && find_all_bounds_exact(&ctx, "取消").is_empty(),
        "confirmation buttons must be hidden initially"
    );

    // 1. AI 调用密钥：点击「删除」仅进入二次确认，不立即删除
    let api_delete_btn = *find_all_bounds_exact(&ctx, "删除")
        .first()
        .expect("first api key delete button");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        api_delete_btn.x + api_delete_btn.w * 0.5,
        api_delete_btn.y + api_delete_btn.h * 0.5,
    );
    assert!(
        rx.try_recv().is_err(),
        "clicking 删除 on an API key must NOT immediately send RemoveApiKey"
    );
    let confirm_btn = *find_all_bounds_exact(&ctx, "确认删除")
        .first()
        .expect("确认删除 button must appear for API key");
    let cancel_btn = *find_all_bounds_exact(&ctx, "取消")
        .first()
        .expect("取消 button must appear for API key");
    assert!(
        confirm_btn.x + confirm_btn.w <= cancel_btn.x + 1.0
            && (confirm_btn.y - cancel_btn.y).abs() <= 4.0,
        "确认删除 and 取消 must sit side-by-side without overlapping (confirm={confirm_btn:?}, cancel={cancel_btn:?})"
    );

    // 2. 点击「取消」退出确认态，不发送删除命令
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        cancel_btn.x + cancel_btn.w * 0.5,
        cancel_btn.y + cancel_btn.h * 0.5,
    );
    assert!(
        rx.try_recv().is_err(),
        "clicking 取消 must NOT send RemoveApiKey"
    );
    assert!(
        find_all_bounds_exact(&ctx, "确认删除").is_empty()
            && find_all_bounds_exact(&ctx, "取消").is_empty(),
        "clicking 取消 must hide confirmation buttons"
    );

    // 3. 再次点击「删除」并点击「确认删除」才发送 RemoveApiKey
    let api_delete_btn = *find_all_bounds_exact(&ctx, "删除")
        .first()
        .expect("first api key delete button again");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        api_delete_btn.x + api_delete_btn.w * 0.5,
        api_delete_btn.y + api_delete_btn.h * 0.5,
    );
    let confirm_btn = *find_all_bounds_exact(&ctx, "确认删除")
        .first()
        .expect("确认删除 button for API key");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        confirm_btn.x + confirm_btn.w * 0.5,
        confirm_btn.y + confirm_btn.h * 0.5,
    );
    let mut removed_api = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        if let Command::RemoveApiKey { id } = cmd {
            removed_api.push(id);
        }
    }
    assert_eq!(removed_api, vec![expected_api_id]);
    assert!(
        find_all_bounds_exact(&ctx, "确认删除").is_empty(),
        "confirmation state must clear after confirming API key delete"
    );

    // 4. 管理密钥：点击「删除」出现「确认删除」和「取消」，取消不删，确认后发送 RemoveAdminKey
    let admin_card_rect = LAST_GATEWAY_PROBE
        .with(|slot| slot.borrow().admin_keys_card_rect)
        .expect("admin keys card bounds");
    let admin_delete_btn = find_all_bounds_exact(&ctx, "删除")
        .into_iter()
        .find(|r| {
            r.x >= admin_card_rect.x - 1.0
                && r.y >= admin_card_rect.y - 1.0
                && r.y <= admin_card_rect.y + admin_card_rect.h + 1.0
        })
        .expect("admin key delete button");
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        admin_delete_btn.x + admin_delete_btn.w * 0.5,
        admin_delete_btn.y + admin_delete_btn.h * 0.5,
    );
    assert!(
        rx.try_recv().is_err(),
        "clicking 删除 on an admin key must NOT immediately send RemoveAdminKey"
    );
    let admin_confirm_btn = *find_all_bounds_exact(&ctx, "确认删除")
        .first()
        .expect("确认删除 button must appear for admin key");
    let admin_cancel_btn = *find_all_bounds_exact(&ctx, "取消")
        .first()
        .expect("取消 button must appear for admin key");
    assert!(
        admin_confirm_btn.x + admin_confirm_btn.w <= admin_cancel_btn.x + 1.0
            && (admin_confirm_btn.y - admin_cancel_btn.y).abs() <= 4.0,
        "admin key 确认删除 and 取消 must sit side-by-side without overlapping (confirm={admin_confirm_btn:?}, cancel={admin_cancel_btn:?})"
    );
    click_point(
        &mut ctx,
        &mut off,
        &mut app,
        admin_confirm_btn.x + admin_confirm_btn.w * 0.5,
        admin_confirm_btn.y + admin_confirm_btn.h * 0.5,
    );
    let mut removed_admin = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        if let Command::RemoveAdminKey { id } = cmd {
            removed_admin.push(id);
        }
    }
    assert_eq!(removed_admin, vec![expected_admin_id]);
}
