//! 开发期 0 秒免重编 Token JSON 热刷模块（`--watch-tokens <FILE>` / `ZENPIE_TOKENS_WATCH`）。
//!
//! - 仅在开发期显式启用，正常用户启动零开销、不触碰磁盘；
//! - 若指定路径尚不存在，自动写出当前 `DESIGN.md` 浅/深双主题的完整可编辑模板；
//! - 每 200ms 轮询文件 `mtime`，保存后立即解析覆盖色板、圆角、动效时长与布局宽度，并刷新所有已打开窗口；
//! - 编辑中途遇到不完整 JSON 时仅记录 `tracing::warn!`，绝不崩溃或清零上一次有效覆盖。

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use gpui_kit::{App, Global, Hsla, Rgba, px};
use serde::{Deserialize, Serialize};

use crate::theme::{apply_theme, zp_mode};
use crate::tokens::{ColorTokens, DesignTokens, ThemeMode, px_to_rems};

/// 开发期文件监听轮询周期（200ms）。
const WATCH_POLL_INTERVAL: Duration = Duration::from_millis(200);

/// 24 个语义色板字段的可选 CSS 颜色覆盖（支持 `#RRGGBB`、`#RRGGBBAA`、`rgb(...)`、`rgba(...)`）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ColorPaletteOverride {
    pub bench: Option<String>,
    pub slab: Option<String>,
    pub cosmos: Option<String>,
    pub hover: Option<String>,
    pub pressed: Option<String>,
    pub scrim: Option<String>,
    pub line: Option<String>,
    pub line_strong: Option<String>,
    pub ink: Option<String>,
    pub ink_2: Option<String>,
    pub ink_3: Option<String>,
    pub ink_4: Option<String>,
    pub ink_inv: Option<String>,
    pub live: Option<String>,
    pub live_fg: Option<String>,
    pub live_soft: Option<String>,
    pub warn: Option<String>,
    pub warn_fg: Option<String>,
    pub warn_soft: Option<String>,
    pub warn_line: Option<String>,
    pub err: Option<String>,
    pub err_fg: Option<String>,
    pub err_soft: Option<String>,
    pub err_line: Option<String>,
    pub diff_add_fg: Option<String>,
    pub diff_add_bg: Option<String>,
    pub diff_del_fg: Option<String>,
    pub diff_del_bg: Option<String>,
}

/// 圆角刻度可选覆盖（单位：px）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct RadiusOverride {
    pub sm_px: Option<f32>,
    pub md_px: Option<f32>,
    pub lg_px: Option<f32>,
    pub window_px: Option<f32>,
}

/// 动效时长可选覆盖（单位：ms）。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionOverride {
    pub press_ms: Option<u64>,
    pub hover_ms: Option<u64>,
    pub popover_enter_ms: Option<u64>,
    pub popover_exit_ms: Option<u64>,
    pub drawer_enter_ms: Option<u64>,
    pub drawer_exit_ms: Option<u64>,
    pub drawer_switch_ms: Option<u64>,
    pub toast_exit_ms: Option<u64>,
    pub checkbox_check_ms: Option<u64>,
}

/// 布局固定宽度可选覆盖（单位：px）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct LayoutOverride {
    pub sidebar_width_px: Option<f32>,
    pub drawer_width_px: Option<f32>,
}

/// 热刷 Token JSON 文件顶层结构（所有字段均为可选，可只写想调的 1~2 项）。
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct TokenOverridesFile {
    pub light: Option<ColorPaletteOverride>,
    pub dark: Option<ColorPaletteOverride>,
    pub radius: Option<RadiusOverride>,
    pub motion: Option<MotionOverride>,
    pub layout: Option<LayoutOverride>,
}

/// 挂在 GPUI `App` 全局的当前激活热刷覆盖，切换浅/深主题时自动重套。
#[derive(Debug, Clone, Default)]
pub(crate) struct ActiveTokenOverride(pub(crate) Option<TokenOverridesFile>);

impl Global for ActiveTokenOverride {}

