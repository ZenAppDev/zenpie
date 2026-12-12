//! 插件页「订阅源」抽屉。

use super::*;
use crate::ui::components::OverflowTooltipText;

impl PluginsView {
    pub(super) fn render_sources_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let sources = self.store.read(cx).model().plugin_sources().to_vec();
        let store_close = self.store.clone();
        let store_sync = self.store.clone();

        let mut list_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child(format!("已配置订阅源 {}", sources.len())),
                    )
                    .child(
                        ZpButton::new("plugins-sources-sync-now")
                            .ghost()
                            .small()
                            .label("立即同步")
                            .on_click(move |_, _, cx| {
                                store_sync.update(cx, |s, cx| s.sync_plugins(true, false, cx));
                            }),
                    ),
            );

        if sources.is_empty() {
            list_section = list_section.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("尚未配置插件订阅源"),
            );
        } else {
            for src in sources {
                let src_id = src.id.clone();
                let is_official = src_id == "official";
                let is_filtered = self.source_filter.as_deref() == Some(src_id.as_str());
                let store_rm = self.store.clone();
                let id_rm = src_id.clone();
                let id_filter = src_id.clone();
                let display_title = if src.name.trim().is_empty() {
                    src.id.clone()
                } else {
                    format!("{}（{}）", src.name, src.id)
                };

                list_section = list_section.child(
                    v_flex()
                        .id(SharedString::from(format!("plugins-source-item-{src_id}")))
                        .w_full()
                        .py(tokens.spacing.xs)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xxs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "plugins-source-title-{src_id}"
                                        )),
                                        display_title,
                                    )
                                    .role(tokens.typography.control)
                                    .color(c.ink)
                                    .flex_1(),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "plugins-source-filter-{src_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label(if is_filtered {
                                                "显示全部"
                                            } else {
                                                "仅看此源"
                                            })
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if this.source_filter.as_deref()
                                                    == Some(id_filter.as_str())
                                                {
                                                    this.source_filter = None;
                                                } else {
                                                    this.source_filter = Some(id_filter.clone());
                                                }
                                                // 筛选结果在目录里看，所以回到目录抽屉。
                                                this.store.update(cx, |s, cx| {
                                                    s.open_plugin_catalog_drawer(cx)
                                                });
                                                cx.notify();
                                            })),
                                        )
                                        .child(if is_official {
                                            div()
                                                .px(tokens.spacing.xs)
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child("官方内置")
                                                .into_any_element()
                                        } else {
                                            ZpButton::new(SharedString::from(format!(
                                                "plugins-source-remove-{src_id}"
                                            )))
                                            .ghost()
                                            .small()
                                            .label("移除")
                                            .on_click(move |_, _, cx| {
                                                store_rm.update(cx, |s, cx| {
                                                    let _ = s.remove_plugin_source_flow(
                                                        id_rm.clone(),
                                                        cx,
                                                    );
                                                });
                                            })
                                            .into_any_element()
                                        }),
                                ),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("plugins-source-repo-{src_id}")),
                                src.repository,
                            )
                            .role(tokens.typography.mono)
                            .color(c.ink_3)
                            .w_full(),
                        ),
                );
            }
        }

        let mut form_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("添加自定义订阅源"),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("订阅源标识"),
                    )
                    .child(ZpInput::new("plugins-add-source-id", &self.source_id_input)),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("GitHub 仓库（https://... 或 owner/repo）"),
                    )
                    .child(ZpInput::new(
                        "plugins-add-source-repo",
                        &self.source_repo_input,
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xxs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("自定义 registry.json 地址（可选）"),
                    )
                    .child(ZpInput::new(
                        "plugins-add-source-index",
                        &self.source_index_input,
                    )),
            );

        if let Some(ref err) = self.source_form_error {
            form_section = form_section.child(
                div()
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(err.clone()),
            );
        }

        let submit_row = h_flex().w_full().pt(tokens.spacing.xs).justify_end().child(
            ZpButton::new("plugins-add-source-submit")
                .primary()
                .small()
                .fixed_width(px_to_rems(108.0).to_pixels(window.rem_size()))
                .label("添加并同步")
                .on_click(cx.listener(|this, _, window, cx| {
                    let id = this.source_id_input.read(cx).value().to_string();
                    let repo = this.source_repo_input.read(cx).value().to_string();
                    let index = this.source_index_input.read(cx).value().to_string();
                    let index_opt = (!index.trim().is_empty()).then_some(index);
                    let res = this.store.update(cx, |s, cx| {
                        s.add_plugin_source_flow(id, repo, index_opt, cx)
                    });
                    match res {
                        Ok(()) => {
                            this.source_form_error = None;
                            this.source_id_input
                                .update(cx, |st, cx| st.set_value("", window, cx));
                            this.source_repo_input
                                .update(cx, |st, cx| st.set_value("", window, cx));
                            this.source_index_input
                                .update(cx, |st, cx| st.set_value("", window, cx));
                        }
                        Err(err) => {
                            this.source_form_error = Some(SharedString::from(err));
                        }
                    }
                    cx.notify();
                })),
        );

        DetailDrawer::new("plugins-detail-drawer", "插件订阅源")
            .content_key("plugins:sources")
            .presence_progress(presence_progress)
            .closing(closing)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
            })
            .child(list_section)
            .child(form_section.child(submit_row))
    }
}
