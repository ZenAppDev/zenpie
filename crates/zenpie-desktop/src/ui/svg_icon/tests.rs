use cpui::{App, Color, Context, Offscreen, Theme, Ui};
use cpui_icons::IconName;

use super::{parse_svg_icon, render_plugin_icon, render_svg_icon};

struct SvgCanvasTestView {
    svg: String,
    color: u32,
}

impl App for SvgCanvasTestView {
    fn ui(&mut self, ui: &mut Ui<'_>) {
        ui.column()
            .fill()
            .bg(Color::hex(0xFFFFFF))
            .center()
            .children(|ui| {
                render_plugin_icon(ui, Some(&self.svg), IconName::Modules, 24.0, self.color);
            });
    }
}

#[test]
fn parses_compact_arc_flags_and_nested_transforms() {
    // 复现 mcp-hub / deepseek / zenmux / omp / volcengine / web-search 中的真实 SVG 语法组合
    let svgs = [
        // 紧凑 arc flags (`00-3.61`, `01-1.203`)
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 0 24 24" fill="currentColor" fill-rule="evenodd"><title>MCP</title><path d="M15.688 2.343a2.588 2.588 0 00-3.61 0l-9.626 9.44a.863.863 0 01-1.203 0 .823.823 0 010-1.18l9.626-9.44z"/></svg>"#,
        // 非零 viewBox 原点 + rect 圆角
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="24" viewBox="0 -15 120 120" fill="currentColor"><rect x="25" y="20" width="12" height="62" rx="2"/><circle cx="60" cy="60" r="10"/></svg>"#,
        // <g transform="scale(0.15)">
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><g transform="scale(0.15)"><path d="M10 10L150 10L80 140Z" fill-rule="evenodd"/></g></svg>"#,
        // fill-opacity + stroke
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="m21 21-4.34-4.34"/><circle cx="11" cy="11" r="8"/></svg>"#,
        // fill-opacity 局部透明度
        r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><path d="M2 2h20v20H2z" fill-opacity=".5"/></svg>"#,
    ];

    for svg in svgs {
        let parsed = parse_svg_icon(svg).expect("valid SVG icon must parse");
        assert!(!parsed.shapes.is_empty());
    }
}

#[test]
fn rejects_unsafe_or_empty_svg() {
    assert!(parse_svg_icon("").is_none());
    assert!(parse_svg_icon("<svg xmlns='http://www.w3.org/2000/svg'></svg>").is_none());
    assert!(
        parse_svg_icon(
            r#"<svg xmlns="http://www.w3.org/2000/svg"><script>alert(1)</script><path d="M0 0h24v24H0z"/></svg>"#
        )
        .is_none()
    );
    assert!(
        parse_svg_icon(
            r#"<svg xmlns="http://www.w3.org/2000/svg" onload="evil()"><path d="M0 0h24v24H0z"/></svg>"#
        )
        .is_none()
    );
}

#[test]
fn renders_svg_icon_pixels_offscreen_with_current_color() {
    let mut view = SvgCanvasTestView {
        svg: r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="currentColor"><rect x="3" y="3" width="18" height="18" rx="3"/></svg>"#.into(),
        color: 0x112233,
    };
    let mut off = Offscreen::new(48.0, 48.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    // Must render crisply on the very first frame without waiting for a second pass.
    ctx.frame(&mut off, &mut view);

    let snap = off.snapshot();
    // Each pixel is 0xAARRGGBB; verify exact currentColor (0x112233) pixels were painted.
    let target_pixels = snap
        .pixels
        .iter()
        .filter(|&&px| (px & 0x00ff_ffff) == 0x0011_2233)
        .count();
    assert!(
        target_pixels >= 100,
        "expected filled SVG icon pixels in 0x112233, got only {target_pixels}"
    );
}

#[test]
fn render_svg_icon_returns_false_for_invalid_svg() {
    struct InvalidView(bool);
    impl App for InvalidView {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            self.0 = render_svg_icon(ui, "not-an-svg", 16.0, 0x000000);
        }
    }
    let mut view = InvalidView(true);
    let mut off = Offscreen::new(32.0, 32.0, 1.0).expect("offscreen");
    let mut ctx = Context::new(Theme::light());
    ctx.frame(&mut off, &mut view);
    assert!(!view.0);
}

#[test]
fn parses_and_renders_all_sibling_official_plugin_icons_when_present() {
    let sibling = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../zenpie-plugins");
    if !sibling.is_dir() {
        return;
    }
    let mut tested = 0usize;
    for category in std::fs::read_dir(&sibling).into_iter().flatten().flatten() {
        if !category.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        for plugin in std::fs::read_dir(category.path())
            .into_iter()
            .flatten()
            .flatten()
        {
            let icon_path = plugin.path().join("icon.svg");
            if !icon_path.is_file() {
                continue;
            }
            let svg = std::fs::read_to_string(&icon_path).expect("read plugin icon.svg");
            let parsed = parse_svg_icon(&svg)
                .unwrap_or_else(|| panic!("failed to parse {}", icon_path.display()));
            assert!(
                !parsed.shapes.is_empty(),
                "no shapes parsed from {}",
                icon_path.display()
            );

            let mut view = SvgCanvasTestView {
                svg,
                color: 0x112233,
            };
            let mut off = Offscreen::new(36.0, 36.0, 1.0).expect("offscreen");
            let mut ctx = Context::new(Theme::light());
            ctx.frame(&mut off, &mut view);
            let drawn = off
                .snapshot()
                .pixels
                .iter()
                .filter(|&&px| (px & 0x00ff_ffff) != 0x00ff_ffff)
                .count();
            assert!(
                drawn >= 12,
                "expected visible rendered pixels for {}, got {drawn}",
                icon_path.display()
            );
            tested += 1;
        }
    }
    assert!(tested >= 30, "expected official plugin icons, got {tested}");
}
