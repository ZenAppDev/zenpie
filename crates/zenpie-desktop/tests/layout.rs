//! E2E-DESKTOP-001 (headless track): Google Material 3 theme engine WCAG contrast,
//! 2-level collapsible navigation hierarchy, strict MCP/Skills visibility omission,
//! typography scaling, and standard page template invariants (zero GPU required).

use zenpie_decl::{DeclNode, PageLayout, validate_layout, validate_tree};
use zenpie_desktop::pages::{DeclRender, decl_render};
use zenpie_desktop::shell::{
    CapabilityPlugin, NavGroupId, NavModel, NavSection, PageId, PluginCategory, PluginSection,
    SettingsSection, template_for,
};
use zenpie_desktop::tokens::{
    AccentPreset, DARK, LIGHT, Palette, TEXT_SCALE_STEPS, ThemePreset, WindowBackdrop,
    clamp_text_scale, contrast_ratio, fonts, grid_columns, sidebar_collapsed, size,
    step_text_scale, type_scale,
};

fn sample_capabilities() -> Vec<CapabilityPlugin> {
    vec![
        CapabilityPlugin {
            plugin_id: "sample-mcp".into(),
            slot: "mcp".into(),
            label: "MCPs".into(),
            layout: PageLayout::MasterDetail,
        },
        CapabilityPlugin {
            plugin_id: "sample-skills".into(),
            slot: "skills".into(),
            label: "技能库".into(),
            layout: PageLayout::MasterDetail,
        },
    ]
}

fn all_pages() -> Vec<PageId> {
    let nav = NavModel::build(&sample_capabilities());
    nav.items.into_iter().map(|i| i.page).collect()
}

