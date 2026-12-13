//! CPUI `Offscreen` visual rendering, alignment contract, tray close->reopen lifecycle,
//! and source-redline tests for `模型供应商` (`PageId::Providers`), `路由与转发` (`PageId::Routing`),
//! `4×4` format compatibility matrix, and shared key/MCP sheets.

use std::path::{Path, PathBuf};

use cpui::{Context, Offscreen, Theme};
use serde_json::json;
use zenpie_api::{
    McpServerInfo, MiddlewareErrorPolicy, MiddlewareRuntimeStatus, PipelineSurface, PoolKeyStatus,
    PoolStatus, ProtocolCapabilities, ProtocolPair, ProviderCapabilityInfo,
    ProviderModelFetchStatus, ProviderModelItem, ProviderModelsEntry, ProviderModelsResponse,
    StatusItem, StatusView,
};
use zenpie_decl::StatusTone;

use super::capabilities::ModelCapabilityFilter;
use super::login_sheet::LoginTargetSpec;
use super::rail::PROVIDER_RAIL_W;
use super::route_aliases::{ALIAS_KEY_COL_W, ALIAS_ROW_ACTIONS_W};
use super::route_editor::RouteEditorState;
use super::{ProviderDetailTab, RoutingSection};
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::protocol::{
    PROTOCOL_ENDPOINT_COPY_COL_W, PROTOCOL_ENDPOINT_LEFT_COL_W, PROTOCOL_MATRIX_ROW_LABEL_W,
};
use crate::ui::state::LiveMatrix;

fn render_offscreen(shell: &mut ShellView, dark: bool) -> Vec<u32> {
    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("cpui offscreen surface");
    let theme = if dark { Theme::dark() } else { Theme::light() };
    let mut ctx = Context::new(theme);
    ctx.frame(&mut off, shell);
    let snap = off.snapshot();
    assert!(
        !snap.pixels.is_empty(),
        "offscreen pixels must not be empty"
    );
    let non_uniform = snap.pixels.iter().any(|&px| px != snap.pixels[0]);
    assert!(non_uniform, "rendered frame must not be blank/uniform");
    snap.pixels.clone()
}

fn sample_key(id: u64, label: &str) -> PoolKeyStatus {
    PoolKeyStatus {
        id,
        label: label.into(),
        masked: format!("sk-***{id}"),
        weight: 1,
        priority: 0,
        health: "healthy".into(),
        cooldown_secs: None,
    }
}

fn builtin_protocol_caps() -> ProtocolCapabilities {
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
    ProtocolCapabilities {
        schema_version: 1,
        protocols: protos.iter().map(|s| (*s).into()).collect(),
        pairs,
        supports_strict: true,
        endpoints: Vec::new(),
    }
}

fn populate_sample_providers(live: &mut LiveMatrix) {
    live.provider_capabilities = vec![
        ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-main".into(),
            name: "OpenAI Official (Global)".into(),
            auth: vec!["api_key".into(), "oauth".into()],
            protocols: vec!["openai_chat".into(), "openai_responses".into()],
            ..ProviderCapabilityInfo::default()
        },
        ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-eu".into(),
            name: "OpenAI Enterprise (EU)".into(),
            auth: vec!["api_key".into()],
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        },
    ];
    live.keypools = vec![PoolStatus {
        plugin: "provider-openai".into(),
        pool: "openai-main".into(),
        strategy: "round_robin".into(),
        keys: vec![
            sample_key(1, "primary"),
            sample_key(2, "backup-a"),
            sample_key(3, "backup-b"),
        ],
    }];
    live.plugin_status_views.insert(
        "provider-openai".into(),
        StatusView {
            tone: StatusTone::Ok,
            summary: Some("按量与套餐计费正常".into()),
            items: vec![StatusItem {
                label: "本月用量".into(),
                value: "12.4M tokens".into(),
                tone: StatusTone::Ok,
                mono: true,
            }],
            notices: vec!["余额充足，自动续期已开启".into()],
        },
    );
    let models: Vec<ProviderModelItem> = (0..120)
        .map(|idx| ProviderModelItem {
            id: if idx % 10 == 0 {
                format!("o3-reasoner-{idx:03}")
            } else {
                format!("gpt-4.1-model-{idx:03}")
            },
            name: format!("Model {idx:03}"),
            protocols: vec!["openai_chat".into()],
            reasoning_efforts: if idx % 10 == 0 {
                vec!["medium".into()]
            } else {
                Vec::new()
            },
            capabilities: (idx % 10 == 0).then(|| json!({ "reasoning": true })),
            enabled: idx < 80,
            ..ProviderModelItem::default()
        })
        .collect();
    live.provider_models = ProviderModelsResponse {
        providers: vec![ProviderModelsEntry {
            plugin_id: "provider-openai".into(),
            provider_id: "openai-main".into(),
            label: "OpenAI Official".into(),
            pool: "openai-main".into(),
            status: ProviderModelFetchStatus::Ok,
            selection_mode: "all".into(),
            protocols: vec!["openai_chat".into()],
            models,
            error: None,
            fetched_at: 1_700_000_000_000,
            ..ProviderModelsEntry::default()
        }],
        ..ProviderModelsResponse::default()
    };
}

