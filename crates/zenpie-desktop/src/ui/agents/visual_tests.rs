//! Offscreen CPUI visual regression tests for the `AI 工具` 2-pane workspace, model picker sheet,
//! and preview drawer diff-line wrapping.

use cpui::{App, Bitmap, ClipboardImage, Context, Locale, Offscreen, Theme, Ui};
use zenpie_api::{
    InferenceModelItem, McpServerInfo, ModelPolicyDto, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::model_picker::ModelPickerEntry;
use super::sheets::{AgentDefaultModelSheetState, render_agent_model_picker_body};
use super::*;
use crate::agent_sync::{AgentPrivateState, AgentRulesSupport, AgentSyncPolicy};
use crate::session::LiveAgentRow;
use crate::shell::PageId;
use crate::tokens::{LIGHT, Palette};
use crate::ui::theme_sync::{build_font_set, palette_to_cpui_theme};
use crate::ui::{AccentPreset, AppearanceMode, ShellView, ThemeMode};

#[test]
fn agent_model_sheet_renders_200_models_without_collapsing_offscreen() {
    struct Harness {
        state: AgentDefaultModelSheetState,
        first_height: f32,
    }

    impl App for Harness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            ui.column().fill().p(16.0).children(|ui| {
                let outcome = render_agent_model_picker_body(ui, &LIGHT, &mut self.state);
                self.first_height = outcome.first_option_height;
            });
        }
    }

    let entries: Vec<ModelPickerEntry> = (0..200)
        .map(|idx| ModelPickerEntry {
            id: format!("zenmux/model-{idx:03}"),
            display_model: format!("model-{idx:03}"),
            provider_id: "zenmux-builder".into(),
            provider_label: "ZenMux Builder".into(),
            native_context: Some(200_000),
            effective_context: Some(200_000),
            context_capped: false,
            reasoning_efforts: if idx % 2 == 0 {
                vec!["low".into(), "medium".into(), "high".into()]
            } else {
                vec![]
            },
        })
        .collect();

    let mut harness = Harness {
        state: AgentDefaultModelSheetState {
            plugin_id: "agent-opencode".into(),
            agent_name: "OpenCode".into(),
            policy: AgentSyncPolicy::default(),
            model_policy: ModelPolicyDto::default(),
            gateway_default: Some("zenmux/model-000".into()),
            entries,
            selected_provider: None,
            filter: String::new(),
            custom_model: String::new(),
        },
        first_height: 0.0,
    };

    let mut off = Offscreen::new(560.0, 720.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    // Frame 1 lays out the tree; frame 2 exposes last-frame geometry via Response::rect().
    ctx.frame(&mut off, &mut harness);
    ctx.frame(&mut off, &mut harness);

    assert!(
        harness.first_height >= 24.0,
        "row height must not collapse under flex shrink: {}",
        harness.first_height
    );
    assert!(!off.snapshot().pixels.is_empty());
}

