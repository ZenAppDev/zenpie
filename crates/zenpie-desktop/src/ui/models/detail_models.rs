//! 抽屉分区 3「模型可见性」（虚拟化 `uniform_list` + 键盘可聚焦 `ZpCheckbox`）。

use std::ops::Range;
use std::rc::Rc;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, TestSupportExt as _, Window, div, uniform_list,
};
use zenpie_api::{PoolStatus, ProviderModelFetchStatus};

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{OverflowTooltipText, ZpButton, ZpCheckbox, strip_model_display_noise};
use crate::ui::state_models::split_remote_node_model;

use super::projection::{
    find_pool_models_entry, inset_focus_shadow, register_test_target, render_remote_node_marker,
};
use super::quota::{blend_event_lit_color, format_token_limit};
use super::{MODELS_CONTROL_KEY_CONTEXT, ModelsView};

impl ModelsView {
    /// 抽屉分区 3：模型可见性（`15px Headline ink` 标题 + 复用共享 `ZpCheckbox`）。
    pub(super) fn render_drawer_models_section(
        &self,
        pool: &PoolStatus,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let reduced_motion = cx.reduce_motion();
        let model = self.store.read(cx).model();

        let entry = find_pool_models_entry(model, pool).cloned();
        let refreshing = model.is_provider_models_refreshing();
        let models_lit = self
            .watched_lit_intensity("models", cx)
            .max(self.watched_lit_intensity(&format!("provider:{}", pool.pool), cx));
        let count_color = blend_event_lit_color(
            c.ink_3,
            c.live_fg,
            models_lit,
            &tokens.motion,
            reduced_motion,
        );

        let (enabled_count, total_count) = match &entry {
            Some(e) => (
                e.models.iter().filter(|m| m.enabled).count(),
                e.models.len(),
            ),
            None => (0, 0),
        };

        let store_for_refresh = self.store.clone();
        let view_for_refresh = cx.entity().clone();
        let refresh_plugin = pool.plugin.clone();
        let refresh_provider = entry
            .as_ref()
            .map_or_else(|| pool.pool.clone(), |e| e.provider_id.clone());
        let provider_lit_key = format!("provider:{}", pool.pool);

        let known_peers = Rc::new(model.known_remote_peer_ids());
        let entry_rc = entry.clone().map(Rc::new);
        let pool_name_for_list = pool.pool.clone();

        let fetch_error = entry
            .as_ref()
            .filter(|e| e.status == ProviderModelFetchStatus::Error)
            .and_then(|e| e.error.clone());

        let models_list_body = if total_count == 0 {
            div()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xs)
                .text_color(c.ink_3)
                .zp_text(tokens.typography.body, &fonts)
                .child("暂未获取模型列表")
                .into_any_element()
        } else {
            let visible_rows = total_count.min(8) as f32;
            let row_h = px_to_rems(44.0);
            let list_h = px_to_rems(visible_rows * 44.0);
            let entry_for_list = entry_rc.clone();
            let peers_for_list = known_peers.clone();

            let virtual_models = uniform_list(
                SharedString::from(format!("models-visibility-list-{}", pool.pool)),
                total_count,
                cx.processor(move |this, range: Range<usize>, window, cx| {
                    let tokens = zp_tokens(cx);
                    let c = tokens.colors;
                    let fonts = zp_fonts(cx);
                    let focus_stroke_width = tokens.layout.focus_stroke_width;
                    let Some(ref e) = entry_for_list else {
                        return Vec::new();
                    };

                    let mut rows = Vec::with_capacity(range.len());
                    for ix in range {
                        let Some(item) = e.models.get(ix) else {
                            continue;
                        };
                        let checked = item.enabled;
                        let store_for_row = this.store.clone();
                        let store_for_cb = this.store.clone();
                        let plugin_id = e.plugin_id.clone();
                        let provider_id = e.provider_id.clone();
                        let model_id = item.id.clone();
                        let row_uid = SharedString::from(format!("{}:{}", provider_id, item.id));
                        let remote_split = split_remote_node_model(
                            &item.id,
                            &peers_for_list,
                            item.owned_by.as_deref(),
                        );
                        let remote_peer = remote_split.map(|(peer, _)| peer.to_string());
                        let short_id = match remote_split {
                            Some((_, model_part)) => model_part.to_string(),
                            None => strip_model_display_noise(&item.id, Some(&pool_name_for_list)),
                        };
                        let raw_name = item.name.trim();
                        let name_uses_id = raw_name.is_empty() || raw_name == item.id;
                        let (display_name, display_name_full) = if name_uses_id {
                            (short_id.clone(), item.id.clone())
                        } else {
                            (raw_name.to_string(), raw_name.to_string())
                        };
                        let show_id_sub = !name_uses_id && display_name != short_id;
                        let limit_summary = item
                            .limit
                            .as_ref()
                            .and_then(|l| l.context)
                            .map(format_token_limit);

                        let cb_plugin = plugin_id.clone();
                        let cb_provider = provider_id.clone();
                        let cb_model = model_id.clone();
                        let checkbox = ZpCheckbox::new(
                            SharedString::from(format!("models-visibility-cb-{row_uid}")),
                            checked,
                        )
                        .accessibility_label(display_name.clone())
                        .on_toggle(move |_, _, cx| {
                            store_for_cb.update(cx, |s, cx| {
                                s.set_provider_model_enabled(
                                    &cb_plugin,
                                    &cb_provider,
                                    &cb_model,
                                    !checked,
                                    cx,
                                );
                            });
                        });

                        let row_fh = window
                            .use_keyed_state(
                                SharedString::from(format!("models-visibility-fh-{row_uid}")),
                                cx,
                                |_, cx| cx.focus_handle().tab_stop(true),
                            )
                            .read(cx)
                            .clone();

                        rows.push(
                            div()
                                .id(SharedString::from(format!(
                                    "models-visibility-row-{row_uid}"
                                )))
                                .key_context(MODELS_CONTROL_KEY_CONTEXT)
                                .w_full()
                                .h(row_h)
                                .px(tokens.spacing.xl)
                                .py(tokens.spacing.xs)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .test_support()
                                .track_focus(&row_fh)
                                .focus_visible(move |s| {
                                    s.shadow(inset_focus_shadow(c.ink, focus_stroke_width))
                                })
                                .hover(move |s| s.bg(c.hover))
                                .active(move |s| s.bg(c.pressed))
                                .on_click(move |_, _, cx| {
                                    store_for_row.update(cx, |s, cx| {
                                        s.set_provider_model_enabled(
                                            &plugin_id,
                                            &provider_id,
                                            &model_id,
                                            !checked,
                                            cx,
                                        );
                                    });
                                })
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            div()
                                                .id(SharedString::from(format!(
                                                    "models-visibility-cb-wrap-{row_uid}"
                                                )))
                                                .on_click(|_, _, cx| cx.stop_propagation())
                                                .child(checkbox),
                                        )
                                        .when_some(remote_peer, |this, peer| {
                                            this.child(render_remote_node_marker(&peer, cx))
                                        })
                                        .child(
                                            v_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap(tokens.spacing.xxs)
                                                .child(
                                                    OverflowTooltipText::new(
                                                        SharedString::from(format!(
                                                            "models-vis-name-{row_uid}"
                                                        )),
                                                        display_name,
                                                    )
                                                    .full_text(display_name_full)
                                                    .role(if name_uses_id {
                                                        tokens.typography.mono
                                                    } else {
                                                        tokens.typography.name
                                                    })
                                                    .color(if checked { c.ink } else { c.ink_3 })
                                                    .w_full(),
                                                )
                                                .when(show_id_sub, |this| {
                                                    this.child(
                                                        OverflowTooltipText::new(
                                                            SharedString::from(format!(
                                                                "models-vis-id-{row_uid}"
                                                            )),
                                                            short_id,
                                                        )
                                                        .full_text(item.id.clone())
                                                        .role(tokens.typography.mono)
                                                        .color(c.ink_3)
                                                        .w_full(),
                                                    )
                                                }),
                                        ),
                                )
                                .when_some(limit_summary, |this, lim| {
                                    this.child(
                                        div()
                                            .flex_shrink_0()
                                            .whitespace_nowrap()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .zp_tabular_nums()
                                            .child(lim),
                                    )
                                })
                                .into_any_element(),
                        );
                    }
                    rows
                }),
            )
            .track_scroll(&self.models_visibility_scroll_handle)
            .w_full()
            .h(list_h);

            div()
                .relative()
                .w_full()
                .h(list_h)
                .child(virtual_models)
                .when(total_count > 8, |this| {
                    this.child(
                        div().absolute().inset_0().child(
                            Scrollbar::vertical(&self.models_visibility_scroll_handle)
                                .viewport_from_layout(),
                        ),
                    )
                })
                .into_any_element()
        };

        v_flex()
            .w_full()
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.xs)
                    .items_baseline()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.headline, &fonts)
                                    .child("模型可见性"),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(count_color)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("{enabled_count}/{total_count}")),
                            ),
                    )
                    .child(register_test_target(
                        div().id("models-drawer-refresh-models-wrap").child(
                            ZpButton::new("models-drawer-refresh-models")
                                .small()
                                .ghost()
                                .fixed_width(px_to_rems(88.0).to_pixels(rem_size))
                                .disabled(refreshing)
                                .label(if refreshing {
                                    "刷新中…"
                                } else {
                                    "刷新模型目录"
                                })
                                .on_click(move |_, _, cx| {
                                    store_for_refresh.update(cx, |s, cx| {
                                        s.refresh_provider_models(
                                            Some(refresh_plugin.clone()),
                                            Some(refresh_provider.clone()),
                                            true,
                                            cx,
                                        );
                                    });
                                    view_for_refresh.update(cx, |this, cx| {
                                        this.restart_store_lit_in_demo(
                                            &["models".to_string(), provider_lit_key.clone()],
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    )),
            )
            .when_some(fetch_error, |this, err| {
                this.child(
                    div()
                        .w_full()
                        .px(tokens.spacing.xl)
                        .overflow_hidden()
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            })
            .child(models_list_body)
    }
}
