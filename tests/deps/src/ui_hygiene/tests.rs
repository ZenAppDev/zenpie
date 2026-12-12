use super::*;

const SAMPLE_UI_PATH: &str = "crates/zenpie-desktop/src/ui/workbench/detail.rs";

fn rules_of(violations: &[Violation]) -> Vec<&'static str> {
    violations.iter().map(|v| v.rule).collect()
}

#[test]
fn e01_rejects_raw_color_constructors_hex_and_theme_chromatics() {
    let bad = r##"
fn paint(cx: &App) {
    let _ = gpui_kit::rgb(0xFF0000);
    let _ = rgba(0x11223344);
    let _ = hsla(0.5, 0.5, 0.5, 1.0);
    let _ = Hsla::white();
    let _ = Hsla::black();
    let _ = Hsla::new(0.1, 0.2, 0.3, 1.0);
    let _ = Hsla::from(Rgba { r: 1.0, g: 0.0, b: 0.0, a: 1.0 });
    let _ = gpui_kit::white();
    let _ = cx.theme().red;
    let _ = "#FAFAFA";
}
"##;
    let v = check_tracked_file(SAMPLE_UI_PATH, bad.as_bytes());
    assert!(
        v.len() >= 10 && v.iter().all(|x| x.rule == "ui-no-raw-colors"),
        "expected every raw color construct to trigger ui-no-raw-colors, got: {v:?}"
    );
    assert!(v.iter().any(|x| x.detail.contains(":3`")));
    assert!(v.iter().any(|x| x.detail.contains("#FAFAFA")));

    let clean = r##"
// rgb(0xFF0000) Hsla::white() "#FAFAFA" in comments are ignored
fn paint(c: ColorTokens) {
    let _ = c.ink.alpha(0.9);
    let _ = c.slab.to_rgb();
    let _ = smooth_lerp_hsla(c.bench, c.slab, 0.5);
    let _ = rgba_to_hsla(palette.star);
    let _ = "issue #42";
}
#[cfg(test)]
mod tests {
    fn test_only() {
        let _ = Hsla::white();
        let _ = "#123456";
    }
}
"##;
    let clean_v = check_tracked_file(SAMPLE_UI_PATH, clean.as_bytes());
    assert!(
        clean_v.is_empty(),
        "expected clean code to pass, got: {clean_v:?}"
    );
}

#[test]
fn e01_audits_prod_code_after_external_cfg_test_mod_declaration() {
    let src = r#"
#[cfg(test)]
mod tests_core;

#[cfg(test)]
use super::helper;

fn render() {
    let _ = Hsla::white();
}
"#;
    let v = check_tracked_file("crates/zenpie-desktop/src/ui/shell.rs", src.as_bytes());
    assert_eq!(rules_of(&v), vec!["ui-no-raw-colors"]);
    assert!(v[0].detail.contains(":9`"));
}

#[test]
fn e02_rejects_forbidden_terms_and_vague_labels_while_allowing_flexible_copy() {
    let bad = r#"
fn ui() {
    let _ = div().child("节点联邦");
    let _ = div().child("对等节点");
    let _ = div().child("备援线路");
    let _ = ZpButton::new("a").label("确定");
    let _ = ZpButton::new("b").label(
        "OK"
    );
}
"#;
    let v = check_tracked_file(SAMPLE_UI_PATH, bad.as_bytes());
    assert!(
        v.iter()
            .all(|x| x.rule == "ui-forbidden-terminology-and-copy"),
        "unexpected rule in: {v:?}"
    );
    // "节点联邦" matches both "节点联邦" and "联邦", plus 4 other distinct violations.
    assert_eq!(
        v.len(),
        6,
        "expected 6 terminology/vague-label violations, got {}: {v:?}",
        v.len()
    );
    assert!(v.iter().any(|x| x.detail.contains("节点联邦")));
    assert!(v.iter().any(|x| x.detail.contains("对等节点")));
    assert!(v.iter().any(|x| x.detail.contains("备援")));
    assert!(v.iter().any(|x| x.detail.contains("确定")));
    assert!(v.iter().any(|x| x.detail.contains("OK")));

    let clean = r#"
// 注释里的 节点联邦 / 备援 / 确定 不触发
fn ui(a: &str, b: &str) {
    let _ = div().child("远程节点");
    let _ = div().child("备用模型");
    let _ = ZpButton::new("a").label("保存变更");
    let _ = div().child("保存成功！");
    let _ = div().child("同步完成 🚀");
    let _ = div().child("配置 (可选)");
    let _ = format!("{} ({})", a, b);
    let _ = div().child("HTTP 200 (OK)");
}
"#;
    let clean_v = check_tracked_file(SAMPLE_UI_PATH, clean.as_bytes());
    assert!(
        clean_v.is_empty(),
        "expected clean and flexible copy to pass, got: {clean_v:?}"
    );
}

