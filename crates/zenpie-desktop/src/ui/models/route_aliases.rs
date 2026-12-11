//! Inline 2-input `+ 添加别名` model alias table and folded auto-synced routes (`已自动同步的模型路线`)
//! for `RouteEditorView` (`自动备用路线`).

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::Input;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::RouterRouteDto;

use super::route_editor::{PAGE_SIZE, RouteEditorView};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, info_pill, mono, section_heading, text, tonal_section, weight};
use crate::ui::key_sheet::sheet_error_box;
use crate::ui::motion::state_layer_hover;

const ALIAS_KEY_COL_W: f32 = 200.0;
const ALIAS_ROW_ACTIONS_W: f32 = 132.0;

impl RouteEditorView {
    pub(super) fn render_aliases_section(
        &self,
        p: &Palette,
        custom_routes: &[&RouterRouteDto],
        auto_routes: &[&RouterRouteDto],
        cx: &mut Context<Self>,
    ) -> Div {
        let hover_bg = state_layer_hover(p, false);
        let mut alias_box = tonal_section(p).overflow_hidden();
        let mut quick_targets: Vec<String> = custom_routes
            .iter()
            .take(5)
            .map(|r| r.name.clone())
            .collect();
        if quick_targets.is_empty() {
            quick_targets.extend(auto_routes.iter().take(4).map(|r| r.name.clone()));
        }

        let mut alias_composer = div()
            .debug_selector(|| "inline-alias-composer-row".to_string())
            .p(px(14.))
            .bg(c(p.surface_container_low))
            .flex()
            .flex_col()
            .gap(px(8.));
        if let Some(err) = &self.alias_error {
            alias_composer = alias_composer.child(sheet_error_box(err, cx));
        }
        if let (Some(kin), Some(tin)) = (&self.alias_key_input, &self.alias_target_input) {
            let is_editing_alias = self.editing_alias_original.is_some();
            alias_composer = alias_composer.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .debug_selector(|| "rt-alias-composer-key".to_string())
                            .w(px(ALIAS_KEY_COL_W))
                            .flex_none()
                            .child(Input::new(kin)),
                    )
                    .child(
                        div()
                            .debug_selector(|| "rt-alias-composer-arrow".to_string())
                            .flex_none()
                            .child(text(type_scale::BODY, p.text_tertiary, "→")),
                    )
                    .child(div().flex_1().min_w(px(180.)).child(Input::new(tin)))
                    .child(
                        div()
                            .w(px(ALIAS_ROW_ACTIONS_W))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(4.))
                            .when(is_editing_alias, |d| {
                                d.child(
                                    Button::new("rt-alias-cancel")
                                        .label("取消")
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.editing_alias_original = None;
                                            this.alias_error = None;
                                            if let Some(k) = &this.alias_key_input {
                                                k.update(cx, |s, cx| {
                                                    s.set_value(String::new(), window, cx)
                                                });
                                            }
                                            if let Some(t) = &this.alias_target_input {
                                                t.update(cx, |s, cx| {
                                                    s.set_value(String::new(), window, cx)
                                                });
                                            }
                                            cx.notify();
                                        })),
                                )
                            })
                            .child(
                                Button::new("rt-alias-save-btn")
                                    .label(if is_editing_alias {
                                        "保存别名"
                                    } else {
                                        "+ 添加别名"
                                    })
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save_alias(window, cx);
                                    })),
                            ),
                    ),
            );
        }
        if !quick_targets.is_empty() {
            let mut chips = div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(5.))
                .child(text(type_scale::CAPTION, p.text_tertiary, "点击填入目标："));
            for (q_idx, qt) in quick_targets.into_iter().enumerate() {
                let qt_fill = qt.clone();
                chips = chips.child(
                    div()
                        .id(SharedString::from(format!("rt-alias-quick-{q_idx}")))
                        .px(px(8.))
                        .py(px(2.))
                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                        .cursor_pointer()
                        .bg(c(p.surface_container_high))
                        .hover(move |d| d.bg(hover_bg))
                        .child(mono(p.text_secondary, qt, cx))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(tin) = &this.alias_target_input {
                                tin.update(cx, |s, cx| s.set_value(qt_fill.clone(), window, cx));
                            }
                            cx.notify();
                        })),
                );
            }
            alias_composer = alias_composer.child(chips);
        }
        alias_box = alias_box.child(alias_composer);

        for (a_idx, (alias_k, alias_v)) in self.snap.router_cfg.aliases.iter().enumerate() {
            let k_edit = alias_k.clone();
            let v_edit = alias_v.clone();
            let k_del = alias_k.clone();
            alias_box = alias_box.child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                div()
                                    .debug_selector(move || format!("rt-alias-row-key-{a_idx}"))
                                    .w(px(ALIAS_KEY_COL_W))
                                    .flex_none()
                                    .overflow_hidden()
                                    .child(
                                        mono(p.text_primary, alias_k.clone(), cx)
                                            .font_weight(weight(600))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    ),
                            )
                            .child(
                                div()
                                    .debug_selector(move || format!("rt-alias-row-arrow-{a_idx}"))
                                    .flex_none()
                                    .child(text(type_scale::SUB, p.text_tertiary, "→")),
                            )
                            .child(
                                div().flex_1().min_w_0().overflow_hidden().child(
                                    mono(p.accent_text, alias_v.clone(), cx)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .debug_selector(move || format!("rt-alias-row-actions-{a_idx}"))
                            .w(px(ALIAS_ROW_ACTIONS_W))
                            .flex_none()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap(px(4.))
                            .child(
                                Button::new(SharedString::from(format!("rt-alias-edit-{a_idx}")))
                                    .label("修改")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.editing_alias_original = Some(k_edit.clone());
                                        if let Some(k) = &this.alias_key_input {
                                            k.update(cx, |s, cx| {
                                                s.set_value(k_edit.clone(), window, cx)
                                            });
                                        }
                                        if let Some(t) = &this.alias_target_input {
                                            t.update(cx, |s, cx| {
                                                s.set_value(v_edit.clone(), window, cx)
                                            });
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("rt-alias-del-{a_idx}")))
                                    .label("删除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let mut next = this.snap.router_cfg.clone();
                                        next.aliases.remove(&k_del);
                                        this.dispatch_save(next);
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::SquareTerminal,
                format!("模型简称与别名（{}）", self.snap.router_cfg.aliases.len()),
                None,
            ))
            .child(alias_box)
    }

    pub(super) fn render_auto_routes_disclosure(
        &self,
        p: &Palette,
        auto_routes: Vec<&RouterRouteDto>,
        cx: &mut Context<Self>,
    ) -> Div {
        let hover_bg = state_layer_hover(p, false);
        let mut auto_card = tonal_section(p).overflow_hidden().child(
            div()
                .id("rt-auto-disclosure-header")
                .px(px(16.))
                .py(px(12.))
                .cursor_pointer()
                .hover(move |d| d.bg(hover_bg))
                .flex()
                .items_center()
                .justify_between()
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_auto_routes = !this.show_auto_routes;
                    cx.notify();
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Icon::new(if self.show_auto_routes {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(14.))
                            .text_color(c(p.text_secondary)),
                        )
                        .child(
                            text(
                                type_scale::BODY,
                                p.text_primary,
                                format!("已自动同步的模型路线（{}）", auto_routes.len()),
                            )
                            .font_weight(weight(600)),
                        ),
                )
                .child(text(
                    type_scale::SUB,
                    p.accent_text,
                    if self.show_auto_routes {
                        "收起"
                    } else {
                        "展开查看"
                    },
                )),
        );

        if self.show_auto_routes {
            let q = self.auto_query.trim().to_ascii_lowercase();
            let filtered: Vec<&RouterRouteDto> = auto_routes
                .into_iter()
                .filter(|r| {
                    q.is_empty()
                        || r.name.to_ascii_lowercase().contains(&q)
                        || r.candidates
                            .iter()
                            .any(|c| c.model.to_ascii_lowercase().contains(&q))
                })
                .collect();
            let total_auto = filtered.len();
            let total_pages = total_auto.div_ceil(PAGE_SIZE).max(1);
            let cur_page = self.auto_page.min(total_pages - 1);
            let slice =
                &filtered[cur_page * PAGE_SIZE..((cur_page + 1) * PAGE_SIZE).min(total_auto)];

            let mut body = div()
                .border_t_1()
                .border_color(c(p.hairline))
                .p(px(14.))
                .flex()
                .flex_col()
                .gap(px(10.));
            if let Some(ainp) = &self.auto_search_input {
                body = body.child(Input::new(ainp));
            }
            for (idx, route) in slice.iter().copied().enumerate() {
                let is_def =
                    self.snap.router_cfg.default_route.as_deref() == Some(route.name.as_str());
                let r_def = route.name.clone();
                let r_promote = route.clone();
                let chain = self.render_candidate_chain(route, p, cx);
                body = body.child(
                    div()
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .bg(c(p.surface_container_high))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.))
                                        .child(mono(p.text_primary, route.name.clone(), cx))
                                        .when(is_def, |d| d.child(info_pill(p, "默认"))),
                                )
                                .child(chain),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(4.))
                                .when(!is_def, |d| {
                                    d.child(
                                        Button::new(SharedString::from(format!(
                                            "rt-auto-def-{cur_page}-{idx}"
                                        )))
                                        .label("设为默认")
                                        .ghost()
                                        .compact()
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                let mut next = this.snap.router_cfg.clone();
                                                next.default_route = Some(r_def.clone());
                                                this.dispatch_save(next);
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "rt-auto-promote-{cur_page}-{idx}"
                                    )))
                                    .label("转为备用路线")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_edit_composer(
                                            r_promote.clone(),
                                            true,
                                            window,
                                            cx,
                                        );
                                    })),
                                ),
                        ),
                );
            }
            if total_pages > 1 {
                let prev = cur_page.saturating_sub(1);
                let next_p = (cur_page + 1).min(total_pages - 1);
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(
                            type_scale::CAPTION,
                            p.text_tertiary,
                            format!(
                                "第 {} / {total_pages} 页（共 {total_auto} 条）",
                                cur_page + 1
                            ),
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(4.))
                                .child(
                                    Button::new("rt-auto-prev")
                                        .label("上一页")
                                        .ghost()
                                        .compact()
                                        .disabled(cur_page == 0)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.auto_page = prev;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("rt-auto-next")
                                        .label("下一页")
                                        .ghost()
                                        .compact()
                                        .disabled(cur_page + 1 >= total_pages)
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.auto_page = next_p;
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            auto_card = auto_card.child(body);
        }
        auto_card
    }
}
