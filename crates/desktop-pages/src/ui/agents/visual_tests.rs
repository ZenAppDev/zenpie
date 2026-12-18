use crate::ui::agents::detail::AgentDetailTab;

use cpui::{App, Bitmap, ClipboardImage, Context, Locale, Offscreen, Theme, Ui};
use zenpie_api::{
    InferenceModelItem, McpServerInfo, ModelPolicyDto, ProviderModelItem, ProviderModelLimit,
    ProviderModelsEntry, ProviderModelsResponse,
};

use super::model_picker::ModelPickerEntry;
use super::sheets::{
    AgentDefaultModelSheetState, ModelPickerFilter, render_agent_model_picker_body,
};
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
            source_filter: ModelPickerFilter::All,
            filter: String::new(),
            custom_model: String::new(),
        },
        first_height: 0.0,
    };

    let mut off = Offscreen::new(560.0, 720.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());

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
fn agents_two_pane_master_detail_and_defaults_subpages_render_cleanly_offscreen() {
    let build_shell = |page: PageId, mode: ThemeMode, tab: AgentDetailTab| {
        let preset = mode.default_preset();
        let appearance = match mode {
            ThemeMode::Light => AppearanceMode::Light,
            ThemeMode::Dark => AppearanceMode::Dark,
        };
        let mut shell = ShellView::new(page, mode, false)
            .with_preview_live()
            .with_preview_appearance(preset, appearance, AccentPreset::Graphite, true);
        with_agents_ui(|s| {
            s.selected_agent = Some("agent-pi".into());
            s.search_query.clear();
            s.detail_tab = tab;
        });
        if let Some(live) = shell.live.as_mut() {
            live.model_policy.global_max_context_tokens = Some(512_000);
            live.model_policy
                .per_agent_max_context_tokens
                .insert("pi".into(), 256_000);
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
                        reasoning_effort: Some("max".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                        ..AgentSyncPolicy::default()
                    },
                    launch_status: None,
                },
                LiveAgentRow {
                    plugin_id: "agent-zed".into(),
                    name: "Zed".into(),
                    version: "0.1.0".into(),
                    active: true,
                    detected: true,
                    binary_path: Some("/Applications/Zed.app".into()),
                    last_snapshot: Some("1797017821187-000-agent-zed".into()),
                    rules_support: AgentRulesSupport {
                        global_path: Some("~/.config/zed/AGENTS.md".into()),
                        workspace_path: None,
                    },
                    private_state: AgentPrivateState::default(),
                    policy: AgentSyncPolicy {
                        mode: AgentOwnershipMode::Merge,
                        default_model: Some("deepseek-flash".into()),
                        reasoning_effort: Some("high".into()),
                        sync_models: true,
                        sync_mcp: true,
                        sync_skills: true,
                        sync_rules: true,
                        ..AgentSyncPolicy::default()
                    },
                    launch_status: None,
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
                        ..AgentSyncPolicy::default()
                    },
                    launch_status: None,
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
                    launch_status: None,
                },
            ];
            live.detailed_models = vec![InferenceModelItem {
                id: "deepseek-flash".into(),
                owned_by: "deepseek".into(),
                protocols: vec!["openai_chat".into()],
                limit: Some(ProviderModelLimit {
                    context: Some(1_000_000),
                    output: Some(16_384),
                }),
                reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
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
                            context: Some(1_000_000),
                            output: Some(16_384),
                        }),
                        reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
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

    for (name, page, mode, tab, w, h) in [
        (
            "light_tools_1440",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "dark_tools_1440",
            PageId::Agents,
            ThemeMode::Dark,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "light_defaults_1440",
            PageId::AgentDefaults,
            ThemeMode::Light,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "dark_defaults_1440",
            PageId::AgentDefaults,
            ThemeMode::Dark,
            AgentDetailTab::Config,
            1440.0,
            900.0,
        ),
        (
            "light_tools_narrow_960",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Config,
            960.0,
            680.0,
        ),
        (
            "dark_tools_narrow_960",
            PageId::Agents,
            ThemeMode::Dark,
            AgentDetailTab::Config,
            960.0,
            680.0,
        ),
        (
            "light_defaults_narrow_960",
            PageId::AgentDefaults,
            ThemeMode::Light,
            AgentDetailTab::Config,
            960.0,
            680.0,
        ),
        (
            "dark_defaults_narrow_960",
            PageId::AgentDefaults,
            ThemeMode::Dark,
            AgentDetailTab::Config,
            960.0,
            680.0,
        ),
        (
            "light_stacked_800",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Config,
            800.0,
            760.0,
        ),
        (
            "light_medium_1100",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Config,
            1100.0,
            720.0,
        ),
        (
            "light_wide_1800",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Config,
            1800.0,
            960.0,
        ),
        (
            "light_mcp",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Mcp,
            1440.0,
            900.0,
        ),
        (
            "light_skills",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Skills,
            1440.0,
            900.0,
        ),
        (
            "light_rules",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::Rules,
            1440.0,
            900.0,
        ),
        (
            "light_history",
            PageId::Agents,
            ThemeMode::Light,
            AgentDetailTab::History,
            1440.0,
            900.0,
        ),
    ] {
        let (mut shell, palette) = build_shell(page.clone(), mode, tab);
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(Locale::zh_cn());
        let mut off = Offscreen::with_fonts(w, h, 1.0, &fonts).expect("offscreen");
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        let snap = off.snapshot();
        assert!(!snap.pixels.is_empty(), "blank render for {name}");

        let probe = LAST_AGENTS_PROBE.with(|slot| slot.borrow().clone());
        let expect_collapsed_switcher = sidebar_collapsed(w);
        assert_eq!(
            probe.collapsed_switcher_rect.is_some(),
            expect_collapsed_switcher,
            "{name}: header switcher must appear iff sidebar is collapsed"
        );
        if let Some(sw) = probe.collapsed_switcher_rect {
            assert!(
                sw.w > 80.0 && sw.h > 20.0,
                "{name}: switcher rect collapsed {sw:?}"
            );
            assert!(
                sw.x + sw.w <= w + 0.5,
                "{name}: switcher clipped right {sw:?}"
            );
        }

        match page {
            PageId::Agents => {
                assert!(
                    probe.defaults_ctx_card_rect.is_none()
                        && probe.defaults_web_card_rect.is_none()
                        && probe.defaults_policy_card_rect.is_none(),
                    "{name}: Tools subpage must NOT render global policy cards below Master-Detail"
                );
                let rail = probe.rail_rect.expect("rail rect");
                let detail = probe.detail_card_rect.expect("detail rect");
                assert!(
                    rail.w > 180.0 && detail.w > 300.0,
                    "{name}: invalid pane widths"
                );
                assert!(
                    detail.x + detail.w <= w + 0.5,
                    "{name}: detail card clipped right edge ({detail:?} vs w={w})"
                );
                if w >= 960.0 {
                    assert!(
                        rail.x + rail.w <= detail.x + 0.5,
                        "{name}: rail and detail must sit side-by-side without overlap ({rail:?} vs {detail:?})"
                    );
                }
                if tab == AgentDetailTab::Config {
                    let subcard = probe.config_subcard_rect.expect("config subcard rect");
                    let last_row = probe.last_config_row_rect.expect("last config row rect");
                    let bottom_gap = (subcard.y + subcard.h) - (last_row.y + last_row.h);
                    assert!(
                        (0.0..=24.0).contains(&bottom_gap),
                        "{name}: config subcard must hug content with no stretched blank void (bottom_gap={bottom_gap:.1}, subcard={subcard:?}, last_row={last_row:?})"
                    );
                    if w >= 1440.0 {
                        let ctx_row = probe.context_row_rect.expect("context row rect");
                        assert!(
                            ctx_row.h <= 84.0,
                            "{name}: context cap row must align on a single horizontal band at >=1440px (h={:.1}, rect={ctx_row:?})",
                            ctx_row.h
                        );
                    }
                }
            }
            PageId::AgentDefaults => {
                assert!(
                    probe.rail_rect.is_none() && probe.detail_card_rect.is_none(),
                    "{name}: Defaults subpage must NOT render Master-Detail panes"
                );
                let ctx_card = probe.defaults_ctx_card_rect.expect("global ctx card rect");
                let web_card = probe.defaults_web_card_rect.expect("web search card rect");
                let pol_card = probe
                    .defaults_policy_card_rect
                    .expect("global policy card rect");
                for (lbl, rect) in [("ctx", ctx_card), ("web", web_card), ("policy", pol_card)] {
                    assert!(
                        rect.w > 300.0 && rect.h > 70.0,
                        "{name}/{lbl}: bad card size {rect:?}"
                    );
                    assert!(
                        rect.x + rect.w <= w + 0.5,
                        "{name}/{lbl}: card clipped right ({rect:?} vs w={w})"
                    );
                }
                assert!(
                    ctx_card.y + ctx_card.h <= web_card.y + 0.5,
                    "{name}: ctx card overlaps web search card ({ctx_card:?} vs {web_card:?})"
                );
                assert!(
                    web_card.y + web_card.h <= pol_card.y + 0.5,
                    "{name}: web search card overlaps policy card ({web_card:?} vs {pol_card:?})"
                );
            }
            _ => unreachable!(),
        }

        if let Some(dir) = &dump_dir {
            std::fs::create_dir_all(dir).expect("create dump dir");
            std::fs::write(dir.join(format!("{name}.png")), encode_png(snap)).expect("write png");
        }
    }
}