#[test]
fn e03_rejects_cursor_pointer_except_external_link_helper() {
    let bad = "fn btn() { let _ = div().cursor_pointer(); }\n";
    let v = check_tracked_file(
        "crates/zenpie-desktop/src/ui/components/button_input.rs",
        bad.as_bytes(),
    );
    assert_eq!(rules_of(&v), vec!["ui-native-cursor-hygiene"]);
    assert!(v[0].detail.contains(":1`"));

    let exempted = check_tracked_file(
        "crates/zenpie-desktop/src/ui/components/external_link.rs",
        bad.as_bytes(),
    );
    assert!(exempted.is_empty());
}

#[test]
fn e04a_enforces_svg_path_allowlist_and_bans_inline_svg_strings() {
    let stray = check_tracked_file("crates/zenpie-desktop/assets/custom.svg", b"<svg/>");
    assert_eq!(rules_of(&stray), vec!["ui-icon-stack-hygiene"]);

    assert!(check_tracked_file("assets/brand/svg/symbol/zenpie.svg", b"<svg/>").is_empty());
    assert!(check_tracked_file("crates/zenpie-desktop/assets/icons/mcp.svg", b"<svg/>").is_empty());
    assert!(check_tracked_file(".agents/skills/some-skill/demo.svg", b"<svg/>").is_empty());

    let inline_svg = "fn icon() -> &'static str { \"<svg viewBox=\\\"0 0 24 24\\\"></svg>\" }\n";
    let v = check_tracked_file(SAMPLE_UI_PATH, inline_svg.as_bytes());
    assert_eq!(rules_of(&v), vec!["ui-icon-stack-hygiene"]);
}

#[test]
fn e07a_rejects_linear_ease_in_and_raw_transition_durations() {
    let bad = r#"
fn anim() {
    let _ = Transition::new(tokens.motion.hover).easing(Easing::Linear);
    let _ = Transition::new(tokens.motion.hover).easing(Easing::EaseIn);
    let _ = Transition::new(Duration::from_millis(200)).easing(tokens.motion.gpui_ease_out());
    let _ = Transition::new(std::time::Duration::from_millis(120));
}
"#;
    let v = check_tracked_file(
        "crates/zenpie-desktop/src/ui/shell/overlays.rs",
        bad.as_bytes(),
    );
    assert_eq!(
        rules_of(&v),
        vec![
            "ui-motion-hygiene",
            "ui-motion-hygiene",
            "ui-motion-hygiene",
            "ui-motion-hygiene",
        ]
    );

    let clean = r#"
fn anim(m: &MotionTokens) {
    let _ = Transition::new(m.drawer_enter).easing(m.gpui_ease_drawer());
    let _ = Transition::new(Duration::ZERO).easing(Easing::EaseOut);
    let _ = timer(Duration::from_millis(4_000));
}
"#;
    let clean_v = check_tracked_file(
        "crates/zenpie-desktop/src/ui/shell/overlays.rs",
        clean.as_bytes(),
    );
    assert!(
        clean_v.is_empty(),
        "expected clean motion code to pass, got: {clean_v:?}"
    );
}

