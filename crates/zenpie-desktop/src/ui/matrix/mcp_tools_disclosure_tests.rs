//! Offscreen interaction, keyboard accessibility, refresh-persistence, and light/dark visual tests
//! for the collapsible MCPs "提供的接口" disclosure arrow.

use std::path::PathBuf;

use cpui::{Bitmap, ClipboardImage, Context, Key, Locale, Offscreen, Snapshot};
use zenpie_api::{McpServerInfo, McpServerTestResult, McpServerToolInfo, ReflectedToolInfo};
use zenpie_decl::{Assignment, LoadMode, PageLayout, Targets};

use crate::matrix::{Capability, MatrixRow};
use crate::shell::{CapabilityPlugin, PageId};
use crate::tokens::{AppearanceMode, ThemeMode, ThemePreset, size};
use crate::ui::state::LiveMatrix;
use crate::ui::{ShellView, build_font_set, palette_to_cpui_theme};

fn sample_tools_matrix() -> LiveMatrix {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = true;
    live.skills_enabled = true;
    live.agents = vec![
        "agent-claude".into(),
        "agent-codex".into(),
        "agent-opencode".into(),
        "agent-zed".into(),
    ];
    live.mcp_servers = vec![
        McpServerInfo {
            id: "context7".into(),
            plugin_id: "mcp-hub".into(),
            label: "Context7 文档库".into(),
            url: "https://mcp.context7.com/mcp".into(),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(serde_json::json!({ "registry": "curated" })),
            canonical_slug: Some("context7".into()),
            oauth: None,
        },
        McpServerInfo {
            id: "github".into(),
            plugin_id: "mcp-hub".into(),
            label: "GitHub 工具".into(),
            url: "https://api.githubcopilot.com/mcp".into(),
            command: None,
            args: Vec::new(),
            env: Vec::new(),
            auth_pool: None,
            auth_headers: Vec::new(),
            source: Some(serde_json::json!({ "registry": "curated" })),
            canonical_slug: Some("github".into()),
            oauth: None,
        },
    ];
    live.reflected_tools = vec![
        ReflectedToolInfo {
            tool_id: "tool:tools-web-search::web_search".into(),
            plugin_id: "tools-web-search".into(),
            plugin_name: "联网搜索".into(),
            name: "web_search".into(),
            title: Some("Web Search".into()),
            description: "通过已配置的搜索源执行实时网页检索。".into(),
            category: Some("search".into()),
            input_schema: None,
            annotations: Some(serde_json::json!({ "readOnlyHint": true, "openWorldHint": true })),
            ..ReflectedToolInfo::default()
        },
        ReflectedToolInfo {
            tool_id: "tool:tools-web-search::fetch".into(),
            plugin_id: "tools-web-search".into(),
            plugin_name: "联网搜索".into(),
            name: "fetch".into(),
            title: Some("Web Fetch".into()),
            description: "提取指定网页的正文内容供模型阅读。".into(),
            category: Some("search".into()),
            input_schema: None,
            annotations: Some(serde_json::json!({ "readOnlyHint": true, "openWorldHint": true })),
            ..ReflectedToolInfo::default()
        },
    ];
    live.rows = vec![
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "tool:tools-web-search::web_search".into(),
                label: "Web Search".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "tool:tools-web-search::fetch".into(),
                label: "Web Fetch".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "context7".into(),
                label: "Context7 文档库".into(),
                enabled: true,
                targets: Targets::Specific {
                    agents: vec!["claude".into(), "codex".into()],
                },
                load_mode: LoadMode::Dynamic,
            },
        },
        MatrixRow {
            capability: Capability::Mcp,
            plugin_id: "mcp-hub".into(),
            assignment: Assignment {
                id: "github".into(),
                label: "GitHub 工具".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Static,
            },
        },
    ];
    live.mcp_test_results.insert(
        "context7".into(),
        McpServerTestResult {
            id: "context7".into(),
            ok: true,
            tool_count: Some(5),
            tools: vec![
                McpServerToolInfo {
                    name: "resolve-library-id".into(),
                    title: Some("Resolve Library".into()),
                    description: "Resolve a package or framework name to a Context7 library ID."
                        .into(),
                },
                McpServerToolInfo {
                    name: "get-library-docs".into(),
                    title: Some("Fetch Docs".into()),
                    description: "Fetch up-to-date documentation and API examples for a library."
                        .into(),
                },
                McpServerToolInfo {
                    name: "search-code-snippets".into(),
                    title: None,
                    description: "Search versioned code snippets matching a query.".into(),
                },
                McpServerToolInfo {
                    name: "list-library-versions".into(),
                    title: None,
                    description: "List indexed release tags for a resolved library.".into(),
                },
                McpServerToolInfo {
                    name: "get-migration-guide".into(),
                    title: Some("Migration".into()),
                    description: "Retrieve breaking-change migration notes between major releases."
                        .into(),
                },
            ],
            latency_ms: 128,
            message: None,
        },
    );
    live.mcp_test_results.insert(
        "github".into(),
        McpServerTestResult {
            id: "github".into(),
            ok: true,
            tool_count: Some(2),
            tools: vec![
                McpServerToolInfo {
                    name: "search_repositories".into(),
                    title: Some("Search Repos".into()),
                    description: "Search GitHub repositories by keyword or qualifier.".into(),
                },
                McpServerToolInfo {
                    name: "get_file_contents".into(),
                    title: None,
                    description: "Read a file or directory listing from a repository.".into(),
                },
            ],
            latency_ms: 96,
            message: None,
        },
    );
    live
}

