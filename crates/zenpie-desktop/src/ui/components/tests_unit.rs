use gpui_kit::{BoxShadow, Hsla, SharedString, px};

use super::motion::{inset_focus_shadow, scale_shadows};
use super::*;
use crate::tokens::ThemeMode;

#[test]
fn inset_focus_shadow_is_inset_zero_blur_with_exact_spread() {
    let color = zp_tokens_light_ink();
    let shadows = inset_focus_shadow(color, px(1.5));
    assert_eq!(shadows.len(), 1);
    let s = &shadows[0];
    assert!(s.inset);
    assert_eq!(s.blur_radius, px(0.0));
    assert_eq!(s.spread_radius, px(1.5));
    assert_eq!(s.offset.x, px(0.0));
    assert_eq!(s.offset.y, px(0.0));
    assert_eq!(s.color, color);
}

fn zp_tokens_light_ink() -> Hsla {
    crate::tokens::DesignTokens::for_mode(ThemeMode::Light)
        .colors
        .ink
}

#[test]
fn scale_shadows_scales_alpha_and_clamps_bounds() {
    let base = vec![BoxShadow::new(
        px(0.0),
        px(4.0),
        Hsla::from(gpui_kit::Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 0.5,
        }),
    )];
    let zero = scale_shadows(&base, -1.0);
    assert!((zero[0].color.a - 0.0).abs() < 1e-6);
    let half = scale_shadows(&base, 0.5);
    assert!((half[0].color.a - 0.25).abs() < 1e-6);
    let over = scale_shadows(&base, 2.0);
    assert!((over[0].color.a - 0.5).abs() < 1e-6);
}

#[test]
fn upgraded_builder_defaults_and_options_match_spec() {
    let vernier = VernierScaleView::new("v-default", 0.42).readout("42%");
    assert_eq!(vernier.tick_count, 20);
    assert_eq!(vernier.major_every, 5);

    let head = PageHead::new("13")
        .readout_denominator("16")
        .readout_unit("可用密钥")
        .readout_tone(StatusTone::Warn);
    assert_eq!(head.readout_denominator.as_deref(), Some("16"));
    assert_eq!(head.readout_tone, StatusTone::Warn);

    let row = ListRow::new("r1", "Anthropic")
        .leading_icon_path("icons/anthropic.svg")
        .title_width(crate::tokens::px_to_rems(320.0))
        .subtitle_sans("Anthropic 协议");
    assert!(row.subtitle_is_sans);
    assert_eq!(row.title_width, Some(crate::tokens::px_to_rems(320.0)));
    assert_eq!(
        row.leading_icon_path.as_deref(),
        Some("icons/anthropic.svg")
    );

    let drawer = DetailDrawer::new("d1", "ZenMux")
        .icon_path("icons/zenmux.svg")
        .content_key("pool-zenmux")
        .closing(true);
    assert_eq!(drawer.icon_path.as_deref(), Some("icons/zenmux.svg"));
    assert_eq!(drawer.content_key.as_deref(), Some("pool-zenmux"));
    assert!(drawer.closing);

    let btn = ZpButton::new("b1")
        .danger()
        .fixed_width(px(120.0))
        .label("移除密钥");
    assert_eq!(btn.fixed_width, Some(px(120.0)));

    let chip = AgentChip::new("claude-code", "CC", "Claude Code", AgentChipState::Assigned)
        .icon_path("icons/claude-code.svg");
    assert_eq!(chip.icon_path.as_deref(), Some("icons/claude-code.svg"));

    let cb = ZpCheckbox::new("cb1", true).disabled(false).focusable(true);
    assert!(cb.checked);
    assert!(cb.focusable);

    let toast = Toast::new("t1", "已保存").closing(true);
    assert!(toast.closing);
}

#[test]
fn strip_model_display_noise_handles_vendor_prefixes_family_and_dates() {
    // 含供应商上下文时：剥离路径前缀、冗余家族前缀和日期后缀
    assert_eq!(
        strip_model_display_noise("anthropic/claude-sonnet-4-6-20250929", Some("anthropic")),
        "sonnet-4-6"
    );
    assert_eq!(
        strip_model_display_noise("claude-opus-4-6-20260901", Some("provider-anthropic")),
        "opus-4-6"
    );
    assert_eq!(
        strip_model_display_noise("deepseek/deepseek-reasoner-20250120", Some("deepseek")),
        "reasoner"
    );
    // OpenAI 保留 `gpt-` 作为区分核心
    assert_eq!(
        strip_model_display_noise("openai/gpt-5.4-2025-05-14", Some("openai")),
        "gpt-5.4"
    );
    // 无供应商上下文时：剥离已知路径/点分前缀和日期后缀，保留家族名
    assert_eq!(
        strip_model_display_noise("anthropic/claude-sonnet-4-6-20250929", None),
        "claude-sonnet-4-6"
    );
    assert_eq!(
        strip_model_display_noise("openrouter/anthropic/claude-opus-4-6@20250101", None),
        "claude-opus-4-6"
    );
    assert_eq!(
        strip_model_display_noise(
            "enterprise-gateway-eu-central-1/anthropic.claude-opus-4-6-20260901",
            Some("enterprise-gateway-eu-central-1"),
        ),
        "claude-opus-4-6"
    );
    // 非日期数字版本号绝不误删
    assert_eq!(
        strip_model_display_noise("gpt-4o-mini", None),
        "gpt-4o-mini"
    );
    assert_eq!(strip_model_display_noise("   ", None), "");
}