#[test]
fn e08_enforces_typography_radius_and_elevation_without_readout_or_height_grid_bans() {
    let bad = r#"
fn ui(tokens: &DesignTokens) {
    let _ = div().text_xs();
    let _ = div().text_size(px(9.0));
    let _ = div().rounded_lg();
    let _ = div().rounded(px(10.0));
    let _ = div().shadow_md();
    let _ = div().backdrop_blur();
    let _ = BoxShadow::new(px(0.0), px(0.0), c.ink).blur_radius(px(8.0));
}
"#;
    let v = check_tracked_file(SAMPLE_UI_PATH, bad.as_bytes());
    assert_eq!(
        v.len(),
        7,
        "expected all 7 typography/shape/elevation violations, got: {v:?}"
    );
    assert!(
        v.iter()
            .all(|x| x.rule == "ui-typography-shape-elevation-hygiene")
    );

    // Readout typography in any UI file + arbitrary optical heights + valid tokens + zero blur pass.
    let clean = r#"
fn ui(tokens: &DesignTokens) {
    let _ = div().zp_text(tokens.typography.readout, &fonts);
    let _ = div().zp_text(tokens.typography.readout_hero, &fonts);
    let _ = FontRole::Readout;
    let _ = div().rounded(tokens.radius.md);
    let _ = BoxShadow::new(px(0.0), px(0.0), c.ink).blur_radius(px(0.0));
    let _ = div().h(tokens.height.group_header);
    let _ = div().h(px_to_rems(34.0));
    let _ = div().h(px_to_rems(38.0));
}
"#;
    let clean_v = check_tracked_file(SAMPLE_UI_PATH, clean.as_bytes());
    assert!(
        clean_v.is_empty(),
        "expected clean E-08 code (including readout & flexible heights) to pass, got: {clean_v:?}"
    );
}

#[test]
fn e10_requires_min_w_0_near_truncate_and_ignores_vec_truncate() {
    let bad = r#"
fn row() {
    let _ = div()
        .w_full()
        .truncate()
        .child("hello");
}
"#;
    let v = check_tracked_file(SAMPLE_UI_PATH, bad.as_bytes());
    assert_eq!(rules_of(&v), vec!["ui-truncate-requires-min-w-0"]);
    assert!(v[0].detail.contains(":5"));

    let clean = r#"
fn row(mut items: Vec<u8>) {
    items.truncate(4);
    let _ = div().min_w_0().truncate().child("same line");
    let _ = div()
        .flex_1()
        .min_w_0()
        .truncate()
        .child("preceding line");
}
"#;
    let clean_v = check_tracked_file(SAMPLE_UI_PATH, clean.as_bytes());
    assert!(
        clean_v.is_empty(),
        "expected clean truncate to pass, got: {clean_v:?}"
    );
}

#[test]
fn desktop_no_unwrap_rejects_prod_unwrap_and_allows_unwrap_or_and_tests() {
    let bad = "fn load(x: Option<u32>) -> u32 { x.unwrap() }\n";
    let v = check_tracked_file("crates/zenpie-desktop/src/prefs.rs", bad.as_bytes());
    assert_eq!(rules_of(&v), vec!["desktop-no-unwrap"]);

    let clean = r#"
fn load(x: Option<u32>) -> u32 {
    x.unwrap_or_default()
}
#[cfg(test)]
mod tests {
    fn t() {
        let _ = Some(1).unwrap();
    }
}
"#;
    assert!(check_tracked_file("crates/zenpie-desktop/src/prefs.rs", clean.as_bytes()).is_empty());
    assert!(
        check_tracked_file(
            "crates/zenpie-desktop/src/ui/state/tests.rs",
            bad.as_bytes()
        )
        .is_empty()
    );
}