#[test]
fn keep_existing_model_config_disables_controls_and_hugs_three_rows_offscreen() {
    struct DetailHarness {
        palette: Palette,
        live: crate::ui::state::LiveMatrix,
        row: LiveAgentRow,
        entries: Vec<ModelPickerEntry>,
        actions: Vec<AgentUiAction>,
    }

    impl App for DetailHarness {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            LAST_AGENTS_PROBE.with(|slot| *slot.borrow_mut() = AgentsLayoutProbe::default());
            ui.column().fill().children(|ui| {
                detail::render_agent_detail_card(
                    ui,
                    &self.palette,
                    &self.live,
                    &self.row,
                    self.entries.clone(),
                    detail::AgentDetailViewFlags {
                        gateway_default_model: Some("deepseek-flash"),
                        mcp_enabled: true,
                        skills_enabled: true,
                        active_tab: AgentDetailTab::Config,
                        has_pending_changes: false,
                        fill_height: true,
                    },
                    &mut self.actions,
                );
            });
        }
    }

    let (live, _rx) = crate::ui::state::LiveMatrix::new_for_test();
    let row = LiveAgentRow {
        plugin_id: "agent-pi".into(),
        name: "Pi".into(),
        version: "0.0.2".into(),
        active: true,
        detected: true,
        binary_path: Some("/usr/local/bin/pi".into()),
        last_snapshot: Some("snap-1".into()),
        rules_support: AgentRulesSupport::default(),
        private_state: AgentPrivateState::default(),
        policy: AgentSyncPolicy {
            mode: AgentOwnershipMode::Merge,
            default_model: Some("deepseek-flash".into()),
            reasoning_effort: Some("high".into()),
            sync_models: false,
            sync_mcp: true,
            sync_skills: true,
            sync_rules: true,
            ..AgentSyncPolicy::default()
        },
        launch_status: None,
    };
    let entries = vec![ModelPickerEntry {
        id: "deepseek-flash".into(),
        display_model: "DeepSeek Flash".into(),
        provider_id: "deepseek".into(),
        provider_label: "DeepSeek".into(),
        native_context: Some(1_000_000),
        effective_context: Some(1_000_000),
        context_capped: false,
        reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
    }];

    let preset = ThemeMode::Light.default_preset();
    let palette = Palette::for_preset(preset, AccentPreset::Graphite);
    let mut harness = DetailHarness {
        palette,
        live,
        row,
        entries,
        actions: Vec::new(),
    };

    let fonts = build_font_set(None, None);
    let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
    ctx.set_locale(Locale::zh_cn());
    let mut off = Offscreen::with_fonts(1180.0, 900.0, 1.0, &fonts).expect("offscreen");
    ctx.frame(&mut off, &mut harness);
    ctx.frame(&mut off, &mut harness);
    assert!(!off.snapshot().pixels.is_empty());

    let probe = LAST_AGENTS_PROBE.with(|slot| slot.borrow().clone());
    let subcard = probe.config_subcard_rect.expect("config subcard rect");
    let ctx_row = probe.context_row_rect.expect("context row rect");
    let last_row = probe.last_config_row_rect.expect("last config row rect");
    assert!(
        ctx_row.h > 40.0,
        "context row rect must have non-zero height: {ctx_row:?}"
    );

    assert_eq!(last_row, ctx_row);
    let bottom_gap = (subcard.y + subcard.h) - (last_row.y + last_row.h);
    assert!(
        (0.0..=24.0).contains(&bottom_gap),
        "config subcard must hug 3 rows cleanly (bottom_gap={bottom_gap:.1}, subcard={subcard:?}, last_row={last_row:?})"
    );
}

