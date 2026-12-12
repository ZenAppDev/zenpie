//! 插件页「官方目录」抽屉。

use super::*;
use crate::ui::components::OverflowTooltipText;

impl PluginsView {
    /// 「官方目录」抽屉：远端 `registry.json` 中可安装的插件，与能力页的“浏览官方目录”同一种入口。
    pub(super) fn render_catalog_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let needle = self.catalog_query.trim().to_ascii_lowercase();
        let (catalog_raw, sources_count, preview_loading_id) = {
            let model = self.store.read(cx).model();
            (
                model.remote_catalog().catalog.clone(),
                model.plugin_sources().len(),
                model.install_preview_loading().map(str::to_string),
            )
        };
        let total = catalog_raw.len();
        let active_source_filter = self.source_filter.as_deref();
        let catalog: Vec<_> = catalog_raw
            .into_iter()
            .filter(|row| {
                active_source_filter.is_none_or(|src| row.source_id == src)
                    && (needle.is_empty()
                        || row.entry.id.to_ascii_lowercase().contains(&needle)
                        || row.entry.name.to_ascii_lowercase().contains(&needle)
                        || row.entry.description.to_ascii_lowercase().contains(&needle))
            })
            .collect();

        let store_sources = self.store.clone();
        let store_close = self.store.clone();
        let sub_header = h_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .pb(tokens.spacing.sm)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(div().flex_1().min_w_0().child(FilterInput::filter(
                "plugins-catalog-search",
                &self.catalog_search_input,
            )))
            .when_some(self.source_filter.clone(), |el, src| {
                el.child(
                    ZpButton::new("plugins-clear-source-filter")
                        .ghost()
                        .small()
                        .label(format!("仅看 {src} ×"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.source_filter = None;
                            cx.notify();
                        })),
                )
            })
            .child(
                ZpButton::new("plugins-open-sources-drawer")
                    .ghost()
                    .small()
                    .label(format!("订阅源 {sources_count}"))
                    .on_click(move |_, _, cx| {
                        store_sources.update(cx, |s, cx| s.open_plugin_sources_drawer(cx));
                    }),
            );

        let mut drawer = DetailDrawer::new("plugins-detail-drawer", "官方目录")
            .subtitle(format!("{total} 个可安装插件"))
            .content_key("plugins:catalog")
            .presence_progress(presence_progress)
            .closing(closing)
            .sub_header(sub_header)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
            });

        if catalog.is_empty() {
            return drawer.child(
                div()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xl)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(if total == 0 {
                        "目录为空。点击“检查更新”拉取最新清单。"
                    } else {
                        "没有匹配的目录插件"
                    }),
            );
        }
        for row in catalog {
            let entry_id = row.entry.id.clone();
            let source_id = row.source_id.clone();
            let host = row.host;
            let installed_flag = row.installed;
            let incompatible = row.incompatible.clone();
            let store_install = self.store.clone();
            let id_install = entry_id.clone();
            let slots: Vec<String> = row.entry.slots.iter().map(|s| s.slot.clone()).collect();
            let desc = incompatible
                .clone()
                .unwrap_or_else(|| row.entry.description.clone());
            drawer = drawer.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "plugins-catalog-row-{entry_id}"
                    )))
                    .w_full()
                    .h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        svg()
                            .path(plugin_icon_path(&entry_id, &slots))
                            .size(px_to_rems(17.0))
                            .text_color(c.ink)
                            .flex_shrink_0(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                h_flex()
                                    .items_baseline()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div().min_w_0().child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "plugins-catalog-name-{entry_id}"
                                                )),
                                                row.entry.name,
                                            )
                                            .role(tokens.typography.name)
                                            .color(c.ink),
                                        ),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .zp_tabular_nums()
                                            .child(format!("v{}", row.entry.version)),
                                    )
                                    .when(row.new_in_registry, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child("新上架"),
                                        )
                                    }),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("plugins-catalog-desc-{entry_id}")),
                                    desc,
                                )
                                .role(tokens.typography.label)
                                .color(if incompatible.is_some() {
                                    c.warn_fg
                                } else {
                                    c.ink_3
                                }),
                            ),
                    )
                    .child({
                        let is_previewing =
                            preview_loading_id.as_deref() == Some(entry_id.as_str());
                        ZpButton::new(SharedString::from(format!(
                            "plugins-catalog-install-{entry_id}"
                        )))
                        .small()
                        .fixed_width(px_to_rems(72.0).to_pixels(window.rem_size()))
                        .disabled(installed_flag || incompatible.is_some() || is_previewing)
                        .label(if installed_flag {
                            "已安装"
                        } else if is_previewing {
                            "读取中…"
                        } else {
                            "安装"
                        })
                        .on_click(move |_, _, cx| {
                            store_install.update(cx, |s, cx| {
                                s.preview_plugin_install_flow(
                                    id_install.clone(),
                                    Some(source_id.clone()),
                                    host,
                                    cx,
                                );
                            });
                        })
                    }),
            );
        }
        drawer
    }
}