#[test]
fn agents_two_pane_master_detail_and_all_tabs_render_cleanly_offscreen() {
    let build_shell = |mode: ThemeMode, tab: AgentDetailTab| {
        let preset = mode.default_preset();
        let appearance = match mode {
            ThemeMode::Light => AppearanceMode::Light,
            ThemeMode::Dark => AppearanceMode::Dark,
        };
        let mut shell = ShellView::new(PageId::Agents, mode, false)
            .with_preview_live()
            .with_preview_appearance(preset, appearance, AccentPreset::Graphite, true);
        with_agents_ui(|s| {
            s.selected_agent = Some("agent-pi".into());
            s.search_query.clear();
            s.detail_tab = tab;
        });
        if let Some(live) = shell.live.as_mut() {
            live.agent_rows = vec![
                LiveAgentRow {
                    plugin_id: "agent-pi".into(),
                    name: "Pi".into(),
                    version: "0.0.2".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/usr/local/bin/pi".into()),
                    last_snapshot: Some("1797017821187-000-agent-pi".into()),
                    rules_support: AgentRulesSupport {
                        global_path: Some("~/.pi/agent/AGENTS.md".into()),
                        workspace_path: Some("$WORKSPACE/AGENTS.md".into()),
                    },
                    private_state: AgentPrivateState {
                        has_private_rules: true,
                        has_managed_rules: true,
                        private_mcp_names: vec!["local-sqlite".into()],
                        private_skill_names: vec!["local-notes".into()],
                        managed_skill_names: vec!["rust-review".into()],
                        ..AgentPrivateState::default()
                    },
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("deepseek-flash".into()),
                        reasoning_effort: Some("high".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-cursor".into(),
                    name: "Cursor".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/Applications/Cursor.app".into()),
                    last_snapshot: None,
                    rules_support: AgentRulesSupport {
                        global_path: Some("~/.cursor/rules/AGENTS.md".into()),
                        workspace_path: None,
                    },
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("deepseek-flash".into()),
                        reasoning_effort: Some("medium".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-claude".into(),
                    name: "Claude Code".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/usr/local/bin/claude".into()),
                    last_snapshot: None,
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("deepseek-flash".into()),
                        reasoning_effort: Some("high".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                    },
                },
                LiveAgentRow {
                    plugin_id: "agent-vscode".into(),
                    name: "VS Code".into(),
                    version: "0.0.1".into(),
                    active: false,
                    detected: true,
                    binary_path: Some("/usr/local/bin/code".into()),
                    last_snapshot: None,
                    rules_support: AgentRulesSupport::default(),
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy::default(),
                },
            ];
            live.detailed_models = vec![InferenceModelItem {
                id: "deepseek-flash".into(),
                owned_by: "deepseek".into(),
                protocols: vec!["openai_chat".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(128_000),
                    output: Some(16_384),
                }),
                reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                ..InferenceModelItem::default()
            }];
            live.keypools = vec![zenpie_api::PoolStatus {
                plugin: "provider-deepseek".into(),
                pool: "deepseek".into(),
                strategy: "round_robin".into(),
                keys: vec![zenpie_api::PoolKeyStatus {
                    id: 1,
                    label: "primary".into(),
                    masked: "sk-••••9f2a".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 1,
                }],
            }];
            live.provider_models = ProviderModelsResponse {
                providers: vec![ProviderModelsEntry {
                    plugin_id: "provider-deepseek".into(),
                    provider_id: "deepseek".into(),
                    label: "DeepSeek".into(),
                    models: vec![ProviderModelItem {
                        id: "deepseek-flash".into(),
                        enabled: true,
                        limit: Some(ProviderModelLimit {
                            context: Some(128_000),
                            output: Some(16_384),
                        }),
                        reasoning_efforts: vec!["low".into(), "medium".into(), "high".into()],
                        ..ProviderModelItem::default()
                    }],
                    ..ProviderModelsEntry::default()
                }],
                ..ProviderModelsResponse::default()
            };
            live.mcp_servers = vec![
                McpServerInfo {
                    plugin_id: "mcp-hub".into(),
                    id: "context7".into(),
                    label: "Context7 Docs".into(),
                    url: "https://mcp.context7.com/mcp".into(),
                    command: None,
                    args: Vec::new(),
                    env: Vec::new(),
                    auth_pool: None,
                    auth_headers: vec![],
                    source: None,
                    canonical_slug: None,
                    oauth: None,
                },
                McpServerInfo {
                    plugin_id: "mcp-hub".into(),
                    id: "github".into(),
                    label: "GitHub MCP".into(),
                    url: "https://api.githubcopilot.com/mcp".into(),
                    command: None,
                    args: Vec::new(),
                    env: Vec::new(),
                    auth_pool: None,
                    auth_headers: vec![],
                    source: None,
                    canonical_slug: None,
                    oauth: None,
                },
            ];
            live.global_rules = crate::agent_sync::GlobalRulesSnapshot {
                path: "/Users/jorben/.zenpie/config/AGENTS.md".into(),
                exists: false,
                content: String::new(),
                bytes: 0,
            };
        }
        (shell, Palette::for_preset(preset, AccentPreset::Graphite))
    };

    let fonts = build_font_set(None, None);
    let dump_dir = std::env::var_os("ZENPIE_DUMP_AGENTS_DIR").map(std::path::PathBuf::from);
    let encode_png = |snap: &cpui::Snapshot| -> Vec<u8> {
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &px in &snap.pixels {
            let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
            rgba.extend_from_slice(&[r, g, b, 0xFF]);
        }
        let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
        ClipboardImage::from_bitmap(&bmp)
            .expect("png encode")
            .into_png()
    };

    for (name, mode, tab, w, h) in [
        (
            "light_config",
            ThemeMode::Light,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "dark_config",
            ThemeMode::Dark,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "light_stacked_800",
            ThemeMode::Light,
            AgentDetailTab::Config,
            800.0,
            760.0,
        ),
        (
            "light_narrow_960",
            ThemeMode::Light,
            AgentDetailTab::Config,
            960.0,
            680.0,
        ),
        (
            "light_medium_1100",
            ThemeMode::Light,
            AgentDetailTab::Config,
            1100.0,
            720.0,
        ),
        (
            "light_wide_1800",
            ThemeMode::Light,
            AgentDetailTab::Config,
            1800.0,
            960.0,
        ),
        (
            "light_mcp",
            ThemeMode::Light,
            AgentDetailTab::Mcp,
            1440.0,
            900.0,
        ),
        (
            "light_skills",
            ThemeMode::Light,
            AgentDetailTab::Skills,
            1440.0,
            900.0,
        ),
        (
            "light_rules",
            ThemeMode::Light,
            AgentDetailTab::Rules,
            1440.0,
            900.0,
        ),
        (
            "light_history",
            ThemeMode::Light,
            AgentDetailTab::History,
            1440.0,
            900.0,
        ),
    ] {
        let (mut shell, palette) = build_shell(mode, tab);
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(Locale::zh_cn());
        let mut off = Offscreen::with_fonts(w, h, 1.0, &fonts).expect("offscreen");
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        let snap = off.snapshot();
        assert!(!snap.pixels.is_empty(), "blank render for {name}");
        if let Some(dir) = &dump_dir {
            std::fs::create_dir_all(dir).expect("create dump dir");
            std::fs::write(dir.join(format!("{name}.png")), encode_png(snap)).expect("write png");
        }
    }
}

#[test]
fn preview_drawer_wraps_long_unbroken_diff_lines_without_clipping_header_or_footer() {
    let preset = ThemeMode::Light.default_preset();
    let mut shell = ShellView::new(PageId::Agents, ThemeMode::Light, false)
        .with_preview_live()
        .with_preview_appearance(preset, AppearanceMode::Light, AccentPreset::Graphite, true);
    if let Some(live) = shell.live.as_mut() {
        live.agent_preview = Some((
            "agent-pi".into(),
            zenpie_agent::Preview {
                agent: "agent-pi".into(),
                digest: "sha256:test".into(),
                keychain: Vec::new(),
                changes: vec![zenpie_agent::FileChange {
                    path: "~/.pi/agent/models_very_long_configuration_filename_for_stress_test.json"
                        .into(),
                    real: "/Users/jorben/.pi/agent/models.json".into(),
                    before: Some(
                        "{\n  \"baseUrl\": \"http://127.0.0.1:3625/v1/old\",\n  \"model\": \"deepseek-flash\"\n}"
                            .into(),
                    ),
                    after: Some(
                        "{\n  \"baseUrl\": \"http://127.0.0.1:3625/v1/openai-compatible/extremely-long-unbroken-endpoint-path/segment-a/segment-b/segment-c/segment-d/segment-e?token=sk-zenpie-0123456789abcdef0123456789abcdef\",\n  \"model\": \"deepseek-v4-pro-reasoning-extended-context-window-1000000\"\n}"
                            .into(),
                    ),
                }],
            },
        ));
    }

    let palette = Palette::for_preset(preset, AccentPreset::Graphite);
    let fonts = build_font_set(None, None);
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
    ctx.set_locale(Locale::zh_cn());
    let mut off = Offscreen::with_fonts(1440.0, 900.0, 1.0, &fonts).expect("offscreen");
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    let snap = off.snapshot();
    assert!(!snap.pixels.is_empty());

    if let Some(dir) = std::env::var_os("ZENPIE_DUMP_AGENTS_DIR").map(std::path::PathBuf::from) {
        let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
        for &px in &snap.pixels {
            let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
            rgba.extend_from_slice(&[r, g, b, 0xFF]);
        }
        let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
        let png = ClipboardImage::from_bitmap(&bmp)
            .expect("png encode")
            .into_png();
        std::fs::create_dir_all(&dir).expect("create dump dir");
        std::fs::write(dir.join("preview_drawer_long_lines.png"), png).expect("write png");
    }
}