#[test]
fn smart_truncate_path_preserves_anchor_last_segments_and_filename() {
    let p = "~/.config/opencode/opencode.json";
    assert_eq!(smart_truncate_path(p, 40), p);
    assert_eq!(smart_truncate_path(p, 28), "~/…/opencode/opencode.json");
    assert_eq!(smart_truncate_path(p, 24), "…/opencode/opencode.json");
    assert_eq!(smart_truncate_path(p, 16), "…/opencode.json");

    // 超长父目录压缩时仍完整保留文件名 `SKILL.md`
    let skill = "~/.zenpie/data/skills/very-long-skill-name/SKILL.md";
    let truncated = smart_truncate_path(skill, 26);
    assert!(truncated.chars().count() <= 26, "got: {truncated}");
    assert!(truncated.ends_with("/SKILL.md"), "got: {truncated}");

    // 绝对路径保留末两级
    let abs = "/Users/demo/.config/opencode/opencode.json";
    assert_eq!(smart_truncate_path(abs, 26), "…/opencode/opencode.json");

    // 极端边界
    assert_eq!(smart_truncate_path(p, 0), "");
    assert_eq!(smart_truncate_path(p, 1), "…");
    let tiny = smart_truncate_path("superlongfilename.json", 12);
    assert!(tiny.chars().count() <= 12);
    assert!(tiny.ends_with(".json"), "应保留扩展名: {tiny}");
}

#[test]
fn compact_latency_and_scroll_fade_visibility_match_spec() {
    assert_eq!(compact_latency_ms(0), "0ms");
    assert_eq!(compact_latency_ms(38), "38ms");
    assert_eq!(compact_latency_ms(9_999), "9999ms");
    assert_eq!(compact_latency_ms(10_000), "10.0s");
    assert_eq!(compact_latency_ms(12_500), "12.5s");
    assert_eq!(compact_latency_ms(30_000), "30.0s");

    assert_eq!(
        scroll_edge_fade_visibility(px(0.0), px(0.0)),
        (false, false)
    );
    assert_eq!(
        scroll_edge_fade_visibility(px(0.0), px(120.0)),
        (false, true)
    );
    assert_eq!(
        scroll_edge_fade_visibility(px(-40.0), px(120.0)),
        (true, true)
    );
    assert_eq!(
        scroll_edge_fade_visibility(px(-120.0), px(120.0)),
        (true, false)
    );

    // AgentStrip 提示文案统一使用全角冒号，杜绝中点 `·`
    for state in [
        AgentChipState::Assigned,
        AgentChipState::Unassigned,
        AgentChipState::PendingWrite,
        AgentChipState::PendingRemove,
        AgentChipState::Unsupported(SharedString::from("Zed 没有 Skills 机制")),
    ] {
        let tip = agent_chip_tooltip("Claude Code", &state);
        assert!(!tip.contains('·'), "不得含中点: {tip}");
        assert!(tip.starts_with("Claude Code："), "应以全角冒号连接: {tip}");
    }

    // Vernier tip index 边界与非活跃态（0 点亮）
    assert_eq!(vernier_scale_tip_index(None, 20), None);
    assert_eq!(vernier_scale_tip_index(Some(f32::NAN), 20), None);
    assert_eq!(vernier_scale_tip_index(Some(0.0), 20), Some(0));
    assert_eq!(vernier_scale_tip_index(Some(0.5), 20), Some(10));
    assert_eq!(vernier_scale_tip_index(Some(1.0), 20), Some(19));
}