#[core::prelude::v1::test]
fn providers_2pane_tabs_inline_keys_batch_and_120_models_render_cleanly() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    populate_sample_providers(&mut live);

    let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.selected_group = Some("provider-openai".into());

    // 1. Verify strict rail width contract & Tab 1 (`密钥与接入`)
    assert!((PROVIDER_RAIL_W - 260.0).abs() < f32::EPSILON);
    let keys_px = render_offscreen(&mut shell, false);

    // 2. Expand inline `+ 添加密钥` form & `>= 3` keys batch toolbar
    shell
        .models_ui
        .keys_tab
        .open_add_form("openai-main".into(), vec!["sk-".into()]);
    shell.models_ui.keys_tab.batch_mode = true;
    let keys_expanded_px = render_offscreen(&mut shell, false);
    assert_ne!(
        keys_px, keys_expanded_px,
        "expanding inline key editor and batch toolbar must change rendered output"
    );

    // 3. Switch to Tab 2 (`可用模型`) with 120 models inline
    shell.models_ui.provider_tab = ProviderDetailTab::Models;
    let models_px = render_offscreen(&mut shell, false);
    assert_ne!(
        keys_px, models_px,
        "switching from Keys tab to Models tab must render the inline 120-model list"
    );

    // 4. Switch to Tab 3 (`连接设置与诊断`) with StatusView
    shell.models_ui.provider_tab = ProviderDetailTab::PluginConfig;
    let plugin_px = render_offscreen(&mut shell, false);
    assert_ne!(
        models_px, plugin_px,
        "switching to PluginConfig tab must render status view & schema form"
    );

    // 5. Render OAuth login dialog, custom endpoint dialog, and shared key/MCP sheets cleanly
    shell.models_ui.login_overlay.open(LoginTargetSpec {
        plugin_id: "provider-openai".into(),
        provider_id: "openai-main".into(),
        provider_name: "OpenAI".into(),
        methods: vec!["oauth".into(), "device_code".into()],
    });
    let _ = render_offscreen(&mut shell, false);

    shell
        .models_ui
        .custom_std_overlay
        .open("provider-std".into(), None);
    let _ = render_offscreen(&mut shell, false);

    shell.open_secret_add_sheet(
        "provider-openai".into(),
        "openai-main".into(),
        "添加密钥".into(),
    );
    shell.open_mcp_server_editor(McpServerInfo {
        id: "mcp-demo".into(),
        plugin_id: "mcp-hub".into(),
        label: "Demo MCP".into(),
        url: "https://mcp.example.com/mcp".into(),
        command: None,
        args: Vec::new(),
        env: Vec::new(),
        auth_pool: None,
        auth_headers: Vec::new(),
        source: None,
    });
    let sheet_pixels = render_offscreen(&mut shell, false);
    assert!(!sheet_pixels.is_empty());
}

#[core::prelude::v1::test]
fn routing_top_tabs_inline_composer_aliases_and_4x4_matrix_render_cleanly() {
    assert!((ALIAS_KEY_COL_W - 200.0).abs() < f32::EPSILON);
    assert!((ALIAS_ROW_ACTIONS_W - 132.0).abs() < f32::EPSILON);
    assert!((PROTOCOL_ENDPOINT_LEFT_COL_W - 164.0).abs() < f32::EPSILON);
    assert!((PROTOCOL_ENDPOINT_COPY_COL_W - 104.0).abs() < f32::EPSILON);
    assert!((PROTOCOL_MATRIX_ROW_LABEL_W - 136.0).abs() < f32::EPSILON);

    let (mut live, _rx) = LiveMatrix::new_for_test();
    populate_sample_providers(&mut live);
    live.router_settings = json!({
        "default_route": "coding-main",
        "aliases": { "sonnet": "coding-main" },
        "routes": [{
            "name": "coding-main",
            "strategy": "failover",
            "candidates": [{
                "plugin": "provider-openai",
                "provider": "openai-main",
                "model": "gpt-4.1-model-001"
            }]
        }]
    });
    live.protocol.active_plugin = Some("builtin".into());
    live.protocol.capabilities = Some(builtin_protocol_caps());
    live.pipeline.middlewares = vec![MiddlewareRuntimeStatus {
        plugin_id: "middleware-redact".into(),
        enabled: true,
        active: true,
        surfaces: vec![PipelineSurface::Inference, PipelineSurface::Mcp],
        on_error: MiddlewareErrorPolicy::FailOpen,
        timeout_ms: 2000,
        requests_processed: 42,
        error_count: 0,
        short_circuited: 0,
        last_error: None,
    }];

    let mut shell = ShellView::new(PageId::Routing, ThemeMode::Dark, true);
    shell.live = Some(live);
    shell.models_ui.routing_section = RoutingSection::Routes;

    // 1. `自动备用路线`: alias table + inline expandable composer
    let routes_px = render_offscreen(&mut shell, true);
    let snap = {
        let live_ref = shell.live.as_ref().expect("live");
        let caps = super::catalog::effective_provider_capabilities(live_ref);
        let cfg = super::route_catalog::effective_router_config(
            &live_ref.router_config,
            &live_ref.router_settings,
        );
        RouteEditorState::build_snapshot(live_ref, &caps, &cfg)
    };
    shell.models_ui.route_editor.open_new_composer(&snap);
    let composer_px = render_offscreen(&mut shell, true);
    assert_ne!(
        routes_px, composer_px,
        "opening inline route composer must update rendered frame"
    );

    // 2. `思考强度`
    shell.models_ui.routing_section = RoutingSection::ModelPolicy;
    let policy_px = render_offscreen(&mut shell, true);
    assert_ne!(routes_px, policy_px);

    // 3. `接口格式兼容 (4×4)` via `open_protocol_details`
    shell.open_protocol_details();
    assert_eq!(shell.models_ui.routing_section, RoutingSection::Protocol);
    let protocol_px = render_offscreen(&mut shell, true);
    assert_ne!(policy_px, protocol_px);

    // 4. `请求处理顺序`
    shell.models_ui.routing_section = RoutingSection::Pipeline;
    let pipeline_px = render_offscreen(&mut shell, true);
    assert_ne!(protocol_px, pipeline_px);
}