fn make_mcp_shell(theme: ThemeMode, live: LiveMatrix) -> (ShellView, Context, Offscreen) {
    let mut shell = ShellView::new(PageId::Mcp, theme, false);
    shell.reduce_motion = true;
    let (preset, appearance) = match theme {
        ThemeMode::Light => (ThemePreset::GraphiteLight, AppearanceMode::Light),
        ThemeMode::Dark => (ThemePreset::GraphiteDark, AppearanceMode::Dark),
    };
    shell = shell.with_preview_appearance(
        preset,
        appearance,
        crate::tokens::AccentPreset::Graphite,
        true,
    );
    shell.capabilities = vec![CapabilityPlugin {
        plugin_id: "mcp-hub".into(),
        slot: "mcp".into(),
        label: "MCPs".into(),
        layout: PageLayout::MasterDetail,
    }];
    shell.live = Some(live);
    shell.rebuild_nav();

    let cpui_theme = palette_to_cpui_theme(shell.palette(), true);
    let mut ctx = Context::new(cpui_theme);
    ctx.set_locale(Locale::zh_cn());
    let fonts = build_font_set(None, None);
    let off = Offscreen::with_fonts(size::DEFAULT_WINDOW.0, size::DEFAULT_WINDOW.1, 1.0, &fonts)
        .expect("offscreen with fonts");
    (shell, ctx, off)
}

fn click_at(ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, x: f32, y: f32) {
    ctx.input.pointer = Some((x, y));
    ctx.input.pressed = true;
    ctx.input.down = true;
    ctx.frame(off, shell);
    ctx.input.pressed = false;
    ctx.input.released = true;
    ctx.input.down = false;
    ctx.frame(off, shell);
    ctx.input.released = false;
    ctx.frame(off, shell);
}

fn press_key(ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, key: Key) {
    ctx.input.keys.push(key);
    ctx.frame(off, shell);
    ctx.input.keys.clear();
    ctx.frame(off, shell);
}

fn dump_shot_if_requested(filename: &str, snap: &Snapshot) {
    let Ok(dir) = std::env::var("ZENPIE_MCP_SHOT_DIR") else {
        return;
    };
    if dir.trim().is_empty() {
        return;
    }
    let mut rgba = Vec::with_capacity(snap.pixels.len() * 4);
    for &px in &snap.pixels {
        rgba.extend_from_slice(&[(px >> 16) as u8, (px >> 8) as u8, px as u8, 0xFF]);
    }
    let bmp = Bitmap::from_rgba(snap.width, snap.height, rgba).expect("valid snapshot bitmap");
    let png = ClipboardImage::from_bitmap(&bmp)
        .expect("encode snapshot png")
        .into_png();
    let out_dir = PathBuf::from(dir);
    std::fs::create_dir_all(&out_dir).expect("create screenshot directory");
    std::fs::write(out_dir.join(filename), png).expect("write screenshot png");
}

