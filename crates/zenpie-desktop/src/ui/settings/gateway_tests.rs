//! 「本地服务与密钥」页（`PageId::Gateway`）三标签分区工作区交互与视觉回归测试。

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
        let label = node.label()?;
        if label.contains(needle) {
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
                    name: "远端遥测上报".into(),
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

    // 1. 默认进入 Tab 1：密钥与访问规则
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
    assert!(
        find_bounds_containing(&ctx, "重启服务").is_some(),
        "header must provide restart icon button"
    );
    assert!(
        find_bounds_containing(&ctx, "停止服务").is_some(),
        "header must provide stop icon button"
    );
    assert!(
        find_bounds_containing(&ctx, "复制编号").is_none(),
        "right-side 复制编号 button must be removed in favor of inline compact copy icon"
    );

    // 核心排版契约：3-Tab 在双色节点条上方；节点条不得塌缩且位于 AI 调用密钥表上方；创建密钥位于 AI 密钥表标题行右侧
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

    // 2. 点击切换到 Tab 2：快速接入代码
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
    assert!(
        find_bounds_containing(&ctx, "复制示例").is_some(),
        "Tab 2 must render snippets copy action"
    );
    assert!(
        find_bounds_containing(&ctx, "复制路径").is_some(),
        "Tab 2 must render protocol endpoint path copy actions"
    );
    if let Some(dir) = &dump_dir {
        let _ = std::fs::write(
            format!("{dir}/cpui-tab2-quickstart.png"),
            encode_png(off.snapshot()),
        );
    }

    // 3. 点击切换到 Tab 3：中间件与观察器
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
        find_bounds_containing(&ctx, "立即刷盘").is_some(),
        "Tab 3 must render observer flush actions"
    );
    if let Some(dir) = &dump_dir {
        let _ = std::fs::write(
            format!("{dir}/cpui-tab3-pipeline.png"),
            encode_png(off.snapshot()),
        );
    }

    // 点击「全部立即刷盘」应为两个启用观察器下发 FlushObserver 命令
    let flush_all_rect = find_bounds_containing(&ctx, "全部立即刷盘").expect("flush all button");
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