/// 2-level collapsible Google navigation structure and strict omission of disabled MCP / Skills.
#[test]
fn e2e_desktop_001_two_level_navigation_and_capability_visibility() {
    let nav = NavModel::build(&sample_capabilities());

    // Top-level Overview
    let top: Vec<_> = nav
        .section(NavSection::Top)
        .map(|i| i.page.clone())
        .collect();
    assert_eq!(top, vec![PageId::Overview]);

    // Work: collapsible Agents (Tools, Defaults) + collapsible Capabilities (Mcp, Skills, built-in GlobalRules)
    let work: Vec<_> = nav
        .section(NavSection::Work)
        .map(|i| i.page.clone())
        .collect();
    assert_eq!(
        work,
        vec![
            PageId::Agents,
            PageId::AgentDefaults,
            PageId::Mcp,
            PageId::Skills,
            PageId::GlobalRules,
        ]
    );
    let agents_group = nav
        .group(NavGroupId::Agents)
        .expect("agents 2-level group present");
    assert_eq!(
        agents_group
            .children
            .iter()
            .map(|c| c.page.clone())
            .collect::<Vec<_>>(),
        vec![PageId::Agents, PageId::AgentDefaults]
    );
    let cap_group = nav
        .group(NavGroupId::Capabilities)
        .expect("capabilities group present when mcp & skills enabled");
    assert_eq!(cap_group.children.len(), 3);

    // Models & Gateway 2nd-level children cleanly split
    let mg = nav
        .group(NavGroupId::ModelsGateway)
        .expect("models & gateway group");
    let mg_pages: Vec<_> = mg.children.iter().map(|c| c.page.clone()).collect();
    assert_eq!(
        mg_pages,
        vec![PageId::Providers, PageId::Routing, PageId::Gateway]
    );

    // Insights 2nd-level children cleanly split
    let insights = nav.group(NavGroupId::Insights).expect("insights group");
    let insight_pages: Vec<_> = insights.children.iter().map(|c| c.page.clone()).collect();
    assert_eq!(insight_pages, vec![PageId::Usage, PageId::Requests]);

    // Extend: Plugins with 2 sections and 7 category pills defined
    let extend: Vec<_> = nav
        .section(NavSection::Extend)
        .map(|i| i.page.clone())
        .collect();
    assert_eq!(extend, vec![PageId::Plugins]);
    assert_eq!(PluginSection::ALL.len(), 2);
    assert_eq!(PluginCategory::ALL.len(), 7);

    // Pinned Footer: Settings with all 7 2nd-level sub-pages (RemoteServers, Logs & Storage, ending with About)
    let settings = nav.group(NavGroupId::Settings).expect("settings group");
    let settings_pages: Vec<_> = settings.children.iter().map(|c| c.page.clone()).collect();
    assert_eq!(
        settings_pages,
        vec![
            PageId::Settings(SettingsSection::General),
            PageId::Settings(SettingsSection::Appearance),
            PageId::Settings(SettingsSection::Network),
            PageId::Settings(SettingsSection::Sync),
            PageId::Settings(SettingsSection::RemoteServers),
            PageId::Logs,
            PageId::Settings(SettingsSection::About),
        ]
    );

    // STRICT OMISSION: disabled MCP / Skills are omitted while built-in GlobalRules stays visible
    let hidden_both = NavModel::build_with_visibility(&sample_capabilities(), false, false);
    let cap_hidden = hidden_both
        .group(NavGroupId::Capabilities)
        .expect("Capabilities group remains visible for built-in GlobalRules");
    assert_eq!(
        cap_hidden
            .children
            .iter()
            .map(|c| &c.page)
            .collect::<Vec<_>>(),
        vec![&PageId::GlobalRules]
    );
    assert!(
        !hidden_both
            .items
            .iter()
            .any(|i| matches!(i.page, PageId::Mcp | PageId::Skills))
    );

    // STRICT OMISSION: MCP only (+ built-in GlobalRules)
    let mcp_only = NavModel::build_with_visibility(&sample_capabilities(), true, false);
    let cap_mcp = mcp_only
        .group(NavGroupId::Capabilities)
        .expect("capabilities group when mcp_enabled");
    assert_eq!(
        cap_mcp.children.iter().map(|c| &c.page).collect::<Vec<_>>(),
        vec![&PageId::Mcp, &PageId::GlobalRules]
    );

    // STRICT OMISSION: Skills only (+ built-in GlobalRules)
    let skills_only = NavModel::build_with_visibility(&sample_capabilities(), false, true);
    let cap_skills = skills_only
        .group(NavGroupId::Capabilities)
        .expect("capabilities group when skills_enabled");
    assert_eq!(
        cap_skills
            .children
            .iter()
            .map(|c| &c.page)
            .collect::<Vec<_>>(),
        vec![&PageId::Skills, &PageId::GlobalRules]
    );

    // Community exclusive capability plugins still appear dynamically under Capabilities
    let mut caps = sample_capabilities();
    caps.push(CapabilityPlugin {
        plugin_id: "translate-hub".into(),
        slot: "translate".into(),
        label: "Translate".into(),
        layout: PageLayout::FormSettings,
    });
    let nav_ext = NavModel::build(&caps);
    let cap_ext = nav_ext
        .group(NavGroupId::Capabilities)
        .expect("capabilities with community plugin");
    assert_eq!(cap_ext.children.len(), 4);
    assert_eq!(
        template_for(&PageId::Capability("translate-hub".into()), &caps),
        PageLayout::FormSettings
    );
}

/// Every page maps cleanly to one of the 4 standard templates.
#[test]
fn e2e_desktop_001_every_page_uses_a_standard_template() {
    let caps = sample_capabilities();
    let mut used = std::collections::BTreeSet::new();
    for page in all_pages() {
        let layout = template_for(&page, &caps);
        validate_layout(&layout).unwrap_or_else(|e| panic!("{page:?}: {e}"));
        used.insert(format!("{layout:?}"));
    }
    assert_eq!(
        used.len(),
        4,
        "desktop pages must cover all 4 standard templates: {used:?}"
    );
}

/// Declarative plugin nodes validate within thresholds and degrade per-node on unknown variants.
#[test]
fn e2e_desktop_001_decl_nodes_degrade_per_node() {
    let json = r#"[{"type":"key_value","label":"a","value":"b"},{"type":"hologram","depth":3}]"#;
    let nodes: Vec<DeclNode> = serde_json::from_str(json).expect("valid JSON");
    let root = DeclNode::Section {
        title: "plugin".into(),
        children: vec![nodes[0].clone()],
    };
    validate_tree(&root).expect("valid decl tree");
    assert_eq!(decl_render(&nodes[1]), DeclRender::Unsupported);
    assert!(matches!(decl_render(&nodes[0]), DeclRender::KeyValue(..)));
}

