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
        ..ProtocolCapabilities::default()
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
            summary: Some("连通性正常 · 延迟 182 ms".into()),
            items: vec![StatusItem {
                label: "本月用量".into(),
                value: "12.4M tokens".into(),
                tone: StatusTone::Ok,
                mono: true,
            }],
            notices: Vec::new(),
        },
    );
    live.plugin_ui_cache.insert(
        "provider-openai".into(),
        serde_json::from_value(json!({
            "config_schema": {
                "title": "连接与网络设置",
                "module": "default",
                "fields": [
                    {
                        "key": "api_base",
                        "label": "接口地址 (Base URL)",
                        "kind": { "type": "text" },
                        "default": "https://api.openai.com/v1"
                    },
                    {
                        "key": "timeout_secs",
                        "label": "请求超时 (秒)",
                        "kind": { "type": "integer" },
                        "default": 120
                    },
                    {
                        "key": "stream_usage",
                        "label": "启用流式用量统计",
                        "description": "在流式响应过程中统计并记录 token 用量，用于用量展示与分析。",
                        "kind": { "type": "bool" },
                        "default": true
                    },
                    {
                        "key": "models",
                        "label": "模型白名单",
                        "kind": { "type": "string_list" },
                        "advanced": true
                    }
                ]
            }
        }))
        .expect("sample provider describe"),
    );
    live.local_plugins = Some(crate::plugins::LocalPluginsSnapshot {
        installed: vec![crate::plugins::InstalledPluginRow {
            id: "provider-openai".into(),
            name: "OpenAI".into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            slots: vec!["provider".into()],
            host: crate::plugins::PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: json!({ "http_allow_hosts": ["api.openai.com"] }),
        }],
        ..crate::plugins::LocalPluginsSnapshot::default()
    });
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

    // 2. Open centered `+ 添加密钥` modal & `>= 3` keys batch toolbar
    shell
        .models_ui
        .keys_tab
        .open_add_form("openai-main".into(), vec!["sk-".into()]);
    shell.models_ui.keys_tab.batch_mode = true;
    let keys_expanded_px = render_offscreen(&mut shell, false);
    assert_ne!(
        keys_px, keys_expanded_px,
        "opening key editor modal and batch toolbar must change rendered output"
    );

    // 2b. Open centered `编辑 API 密钥` modal (light & dark)
    shell.models_ui.keys_tab.dialog_opened_in_ui = false;
    shell
        .models_ui
        .keys_tab
        .open_edit_form("openai-main".into(), sample_key(1, "primary"), 3);
    assert!(
        shell.models_ui.keys_tab.show_advanced,
        "multi-key pool edit modal should expand scheduling settings by default"
    );
    let edit_light_px = render_offscreen(&mut shell, false);
    assert_ne!(keys_px, edit_light_px);
    shell.models_ui.keys_tab.dialog_opened_in_ui = false;
    let edit_dark_px = render_offscreen(&mut shell, true);
    assert!(!edit_dark_px.is_empty());
    shell.models_ui.keys_tab.active_form = None;
    shell.models_ui.keys_tab.dialog_opened_in_ui = false;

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
        method_labels: Default::default(),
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
        canonical_slug: None,
        oauth: None,
    });
    let sheet_pixels = render_offscreen(&mut shell, false);
    assert!(!sheet_pixels.is_empty());
}