/// 解析 `#RGB`、`#RRGGBB`、`#RRGGBBAA`、`rgb(r,g,b)` 或 `rgba(r,g,b,a)` 颜色字符串为 `Hsla`。
pub fn parse_css_color(raw: &str) -> Result<Hsla, String> {
    let s = raw.trim();
    if let Some(hex) = s.strip_prefix('#') {
        let (r, g, b, a) = match hex.len() {
            3 => {
                let d = |i: usize| -> Result<u8, String> {
                    let v = u8::from_str_radix(&hex[i..=i], 16)
                        .map_err(|_| format!("无效十六进制颜色 `{raw}`"))?;
                    Ok(v * 17)
                };
                (d(0)?, d(1)?, d(2)?, 255u8)
            }
            6 => {
                let b2 = |i: usize| -> Result<u8, String> {
                    u8::from_str_radix(&hex[i..i + 2], 16)
                        .map_err(|_| format!("无效十六进制颜色 `{raw}`"))
                };
                (b2(0)?, b2(2)?, b2(4)?, 255u8)
            }
            8 => {
                let b2 = |i: usize| -> Result<u8, String> {
                    u8::from_str_radix(&hex[i..i + 2], 16)
                        .map_err(|_| format!("无效十六进制颜色 `{raw}`"))
                };
                (b2(0)?, b2(2)?, b2(4)?, b2(6)?)
            }
            _ => return Err(format!("十六进制颜色 `{raw}` 必须为 3/6/8 位")),
        };
        return Ok(Hsla::from(Rgba {
            r: f32::from(r) / 255.0,
            g: f32::from(g) / 255.0,
            b: f32::from(b) / 255.0,
            a: f32::from(a) / 255.0,
        }));
    }

    if let Some(inner) = s
        .strip_prefix("rgba(")
        .or_else(|| s.strip_prefix("rgb("))
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<&str> = inner.split(',').map(str::trim).collect();
        if parts.len() != 3 && parts.len() != 4 {
            return Err(format!("rgb/rgba 颜色 `{raw}` 参数数量应为 3 或 4"));
        }
        let chan = |idx: usize| -> Result<f32, String> {
            let v: f32 = parts[idx]
                .parse()
                .map_err(|_| format!("rgb/rgba 通道 `{}` 不合法", parts[idx]))?;
            Ok((v / 255.0).clamp(0.0, 1.0))
        };
        let a = if parts.len() == 4 {
            parts[3]
                .parse::<f32>()
                .map_err(|_| format!("rgba 透明度 `{}` 不合法", parts[3]))?
                .clamp(0.0, 1.0)
        } else {
            1.0
        };
        return Ok(Hsla::from(Rgba {
            r: chan(0)?,
            g: chan(1)?,
            b: chan(2)?,
            a,
        }));
    }

    Err(format!(
        "不支持的颜色格式 `{raw}`，请使用 #RRGGBB、#RRGGBBAA 或 rgba(r,g,b,a)"
    ))
}

fn format_hsla_css(color: Hsla) -> String {
    let rgba: Rgba = color.into();
    let r = (rgba.r.clamp(0.0, 1.0) * 255.0).round() as u8;
    let g = (rgba.g.clamp(0.0, 1.0) * 255.0).round() as u8;
    let b = (rgba.b.clamp(0.0, 1.0) * 255.0).round() as u8;
    if (rgba.a - 1.0).abs() < 0.002 {
        format!("#{r:02X}{g:02X}{b:02X}")
    } else {
        format!("rgba({r}, {g}, {b}, {:.3})", rgba.a.clamp(0.0, 1.0))
    }
}

fn palette_to_override(c: ColorTokens) -> ColorPaletteOverride {
    ColorPaletteOverride {
        bench: Some(format_hsla_css(c.bench)),
        slab: Some(format_hsla_css(c.slab)),
        cosmos: Some(format_hsla_css(c.cosmos)),
        hover: Some(format_hsla_css(c.hover)),
        pressed: Some(format_hsla_css(c.pressed)),
        scrim: Some(format_hsla_css(c.scrim)),
        line: Some(format_hsla_css(c.line)),
        line_strong: Some(format_hsla_css(c.line_strong)),
        ink: Some(format_hsla_css(c.ink)),
        ink_2: Some(format_hsla_css(c.ink_2)),
        ink_3: Some(format_hsla_css(c.ink_3)),
        ink_4: Some(format_hsla_css(c.ink_4)),
        ink_inv: Some(format_hsla_css(c.ink_inv)),
        live: Some(format_hsla_css(c.live)),
        live_fg: Some(format_hsla_css(c.live_fg)),
        live_soft: Some(format_hsla_css(c.live_soft)),
        warn: Some(format_hsla_css(c.warn)),
        warn_fg: Some(format_hsla_css(c.warn_fg)),
        warn_soft: Some(format_hsla_css(c.warn_soft)),
        warn_line: Some(format_hsla_css(c.warn_line)),
        err: Some(format_hsla_css(c.err)),
        err_fg: Some(format_hsla_css(c.err_fg)),
        err_soft: Some(format_hsla_css(c.err_soft)),
        err_line: Some(format_hsla_css(c.err_line)),
        diff_add_fg: Some(format_hsla_css(c.diff_add_fg)),
        diff_add_bg: Some(format_hsla_css(c.diff_add_bg)),
        diff_del_fg: Some(format_hsla_css(c.diff_del_fg)),
        diff_del_bg: Some(format_hsla_css(c.diff_del_bg)),
    }
}

