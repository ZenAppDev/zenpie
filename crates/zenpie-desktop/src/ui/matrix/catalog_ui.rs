use crate::ui::components::{
    ContainerDynExt, c, c_alpha, filter_chip, hairline_h, info_pill, label, once_ui,
    pointer_on_hover, status_pill, subtle_pill, surface_card, weight,
};
use crate::ui::hub_drawer::open_external_url;
use crate::ui::motion::card_hover_shadow;
use cpui::{Response, Ui};
use cpui_icons::IconName;
use desktop_model::matrix::Capability;
use desktop_model::matrix::catalog::{
    McpAuthBadge, McpCuratedCatalogMeta, McpSourceMeta, resolve_mcp_auth_badge,
};
use desktop_model::pages::Status;
use desktop_model::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
use zenpie_api::mcp_registry as mcp;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpCardAuthKind {
    OAuth,
    RequiredKey,
    Keyless { optional_key: bool },
}

pub fn resolve_mcp_auth_kind(
    meta: &McpCuratedCatalogMeta,
    listing: &mcp::Listing,
) -> McpCardAuthKind {
    let curated_oauth = meta.entries.iter().any(|e| {
        (e.oauth_supported || e.auth_mode.eq_ignore_ascii_case("oauth"))
            && (e.name.eq_ignore_ascii_case(&listing.name)
                || (!e.host.is_empty()
                    && listing
                        .name
                        .to_ascii_lowercase()
                        .contains(&e.host.to_ascii_lowercase()))
                || (!e.title.is_empty() && e.title.eq_ignore_ascii_case(&listing.title)))
    });
    if curated_oauth {
        return McpCardAuthKind::OAuth;
    }
    match resolve_mcp_auth_badge(meta, None, listing) {
        McpAuthBadge::RequiredKey => McpCardAuthKind::RequiredKey,
        McpAuthBadge::Keyless {
            optional_key_available,
        } => McpCardAuthKind::Keyless {
            optional_key: optional_key_available,
        },
    }
}

pub fn catalog_grid_metrics(ui: &Ui<'_>) -> (u32, f32) {
    let (vp_w, _) = ui.window_size();
    let sb_w = if sidebar_collapsed(vp_w) {
        size::SIDEBAR_COLLAPSED_W
    } else {
        size::SIDEBAR_W
    };
    let avail = (vp_w - sb_w - 2.0 * size::CONTENT_PAD.1)
        .min(size::CONTENT_MAX_W - 2.0 * size::CONTENT_PAD.1)
        .max(340.0);
    let mut cols = grid_columns(vp_w).clamp(1, 3);
    let calc_w = |n: usize| ((avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor();
    while cols > 1 && calc_w(cols) < 280.0 {
        cols -= 1;
    }
    (cols.max(1) as u32, calc_w(cols))
}

pub fn category_icon(cap: Capability, code: &str) -> IconName {
    match (cap, code.trim().to_ascii_lowercase().as_str()) {
        (Capability::Mcp, "dev") => IconName::GitBranch,
        (Capability::Mcp, "docs") => IconName::Bookmark,
        (Capability::Mcp, "design") => IconName::Palette,
        (Capability::Mcp, "data") => IconName::Layers,
        (Capability::Mcp, "ops") => IconName::Cloud,
        (Capability::Mcp, "search") => IconName::Globe,
        (Capability::Mcp, _) => IconName::Server,
        (Capability::Skills, "rust") => IconName::Cpu,
        (Capability::Skills, "frontend") => IconName::Palette,
        (Capability::Skills, "review") => IconName::Shield,
        (Capability::Skills, "testing") => IconName::Wrench,
        (Capability::Skills, "writing") => IconName::FileMarkdown,
        (Capability::Skills, _) => IconName::Sparkle,
    }
}

pub fn item_icon_tile(ui: &mut Ui<'_>, p: &Palette, icon: IconName, emphasized: bool) {
    let (bg, fg) = if emphasized {
        (c(p.primary_container), c(p.on_primary_container))
    } else {
        (c(p.surface_container_high), c(p.text_secondary))
    };
    ui.row()
        .size(36.0, 36.0)
        .rounded(10.0)
        .bg(bg)
        .center()
        .show(|ui| {
            ui.icon(icon).size(17.0).text_color(fg);
        });
}

pub fn inline_search_box(
    ui: &mut Ui<'_>,
    key_id: &str,
    query: &mut String,
    placeholder: &str,
) -> Response {
    ui.key(key_id, |ui| {
        ui.row()
            .w(296.0)
            .min_w(180.0)
            .items_center()
            .gap(4.0)
            .show_ret(|ui| {
                ui.text_input(query)
                    .placeholder(placeholder)
                    .icon(IconName::Search)
                    .clearable()
                    .w_fill()
                    .response()
            })
    })
}

pub fn render_hide_installed_toggle(
    ui: &mut Ui<'_>,
    p: &Palette,
    label_text: &str,
    value: &mut bool,
) {
    ui.row().h(30.0).items_center().gap(6.0).show(|ui| {
        label(ui, type_scale::SUB, p.text_secondary, label_text);
        ui.switch(value, "");
    });
}

pub fn render_source_filter_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    sources: &[McpSourceMeta],
    active_source_id: &str,
) -> Option<String> {
    if sources.len() <= 1 {
        return None;
    }
    let mut next_source = None;
    ui.row()
        .w_fill()
        .px(12.0)
        .py(8.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.surface_container))
        .border(1.0, c(p.hairline))
        .flex_wrap()
        .items_center()
        .gap(6.0)
        .show(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, "筛选市场来源：");
            for src in sources {
                let active = active_source_id.eq_ignore_ascii_case(&src.id);
                let clicked = ui.key(("mcp-src-strip", src.id.as_str()), |ui| {
                    filter_chip(ui, p, &src.label, active).clicked()
                });
                if clicked && !active {
                    next_source = Some(src.id.clone());
                }
            }
        });
    next_source
}