#[core::prelude::v1::test]
fn routing_top_tabs_inline_composer_aliases_and_4x4_matrix_render_cleanly() {
    assert!((ALIAS_KEY_COL_W - 200.0).abs() < f32::EPSILON);
    assert!((ALIAS_ROW_ACTIONS_W - 132.0).abs() < f32::EPSILON);
    const {
        assert!(PROTOCOL_ENDPOINT_LEFT_COL_W >= 164.0);
        assert!(PROTOCOL_ENDPOINT_COPY_COL_W >= 104.0);
        assert!(PROTOCOL_MATRIX_ROW_LABEL_W >= 136.0);
    }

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

#[core::prelude::v1::test]
fn empty_custom_provider_plugin_is_probed_once_and_resolved_via_list_presets() {
    use std::collections::BTreeMap;

    use zenpie_api::PluginUiDescribe;
    use zenpie_decl::ActionSpec;

    use super::catalog::custom_instances_plugin_id;
    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
    use crate::session::Command;

    let make_row = |id: &str, active: bool, enabled: bool| InstalledPluginRow {
        id: id.into(),
        name: "自定义模型接口".into(),
        version: "0.0.1".into(),
        kind: "wasm".into(),
        slots: vec!["provider".into()],
        host: PluginHost::Gateway,
        source: "official".into(),
        enabled,
        active,
        state_label: if active { "已激活" } else { "已停用" }.into(),
        sha256: None,
        update: None,
        can_rollback: false,
        pinned: false,
        pending_reasons: Vec::new(),
        capabilities: json!({
            "http_allow_hosts": [],
            "allow_private_network": true,
        }),
    };

    let installed_active = vec![make_row("provider-custom", true, true)];
    let empty_ui: BTreeMap<String, PluginUiDescribe> = BTreeMap::new();
    assert_eq!(
        custom_instances_plugin_id(&[], &[], &installed_active, &empty_ui, None),
        None
    );

    let list_presets_describe = PluginUiDescribe {
        actions: vec![ActionSpec {
            id: "list_presets".into(),
            label: "查看通用模板".into(),
            description: None,
            style: zenpie_decl::ActionStyle::Default,
            inputs: Vec::new(),
            confirm: None,
        }],
        ..PluginUiDescribe::default()
    };
    let mut ui_cache = BTreeMap::new();
    ui_cache.insert("provider-custom".to_string(), list_presets_describe.clone());

    assert_eq!(
        custom_instances_plugin_id(&[], &[], &installed_active, &ui_cache, None).as_deref(),
        Some("provider-custom")
    );
    assert_eq!(
        custom_instances_plugin_id(
            &[],
            &[],
            &installed_active,
            &empty_ui,
            Some("provider-custom")
        )
        .as_deref(),
        Some("provider-custom")
    );

    let installed_disabled = vec![make_row("provider-custom", false, false)];
    assert_eq!(
        custom_instances_plugin_id(
            &[],
            &[],
            &installed_disabled,
            &ui_cache,
            Some("provider-custom")
        ),
        None
    );

    // Offscreen render with active `provider-custom` (zero configured endpoints) must trigger a
    // single `Command::LoadPluginUi("provider-custom")` probe across frames.
    let (mut live, mut rx) = LiveMatrix::new_for_test();
    live.local_plugins = Some(LocalPluginsSnapshot {
        installed: installed_active,
        ..LocalPluginsSnapshot::default()
    });
    let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
    shell.live = Some(live);
    let _ = render_offscreen(&mut shell, false);
    let _ = render_offscreen(&mut shell, false);

    let mut probed = Vec::new();
    while let Ok(cmd) = rx.try_recv() {
        if let Command::LoadPluginUi(pid) = cmd {
            probed.push(pid);
        }
    }
    assert_eq!(
        probed,
        vec!["provider-custom".to_string()],
        "active provider plugin absent from caps must be probed once via LoadPluginUi"
    );
}

#[core::prelude::v1::test]
fn custom_std_dialog_renders_templates_protocols_and_basic_info_cleanly() {
    use crate::hub::parse_custom_provider_presets;

    let (mut live, _rx) = LiveMatrix::new_for_test();
    populate_sample_providers(&mut live);
    live.custom_provider_presets_plugin = Some("provider-custom".into());
    live.custom_provider_presets = Some(parse_custom_provider_presets(&json!({
        "builtins": [],
        "templates": [
            { "id": "vllm-lan", "label": "vLLM (局域网)", "kind": "openai", "protocols": ["openai"], "base_url": "http://192.168.1.50:8000/v1", "builtin": false },
            { "id": "ollama-lan", "label": "Ollama (局域网)", "kind": "openai", "protocols": ["openai"], "base_url": "http://192.168.1.50:11434/v1", "builtin": false },
            { "id": "new-api", "label": "New API / One API 中转", "kind": "openai", "protocols": ["openai"], "base_url": "https://api.example.com/v1", "builtin": false },
            { "id": "litellm", "label": "LiteLLM Proxy", "kind": "openai", "protocols": ["openai"], "base_url": "http://192.168.1.50:4000/v1", "builtin": false }
        ],
        "protocols": [
            { "id": "openai", "label": "OpenAI Chat" },
            { "id": "openai_responses", "label": "OpenAI Responses" },
            { "id": "anthropic", "label": "Anthropic Messages" },
            { "id": "gemini", "label": "Google Gemini" }
        ]
    })));

    let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
    shell.live = Some(live);
    shell
        .models_ui
        .custom_std_overlay
        .open("provider-custom".into(), None);
    shell.models_ui.custom_std_overlay.select_template_for_test(
        "litellm",
        "LiteLLM Proxy",
        "http://192.168.1.50:4000/v1",
    );

    let light_px = render_offscreen(&mut shell, false);
    assert!(!light_px.is_empty());

    let dark_px = render_offscreen(&mut shell, true);
    assert!(!dark_px.is_empty());
}

#[core::prelude::v1::test]
fn providers_keys_tab_renders_quota_card_and_custom_providers_expose_google_gemini() {
    use zenpie_api::{
        ProviderQuotaEntry, ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus,
        ProviderQuotaWindow,
    };

    use super::catalog::effective_provider_capabilities;
    use super::plugin_fields::selectable_provider_protocols;
    use crate::hub::parse_custom_provider_presets;
    use crate::session::Command;

    assert_eq!(
        selectable_provider_protocols(&[
            "openai".into(),
            "openai_responses".into(),
            "anthropic".into(),
            "gemini".into(),
        ]),
        vec![
            ("openai", "OpenAI Chat"),
            ("openai_responses", "OpenAI Responses"),
            ("anthropic", "Anthropic Messages"),
            ("gemini", "Google Gemini"),
        ]
    );

    let (mut live, mut rx) = LiveMatrix::new_for_test();
    populate_sample_providers(&mut live);
    live.custom_provider_presets_plugin = Some("provider-custom".into());
    live.custom_provider_presets = Some(parse_custom_provider_presets(&json!({
        "builtins": [],
        "templates": [
            {
                "id": "new-api",
                "label": "New API / One API 中转",
                "kind": "openai",
                "protocols": ["openai", "openai_responses", "anthropic", "gemini"],
                "base_url": "https://relay.example.com/v1",
                "builtin": false
            }
        ],
        "protocols": [
            { "id": "openai", "label": "OpenAI Chat" },
            { "id": "openai_responses", "label": "OpenAI Responses" },
            { "id": "anthropic", "label": "Anthropic Messages" },
            { "id": "gemini", "label": "Google Gemini" }
        ]
    })));
    live.provider_std_settings = json!({
        "instances": {
            "new-api": {
                "kind": "openai",
                "label": "New API / One API 中转",
                "base_url": "https://relay.example.com/v1"
            },
            "team-relay": {
                "kind": "openai",
                "protocols": ["openai", "anthropic", "gemini"],
                "label": "团队多协议网关",
                "base_url": "https://ai.team.internal/v1"
            }
        }
    });
    // Even if `list-providers` initially reported only `["openai"]` for `new-api`,
    // `effective_provider_capabilities` enriches it with template multi-protocol metadata (`gemini`).
    live.provider_capabilities.push(ProviderCapabilityInfo {
        plugin_id: "provider-custom".into(),
        plugin_name: "自定义接口".into(),
        provider_id: "new-api".into(),
        name: "New API / One API 中转".into(),
        auth: vec!["api_key".into()],
        protocols: vec!["openai".into()],
        supports_custom_instances: true,
        default_base_url: Some("https://relay.example.com/v1".into()),
        ..ProviderCapabilityInfo::default()
    });
    live.provider_quotas = Some(ProviderQuotaResponse {
        fetched_at: 1_700_000_000,
        entries: vec![ProviderQuotaEntry {
            plugin_id: "provider-openai".into(),
            provider_id: "openai-main".into(),
            label: "OpenAI Official".into(),
            status: ProviderQuotaStatus::Ok,
            quota: Some(ProviderQuotaSnapshot {
                display: Some("$42.80".into()),
                tier: Some("Pro".into()),
                unit: Some("USD".into()),
                expires_at: Some("2026-12-31".into()),
                windows: vec![ProviderQuotaWindow {
                    name: "5 小时窗口".into(),
                    used: Some(15.0),
                    limit: Some(100.0),
                    usage_percent: Some(15.0),
                    ..ProviderQuotaWindow::default()
                }],
                ..ProviderQuotaSnapshot::default()
            }),
            ..ProviderQuotaEntry::default()
        }],
    });

    let caps = effective_provider_capabilities(&live);
    let new_api_cap = caps
        .iter()
        .find(|c| c.provider_id == "new-api")
        .expect("new-api custom capability");
    assert!(new_api_cap.protocols.iter().any(|p| p == "gemini"));
    let team_cap = caps
        .iter()
        .find(|c| c.provider_id == "team-relay")
        .expect("team-relay custom capability");
    assert_eq!(team_cap.protocols, vec!["openai", "anthropic", "gemini"]);

    // 1. Render `provider-openai` on `密钥与接入` and verify `套餐额度与账户余额` + `刷新额度`.
    let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
    shell.live = Some(live);
    shell.models_ui.selected_group = Some("provider-openai".into());

    let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    let quota_probe = super::quota_card::LAST_QUOTA_CARD_PROBE
        .with(|slot| slot.borrow().clone())
        .expect("provider quota card must render on Keys tab");
    assert_eq!(quota_probe.balance.as_deref(), Some("$42.80"));
    assert_eq!(quota_probe.tier.as_deref(), Some("Pro"));
    assert_eq!(quota_probe.windows, vec!["5 小时窗口".to_string()]);

    let refresh_bounds = ctx
        .accessibility()
        .nodes
        .iter()
        .find(|(_, n)| n.label() == Some("刷新额度"))
        .and_then(|(_, n)| n.bounds())
        .expect("refresh quota button");
    let cx = ((refresh_bounds.x0 + refresh_bounds.x1) * 0.5) as f32;
    let cy = ((refresh_bounds.y0 + refresh_bounds.y1) * 0.5) as f32;
    ctx.input.pointer = Some((cx, cy));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.pointer = Some((cx, cy));
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut off, &mut shell);

    let mut refreshed = false;
    while let Ok(cmd) = rx.try_recv() {
        if matches!(cmd, Command::RefreshProviderQuotas) {
            refreshed = true;
        }
    }
    assert!(
        refreshed,
        "clicking 刷新额度 must emit Command::RefreshProviderQuotas"
    );

    // 2. Switch to Tab 3 (`连接设置与诊断`) on `provider-custom::team-relay`, verify `使用协议`
    //    pills include `Google Gemini`, and clicking it emits `Command::SetProviderProtocol`.
    shell.models_ui.selected_group = Some("provider-custom::team-relay".into());
    shell.models_ui.provider_tab = ProviderDetailTab::PluginConfig;
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    let proto_pills = super::plugin_fields::LAST_PROTOCOL_PILLS.with(|slot| slot.borrow().clone());
    let titles: Vec<&str> = proto_pills.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(
        titles,
        [
            "自动匹配",
            "OpenAI Chat",
            "Anthropic Messages",
            "Google Gemini"
        ]
    );
    let r = proto_pills
        .iter()
        .find_map(|(t, r)| (t == "Google Gemini").then_some(*r))
        .expect("Google Gemini protocol pill rect");
    ctx.input.pointer = Some((r.x + r.w * 0.5, r.y + r.h * 0.5));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.pressed = false;
    ctx.input.down = false;
    ctx.input.released = true;
    ctx.frame(&mut off, &mut shell);
    ctx.input.released = false;

    let set_gemini = std::iter::from_fn(|| rx.try_recv().ok()).any(|c| {
        matches!(
            c,
            Command::SetProviderProtocol(ref r)
                if r.plugin_id == "provider-custom"
                    && r.provider_id == "team-relay"
                    && r.protocol.as_deref() == Some("gemini")
        )
    });
    assert!(
        set_gemini,
        "clicking Google Gemini must emit SetProviderProtocol"
    );

    // 3. Re-render Keys & PluginConfig tabs at MAX_TEXT_SCALE (1.25) and verify zero horizontal overflow.
    shell.text_scale = crate::tokens::MAX_TEXT_SCALE;
    shell.theme_sync_needed = true;
    for (group, tab) in [
        ("provider-openai", ProviderDetailTab::Keys),
        ("provider-openai", ProviderDetailTab::PluginConfig),
        (
            "provider-custom::team-relay",
            ProviderDetailTab::PluginConfig,
        ),
    ] {
        shell.models_ui.selected_group = Some(group.into());
        shell.models_ui.provider_tab = tab;
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        for (_, node) in &ctx.accessibility().nodes {
            if let Some(b) = node.bounds() {
                assert!(
                    b.x0 >= -1.0 && b.x1 <= 1281.0,
                    "Provider node overflowed horizontally at 1.25 scale ({group}, {tab:?}): {b:?}"
                );
            }
        }
    }
    assert!(!render_offscreen(&mut shell, true).is_empty());
}