/// Window dimensions, Google Material 3 shell geometry, and breakpoints.
#[test]
fn e2e_desktop_001_window_breakpoints() {
    assert!(sidebar_collapsed(size::MIN_WINDOW.0));
    assert!(sidebar_collapsed(1079.0));
    assert!(!sidebar_collapsed(1080.0));
    assert!(!sidebar_collapsed(size::DEFAULT_WINDOW.0));
    assert!(
        size::DEFAULT_WINDOW.0 >= 1560.0 && size::DEFAULT_WINDOW.1 >= 960.0,
        "default window should fit full 1-screen pages and 3-column grid comfortably"
    );
    assert_eq!(size::TOPBAR_H, 46.0);
    assert_eq!(size::SIDEBAR_W, 228.0);
    assert_eq!(size::SIDEBAR_COLLAPSED_W, 64.0);
    assert_eq!(size::SHEET_RADIUS, 16.0);
    assert_eq!(size::CONTENT_MAX_W, 1360.0);
    assert_eq!(grid_columns(960.0), 2);
    assert_eq!(grid_columns(1279.0), 2);
    assert_eq!(grid_columns(1280.0), 3);
    assert_eq!(grid_columns(size::DEFAULT_WINDOW.0), 3);
    assert_eq!(size::DRAWER_W, 520.0);
    assert_eq!(size::MASTER_LIST_W, 280.0);
    assert_eq!(size::FORM_MAX_W, 720.0);
}