#[test]
fn vibedesign_concentric_radius_and_motion_helpers_behave_precisely() {
    // 同心内圆角：r = max(4px, R - p)
    assert_eq!(
        concentric_inner_radius(px(8.0), px(4.0), px(4.0)),
        px(4.0),
        "8px 浮层 + 4px 内边距应得 4px 内圆角"
    );
    assert_eq!(
        concentric_inner_radius(px(8.0), px(8.0), px(4.0)),
        px(4.0),
        "8px 浮层 + 8px 内边距应触发 4px 下限保护"
    );
    assert_eq!(
        concentric_inner_radius(px(12.0), px(6.0), px(4.0)),
        px(6.0),
        "12px 容器 + 6px 内边距应得 6px 内圆角"
    );

    // 透明领先位移：前 60% 内抵达 1.0，首尾精确钳制
    assert_eq!(opacity_leads_motion(0.0), 0.0);
    assert!((opacity_leads_motion(0.3) - 0.5).abs() < 1e-5);
    assert_eq!(opacity_leads_motion(0.6), 1.0);
    assert_eq!(opacity_leads_motion(1.0), 1.0);

    // 勾选框微弹曲线：中段轻微过冲，起点 0、终点 1
    let pop = tactile_pop_easing();
    assert!((pop.sample(0.0) - 0.0).abs() < 1e-4);
    assert!((pop.sample(1.0) - 1.0).abs() < 1e-4);
    assert!(
        pop.sample(0.65) > 1.0,
        "勾选框微弹曲线中段应产生轻微触感过冲"
    );

    // 事件亮起褪色：必须为真实 ease-out（前 20% 迅速褪去超过一半，而非倒置的 cubic ease-in 0.992），
    // 且 reduced_motion 下立即返回 0.0 / 基色，杜绝永久停绿
    let motion = crate::tokens::MotionTokens::new();
    let alpha_start = super::event_lit_alpha(1.0, &motion, false);
    let alpha_20pct = super::event_lit_alpha(0.8, &motion, false);
    let alpha_end = super::event_lit_alpha(0.0, &motion, false);
    assert!((alpha_start - 1.0).abs() < 1e-4);
    assert!(
        alpha_20pct < 0.55,
        "事件褪色应为真实 ease-out（20% 时已迅速褪色，实得 {alpha_20pct:.3}）"
    );
    assert_eq!(alpha_end, 0.0);
    assert_eq!(
        super::event_lit_alpha(1.0, &motion, true),
        0.0,
        "reduced_motion 下事件高亮透明度必须立即归零"
    );
}

#[test]
fn shared_hygiene_formatters_are_utf8_safe_and_accurate() {
    // UTF-8 字符安全截断（中文、emoji、RTL 阿拉伯文绝不 panic）
    assert_eq!(truncate_chars_safe("短文本", 5), "短文本");
    assert_eq!(truncate_chars_safe("你好世界🚀测试", 5), "你好世界…");
    assert_eq!(truncate_chars_safe("مراقب القياسات", 6), "مراقب…");
    assert_eq!(truncate_chars_safe("abc", 1), "…");
    assert_eq!(truncate_chars_safe("abc", 0), "");

    // SHA 安全中间省略（ASCII 与非 ASCII 均不 panic）
    assert_eq!(truncate_sha_safe("a1b2c3d4"), "a1b2c3d4");
    assert_eq!(
        truncate_sha_safe("3f2a1b0c9d8e7f6a5b4c3d2e1f0a9b8c7d6e5f4a"),
        "3f2a1b0c…6e5f4a"
    );
    assert_eq!(
        truncate_sha_safe("中文摘要前缀9a8b7c6d5e4f3a2b1c0d"),
        "中文摘要前缀9a…2b1c0d"
    );

    // 存储体积格式化（B / KB / MB / GB / TB）
    assert_eq!(format_storage_bytes(512), "512 B");
    assert_eq!(format_storage_bytes(2048), "2.0 KB");
    assert_eq!(format_storage_bytes(18 * 1024 * 1024), "18.0 MB");
    assert_eq!(format_storage_bytes(12 * 1024 * 1024 * 1024), "12.00 GB");
    assert_eq!(
        format_storage_bytes(2 * 1024 * 1024 * 1024 * 1024),
        "2.00 TB"
    );

    // 时间格式化：0 返回 "—"，偏移计算支持正负跨日回绕
    assert_eq!(format_local_hms(0), "—");
    assert_eq!(format_hms_with_offset(0, 28_800), "—");
    assert_eq!(format_hms_with_offset(1_000, 0), "00:00:01");
    assert_eq!(format_hms_with_offset(1_000, 8 * 3600), "08:00:01");
    assert_eq!(format_hms_with_offset(1_000, -3600), "23:00:01");

    // 紧凑 TPS 标签（常规 / K / M / 非法值保护）
    assert_eq!(compact_tps_label(0.0), "0.0");
    assert_eq!(compact_tps_label(-10.0), "0.0");
    assert_eq!(compact_tps_label(f64::NAN), "0.0");
    assert_eq!(compact_tps_label(42.5), "42.5");
    assert_eq!(compact_tps_label(1_500.0), "1.5K");
    assert_eq!(compact_tps_label(2_340_000.0), "2.3M");
}