/// 生成当前 `DESIGN.md` 浅/深双主题默认 Token 的可编辑 JSON 模板。
pub fn default_template_json() -> String {
    let light = DesignTokens::for_mode(ThemeMode::Light);
    let dark = DesignTokens::for_mode(ThemeMode::Dark);
    let file = TokenOverridesFile {
        light: Some(palette_to_override(light.colors)),
        dark: Some(palette_to_override(dark.colors)),
        radius: Some(RadiusOverride {
            sm_px: Some(f32::from(light.radius.sm)),
            md_px: Some(f32::from(light.radius.md)),
            lg_px: Some(f32::from(light.radius.lg)),
            window_px: Some(f32::from(light.radius.window)),
        }),
        motion: Some(MotionOverride {
            press_ms: Some(light.motion.press.as_millis() as u64),
            hover_ms: Some(light.motion.hover.as_millis() as u64),
            popover_enter_ms: Some(light.motion.popover_enter.as_millis() as u64),
            popover_exit_ms: Some(light.motion.popover_exit.as_millis() as u64),
            drawer_enter_ms: Some(light.motion.drawer_enter.as_millis() as u64),
            drawer_exit_ms: Some(light.motion.drawer_exit.as_millis() as u64),
            drawer_switch_ms: Some(light.motion.drawer_switch.as_millis() as u64),
            toast_exit_ms: Some(light.motion.toast_exit.as_millis() as u64),
            checkbox_check_ms: Some(light.motion.checkbox_check.as_millis() as u64),
        }),
        layout: Some(LayoutOverride {
            sidebar_width_px: Some(light.layout.sidebar_width.0 * crate::tokens::BASE_REM_PX),
            drawer_width_px: Some(light.layout.drawer_width.0 * crate::tokens::BASE_REM_PX),
        }),
    };
    serde_json::to_string_pretty(&file).unwrap_or_else(|_| "{}".into())
}

/// 解析 JSON 文本为 [`TokenOverridesFile`]。
pub fn parse_overrides_json(raw: &str) -> Result<TokenOverridesFile, String> {
    serde_json::from_str(raw).map_err(|e| format!("解析 Token 热刷 JSON 失败：{e}"))
}

fn apply_color_field(dst: &mut Hsla, raw: Option<&str>) -> Result<(), String> {
    if let Some(s) = raw {
        *dst = parse_css_color(s)?;
    }
    Ok(())
}