/// Exhaustive WCAG contrast check across ALL 12 themes x 10 accents (plus 4 dark gradient variants = 160 palettes).
#[test]
fn e2e_desktop_001_all_themes_and_accents_wcag_contrast() {
    assert_eq!(ThemePreset::ALL.len(), 14);
    assert_eq!(AccentPreset::ALL.len(), 10);

    // Every theme key roundtrips through ThemePreset::parse
    for &preset in ThemePreset::ALL {
        assert_eq!(ThemePreset::parse(preset.as_key()), Some(preset));
        assert!(!preset.label().is_empty());
        assert!(!preset.subtitle().is_empty());
    }

    // Verify paired light/dark polarity transitions
    assert_eq!(
        ThemePreset::WarmPaper.with_polarity(true),
        ThemePreset::EspressoDark
    );
    assert_eq!(
        ThemePreset::EspressoDark.with_polarity(false),
        ThemePreset::WarmPaper
    );
    assert_eq!(
        ThemePreset::NordicFrost.with_polarity(true),
        ThemePreset::MidnightNord
    );
    assert_eq!(
        ThemePreset::MidnightNord.with_polarity(false),
        ThemePreset::NordicFrost
    );

    // Verify backdrop & gradient metadata on all 14 curated themes
    for opaque in [
        ThemePreset::GraphiteLight,
        ThemePreset::GraphiteDark,
        ThemePreset::GoogleLight,
        ThemePreset::GoogleDark,
        ThemePreset::WarmPaper,
        ThemePreset::EspressoDark,
        ThemePreset::NordicFrost,
        ThemePreset::MidnightNord,
    ] {
        let p = Palette::for_preset(opaque, AccentPreset::GoogleBlue);
        assert_eq!(p.backdrop, WindowBackdrop::Opaque, "{opaque:?}");
        assert!(!opaque.is_translucent(), "{opaque:?}");
        assert!(!opaque.is_gradient(), "{opaque:?}");
        assert!(p.shell_gradient.is_none(), "{opaque:?}");
    }
    assert_eq!(
        Palette::for_preset(ThemePreset::FrostedLight, AccentPreset::GoogleBlue).backdrop,
        WindowBackdrop::Mica
    );
    assert_eq!(
        Palette::for_preset(ThemePreset::FrostedObsidian, AccentPreset::GoogleBlue).backdrop,
        WindowBackdrop::MicaAlt
    );
    for grad in [
        ThemePreset::AuroraGlass,
        ThemePreset::MistGradient,
        ThemePreset::SunsetGlass,
        ThemePreset::SakuraGlass,
    ] {
        assert!(grad.is_translucent(), "{grad:?}");
        assert!(grad.is_gradient(), "{grad:?}");
        let light_p = Palette::resolve(grad, AccentPreset::GoogleBlue, false);
        let dark_p = Palette::resolve(grad, AccentPreset::GoogleBlue, true);
        assert_eq!(light_p.backdrop, WindowBackdrop::Blurred, "{grad:?} light");
        assert_eq!(dark_p.backdrop, WindowBackdrop::Blurred, "{grad:?} dark");
        assert!(light_p.shell_gradient.is_some(), "{grad:?} light gradient");
        assert!(dark_p.shell_gradient.is_some(), "{grad:?} dark gradient");
        assert!(
            grad.preview_gradient(false).is_some(),
            "{grad:?} preview light"
        );
        assert!(
            grad.preview_gradient(true).is_some(),
            "{grad:?} preview dark"
        );
    }

    let check_palette = |label: &str, p: Palette| {
        assert!(
            contrast_ratio(p.text_primary, p.canvas) > 12.0,
            "{label} primary ink on canvas must exceed 12:1 (got {:.2})",
            contrast_ratio(p.text_primary, p.canvas)
        );
        assert!(
            contrast_ratio(p.text_primary, p.elevated) > 12.0,
            "{label} primary ink on elevated must exceed 12:1 (got {:.2})",
            contrast_ratio(p.text_primary, p.elevated)
        );
        assert!(
            contrast_ratio(p.text_primary, p.sidebar) > 12.0,
            "{label} primary ink on shell must exceed 12:1 (got {:.2})",
            contrast_ratio(p.text_primary, p.sidebar)
        );
        assert!(
            contrast_ratio(p.text_secondary, p.canvas) >= 4.5,
            "{label} secondary ink on canvas must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.text_secondary, p.canvas)
        );
        assert!(
            contrast_ratio(p.text_secondary, p.sidebar) >= 4.5,
            "{label} secondary ink on shell must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.text_secondary, p.sidebar)
        );
        assert!(
            contrast_ratio(p.text_secondary, p.elevated) >= 4.5,
            "{label} secondary ink on elevated must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.text_secondary, p.elevated)
        );
        assert!(
            contrast_ratio(p.text_secondary, p.surface_container) >= 4.5,
            "{label} secondary ink on surface_container must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.text_secondary, p.surface_container)
        );
        assert!(
            contrast_ratio(p.accent_text(), p.canvas) >= 4.5,
            "{label} accent text on canvas must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.accent_text(), p.canvas)
        );
        assert!(
            contrast_ratio(p.accent_text(), p.elevated) >= 4.5,
            "{label} accent text on elevated must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.accent_text(), p.elevated)
        );
        assert!(
            contrast_ratio(p.on_primary, p.accent) >= 4.5,
            "{label} on_primary on primary button must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.on_primary, p.accent)
        );
        assert!(
            contrast_ratio(p.on_primary_container, p.primary_container) >= 4.5,
            "{label} active nav pill contrast must meet WCAG AA >= 4.5:1 (got {:.2})",
            contrast_ratio(p.on_primary_container, p.primary_container)
        );
    };

    check_palette("const LIGHT", LIGHT);
    check_palette("const DARK", DARK);

    let mut checked_palettes = 0usize;
    for &preset in ThemePreset::ALL {
        for &accent in AccentPreset::ALL {
            let p = Palette::for_preset(preset, accent);
            check_palette(&format!("{preset:?}/{accent:?}"), p);
            checked_palettes += 1;
            // Also verify explicit dark polarity for all 4 dual-polarity gradient themes
            if preset.is_gradient() {
                check_palette(
                    &format!("{preset:?}/{accent:?}/dark"),
                    Palette::resolve(preset, accent, true),
                );
                checked_palettes += 1;
            }
        }
    }
    assert_eq!(
        checked_palettes, 180,
        "must verify all 18 surfaces x 10 accents = 180 palettes"
    );
}

