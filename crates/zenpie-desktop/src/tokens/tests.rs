use super::*;

fn assert_rgb_eq(actual: Hsla, r: u8, g: u8, b: u8, a: f32) {
    let rgb = actual.to_rgb();
    let eps = 0.005;
    assert!(
        (rgb.r - f32::from(r) / 255.0).abs() < eps
            && (rgb.g - f32::from(g) / 255.0).abs() < eps
            && (rgb.b - f32::from(b) / 255.0).abs() < eps
            && (rgb.a - a).abs() < eps,
        "期望 rgba({r}, {g}, {b}, {a})，实际 rgba({:.1}, {:.1}, {:.1}, {:.4})",
        rgb.r * 255.0,
        rgb.g * 255.0,
        rgb.b * 255.0,
        rgb.a
    );
}

#[test]
fn light_color_tokens_match_design_md() {
    let c = ColorTokens::light();
    assert_rgb_eq(c.bench, 0xFA, 0xFA, 0xFA, 1.0);
    assert_rgb_eq(c.slab, 0xFF, 0xFF, 0xFF, 1.0);
    assert_rgb_eq(c.cosmos, 0xF4, 0xF4, 0xF5, 1.0);
    assert_rgb_eq(c.hover, 0, 0, 0, 0.036);
    assert_rgb_eq(c.pressed, 0, 0, 0, 0.068);
    assert_rgb_eq(c.scrim, 0, 0, 0, 0.28);
    assert_rgb_eq(c.line, 0xEA, 0xEA, 0xEA, 1.0);
    assert_rgb_eq(c.line_strong, 0xD4, 0xD4, 0xD4, 1.0);
    assert_rgb_eq(c.ink, 0x17, 0x17, 0x17, 1.0);
    assert_rgb_eq(c.ink_2, 0x52, 0x52, 0x52, 1.0);
    assert_rgb_eq(c.ink_3, 0x73, 0x73, 0x73, 1.0);
    assert_rgb_eq(c.ink_4, 0xA3, 0xA3, 0xA3, 1.0);
    assert_rgb_eq(c.ink_inv, 0xFF, 0xFF, 0xFF, 1.0);
    assert_rgb_eq(c.live, 0x2F, 0x9E, 0x82, 1.0);
    assert_rgb_eq(c.live_fg, 0x1F, 0x6F, 0x5B, 1.0);
    assert_rgb_eq(c.live_soft, 47, 158, 130, 0.15);
    assert_rgb_eq(c.warn, 0xC5, 0x89, 0x3B, 1.0);
    assert_rgb_eq(c.warn_fg, 0x94, 0x60, 0x17, 1.0);
    assert_rgb_eq(c.warn_soft, 197, 137, 59, 0.10);
    assert_rgb_eq(c.warn_line, 197, 137, 59, 0.28);
    assert_rgb_eq(c.err, 0xCF, 0x66, 0x66, 1.0);
    assert_rgb_eq(c.err_fg, 0x9A, 0x3F, 0x3F, 1.0);
    assert_rgb_eq(c.err_soft, 207, 102, 102, 0.09);
    assert_rgb_eq(c.err_line, 207, 102, 102, 0.28);
    assert_rgb_eq(c.diff_add_fg, 0x1F, 0x6F, 0x5B, 1.0);
    assert_rgb_eq(c.diff_add_bg, 47, 158, 130, 0.065);
    assert_rgb_eq(c.diff_del_fg, 0x9A, 0x3F, 0x3F, 1.0);
    assert_rgb_eq(c.diff_del_bg, 207, 102, 102, 0.065);
}