fn apply_palette_override(dst: &mut ColorTokens, ov: &ColorPaletteOverride) -> Result<(), String> {
    apply_color_field(&mut dst.bench, ov.bench.as_deref())?;
    apply_color_field(&mut dst.slab, ov.slab.as_deref())?;
    apply_color_field(&mut dst.cosmos, ov.cosmos.as_deref())?;
    apply_color_field(&mut dst.hover, ov.hover.as_deref())?;
    apply_color_field(&mut dst.pressed, ov.pressed.as_deref())?;
    apply_color_field(&mut dst.scrim, ov.scrim.as_deref())?;
    apply_color_field(&mut dst.line, ov.line.as_deref())?;
    apply_color_field(&mut dst.line_strong, ov.line_strong.as_deref())?;
    apply_color_field(&mut dst.ink, ov.ink.as_deref())?;
    apply_color_field(&mut dst.ink_2, ov.ink_2.as_deref())?;
    apply_color_field(&mut dst.ink_3, ov.ink_3.as_deref())?;
    apply_color_field(&mut dst.ink_4, ov.ink_4.as_deref())?;
    apply_color_field(&mut dst.ink_inv, ov.ink_inv.as_deref())?;
    apply_color_field(&mut dst.live, ov.live.as_deref())?;
    apply_color_field(&mut dst.live_fg, ov.live_fg.as_deref())?;
    apply_color_field(&mut dst.live_soft, ov.live_soft.as_deref())?;
    apply_color_field(&mut dst.warn, ov.warn.as_deref())?;
    apply_color_field(&mut dst.warn_fg, ov.warn_fg.as_deref())?;
    apply_color_field(&mut dst.warn_soft, ov.warn_soft.as_deref())?;
    apply_color_field(&mut dst.warn_line, ov.warn_line.as_deref())?;
    apply_color_field(&mut dst.err, ov.err.as_deref())?;
    apply_color_field(&mut dst.err_fg, ov.err_fg.as_deref())?;
    apply_color_field(&mut dst.err_soft, ov.err_soft.as_deref())?;
    apply_color_field(&mut dst.err_line, ov.err_line.as_deref())?;
    apply_color_field(&mut dst.diff_add_fg, ov.diff_add_fg.as_deref())?;
    apply_color_field(&mut dst.diff_add_bg, ov.diff_add_bg.as_deref())?;
    apply_color_field(&mut dst.diff_del_fg, ov.diff_del_fg.as_deref())?;
    apply_color_field(&mut dst.diff_del_bg, ov.diff_del_bg.as_deref())?;
    Ok(())
}

/// 将 [`TokenOverridesFile`] 套用到基准 [`DesignTokens`] 上，返回新的完整快照。
pub fn apply_overrides_to_tokens(
    mut base: DesignTokens,
    overrides: &TokenOverridesFile,
) -> Result<DesignTokens, String> {
    let palette_ov = match base.mode {
        ThemeMode::Light => overrides.light.as_ref(),
        ThemeMode::Dark => overrides.dark.as_ref(),
    };
    if let Some(ov) = palette_ov {
        apply_palette_override(&mut base.colors, ov)?;
    }
    if let Some(r) = &overrides.radius {
        if let Some(v) = r.sm_px {
            base.radius.sm = px(v.max(0.0));
        }
        if let Some(v) = r.md_px {
            base.radius.md = px(v.max(0.0));
        }
        if let Some(v) = r.lg_px {
            base.radius.lg = px(v.max(0.0));
        }
        if let Some(v) = r.window_px {
            base.radius.window = px(v.max(0.0));
        }
    }
    if let Some(m) = &overrides.motion {
        if let Some(ms) = m.press_ms {
            base.motion.press = Duration::from_millis(ms);
        }
        if let Some(ms) = m.hover_ms {
            base.motion.hover = Duration::from_millis(ms);
        }
        if let Some(ms) = m.popover_enter_ms {
            base.motion.popover_enter = Duration::from_millis(ms);
        }
        if let Some(ms) = m.popover_exit_ms {
            base.motion.popover_exit = Duration::from_millis(ms);
        }
        if let Some(ms) = m.drawer_enter_ms {
            base.motion.drawer_enter = Duration::from_millis(ms);
        }
        if let Some(ms) = m.drawer_exit_ms {
            base.motion.drawer_exit = Duration::from_millis(ms);
        }
        if let Some(ms) = m.drawer_switch_ms {
            base.motion.drawer_switch = Duration::from_millis(ms);
        }
        if let Some(ms) = m.toast_exit_ms {
            base.motion.toast_exit = Duration::from_millis(ms);
        }
        if let Some(ms) = m.checkbox_check_ms {
            base.motion.checkbox_check = Duration::from_millis(ms);
        }
    }
    if let Some(l) = &overrides.layout {
        if let Some(w) = l.sidebar_width_px {
            base.layout.sidebar_width = px_to_rems(w.clamp(180.0, 420.0));
        }
        if let Some(w) = l.drawer_width_px {
            base.layout.drawer_width = px_to_rems(w.clamp(320.0, 720.0));
        }
    }
    Ok(base)
}

fn read_mtime(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok()?.modified().ok()
}