/// Text scale clamping, zoom stepping, curated font schemes, and platform font resolution.
#[test]
fn e2e_desktop_001_typography_scale_and_fonts() {
    assert_eq!(TEXT_SCALE_STEPS, [0.90, 1.00, 1.10, 1.15, 1.25]);
    assert!((clamp_text_scale(0.5) - 0.90).abs() < f32::EPSILON);
    assert!((clamp_text_scale(2.0) - 1.25).abs() < f32::EPSILON);
    assert!((clamp_text_scale(f32::NAN) - 1.00).abs() < f32::EPSILON);
    assert!((step_text_scale(1.00, 1) - 1.10).abs() < f32::EPSILON);
    assert!((step_text_scale(1.00, -1) - 0.90).abs() < f32::EPSILON);
    assert!((step_text_scale(1.25, 1) - 1.25).abs() < f32::EPSILON);

    let scaled_h1 = type_scale::scaled(type_scale::H1, 1.25);
    assert!((scaled_h1.0 - 25.0).abs() < f32::EPSILON);
    assert!(!fonts::resolve_ui_font(None).is_empty());
    assert!(!fonts::resolve_mono_font(None).is_empty());
    assert_eq!(fonts::resolve_ui_font(Some("  Inter  ")), "Inter");
    assert_eq!(
        fonts::resolve_mono_font(Some("JetBrains Mono")),
        "JetBrains Mono"
    );

    // Curated FontScheme invariants: 6 pairings (`SystemDefault` first + 2 OS built-ins + 3 open-source),
    // mutually exclusive matching, backed by presets, with explicit `"系统默认"` first in pickers.
    assert_eq!(fonts::FontScheme::ALL.len(), 6);
    assert_eq!(fonts::FontScheme::ALL[0], fonts::FontScheme::SystemDefault);
    assert_eq!(fonts::FontScheme::SystemDefault.label(), "系统默认");
    assert_eq!(fonts::UI_PRESETS[0], ("", "系统默认"));
    assert_eq!(fonts::MONO_PRESETS[0], ("", "系统默认"));
    assert_eq!(fonts::display_ui_font(None), "系统默认");
    assert_eq!(fonts::display_mono_font(None), "系统默认");
    assert!(fonts::FontScheme::SystemDefault.matches(None, None));
    assert!(fonts::FontScheme::SystemDefault.matches(
        Some(fonts::default_ui_font()),
        Some(fonts::default_mono_font())
    ));
    for &scheme in fonts::FontScheme::ALL {
        assert!(!scheme.label().is_empty());
        assert!(!scheme.subtitle().is_empty());
        assert!(!scheme.resolved_ui_font().is_empty());
        assert!(!scheme.resolved_mono_font().is_empty());
        assert!(scheme.matches(scheme.ui_font(), scheme.mono_font()));
        // No two distinct schemes match the same pair
        for &other in fonts::FontScheme::ALL {
            if other != scheme {
                assert!(
                    !other.matches(scheme.ui_font(), scheme.mono_font()),
                    "{other:?} should not collide with {scheme:?}"
                );
            }
        }
        if let Some(ui) = scheme.ui_font() {
            assert!(
                fonts::UI_PRESETS.iter().any(|&(v, _)| v == ui),
                "UI_PRESETS missing {ui} from {scheme:?}"
            );
        }
        if let Some(mono) = scheme.mono_font() {
            assert!(
                fonts::MONO_PRESETS.iter().any(|&(v, _)| v == mono),
                "MONO_PRESETS missing {mono} from {scheme:?}"
            );
        }
    }
}

/// Page keys remain stable for CLI, persistence, and screenshot scripts.
#[test]
fn e2e_desktop_001_page_keys_are_stable() {
    let keys: Vec<String> = all_pages().iter().map(PageId::as_key).collect();
    assert_eq!(
        keys,
        [
            "overview",
            "agents",
            "agents:defaults",
            "mcp",
            "skills",
            "rules",
            "providers",
            "routing",
            "gateway",
            "usage",
            "requests",
            "plugins",
            "settings:general",
            "settings:appearance",
            "settings:network",
            "settings:sync",
            "settings:remote",
            "logs",
            "settings:about",
        ]
    );
}
