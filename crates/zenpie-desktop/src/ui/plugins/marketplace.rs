//! 「插件市场」响应式 2/3 列富信息卡片网格渲染层。

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::*;

use super::marketplace_model::{
    MarketplaceInstallState, catalog_slot_names, is_entry_deprecated,
    partition_and_sort_marketplace, resolve_marketplace_install_state,
};
use super::{exclusive_slot_of, plugin_icon_tile, with_plugins_ui_mut};
use crate::pages::Status;
use crate::plugins::{CatalogPluginRow, RemoveConfirmModel};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, empty_state_card, info_pill, mono_chip, status_pill, subtle_pill, text, tonal_section,
};
use crate::ui::motion::{mount_gated_skeleton_cards, state_layer_hover};
use crate::ui::state::LiveMatrix;

type CardBuilder = Box<dyn FnOnce(f32) -> AnyElement>;

/// 根据当前窗口宽度自适应计算 2/3 列卡片宽度的轻量 `RenderOnce` 网格容器。
#[derive(IntoElement)]
struct MarketplaceGridElement {
    sidebar_pref_collapsed: bool,
    cards: Vec<CardBuilder>,
}

impl RenderOnce for MarketplaceGridElement {
    fn render(self, window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let viewport_w = f32::from(window.viewport_size().width);
        let mut cols = grid_columns(viewport_w);
        let sidebar_w = if self.sidebar_pref_collapsed || sidebar_collapsed(viewport_w) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let content_avail = (viewport_w - sidebar_w - 2.0 * size::CONTENT_PAD.1 - 24.0)
            .min(size::CONTENT_MAX_W - 2.0 * size::CONTENT_PAD.1)
            .max(320.0);
        let calc_card_w = |n: usize| -> f32 {
            ((content_avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor() - 1.0
        };
        while cols > 1 && calc_card_w(cols) < size::MIN_CARD_W {
            cols -= 1;
        }
        let card_w = calc_card_w(cols).max(240.0);

        let mut grid = div().w_full().flex().flex_wrap().gap(px(size::GRID_GAP));
        for build in self.cards {
            grid = grid.child(build(card_w));
        }
        grid
    }
}

pub(super) struct MarketplaceViewFilter<'a> {
    pub(super) category: PluginCategory,
    pub(super) query: &'a str,
    pub(super) source_filter: Option<&'a str>,
    pub(super) hide_installed: bool,
    pub(super) show_deprecated: bool,
}

impl ShellView {
    #[inline(never)]
    pub(super) fn render_marketplace_section(
        &self,
        live: &LiveMatrix,
        filter: MarketplaceViewFilter<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let MarketplaceViewFilter {
            category,
            query,
            source_filter,
            hide_installed,
            show_deprecated,
        } = filter;
        let p = self.palette();

        let Some(remote) = &live.remote_catalog else {
            if live.catalog_syncing {
                let mut wrap = div()
                    .debug_selector(|| "plugins-marketplace-loading".to_string())
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(14.));
                if let Some(sk) = mount_gated_skeleton_cards(p, 6, 320.0, true, true) {
                    wrap = wrap.child(sk);
                }
                return wrap
                    .child(empty_state_card(
                        p,
                        IconName::Globe,
                        "正在加载插件市场目录…",
                        "正在同步官方与已添加插件来源的最新目录，已安装的插件可继续正常使用。",
                        None,
                    ))
                    .into_any_element();
            }
            return empty_state_card(
                p,
                IconName::Globe,
                "尚未拉取插件市场目录",
                "点击下方按钮立即获取官方与社区扩展插件目录，或通过右上角「从链接或本地安装…」直接安装。",
                Some(
                    Button::new("marketplace-empty-refresh")
                        .label("立即刷新市场")
                        .icon(IconName::RefreshCw)
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncPlugins {
                                    force: true,
                                    mark_seen: true,
                                });
                                live.message = Some("正在刷新插件市场目录…".into());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            )
            .into_any_element();
        };

        if remote.catalog.is_empty() {
            return empty_state_card(
                p,
                IconName::Globe,
                "当前插件市场暂无可展示插件",
                "点击下方「立即刷新市场」重试，或通过右上角「从链接或本地安装…」添加新的插件来源。",
                Some(
                    Button::new("marketplace-catalog-empty-refresh")
                        .label("立即刷新市场")
                        .icon(IconName::RefreshCw)
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncPlugins {
                                    force: true,
                                    mark_seen: true,
                                });
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            )
            .into_any_element();
        }

        let (active_items, deprecated_items) = partition_and_sort_marketplace(
            remote,
            live.local_plugins.as_ref(),
            category,
            source_filter,
            hide_installed,
            query,
        );