#[test]
fn b01_rejects_border_1_on_overlay_shadows_chain_and_allows_children_and_clean_overlays() {
    let bad = r#"
fn render_direct(tokens: &DesignTokens) {
    let _ = v_flex()
        .id("rt-logs-file-overflow-panel")
        .bg(c.slab)
        .border_1()
        .border_color(c.line_strong)
        .rounded(tokens.radius.lg)
        .shadow(tokens.shadow.overlay_shadows());
}

fn render_scaled_inline(t: &DesignTokens, pop_opacity: f32) {
    let _ = v_flex()
        .bg(tc.slab)
        .rounded(t.radius.lg)
        .shadow(scale_shadows(
            &t.shadow.overlay_shadows(),
            pop_opacity.powi(3),
        ))
        .border_1()
        .border_color(tc.line);
}

fn render_bound_var(tokens: &DesignTokens, pop_opacity: f32) {
    let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), pop_opacity.powi(3));
    let _ = v_flex()
        .bg(c.slab)
        .border_1()
        .border_color(c.line_strong)
        .rounded(tokens.radius.lg)
        .shadow(shadows);
}
"#;
    let v = check_tracked_file(
        "crates/zenpie-desktop/src/ui/runtime_console/logs_panel.rs",
        bad.as_bytes(),
    );
    assert_eq!(
        rules_of(&v),
        vec![
            "ui-no-border-on-overlay-shadows",
            "ui-no-border-on-overlay-shadows",
            "ui-no-border-on-overlay-shadows",
        ],
        "expected direct, inline-scaled, and variable-bound overlay_shadows + border_1 to fail: {v:?}"
    );

    let clean = r#"
fn render_clean(tokens: &DesignTokens, pop_opacity: f32) {
    // Earlier sibling with `.border_1()` is a separate statement, not the overlay chain.
    let _trigger = div().border_1().border_color(c.line);

    let shadows = scale_shadows(&tokens.shadow.overlay_shadows(), pop_opacity.powi(3));
    let _panel = v_flex()
        .bg(c.slab)
        .rounded(tokens.radius.lg)
        .shadow(shadows)
        .child(
            div()
                .border_1()
                .border_color(c.line)
                .child("inner bordered input"),
        );

    // Single-edge hairline `.border_b_1()` and non-overlay focus rings remain allowed.
    let _focus_btn = div()
        .border_1()
        .shadow(vec![inset_focus_shadow(c.ink, focus_stroke_width)]);
}

fn render_other_fn(c: ColorTokens) {
    // Same local name `shadows` in another function without `overlay_shadows()` must not false-positive.
    let shadows = vec![inset_focus_shadow(c.ink, px(1.5))];
    let _ = div().border_1().shadow(shadows);
}
"#;
    let clean_v = check_tracked_file(
        "crates/zenpie-desktop/src/ui/runtime_console/logs_panel.rs",
        clean.as_bytes(),
    );
    assert!(
        clean_v.is_empty(),
        "expected clean overlay_shadows code to pass, got: {clean_v:?}"
    );
}