#[test]
fn mcp_tools_collapsed_by_default_and_toggle_via_click_keyboard_and_refresh() {
    let (mut shell, mut ctx, mut off) = make_mcp_shell(ThemeMode::Light, sample_tools_matrix());
    shell.matrix_search.workbench.inspected_entry_id = Some("context7".into());

    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);

    // 1. Collapsed by default: disclosure arrow shown, zero tool rows rendered
    let probes = &shell.matrix_search.workbench.test_probes;
    assert_eq!(probes.mcp_tools_disclosure_expanded, Some(false));
    assert_eq!(probes.mcp_tools_items_rendered, 0);
    let header_rect = probes
        .mcp_tools_disclosure_header_rect
        .expect("disclosure header must lay out");
    let chevron_rect = probes
        .mcp_tools_disclosure_chevron_rect
        .expect("disclosure chevron must lay out");
    assert!(header_rect.w > 200.0 && header_rect.h >= 24.0);
    assert!(chevron_rect.w >= 14.0 && chevron_rect.h >= 14.0);

    // 2. Click on the chevron arrow -> expands and renders all 5 interfaces
    click_at(
        &mut ctx,
        &mut off,
        &mut shell,
        chevron_rect.x + chevron_rect.w * 0.5,
        chevron_rect.y + chevron_rect.h * 0.5,
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(true)
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_items_rendered,
        5
    );

    // 3. Keyboard Left collapses, Right expands, Space collapses, Enter expands
    press_key(&mut ctx, &mut off, &mut shell, Key::Left);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(false)
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_items_rendered,
        0
    );

    press_key(&mut ctx, &mut off, &mut shell, Key::Right);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(true)
    );

    press_key(&mut ctx, &mut off, &mut shell, Key::Space);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(false)
    );

    press_key(&mut ctx, &mut off, &mut shell, Key::Enter);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(true)
    );

    // 4. Live refresh (updated mcp_test_results) preserves expanded state & updates tool count
    if let Some(live) = shell.live.as_mut()
        && let Some(res) = live.mcp_test_results.get_mut("context7")
    {
        res.latency_ms = 84;
        res.tool_count = Some(6);
        res.tools.push(McpServerToolInfo {
            name: "list-popular-libraries".into(),
            title: None,
            description: "List most frequently queried libraries.".into(),
        });
    }
    ctx.frame(&mut off, &mut shell);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(true),
        "live test-result refresh must not unexpectedly collapse an already-expanded server"
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_items_rendered,
        6
    );

    // 5. Switching to another MCP server starts collapsed; switching back remembers context7
    shell.matrix_search.workbench.inspected_entry_id = Some("github".into());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(false),
        "other MCP servers must remain collapsed by default"
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_items_rendered,
        0
    );

    shell.matrix_search.workbench.inspected_entry_id = Some("context7".into());
    ctx.frame(&mut off, &mut shell);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(true)
    );

    // 6. Reflected tool plugin entry also starts collapsed and expands on click
    shell.matrix_search.workbench.inspected_entry_id = Some("tool:tools-web-search".into());
    ctx.frame(&mut off, &mut shell);
    ctx.frame(&mut off, &mut shell);
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(false)
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_items_rendered,
        0
    );
    let ref_hdr = shell
        .matrix_search
        .workbench
        .test_probes
        .mcp_tools_disclosure_header_rect
        .expect("reflected tools disclosure header");
    click_at(
        &mut ctx,
        &mut off,
        &mut shell,
        ref_hdr.x + ref_hdr.w * 0.5,
        ref_hdr.y + ref_hdr.h * 0.5,
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_expanded,
        Some(true)
    );
    assert_eq!(
        shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_items_rendered,
        2
    );

    // 7. Hide to tray resets transient expanded state back to default collapsed
    let _ = shell.prepare_hide_to_tray();
    assert!(!shell.matrix_search.workbench.mcp_tools_expanded("context7"));
    assert!(
        !shell
            .matrix_search
            .workbench
            .mcp_tools_expanded("tool:tools-web-search")
    );
}

#[test]
fn mcp_tools_disclosure_renders_light_and_dark_collapsed_and_expanded_offscreen() {
    for (mode, suffix) in [(ThemeMode::Light, "light"), (ThemeMode::Dark, "dark")] {
        let (mut shell, mut ctx, mut off) = make_mcp_shell(mode, sample_tools_matrix());
        shell.matrix_search.workbench.inspected_entry_id = Some("context7".into());

        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        assert_eq!(
            shell
                .matrix_search
                .workbench
                .test_probes
                .mcp_tools_disclosure_expanded,
            Some(false)
        );
        let collapsed_pixels = off.snapshot().pixels.clone();
        dump_shot_if_requested(
            &format!("mcp_inspector_collapsed_{suffix}.png"),
            off.snapshot(),
        );

        let hdr = shell
            .matrix_search
            .workbench
            .test_probes
            .mcp_tools_disclosure_header_rect
            .expect("header rect");
        click_at(
            &mut ctx,
            &mut off,
            &mut shell,
            hdr.x + hdr.w * 0.5,
            hdr.y + hdr.h * 0.5,
        );
        // Move pointer off the header so hover tint settles cleanly before final snapshot
        ctx.input.pointer = Some((40.0, 40.0));
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);

        assert_eq!(
            shell
                .matrix_search
                .workbench
                .test_probes
                .mcp_tools_disclosure_expanded,
            Some(true)
        );
        assert_eq!(
            shell
                .matrix_search
                .workbench
                .test_probes
                .mcp_tools_items_rendered,
            5
        );
        let expanded_pixels = &off.snapshot().pixels;
        assert_ne!(
            collapsed_pixels, *expanded_pixels,
            "expanding MCP tools disclosure in {suffix} theme must visibly update rendered pixels"
        );
        dump_shot_if_requested(
            &format!("mcp_inspector_expanded_{suffix}.png"),
            off.snapshot(),
        );
    }
}