        if active_items.is_empty() && deprecated_items.is_empty() {
            if category == PluginCategory::Tools
                && query.trim().is_empty()
                && source_filter.is_none()
                && !hide_installed
            {
                return empty_state_card(
                    p,
                    IconName::Settings2,
                    "市场暂无已上架的实用工具",
                    "实用工具用于清理、迁移与维护扩展，与 MCP 服务无关。后续版本上架后将在此展示，你也可通过右上角「从链接或本地安装…」直接安装社区插件。",
                    None,
                )
                .into_any_element();
            }

            return empty_state_card(
                p,
                IconName::Search,
                "未找到符合筛选条件的市场插件",
                "可重置当前搜索词、来源筛选或「隐藏已安装」开关后重新查看。",
                Some(
                    Button::new("marketplace-reset-filters")
                        .label("重置筛选条件")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            let ent = cx.entity();
                            with_plugins_ui_mut(&ent, cx, |st| {
                                st.marketplace_query.clear();
                                st.marketplace_search_view = None;
                                st.marketplace_source_filter = None;
                                st.marketplace_source_menu_open = false;
                                st.marketplace_hide_installed = false;
                            });
                            this.set_plugin_category(PluginCategory::All, cx);
                        }))
                        .into_any_element(),
                ),
            )
            .into_any_element();
        }

        let mut col = div()
            .debug_selector(|| "plugins-marketplace-section".to_string())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(18.));

        if !active_items.is_empty() {
            let cards: Vec<CardBuilder> = active_items
                .into_iter()
                .map(|item| self.build_marketplace_card_closure(live, item, false, cx))
                .collect();
            col = col.child(MarketplaceGridElement {
                sidebar_pref_collapsed: self.sidebar_collapsed,
                cards,
            });
        }

        if !deprecated_items.is_empty() {
            let dep_count = deprecated_items.len();
            let hover_bg = state_layer_hover(p, false);
            let mut dep_section = div().flex_shrink_0().flex().flex_col().gap(px(12.)).child(
                div()
                    .id("marketplace-toggle-deprecated")
                    .debug_selector(|| "marketplace-toggle-deprecated".to_string())
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.surface_container))
                    .border_1()
                    .border_color(c(p.hairline))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(if show_deprecated {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(14.))
                                .text_color(c(p.text_secondary)),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!("已弃用的旧版插件（{dep_count}）"),
                            )),
                    )
                    .child(text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        if show_deprecated {
                            "点击收起"
                        } else {
                            "默认折叠，点击展开查看"
                        },
                    ))
                    .on_click(cx.listener(|_, _, _, cx| {
                        let ent = cx.entity();
                        with_plugins_ui_mut(&ent, cx, |st| {
                            st.marketplace_show_deprecated = !st.marketplace_show_deprecated;
                        });
                        cx.notify();
                    })),
            );

            if show_deprecated {
                let dep_cards: Vec<CardBuilder> = deprecated_items
                    .into_iter()
                    .map(|item| self.build_marketplace_card_closure(live, item, true, cx))
                    .collect();
                dep_section = dep_section.child(MarketplaceGridElement {
                    sidebar_pref_collapsed: self.sidebar_collapsed,
                    cards: dep_cards,
                });
            }
            col = col.child(dep_section);
        }

        col.into_any_element()
    }

    #[inline(never)]
    fn build_marketplace_card_closure(
        &self,
        live: &LiveMatrix,
        item: &CatalogPluginRow,
        dimmed: bool,
        cx: &mut Context<Self>,
    ) -> CardBuilder {
        let p = *self.palette();
        let id = item.entry.id.clone();
        let src = item.source_id.clone();
        let host = item.host;
        let slots = catalog_slot_names(item);
        let is_core = exclusive_slot_of(&slots).is_some();
        let slot_label = PluginCategory::slot_label(&slots);
        let target_cat = slots
            .first()
            .map(|s| PluginCategory::from_slot(s))
            .unwrap_or(PluginCategory::All);

        let display_name = if item.entry.name.trim().is_empty() {
            item.entry.id.clone()
        } else {
            item.entry.name.clone()
        };
        let description = if item.entry.description.trim().is_empty() {
            "暂无插件功能简介。".to_string()
        } else {
            item.entry.description.trim().to_string()
        };
        let version_chip = mono_chip(&p, format!("v{}", item.entry.version), cx);
        let is_official = src == "official";
        let is_new = item.new_in_registry;
        let is_deprecated = is_entry_deprecated(&item.entry.deprecated);

        let install_state = resolve_marketplace_install_state(item, live.local_plugins.as_ref());
        let installed_row = live
            .local_plugins
            .as_ref()
            .and_then(|l| l.installed.iter().find(|r| r.id == id));
        let ui_cached = live.plugin_ui_cache.contains_key(&id);
        let ui_loading = live.plugin_ui_loading.contains(&id);

        let remove_model = match installed_row {
            Some(r) => RemoveConfirmModel {
                id: r.id.clone(),
                name: r.name.clone(),
                version: r.version.clone(),
                host: r.host,
                slots: r.slots.clone(),
                active: r.active,
            },
            None => RemoveConfirmModel {
                id: item.entry.id.clone(),
                name: display_name.clone(),
                version: item.entry.version.clone(),
                host,
                slots: slots.clone(),
                active: false,
            },
        };

        let cta_element: AnyElement = match install_state {
            MarketplaceInstallState::NotInstalled => {
                let id_inst = id.clone();
                let src_inst = src.clone();
                let name_msg = display_name.clone();
                Button::new(SharedString::from(format!("inst-{id}")))
                    .label("查看并安装")
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PreviewInstall {
                                id: id_inst.clone(),
                                source: Some(src_inst.clone()),
                                host,
                            });
                            live.message =
                                Some(format!("正在拉取「{name_msg}」安装包信息与权限说明…"));
                        }
                        cx.notify();
                    }))
                    .into_any_element()
            }
            MarketplaceInstallState::UpdateAvailable { latest_version, .. } => {
                let id_upd = id.clone();
                let id_manage = id.clone();
                let rm = remove_model;
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("cat-upd-{id}")))
                            .label(format!("更新 v{latest_version}"))
                            .primary()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::PreviewUpdate {
                                        id: id_upd.clone(),
                                        host,
                                    });
                                    live.message = Some(format!("正在准备更新 {id_upd}…"));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("cat-manage-{id}")))
                            .label("已安装 · 设置")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_plugins(PluginSection::Installed, target_cat, cx);
                                this.open_plugin_inspector(id_manage.clone());
                                if !ui_cached
                                    && !ui_loading
                                    && let Some(live) = &mut this.live
                                {
                                    let _ = live.tx.send(Command::LoadPluginUi(id_manage.clone()));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("cat-rm-{id}")))
                            .label("卸载")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.pending_remove = Some(rm.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            MarketplaceInstallState::InstalledUpToDate { .. } => {
                let id_manage = id.clone();
                let rm = remove_model;
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("cat-manage-{id}")))
                            .label("已安装 · 设置")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_plugins(PluginSection::Installed, target_cat, cx);
                                this.open_plugin_inspector(id_manage.clone());
                                if !ui_cached
                                    && !ui_loading
                                    && let Some(live) = &mut this.live
                                {
                                    let _ = live.tx.send(Command::LoadPluginUi(id_manage.clone()));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("cat-rm-{id}")))
                            .label("卸载")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.pending_remove = Some(rm.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            MarketplaceInstallState::Incompatible(reason) => {
                status_pill(&p, Status::Warn, reason).into_any_element()
            }
        };

        let hover_bg = state_layer_hover(&p, false);
        let is_installed_active = installed_row.is_some_and(|r| r.active);

        Box::new(move |card_w: f32| {
            let source_badge = if is_official {
                info_pill(&p, "官方")
            } else {
                subtle_pill(&p, src.clone())
            };
            let id_sel = id.clone();
            let id_cta = id.clone();

            let mut top_badges = div().flex_none().flex().items_center().gap(px(5.));
            if is_deprecated {
                top_badges = top_badges.child(status_pill(&p, Status::Warn, "已弃用"));
            } else if is_new {
                top_badges = top_badges.child(status_pill(&p, Status::Ok, "新上架"));
            }
            top_badges = top_badges.child(source_badge);

            let mut footer_tags = div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(subtle_pill(&p, slot_label));
            if is_core {
                footer_tags = footer_tags.child(info_pill(&p, "核心组件"));
            }
            footer_tags = footer_tags.child(version_chip);

            let mut card = tonal_section(&p)
                .id(SharedString::from(format!("market-card-{id}")))
                .debug_selector(move || format!("marketplace-card-{id_sel}"))
                .w(px(card_w))
                .p(px(16.))
                .gap(px(12.))
                .border_1()
                .border_color(c(p.hairline))
                .hover(move |d| d.bg(hover_bg))
                .justify_between()
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_start()
                                .justify_between()
                                .gap(px(10.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(10.))
                                        .child(plugin_icon_tile(&p, &slots, is_installed_active))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .flex_col()
                                                .gap(px(2.))
                                                .child(
                                                    text(
                                                        type_scale::GROUP,
                                                        p.text_primary,
                                                        display_name,
                                                    )
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis(),
                                                )
                                                .child(
                                                    text(type_scale::CAPTION, p.text_tertiary, id)
                                                        .whitespace_nowrap()
                                                        .overflow_hidden()
                                                        .text_ellipsis(),
                                                ),
                                        ),
                                )
                                .child(top_badges),
                        )
                        .child(
                            div().min_h(px(38.)).child(
                                text(type_scale::SUB, p.text_secondary, description)
                                    .line_clamp(2)
                                    .text_ellipsis(),
                            ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(footer_tags)
                        .child(
                            div()
                                .debug_selector(move || format!("marketplace-cta-{id_cta}"))
                                .flex_none()
                                .child(cta_element),
                        ),
                );
            if dimmed {
                card = card.opacity(0.68);
            }
            card.into_any_element()
        })
    }
}
