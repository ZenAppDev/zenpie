//! 系统设置抽屉共用的无状态 UI 辅助函数与映射工具。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString, Styled,
    TestSupportExt as _, Window, div,
};
use zenpie_api::NetworkZone;

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::OverflowTooltipText;
use crate::ui::state::SystemSection;

#[inline]
pub(super) fn rem_px(window: &Window, value_px: f32) -> Pixels {
    px_to_rems(value_px).to_pixels(window.rem_size())
}

#[inline]
pub(super) fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

pub(super) fn unsaved_changes_indicator(id: &'static str, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    h_flex()
        .id(id)
        .test_support()
        .items_center()
        .gap(tokens.spacing.xs)
        .child(
            div()
                .size(tokens.layout.status_dot_size)
                .rounded(tokens.radius.full)
                .bg(c.warn),
        )
        .child(
            div()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("有未保存修改"),
        )
}

pub(super) fn section_short_label(section: SystemSection) -> &'static str {
    match section {
        SystemSection::Network => "网络",
        SystemSection::Sync => "同步",
        SystemSection::Federation => "远程节点",
        SystemSection::Updates => "更新",
    }
}

pub(super) fn section_from_id(id: &str) -> Option<SystemSection> {
    SystemSection::ALL.into_iter().find(|s| s.id() == id)
}

pub(super) fn network_mode_label(mode: &str) -> &'static str {
    match mode {
        "custom" => "自定义代理",
        "direct" => "直连",
        _ => "跟随系统",
    }
}

pub(super) fn network_zone_id(zone: NetworkZone) -> &'static str {
    match zone {
        NetworkZone::Local => "local",
        NetworkZone::Intranet => "intranet",
        NetworkZone::External | _ => "external",
    }
}

pub(super) fn network_zone_from_id(id: &str) -> NetworkZone {
    match id {
        "local" => NetworkZone::Local,
        "intranet" => NetworkZone::Intranet,
        _ => NetworkZone::External,
    }
}

pub(super) fn section_heading(title: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    div()
        .text_color(c.ink)
        .zp_text(tokens.typography.headline, &fonts)
        .child(title.into())
}

pub(super) fn field_label(label: &'static str, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    div()
        .whitespace_nowrap()
        .text_color(c.ink_3)
        .zp_text(tokens.typography.label, &fonts)
        .child(label)
}

pub(super) fn inline_switch_row(
    id: &'static str,
    label: &'static str,
    checked: bool,
    on_change: impl Fn(&bool, &mut Window, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(tokens.spacing.sm)
        .child(
            div()
                .text_color(c.ink_2)
                .zp_text(tokens.typography.control, &fonts)
                .child(label),
        )
        .child(
            Switch::new(id)
                .small()
                .checked(checked)
                .accessibility_label(label)
                .on_change(on_change),
        )
}

pub(super) fn kv_row(
    key: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let role = if mono {
        tokens.typography.mono
    } else {
        tokens.typography.control
    };
    let val: SharedString = value.into();

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(tokens.spacing.md)
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child(key),
        )
        .child(
            div().flex_1().min_w_0().flex().justify_end().child(
                OverflowTooltipText::new(SharedString::from(format!("sys-kv-{key}")), val)
                    .role(role)
                    .color(c.ink_2)
                    .tabular_nums(mono),
            ),
        )
}