#[test]
fn dark_color_tokens_match_design_md() {
    let c = ColorTokens::dark();
    assert_rgb_eq(c.bench, 0x0A, 0x0A, 0x0B, 1.0);
    assert_rgb_eq(c.slab, 0x11, 0x11, 0x13, 1.0);
    assert_rgb_eq(c.cosmos, 0x04, 0x04, 0x06, 1.0);
    assert_rgb_eq(c.hover, 255, 255, 255, 0.045);
    assert_rgb_eq(c.pressed, 255, 255, 255, 0.085);
    assert_rgb_eq(c.scrim, 0, 0, 0, 0.45);
    assert_rgb_eq(c.line, 0x1C, 0x1C, 0x1F, 1.0);
    assert_rgb_eq(c.line_strong, 0x2C, 0x2C, 0x30, 1.0);
    assert_rgb_eq(c.ink, 0xED, 0xED, 0xED, 1.0);
    assert_rgb_eq(c.ink_2, 0xA1, 0xA1, 0xA6, 1.0);
    assert_rgb_eq(c.ink_3, 0x7E, 0x7E, 0x84, 1.0);
    assert_rgb_eq(c.ink_4, 0x4A, 0x4A, 0x4F, 1.0);
    assert_rgb_eq(c.ink_inv, 0x0A, 0x0A, 0x0B, 1.0);
    assert_rgb_eq(c.live, 0x4C, 0xC3, 0xA2, 1.0);
    assert_rgb_eq(c.live_fg, 0x4C, 0xC3, 0xA2, 1.0);
    assert_rgb_eq(c.live_soft, 76, 195, 162, 0.16);
    assert_rgb_eq(c.warn, 0xDC, 0xA6, 0x5C, 1.0);
    assert_rgb_eq(c.warn_fg, 0xDC, 0xA6, 0x5C, 1.0);
    assert_rgb_eq(c.warn_soft, 220, 166, 92, 0.12);
    assert_rgb_eq(c.warn_line, 220, 166, 92, 0.28);
    assert_rgb_eq(c.err, 0xDF, 0x7E, 0x7E, 1.0);
    assert_rgb_eq(c.err_fg, 0xDF, 0x7E, 0x7E, 1.0);
    assert_rgb_eq(c.err_soft, 223, 126, 126, 0.11);
    assert_rgb_eq(c.err_line, 223, 126, 126, 0.28);
    assert_rgb_eq(c.diff_add_fg, 0x7D, 0xD8, 0xBE, 1.0);
    assert_rgb_eq(c.diff_add_bg, 76, 195, 162, 0.075);
    assert_rgb_eq(c.diff_del_fg, 0xE9, 0x9D, 0x9D, 1.0);
    assert_rgb_eq(c.diff_del_bg, 223, 126, 126, 0.075);
}