#[test]
fn b04_requires_presence_should_render_on_base_popover_open() {
    let bad = r#"
fn overflow_menu(is_open: bool) {
    let pop_presence = Presence::new("rt-logs-file-overflow-presence", is_open)
        .transition(Transition::new(m.popover_enter).easing(m.gpui_ease_out()))
        .sample(window, cx);
    let _progress = pop_presence.progress;

    let _ = BasePopover::new("rt-logs-file-more-popover")
        .anchor(Anchor::BottomRight)
        .offset(px(4.0))
        .open(is_open);

    let pop = BasePopover::new("rt-logs-second-popover").anchor(Anchor::TopRight);
    let _ = pop.open(self.popover_open);
}
"#;
    let v = check_tracked_file(
        "crates/zenpie-desktop/src/ui/runtime_console/logs_panel.rs",
        bad.as_bytes(),
    );
    assert_eq!(
        rules_of(&v),
        vec![
            "ui-popover-presence-should-render",
            "ui-popover-presence-should-render",
        ],
        "expected both BasePopover::open(<plain bool>) calls with Presence::new to fail: {v:?}"
    );

    let clean_direct = r#"
fn overflow_menu(is_open: bool) {
    let pop_presence = Presence::new("rt-logs-file-overflow-presence", is_open)
        .transition(Transition::new(m.popover_enter).easing(m.gpui_ease_out()))
        .sample(window, cx);

    let _ = BasePopover::new("rt-logs-file-more-popover")
        .anchor(Anchor::BottomRight)
        .offset(px(4.0))
        .open(pop_presence.should_render());

    // Bound variable derived from `.should_render()` and unrelated `OpenOptions::open` are allowed.
    let pop_visible = pop_presence.should_render();
    let _ = BasePopover::new("second-popover").open(pop_visible);
    let _ = std::fs::OpenOptions::new().read(true).open(path);
}
"#;
    assert!(
        check_tracked_file(
            "crates/zenpie-desktop/src/ui/runtime_console/logs_panel.rs",
            clean_direct.as_bytes(),
        )
        .is_empty()
    );

    // Explicit `render_popover_exit_overlay` ghost-exit pattern where every Presence calls `.should_render()`.
    let clean_exit_ghost = r#"
fn routing(is_open: bool) {
    let picker_presence = Presence::new("wb-picker-presence", is_open).sample(window, cx);
    let _ = BasePopover::new("wb-picker-popover").open(is_open);
    if !is_open && picker_presence.should_render() {
        let _ = render_popover_exit_overlay(bounds, content);
    }
}
"#;
    assert!(
        check_tracked_file(
            "crates/zenpie-desktop/src/ui/workbench/routing_strip.rs",
            clean_exit_ghost.as_bytes(),
        )
        .is_empty()
    );

    // Without `Presence::new` in the file, B-04 does not trigger.
    let no_presence = r#"
fn static_popover(is_open: bool) {
    let _ = BasePopover::new("static-pop").open(is_open);
}
"#;
    assert!(
        check_tracked_file(
            "crates/zenpie-desktop/src/ui/runtime_console/logs_panel.rs",
            no_presence.as_bytes(),
        )
        .is_empty()
    );
}

#[test]
fn removed_brittle_rules_do_not_block_flexible_ui_patterns() {
    let src = r#"
fn flexible_ui() {
    let _ = Switch::new("inline-row-toggle");
    let _ = v_flex().gap(px(2.0));
    let _ = h_flex().gap(px_to_rems(13.0));
    let _ = ScrollEdgeFade::horizontal(c.bench).fade_size(px(18.0));
    let _ = h_flex().id("custom-trigger").role(Role::Button);
}
"#;
    for path in [
        "crates/zenpie-desktop/src/ui/plugins_view/list.rs",
        "crates/zenpie-desktop/src/ui/runtime_console/logs_panel.rs",
        SAMPLE_UI_PATH,
    ] {
        let v = check_tracked_file(path, src.as_bytes());
        assert!(
            v.is_empty(),
            "expected removed brittle rules (E-09/B-02/B-03) not to fire in {path}, got: {v:?}"
        );
    }
}