pub fn directory_status_banners(
    ui: &mut Ui<'_>,
    p: &Palette,
    notice: Option<&str>,
    error: Option<&str>,
    loading_note: Option<&str>,
) {
    if notice.is_none() && error.is_none() && loading_note.is_none() {
        return;
    }
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .show(|ui| {
            if let Some(msg) = notice {
                status_pill(ui, p, Status::Ok, msg);
            }
            if let Some(err) = error {
                status_pill(ui, p, Status::Error, err);
            }
            if let Some(note) = loading_note {
                ui.row()
                    .px(10.0)
                    .py(3.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(p.surface_container_high))
                    .items_center()
                    .gap(6.0)
                    .show(|ui| {
                        ui.spinner().size(12.0);
                        label(ui, type_scale::CAPTION, p.text_secondary, note);
                    });
            }
        });
}

#[inline(never)]
fn marketplace_section_header_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    count: usize,
    subtitle: Option<&str>,
    right: &mut dyn FnMut(&mut Ui<'_>),
) {
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(10.0)
        .show(|ui| {
            ui.row()
                .min_w(0.0)
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .show(|ui| {
                    ui.icon(icon).size(15.0).text_color(c(p.accent_text()));
                    label(ui, type_scale::GROUP, p.text_primary, title).font_weight(weight(600));
                    subtle_pill(ui, p, count);
                    if let Some(sub) = subtitle {
                        label(ui, type_scale::CAPTION, p.text_tertiary, sub);
                    }
                });
            ui.row().items_center().gap(8.0).show(|ui| right(ui));
        });
}

#[inline(always)]
pub fn marketplace_section_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon: IconName,
    title: &str,
    count: usize,
    subtitle: Option<&str>,
    right: impl FnOnce(&mut Ui<'_>),
) {
    marketplace_section_header_dyn(ui, p, icon, title, count, subtitle, &mut once_ui(right));
}

pub struct MarketplaceCardSpec<'a> {
    pub icon: IconName,
    pub emphasized_icon: bool,
    pub title: &'a str,
    pub subtitle: Option<&'a str>,
    pub subtitle_href: Option<&'a str>,
    pub description: &'a str,
    pub featured: bool,
    pub installed_badge: Option<&'a str>,
}

struct MarketplaceCardSlots<'a> {
    top_right_extra: &'a mut dyn FnMut(&mut Ui<'_>),
    extra_body: &'a mut dyn FnMut(&mut Ui<'_>),
    footer_pills: &'a mut dyn FnMut(&mut Ui<'_>),
    footer_cta: &'a mut dyn FnMut(&mut Ui<'_>),
}