fn relative_luminance(color: Hsla) -> f64 {
    let rgb = color.to_rgb();
    let linear = |c: f32| {
        let v = f64::from(c);
        if v <= 0.03928 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * linear(rgb.r) + 0.7152 * linear(rgb.g) + 0.0722 * linear(rgb.b)
}

fn contrast_ratio(fg: Hsla, bg: Hsla) -> f64 {
    let l1 = relative_luminance(fg);
    let l2 = relative_luminance(bg);
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    (hi + 0.05) / (lo + 0.05)
}

#[test]
fn status_text_tokens_meet_wcag_aa_in_light_and_dark() {
    for (mode_name, c) in [
        ("light", ColorTokens::light()),
        ("dark", ColorTokens::dark()),
    ] {
        // 12 semantic foreground pairs on bench & slab
        for (bg_name, bg) in [("bench", c.bench), ("slab", c.slab)] {
            for (fg_name, fg) in [
                ("ink", c.ink),
                ("ink_2", c.ink_2),
                ("ink_3", c.ink_3),
                ("live_fg", c.live_fg),
                ("warn_fg", c.warn_fg),
                ("err_fg", c.err_fg),
            ] {
                let ratio = contrast_ratio(fg, bg);
                assert!(
                    ratio >= 4.5,
                    "{mode_name} {fg_name} on {bg_name} contrast ratio {ratio:.2} < 4.5"
                );
            }

            // `ink_4` is explicitly non-body (placeholder / disabled icon only)
            let ink_4_ratio = contrast_ratio(c.ink_4, bg);
            assert!(
                ink_4_ratio < 4.5,
                "{mode_name} ink_4 on {bg_name} contrast ratio {ink_4_ratio:.2} should remain < 4.5 non-body role"
            );
        }

        // Inverted text on primary ink surface (1 pair)
        let inv_ratio = contrast_ratio(c.ink_inv, c.ink);
        assert!(
            inv_ratio >= 4.5,
            "{mode_name} ink_inv on ink contrast ratio {inv_ratio:.2} < 4.5"
        );

        // Status text on blended soft badges over slab & bench (6 pairs)
        for (surf_name, surf) in [("slab", c.slab), ("bench", c.bench)] {
            for (pair_name, fg, soft) in [
                ("live_fg on live_soft", c.live_fg, c.live_soft),
                ("warn_fg on warn_soft", c.warn_fg, c.warn_soft),
                ("err_fg on err_soft", c.err_fg, c.err_soft),
            ] {
                let blended = surf.blend(soft);
                let ratio = contrast_ratio(fg, blended);
                assert!(
                    ratio >= 4.5,
                    "{mode_name} {pair_name} ({surf_name}) contrast ratio {ratio:.2} < 4.5"
                );
            }
        }

        // Diff foregrounds on blended diff backgrounds over slab & bench (4 pairs)
        for (surf_name, surf) in [("slab", c.slab), ("bench", c.bench)] {
            for (pair_name, fg, bg_tint) in [
                ("diff_add_fg on diff_add_bg", c.diff_add_fg, c.diff_add_bg),
                ("diff_del_fg on diff_del_bg", c.diff_del_fg, c.diff_del_bg),
            ] {
                let blended = surf.blend(bg_tint);
                let ratio = contrast_ratio(fg, blended);
                assert!(
                    ratio >= 4.5,
                    "{mode_name} {pair_name} ({surf_name}) contrast ratio {ratio:.2} < 4.5"
                );
            }
        }
    }
}

#[test]
fn hover_and_pressed_blend_preserve_slab_surface() {
    let light = ColorTokens::light();
    let light_hover_slab = light.hover_on(light.slab).to_rgb();
    let light_slab = light.slab.to_rgb();
    assert!(
        (light_hover_slab.a - 1.0).abs() < 0.001,
        "叠合后应保持不透明实面"
    );
    assert!(
        light_hover_slab.r < light_slab.r && light_hover_slab.r > 0.94,
        "浅色 slab 悬停应在白色基础上轻微压暗，实际 r={}",
        light_hover_slab.r
    );
    let light_pressed_slab = light.pressed_on(light.slab).to_rgb();
    assert!(
        light_pressed_slab.r < light_hover_slab.r,
        "浅色 slab 按下应比悬停更深"
    );

    let dark = ColorTokens::dark();
    let dark_hover_slab = dark.hover_on(dark.slab).to_rgb();
    let dark_slab = dark.slab.to_rgb();
    assert!(
        (dark_hover_slab.a - 1.0).abs() < 0.001,
        "深色叠合后应保持不透明实面"
    );
    assert!(
        dark_hover_slab.r > dark_slab.r && dark_hover_slab.r < 0.15,
        "深色 slab 悬停应在深实面基础上轻微提亮，实际 r={}",
        dark_hover_slab.r
    );
    let dark_pressed_slab = dark.pressed_on(dark.slab).to_rgb();
    assert!(
        dark_pressed_slab.r > dark_hover_slab.r,
        "深色 slab 按下应比悬停更亮"
    );
}

#[test]
fn typography_roles_cover_all_nine_and_obey_floor() {
    let t = TypographyTokens::new();
    let all = [
        (
            "readout_hero",
            t.readout_hero,
            FontRole::Readout,
            32.0,
            FontWeight::NORMAL,
            1.0,
            0.0,
        ),
        (
            "readout",
            t.readout,
            FontRole::Readout,
            24.0,
            FontWeight::NORMAL,
            1.0,
            0.0,
        ),
        (
            "title",
            t.title,
            FontRole::Sans,
            18.0,
            FontWeight::SEMIBOLD,
            1.2,
            -0.025,
        ),
        (
            "headline",
            t.headline,
            FontRole::Sans,
            15.0,
            FontWeight::MEDIUM,
            1.3,
            0.0,
        ),
        (
            "name",
            t.name,
            FontRole::Sans,
            13.0,
            FontWeight::MEDIUM,
            1.45,
            -0.01,
        ),
        (
            "body",
            t.body,
            FontRole::Sans,
            13.0,
            FontWeight::NORMAL,
            1.45,
            0.0,
        ),
        (
            "control",
            t.control,
            FontRole::Sans,
            12.0,
            FontWeight::MEDIUM,
            1.4,
            0.0,
        ),
        (
            "label",
            t.label,
            FontRole::Sans,
            11.0,
            FontWeight::NORMAL,
            1.4,
            0.0,
        ),
        (
            "mono",
            t.mono,
            FontRole::Mono,
            12.0,
            FontWeight::NORMAL,
            1.4,
            0.0,
        ),
    ];
    for (name, role, font_role, size_px, weight, lh, ls) in all {
        assert_eq!(role.font_role, font_role, "{name} font_role");
        assert_eq!(role.size_px, size_px, "{name} size_px");
        assert!(
            role.size_px >= FLOOR_FONT_SIZE_PX,
            "{name} violates 11px floor"
        );
        assert_eq!(role.size, px_to_rems(size_px), "{name} size_rem");
        assert_eq!(role.weight, weight, "{name} weight");
        assert_eq!(role.line_height, lh, "{name} line_height");
        assert_eq!(role.letter_spacing_em, ls, "{name} letter_spacing");
    }
}

#[test]
fn spacing_radius_height_and_layout_match_design_md() {
    let s = SpacingTokens::new();
    assert_eq!(s.xxs, rems(2.0 / 16.0));
    assert_eq!(s.xs, rems(4.0 / 16.0));
    assert_eq!(s.sm, rems(8.0 / 16.0));
    assert_eq!(s.md, rems(12.0 / 16.0));
    assert_eq!(s.lg, rems(16.0 / 16.0));
    assert_eq!(s.xl, rems(24.0 / 16.0));
    assert_eq!(s.xxl, rems(32.0 / 16.0));

    let r = RadiusTokens::new();
    assert_eq!(r.none, px(0.0));
    assert_eq!(r.px, px(1.0));
    assert_eq!(r.xs, px(2.0));
    assert_eq!(r.sm, px(4.0));
    assert_eq!(r.md, px(6.0));
    assert_eq!(r.lg, px(8.0));
    assert_eq!(r.window, px(12.0));
    assert_eq!(r.full, px(9999.0));

    let h = HeightTokens::new();
    assert_eq!(h.small_control, rems(24.0 / 16.0));
    assert_eq!(h.control, rems(28.0 / 16.0));
    assert_eq!(h.group_header, rems(32.0 / 16.0));
    assert_eq!(h.command_item, rems(36.0 / 16.0));
    assert_eq!(h.dense_row, rems(40.0 / 16.0));
    assert_eq!(h.topbar, rems(44.0 / 16.0));
    assert_eq!(h.grid_cell, rems(48.0 / 16.0));
    assert_eq!(h.list_row, rems(56.0 / 16.0));
    assert_eq!(h.page_head, rems(86.0 / 16.0));
    assert_eq!(h.hero_expanded, rems(344.0 / 16.0));

    let l = LayoutTokens::new();
    assert_eq!(l.sidebar_width, rems(256.0 / 16.0));
    assert_eq!(l.drawer_width, rems(468.0 / 16.0));
    assert_eq!(l.popover_width, rems(280.0 / 16.0));
    assert_eq!(l.command_palette_width, rems(480.0 / 16.0));
    assert_eq!(l.checkbox_size, rems(12.0 / 16.0));
    assert_eq!(l.agent_square_size, rems(22.0 / 16.0));
    assert_eq!(l.status_dot_size, px(5.0));
    assert_eq!(l.underline_height, px(1.5));
    assert_eq!(l.meter_small, (px(4.0), px(12.0)));
    assert_eq!(l.meter_large, (px(8.0), px(16.0)));
    assert_eq!(l.meter_gap, px(2.0));
    assert_eq!(l.vernier_tick_width, px(1.5));
    assert_eq!(l.vernier_tick_gap, px(2.5));
    assert_eq!(l.vernier_minor_height, px(4.0));
    assert_eq!(l.vernier_major_height, px(7.0));
    assert_eq!(l.vernier_tip_height, px(8.0));
}

#[test]
fn shadow_and_motion_tokens_match_design_md() {
    let sl = ShadowTokens::light();
    assert_eq!(sl.overlay_drop.offset_y, 18.0);
    assert_eq!(sl.overlay_drop.blur_css, 46.0);
    assert_eq!(sl.overlay_drop.spread, -10.0);
    assert_rgb_eq(sl.overlay_drop.color, 0, 0, 0, 0.14);
    assert_eq!(sl.overlay_ring.spread, 1.0);
    assert_rgb_eq(sl.overlay_ring.color, 0, 0, 0, 0.08);
    assert_eq!(sl.drawer.offset_x, -20.0);
    assert_eq!(sl.drawer.blur_css, 48.0);
    assert_eq!(sl.drawer.spread, -12.0);
    assert_rgb_eq(sl.drawer.color, 0, 0, 0, 0.10);
    assert_eq!(sl.overlay_shadows().len(), 2);
    assert_eq!(sl.drawer_shadows().len(), 1);

    let sd = ShadowTokens::dark();
    assert_eq!(sd.overlay_drop.offset_y, 24.0);
    assert_eq!(sd.overlay_drop.blur_css, 60.0);
    assert_rgb_eq(sd.overlay_drop.color, 0, 0, 0, 0.80);
    assert_rgb_eq(sd.overlay_ring.color, 255, 255, 255, 0.11);
    assert_eq!(sd.drawer.offset_x, -24.0);
    assert_eq!(sd.drawer.blur_css, 60.0);
    assert_rgb_eq(sd.drawer.color, 0, 0, 0, 0.68);

    let m = MotionTokens::new();
    assert_eq!(m.ease_out, [0.23, 1.0, 0.32, 1.0]);
    assert_eq!(m.ease_drawer, [0.32, 0.72, 0.0, 1.0]);
    assert_eq!(m.instant, Duration::ZERO);
    assert_eq!(m.press, Duration::from_millis(120));
    assert_eq!(m.hover, Duration::from_millis(120));
    assert_eq!(m.popover_enter, Duration::from_millis(160));
    assert_eq!(m.popover_exit, Duration::from_millis(110));
    assert_eq!(m.nav_underline, Duration::from_millis(200));
    assert_eq!(m.transition_max, Duration::from_millis(280));
    assert_eq!(m.drawer_enter, Duration::from_millis(240));
    assert_eq!(m.drawer_exit, Duration::from_millis(180));
    assert_eq!(m.drawer_switch, Duration::from_millis(160));
    assert_eq!(m.toast_enter, Duration::from_millis(220));
    assert_eq!(m.toast_exit, Duration::from_millis(140));
    assert_eq!(m.checkbox_check, Duration::from_millis(140));
    assert_eq!(m.vernier_settle, Duration::from_millis(550));
    assert_eq!(m.event_flash, Duration::from_millis(1400));
    assert_eq!(m.press_scale, 0.97);
    assert_eq!(m.checkbox_press_scale, 0.84);
    assert_eq!(m.popover_start_scale, 0.96);
    assert_eq!(m.vernier_omega, 12.0);
    assert_eq!(m.vernier_zeta, 0.6);
    // 校验 GPUI Easing 构造不 panic
    let _ = m.gpui_ease_out();
    let _ = m.gpui_ease_drawer();
}

#[test]
fn motion_tokens_satisfy_design_invariants() {
    let m = MotionTokens::new();
    assert_eq!(m.toast_exit, Duration::from_millis(140));
    assert_eq!(m.instant, Duration::ZERO);
    assert_eq!(m.transition_max, Duration::from_millis(280));

    let standard_transitions = [
        ("press", m.press),
        ("hover", m.hover),
        ("popover_enter", m.popover_enter),
        ("popover_exit", m.popover_exit),
        ("nav_underline", m.nav_underline),
        ("drawer_enter", m.drawer_enter),
        ("drawer_exit", m.drawer_exit),
        ("drawer_switch", m.drawer_switch),
        ("toast_enter", m.toast_enter),
        ("toast_exit", m.toast_exit),
        ("checkbox_check", m.checkbox_check),
    ];
    for (name, dur) in standard_transitions {
        assert!(
            dur > Duration::ZERO && dur <= m.transition_max,
            "{name} ({dur:?}) must stay within (0ms, {:?}]",
            m.transition_max
        );
    }

    // Paired exits must be strictly faster than entrances.
    assert!(m.popover_exit < m.popover_enter);
    assert!(m.drawer_exit < m.drawer_enter);
    assert!(m.toast_exit < m.toast_enter);

    // Scales stay strictly within (0, 1) — never zero-scale pop-in.
    for (name, scale) in [
        ("press_scale", m.press_scale),
        ("checkbox_press_scale", m.checkbox_press_scale),
        ("popover_start_scale", m.popover_start_scale),
    ] {
        assert!(
            scale > 0.0 && scale < 1.0,
            "{name} ({scale}) must stay strictly within (0.0, 1.0)"
        );
    }

    // Decelerating, zero-overshoot bezier curves (never linear or ease-in).
    for (name, easing) in [
        ("ease_out", m.gpui_ease_out()),
        ("ease_drawer", m.gpui_ease_drawer()),
    ] {
        assert!(easing.sample(0.0).abs() < 1e-4, "{name}(0) must be 0");
        assert!(
            (easing.sample(1.0) - 1.0).abs() < 1e-4,
            "{name}(1) must be 1"
        );
        assert!(
            easing.sample(0.25) > 0.35,
            "{name}(0.25) = {} must decelerate faster than linear",
            easing.sample(0.25)
        );
        assert!(
            easing.sample(0.5) > 0.65,
            "{name}(0.5) = {} must decelerate faster than linear",
            easing.sample(0.5)
        );
        for step in 0..=100 {
            let t = (step as f32) / 100.0;
            let y = easing.sample(t);
            assert!(
                (0.0..=1.0001).contains(&y),
                "{name}({t}) = {y} must not overshoot"
            );
        }
    }

    // Vernier underdamped oscillator: theoretical overshoot ~9.5%.
    assert!(m.vernier_zeta > 0.0 && m.vernier_zeta < 1.0);
    let overshoot = (-std::f32::consts::PI * m.vernier_zeta
        / (1.0 - m.vernier_zeta * m.vernier_zeta).sqrt())
    .exp();
    assert!(
        (0.09..=0.10).contains(&overshoot),
        "vernier theoretical overshoot {overshoot:.4} outside 9%..=10%"
    );
}

#[test]
fn window_size_contracts_match_design_spec() {
    assert_eq!(size::MIN_WINDOW, (960.0, 640.0));
    assert_eq!(size::DEFAULT_WINDOW, (1400.0, 880.0));
}