fn load_and_apply(path: &Path, cx: &mut App) {
    let raw = match std::fs::read_to_string(path) {
        Ok(s) => s,
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "读取 Token 热刷文件失败");
            return;
        }
    };
    let parsed = match parse_overrides_json(&raw) {
        Ok(ov) => ov,
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "Token 热刷 JSON 格式无效，保留上一次有效样式");
            return;
        }
    };
    let mode = zp_mode(cx);
    if let Err(err) = apply_overrides_to_tokens(DesignTokens::for_mode(mode), &parsed) {
        tracing::warn!(path = %path.display(), error = %err, "Token 热刷字段校验失败，保留上一次有效样式");
        return;
    }
    cx.set_global(ActiveTokenOverride(Some(parsed)));
    apply_theme(mode, cx);
    cx.refresh_windows();
    tracing::info!(path = %path.display(), "已热刷 ZenPie 桌面端 DesignTokens");
}

/// 启动开发期 Token JSON 监听：若文件不存在则先写出完整默认模板，随后每 200ms 监测变更即时刷新窗口。
pub fn install_token_watcher(path: PathBuf, cx: &mut App) {
    if !path.exists() {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            let _ = std::fs::create_dir_all(parent);
        }
        if let Err(err) = std::fs::write(&path, default_template_json()) {
            tracing::warn!(path = %path.display(), error = %err, "写出默认 Token 热刷模板失败");
        } else {
            tracing::info!(path = %path.display(), "已生成可编辑的 Token 热刷模板文件");
        }
    }
    load_and_apply(&path, cx);
    let mut last_mtime = read_mtime(&path);

    cx.spawn(async move |cx| {
        loop {
            cx.background_executor().timer(WATCH_POLL_INTERVAL).await;
            let current_mtime = read_mtime(&path);
            if current_mtime.is_some() && current_mtime != last_mtime {
                last_mtime = current_mtime;
                let p = path.clone();
                cx.update(move |cx| load_and_apply(&p, cx));
            }
        }
    })
    .detach();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_hex_and_rgba_css_colors() {
        let hex6 = parse_css_color("#12A594").expect("hex6");
        let rgba: Rgba = hex6.into();
        assert!((rgba.r - (0x12 as f32 / 255.0)).abs() < 0.01);
        assert!((rgba.g - (0xA5 as f32 / 255.0)).abs() < 0.01);
        assert!((rgba.b - (0x94 as f32 / 255.0)).abs() < 0.01);
        assert!((rgba.a - 1.0).abs() < 0.001);

        let hex3 = parse_css_color("#fff").expect("hex3");
        let rgba3: Rgba = hex3.into();
        assert!((rgba3.r - 1.0).abs() < 0.001);

        let alpha = parse_css_color("rgba(10, 20, 30, 0.25)").expect("rgba");
        let rgba_a: Rgba = alpha.into();
        assert!((rgba_a.a - 0.25).abs() < 0.01);

        assert!(parse_css_color("not-a-color").is_err());
        assert!(parse_css_color("#12345").is_err());
    }

    #[test]
    fn default_template_roundtrips_and_partial_override_applies() {
        let tpl = default_template_json();
        let parsed = parse_overrides_json(&tpl).expect("parse template");
        let light = apply_overrides_to_tokens(DesignTokens::for_mode(ThemeMode::Light), &parsed)
            .expect("apply light template");
        let dark = apply_overrides_to_tokens(DesignTokens::for_mode(ThemeMode::Dark), &parsed)
            .expect("apply dark template");
        assert_eq!(light.mode, ThemeMode::Light);
        assert_eq!(dark.mode, ThemeMode::Dark);

        let partial = parse_overrides_json(
            r##"{
                "light": { "bench": "#F0F2F5", "live": "#0099FF" },
                "radius": { "md_px": 10.0 },
                "motion": { "drawer_enter_ms": 150 },
                "layout": { "drawer_width_px": 520.0 }
            }"##,
        )
        .expect("parse partial");
        let overridden =
            apply_overrides_to_tokens(DesignTokens::for_mode(ThemeMode::Light), &partial)
                .expect("apply partial");
        let bench_rgba: Rgba = overridden.colors.bench.into();
        assert!((bench_rgba.r - (0xF0 as f32 / 255.0)).abs() < 0.01);
        assert_eq!(overridden.radius.md, px(10.0));
        assert_eq!(overridden.motion.drawer_enter, Duration::from_millis(150));
        assert!((overridden.layout.drawer_width.0 * 16.0 - 520.0).abs() < 0.01);
    }
}