#[inline(never)]
fn render_marketplace_card_dyn(
    ui: &mut Ui<'_>,
    p: &Palette,
    spec: MarketplaceCardSpec<'_>,
    slots: MarketplaceCardSlots<'_>,
) {
    let MarketplaceCardSlots {
        top_right_extra,
        extra_body,
        footer_pills,
        footer_cta,
    } = slots;
    let (hover_blur, hover_oy, hover_col) = card_hover_shadow(p);
    let installed_border = c_alpha(p.ok, if p.is_dark() { 0.34 } else { 0.24 });
    let has_subtitle = spec.subtitle.is_some_and(|s| !s.trim().is_empty());

    surface_card(ui, p)
        .p(16.0)
        .gap(12.0)
        .when(spec.installed_badge.is_some(), |card| {
            card.border(1.0, installed_border)
        })
        .hover(|s| {
            s.border(1.0, c(p.border_strong))
                .shadow(hover_blur, hover_oy, hover_col)
        })
        .justify_between()
        .show(|ui| {
            ui.column().w_fill().gap(10.0).show(|ui| {
                ui.row()
                    .w_fill()
                    .when(has_subtitle, |r| r.items_start())
                    .when(!has_subtitle, |r| r.items_center())
                    .justify_between()
                    .gap(10.0)
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(10.0)
                            .show(|ui| {
                                item_icon_tile(ui, p, spec.icon, spec.emphasized_icon);
                                ui.column()
                                    .w_fill()
                                    .min_w(0.0)
                                    .min_h(36.0)
                                    .justify_center()
                                    .gap(2.0)
                                    .show(|ui| {
                                        label(ui, type_scale::GROUP, p.text_primary, spec.title)
                                            .w_fill()
                                            .truncate();
                                        if let Some(sub) = spec.subtitle
                                            && !sub.trim().is_empty()
                                        {
                                            if let Some(href) = spec.subtitle_href {
                                                let (_, lk_resp) = ui
                                                    .row()
                                                    .w_fill()
                                                    .min_w(0.0)
                                                    .items_center()
                                                    .show_with_response(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_tertiary,
                                                            format!("{sub} ↗"),
                                                        )
                                                        .w_fill()
                                                        .truncate();
                                                    });
                                                pointer_on_hover(ui, &lk_resp);
                                                if lk_resp.clicked() {
                                                    open_external_url(href);
                                                }
                                            } else {
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    p.text_tertiary,
                                                    sub,
                                                )
                                                .w_fill()
                                                .truncate();
                                            }
                                        }
                                    });
                            });

                        ui.row()
                            .when(has_subtitle, |r| r.pt(1.0))
                            .items_center()
                            .gap(5.0)
                            .show(|ui| {
                                if let Some(inst) = spec.installed_badge {
                                    status_pill(ui, p, Status::Ok, inst);
                                } else if spec.featured {
                                    info_pill(ui, p, "精选");
                                }
                                top_right_extra(ui);
                            });
                    });

                ui.column().w_fill().min_h(38.0).gap(6.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, spec.description)
                        .w_fill()
                        .line_clamp(2);
                    extra_body(ui);
                });
            });

            ui.column().w_fill().gap(10.0).show(|ui| {
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .min_h(30.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .min_w(0.0)
                            .flex_wrap()
                            .items_center()
                            .gap(6.0)
                            .show(|ui| footer_pills(ui));
                        ui.row().items_center().gap(6.0).show(|ui| footer_cta(ui));
                    });
            });
        });
}

#[inline(always)]
pub fn render_marketplace_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    spec: MarketplaceCardSpec<'_>,
    top_right_extra: impl FnOnce(&mut Ui<'_>),
    extra_body: impl FnOnce(&mut Ui<'_>),
    footer_pills: impl FnOnce(&mut Ui<'_>),
    footer_cta: impl FnOnce(&mut Ui<'_>),
) {
    let mut top_right_extra = once_ui(top_right_extra);
    let mut extra_body = once_ui(extra_body);
    let mut footer_pills = once_ui(footer_pills);
    let mut footer_cta = once_ui(footer_cta);
    render_marketplace_card_dyn(
        ui,
        p,
        spec,
        MarketplaceCardSlots {
            top_right_extra: &mut top_right_extra,
            extra_body: &mut extra_body,
            footer_pills: &mut footer_pills,
            footer_cta: &mut footer_cta,
        },
    );
}