#[core::prelude::v1::test]
fn tray_close_reopen_resets_window_state_and_renders_cleanly() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    populate_sample_providers(&mut live);

    let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.provider_search_query = "o3-reasoner".into();
    shell.models_ui.provider_tab = ProviderDetailTab::Models;
    let _ = render_offscreen(&mut shell, false);

    // Simulate hide-to-tray (`drop_window_subviews` resets `models_ui`)
    shell.drop_window_subviews();
    assert!(shell.models_ui.provider_search_query.is_empty());
    assert_eq!(shell.models_ui.provider_tab, ProviderDetailTab::Keys);

    // Reopen cleanly and apply a fresh search filter
    shell.models_ui.provider_search_query = "o3-reasoner".into();
    let _ = render_offscreen(&mut shell, false);
    assert_eq!(ModelCapabilityFilter::Reasoning.label(), "深度思考");
}

fn collect_owned_rs_files(ui_dir: &Path, out: &mut Vec<PathBuf>) {
    for stem in ["models", "protocol", "key_sheet"] {
        let root_file = ui_dir.join(format!("{stem}.rs"));
        if root_file.is_file() {
            out.push(root_file);
        }
        let sub_dir = ui_dir.join(stem);
        if sub_dir.is_dir()
            && let Ok(entries) = std::fs::read_dir(&sub_dir)
        {
            for entry in entries.flatten() {
                let p = entry.path();
                if p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("rs") {
                    out.push(p);
                }
            }
        }
    }
}

#[core::prelude::v1::test]
fn slice2_owned_files_enforce_line_caps_zero_allow_and_plain_chinese_copy() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let ui_dir = manifest_dir.join("src").join("ui");
    let mut files = Vec::new();
    collect_owned_rs_files(&ui_dir, &mut files);
    assert!(
        files.len() >= 14,
        "expected modularized Slice 2 files, found {}",
        files.len()
    );

    let allow_attr = concat!("#", "[allow(");
    let inner_allow_attr = concat!("#!", "[allow(");
    let banned_jargon: [&str; 12] = [
        concat!("Key", "Pool"),
        concat!("凭据", "池"),
        concat!("密钥", "池"),
        concat!("熔", "断"),
        concat!("亲", "和"),
        concat!("回退", "链"),
        concat!("M×", "N"),
        concat!("零拷贝", "直通"),
        concat!("远端", "节点"),
        concat!("共享", "节点"),
        concat!("联", "邦"),
        concat!("信任", "账本"),
    ];

    for path in &files {
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        assert_ne!(name, "mod.rs", "0 mod.rs redline violated by {path:?}");

        let content = std::fs::read_to_string(path).expect("read owned source file");
        let line_count = content.lines().count();
        if name == "key_sheet.rs" {
            assert!(
                line_count <= 750,
                "key_sheet.rs must be <= 750 lines, got {line_count}"
            );
        }
        assert!(
            line_count <= 900,
            "{path:?} exceeds 900-line modular target: {line_count} lines"
        );
        assert!(
            !content.contains(allow_attr) && !content.contains(inner_allow_attr),
            "0 allow attribute redline violated in {path:?}"
        );

        // Scan user-facing strings (quoted literals) for banned `#59` jargon
        if name != "visual_tests.rs" {
            for line in content.lines() {
                let trimmed = line.trim();
                if trimmed.starts_with("//") {
                    continue;
                }
                if trimmed.contains('"') {
                    for term in banned_jargon {
                        for seg in trimmed.split('"').skip(1).step_by(2) {
                            assert!(
                                !seg.contains(term),
                                "banned jargon {term:?} in string literal of {path:?}: {trimmed}"
                            );
                        }
                    }
                }
            }
        }
    }
}