#[test]
fn agent_launch_card_renders_below_config_subcard_cleanly_offscreen() {
    use crate::agent_sync::AgentLaunchUiStatus;

    let fonts = build_font_set(None, None);
    let dump_dir = std::env::var_os("ZENPIE_DUMP_AGENTS_DIR").map(std::path::PathBuf::from);
    let save_png = |filename: &str, snap: &cpui::Snapshot| {
        if let Some(dir) = &dump_dir {
            let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
            for &px in &snap.pixels {
                let (r, g, b) = ((px >> 16) as u8, (px >> 8) as u8, px as u8);
                rgba.extend_from_slice(&[r, g, b, 0xFF]);
            }
            let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("bitmap");
            let png = ClipboardImage::from_bitmap(&bmp)
                .expect("png encode")
                .into_png();
            std::fs::create_dir_all(dir).expect("create dump dir");
            std::fs::write(dir.join(filename), png).expect("write png");
        }
    };

    for (name, mode, sync_models, ownership, installed_profiles, launcher_active, expect_visible) in [
        (
            "launch_card_active_light_1440",
            ThemeMode::Light,
            true,
            AgentOwnershipMode::Merge,
            vec!["~/.zshrc".to_string()],
            true,
            true,
        ),
        (
            "launch_card_active_dark_1440",
            ThemeMode::Dark,
            true,
            AgentOwnershipMode::Merge,
            vec!["~/.zshrc".to_string(), "~/.bashrc".to_string()],
            true,
            true,
        ),
        (
            "launch_card_pending_light_1440",
            ThemeMode::Light,
            true,
            AgentOwnershipMode::Merge,
            Vec::new(),
            false,
            true,
        ),
        (
            "launch_card_hidden_when_keep_existing",
            ThemeMode::Light,
            false,
            AgentOwnershipMode::Merge,
            vec!["~/.zshrc".to_string()],
            true,
            false,
        ),
        (
            "launch_card_hidden_when_private",
            ThemeMode::Light,
            true,
            AgentOwnershipMode::Private,
            vec!["~/.zshrc".to_string()],
            true,
            false,
        ),
    ] {
        let preset = mode.default_preset();
        let appearance = match mode {
            ThemeMode::Light => AppearanceMode::Light,
            ThemeMode::Dark => AppearanceMode::Dark,
        };
        let mut shell = ShellView::new(PageId::Agents, mode, false)
            .with_preview_live()
            .with_preview_appearance(preset, appearance, AccentPreset::Graphite, true);
        with_agents_ui(|s| {
            s.selected_agent = Some("agent-nova".into());
            s.search_query.clear();
            s.detail_tab = AgentDetailTab::Config;
        });
        if let Some(live) = shell.live.as_mut() {
            live.agent_rows = vec![LiveAgentRow {
                plugin_id: "agent-nova".into(),
                name: "Nova CLI".into(),
                version: "0.0.3".into(),
                active: true,
                detected: true,
                binary_path: Some("/usr/local/bin/nova".into()),
                last_snapshot: Some("1797017821187-000-agent-nova".into()),
                rules_support: AgentRulesSupport::default(),
                private_state: AgentPrivateState::default(),
                policy: AgentSyncPolicy {
                    mode: ownership,
                    default_model: Some("deepseek-flash".into()),
                    reasoning_effort: Some("high".into()),
                    sync_models,
                    sync_mcp: true,
                    sync_skills: true,
                    sync_rules: true,
                    ..AgentSyncPolicy::default()
                },
                launch_status: Some(AgentLaunchUiStatus {
                    agent_id: "nova".into(),
                    binary: "nova".into(),
                    installed_profiles,
                    drifted_profiles: Vec::new(),
                    launcher_active,
                    capability_granted: true,
                    has_api_key: true,
                }),
            }];
            live.detailed_models = vec![InferenceModelItem {
                id: "deepseek-flash".into(),
                owned_by: "deepseek".into(),
                protocols: vec!["openai_chat".into()],
                reasoning_efforts: vec!["low".into(), "high".into(), "max".into()],
                ..InferenceModelItem::default()
            }];
        }
        let palette = Palette::for_preset(preset, AccentPreset::Graphite);
        let mut ctx = Context::new(palette_to_cpui_theme(&palette, true));
        ctx.set_locale(Locale::zh_cn());
        let mut off = Offscreen::with_fonts(1440.0, 900.0, 1.0, &fonts).expect("offscreen");
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        let snap = off.snapshot();
        assert!(!snap.pixels.is_empty(), "{name}: blank frame");

        let probe = LAST_AGENTS_PROBE.with(|slot| slot.borrow().clone());
        let subcard = probe.config_subcard_rect.expect("config subcard rect");
        assert_eq!(
            probe.launch_card_rect.is_some(),
            expect_visible,
            "{name}: launch card visibility mismatch"
        );
        if let Some(launch) = probe.launch_card_rect {
            assert!(
                launch.y >= subcard.y + subcard.h - 0.5,
                "{name}: launch card overlaps config subcard ({launch:?} vs {subcard:?})"
            );
            assert!(
                launch.x + launch.w <= 1440.5 && launch.h >= 60.0,
                "{name}: invalid launch card geometry ({launch:?})"
            );
            save_png(&format!("{name}.png"), snap);
        }
    }
}