#[test]
fn ui_hygiene_ok_exempts_same_line_and_next_line_across_all_ui_rules() {
    let exempted = r##"
fn annotated(tokens: &DesignTokens, is_open: bool, cx: &App) {
    // E-01: preceding line & trailing same line
    // ui-hygiene-ok: 外部协议色板预览需要裸色值
    let _ = Hsla::white();
    let _ = "#FAFAFA"; // ui-hygiene-ok: 文档示例十六进制色值

    // E-02: preceding line & trailing same line
    // ui-hygiene-ok: 迁移向导展示历史术语对照
    let _ = div().child("节点联邦");
    let _ = ZpButton::new("confirm").label("OK"); // ui-hygiene-ok: 协议原文按钮

    // E-03: trailing same line
    let _ = div().cursor_pointer(); // ui-hygiene-ok: 外链触发区

    // E-04a: preceding line inline <svg
    // ui-hygiene-ok: 导出 SVG 预览模板字符串
    let _ = "<svg viewBox=\"0 0 16 16\"></svg>";

    // E-07a: preceding line & trailing same line
    // ui-hygiene-ok: 匀速进度条扫描
    let _ = Transition::new(tokens.motion.hover).easing(Easing::Linear);
    let _ = Transition::new(Duration::from_millis(90)); // ui-hygiene-ok: 硬件去抖动周期

    // E-08: preceding line & trailing same line
    // ui-hygiene-ok: 特殊紧凑标签字号
    let _ = div().text_xs();
    let _ = div().rounded(px(10.0)); // ui-hygiene-ok: 光学贴合外框圆角
    // ui-hygiene-ok: 特殊视觉浮层阴影
    let _ = div().shadow_md();
    let _ = BoxShadow::new(px(0.0), px(0.0), c.ink).blur_radius(px(6.0)); // ui-hygiene-ok: 特殊调试投影

    // E-10: preceding line
    let _ = div()
        .w_full()
        // ui-hygiene-ok: 外层已有固定像素宽度约束
        .truncate();

    // B-01: trailing same line on `.border_1()`
    let _ = v_flex()
        .bg(c.slab)
        .border_1() // ui-hygiene-ok: 高对比度主题叠加外框
        .shadow(tokens.shadow.overlay_shadows());

    // B-04: preceding line on `.open(...)`
    let pop_presence = Presence::new("demo-presence", is_open).sample(window, cx);
    let _ = pop_presence.progress;
    let _ = BasePopover::new("demo-popover")
        // ui-hygiene-ok: 调试面板禁用退出保留
        .open(is_open);
}
"##;
    let v = check_tracked_file(SAMPLE_UI_PATH, exempted.as_bytes());
    assert!(
        v.is_empty(),
        "expected every line-scoped ui-* rule to honor `// ui-hygiene-ok: <reason>`, got: {v:?}"
    );
}

#[test]
fn ui_hygiene_ok_requires_non_empty_reason_and_real_comment_and_never_exempts_unwrap() {
    let bad = r##"
fn unexempted(x: Option<u32>) -> u32 {
    // ui-hygiene-ok:
    let _ = Hsla::white();
    let _ = div().text_xs(); // ui-hygiene-ok:
    // ui-hygiene-ok:    	
    let _ = div().rounded_lg();
    let _ = div().shadow_md(); // ui-hygiene-ok:   
    // ui-hygiene-ok missing colon
    let _ = div().cursor_pointer();
    /// ui-hygiene-ok: doc comment does not exempt
    let _ = div().backdrop_blur();
    let _ = "// ui-hygiene-ok: fake inside string literal";
    let _ = div().rounded(px(10.0));
    // ui-hygiene-ok: only exempts next line, not two lines below
    let _ok = div();
    let _ = Transition::new(Duration::from_millis(120));
    // ui-hygiene-ok: unwrap must never be exempted
    let a = x.unwrap();
    let b = x.unwrap(); // ui-hygiene-ok: unwrap must never be exempted
    a + b
}
"##;
    let v = check_tracked_file(SAMPLE_UI_PATH, bad.as_bytes());
    assert_eq!(
        rules_of(&v),
        vec![
            "desktop-no-unwrap",
            "desktop-no-unwrap",
            "ui-no-raw-colors",
            "ui-native-cursor-hygiene",
            "ui-motion-hygiene",
            "ui-typography-shape-elevation-hygiene",
            "ui-typography-shape-elevation-hygiene",
            "ui-typography-shape-elevation-hygiene",
            "ui-typography-shape-elevation-hygiene",
            "ui-typography-shape-elevation-hygiene",
        ],
        "expected bare/whitespace/fake/distant comments and unwrap escape attempts to still fail, got: {v:?}"
    );
}
