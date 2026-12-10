//! `260px` Left Rail for `模型供应商` (`PageId::Providers`):
//! - Window-scoped `ProviderSearchBarView` (`#60` tray-reopen safe)
//! - Location filter (`全部 | 本机 | 远程服务器`)
//! - Brand list with colorblind-safe status pills & `已启用/总数` model counters
//! - Folded `未启用的供应商` quick-enable section
//! - Footer `+ 自定义接口` button

use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::{PeerHealth, PeerInfo};

use super::catalog::ProviderBrandGroup;
use super::select_provider_group;
use crate::federation::zone_label;
use crate::pages::Status;
use crate::plugins::InstalledPluginRow;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, info_pill, scaled_rem, scroll_column, subtle_pill, text, weight,
};
use crate::ui::motion::{state_layer_hover, themed_segmented_tab_bar};

pub(in crate::ui) struct ProviderSearchBarView {
    shell: WeakEntity<ShellView>,
    input: Option<Entity<InputState>>,
    _sub: Option<Subscription>,
}

impl ProviderSearchBarView {
    pub(super) fn new(shell: WeakEntity<ShellView>) -> Self {
        Self {
            shell,
            input: None,
            _sub: None,
        }
    }
}

impl Render for ProviderSearchBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.input.is_none() {
            let existing = self
                .shell
                .upgrade()
                .map(|shell| {
                    shell
                        .read(cx)
                        .models_ui
                        .borrow()
                        .provider_search_query
                        .clone()
                })
                .unwrap_or_default();
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("搜索供应商或模型…")
                    .default_value(existing)
            });
            let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    if let Some(shell) = this.shell.upgrade() {
                        shell.update(cx, |shell, cx| {
                            shell.models_ui.borrow_mut().provider_search_query = val;
                            cx.notify();
                        });
                    }
                }
            });
            self.input = Some(input);
            self._sub = Some(sub);
        }

        let has_query = self
            .input
            .as_ref()
            .is_some_and(|i| !i.read(cx).value().trim().is_empty());

        div()
            .debug_selector(|| "provider-search-bar".to_string())
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.))
            .when_some(self.input.as_ref(), |d, input| {
                d.child(div().flex_1().min_w_0().child(Input::new(input)))
            })
            .when(has_query, |d| {
                d.child(
                    Button::new("models-clear-search")
                        .icon(IconName::Close)
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, window, cx| {
                            if let Some(input) = &this.input {
                                input.update(cx, |s, cx| {
                                    s.set_value(String::new(), window, cx);
                                });
                            }
                            if let Some(shell) = this.shell.upgrade() {
                                shell.update(cx, |shell, cx| {
                                    shell.models_ui.borrow_mut().provider_search_query.clear();
                                    cx.notify();
                                });
                            }
                            cx.notify();
                        })),
                )
            })
    }
}

pub(super) struct ProviderRailParams<'a> {
    pub(super) groups: &'a [ProviderBrandGroup],
    pub(super) peers: &'a [&'a PeerInfo],
    pub(super) inactive_plugins: &'a [&'a InstalledPluginRow],
    pub(super) active_key: &'a str,
    pub(super) search_query: &'a str,
    pub(super) location_filter: usize,
    pub(super) inactive_open: bool,
    pub(super) custom_plugin_id: Option<String>,
}

impl ShellView {
    pub(super) fn provider_search_bar(
        &self,
        cx: &mut Context<Self>,
    ) -> Entity<ProviderSearchBarView> {
        if let Some(existing) = self.models_ui.borrow().provider_search_view.clone() {
            return existing;
        }
        let shell = cx.entity().downgrade();
        let created = cx.new(|_| ProviderSearchBarView::new(shell));
        self.models_ui.borrow_mut().provider_search_view = Some(created.clone());
        created
    }

    /// Render the `260px` left master rail on `模型供应商`.
    pub(super) fn provider_left_rail(
        &self,
        params: ProviderRailParams<'_>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let is_searching = !params.search_query.trim().is_empty();
        let search_bar = self.provider_search_bar(cx);

        let shell_weak = cx.entity().downgrade();
        let loc_tabs = themed_segmented_tab_bar(
            "providers-location-filter",
            ["全部", "本机", "远程服务器"],
            params.location_filter,
            true,
            p,
            move |&idx, _window, cx| {
                if let Some(shell) = shell_weak.upgrade() {
                    shell.update(cx, |this, cx| {
                        this.zone_filter = idx;
                        cx.notify();
                    });
                }
            },
        );

        let show_local = params.location_filter != 2;
        let show_remote = params.location_filter != 1;

        let mut scroll = scroll_column("providers-left-rail-scroll")
            .px(px(8.))
            .py(px(8.))
            .gap(px(4.));

        // 1. Local provider brands
        if show_local {
            for (idx, group) in params.groups.iter().enumerate() {
                let selected = group.key == params.active_key;
                let key_click = group.key.clone();
                let title_fg = if selected {
                    p.on_primary_container
                } else {
                    p.text_primary
                };
                let sub_fg = if selected {
                    p.on_primary_container
                } else {
                    p.text_secondary
                };

                let counter_text = if group.total_models > 0 {
                    format!("{}/{}", group.enabled_models, group.total_models)
                } else if group.connected_variants > 0 {
                    format!("{} 密钥", group.total_keys)
                } else {
                    "未配置".to_string()
                };

                let sub_line = match group.status {
                    Status::Ok if group.total_variants > 1 => {
                        format!(
                            "已接入 {}/{} 方案 · {} 把密钥",
                            group.connected_variants, group.total_variants, group.total_keys
                        )
                    }
                    Status::Ok => format!("运行正常 · {} 把密钥", group.total_keys),
                    Status::Warn => "限流恢复中".to_string(),
                    Status::Error => "密钥异常".to_string(),
                    Status::Idle => {
                        if group.total_variants > 1 {
                            format!("尚未添加密钥 · {} 个方案", group.total_variants)
                        } else {
                            "尚未添加密钥".to_string()
                        }
                    }
                };

                let search_note = (is_searching && group.matched_model_count > 0)
                    .then(|| format!("匹配 {} 个模型", group.matched_model_count));

                scroll = scroll.child(
                    div()
                        .id(SharedString::from(format!("prov-brand-{idx}")))
                        .debug_selector(move || format!("provider-rail-item-{idx}"))
                        .px(px(10.))
                        .py(px(9.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c(p.primary_container)))
                        .when(!selected, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .flex()
                        .flex_col()
                        .gap(px(3.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .child(dot(p, group.status))
                                        .child(
                                            text(type_scale::BODY, title_fg, group.title.clone())
                                                .font_weight(weight(if selected {
                                                    600
                                                } else {
                                                    500
                                                }))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        )
                                        .when(group.is_custom_endpoint, |d| {
                                            d.child(subtle_pill(p, "自定义"))
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .px(px(6.))
                                        .py(px(1.))
                                        .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                        .bg(if selected {
                                            c(p.on_primary_container).opacity(0.14)
                                        } else {
                                            c(p.surface_container_high)
                                        })
                                        .child(
                                            div()
                                                .text_size(scaled_rem(11.5))
                                                .font_weight(weight(600))
                                                .line_height(scaled_rem(15.))
                                                .text_color(c(if selected {
                                                    p.on_primary_container
                                                } else {
                                                    p.text_secondary
                                                }))
                                                .whitespace_nowrap()
                                                .child(counter_text),
                                        ),
                                ),
                        )
                        .child(
                            div().pl(px(14.)).child(
                                text(type_scale::CAPTION, sub_fg, sub_line)
                                    .when(selected, |d| d.opacity(0.86))
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                        )
                        .when_some(search_note, |d, note| {
                            d.child(
                                div().pl(px(14.)).child(
                                    text(
                                        type_scale::CAPTION,
                                        if selected {
                                            p.on_primary_container
                                        } else {
                                            p.accent_text
                                        },
                                        note,
                                    )
                                    .font_weight(weight(500)),
                                ),
                            )
                        })
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            select_provider_group(key_click.clone(), cx);
                            cx.notify();
                        })),
                );
            }
        }

        // 2. Remote servers section when present
        if show_remote && !params.peers.is_empty() {
            if show_local && !params.groups.is_empty() {
                scroll = scroll.child(div().py(px(4.)).child(hairline_h(p)));
            }
            scroll = scroll.child(
                div().px(px(8.)).py(px(4.)).child(
                    text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        format!("远程服务器（{}）", params.peers.len()),
                    )
                    .font_weight(weight(600)),
                ),
            );
            for (p_idx, pr) in params.peers.iter().enumerate() {
                let peer_key = format!("peer::{}", pr.id);
                let selected = params.active_key == peer_key;
                let st = match pr.health {
                    PeerHealth::Online => Status::Ok,
                    PeerHealth::Degraded => Status::Warn,
                    PeerHealth::Unreachable | _ => Status::Error,
                };
                let title_fg = if selected {
                    p.on_primary_container
                } else {
                    p.text_primary
                };
                let sub_fg = if selected {
                    p.on_primary_container
                } else {
                    p.text_secondary
                };
                scroll = scroll.child(
                    div()
                        .id(SharedString::from(format!("prov-peer-{p_idx}")))
                        .px(px(10.))
                        .py(px(8.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .when(selected, |d| d.bg(c(p.primary_container)))
                        .when(!selected, move |d| d.hover(move |h| h.bg(hover_bg)))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(px(6.))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .items_center()
                                        .gap(px(7.))
                                        .child(dot(p, st))
                                        .child(
                                            text(type_scale::BODY, title_fg, pr.name.clone())
                                                .font_weight(weight(if selected {
                                                    600
                                                } else {
                                                    500
                                                }))
                                                .whitespace_nowrap()
                                                .overflow_hidden()
                                                .text_ellipsis(),
                                        ),
                                )
                                .child(info_pill(p, format!("{} 模型", pr.model_count))),
                        )
                        .child(div().pl(px(14.)).child(text(
                            type_scale::CAPTION,
                            sub_fg,
                            format!("远程服务器 · {}", zone_label(pr.zone)),
                        )))
                        .on_click(cx.listener(move |_, _: &ClickEvent, _, cx| {
                            select_provider_group(peer_key.clone(), cx);
                            cx.notify();
                        })),
                );
            }
        }

        // 3. Folded `未启用的供应商` quick-enable section
        if show_local && !params.inactive_plugins.is_empty() {
            let count = params.inactive_plugins.len();
            scroll = scroll.child(div().py(px(4.)).child(hairline_h(p))).child(
                div()
                    .id("rail-inactive-providers-toggle")
                    .px(px(8.))
                    .py(px(6.))
                    .rounded(px(size::COMPACT_CONTROL_RADIUS))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .justify_between()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let mut m = this.models_ui.borrow_mut();
                        m.inactive_folded_open = !m.inactive_folded_open;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Icon::new(if params.inactive_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(13.))
                                .text_color(c(p.text_secondary)),
                            )
                            .child(
                                text(
                                    type_scale::CAPTION,
                                    p.text_secondary,
                                    format!("未启用的供应商（{count}）"),
                                )
                                .font_weight(weight(600)),
                            ),
                    ),
            );

            if params.inactive_open {
                for pl in params.inactive_plugins {
                    let needs_confirm = !pl.pending_reasons.is_empty();
                    let pid = pl.id.clone();
                    let host = pl.host;
                    let sha = pl.sha256.clone();
                    let display = if pl.name.trim().is_empty() {
                        pl.id.clone()
                    } else {
                        pl.name.clone()
                    };
                    let btn = if needs_confirm && let Some(expected_sha256) = sha {
                        Button::new(SharedString::from(format!("rail-confirm-prov-{}", pl.id)))
                            .label("确认权限")
                            .primary()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &this.live {
                                    let _ = live.tx.send(Command::ConfirmPlugin {
                                        id: pid.clone(),
                                        host,
                                        expected_sha256: expected_sha256.clone(),
                                    });
                                }
                                cx.notify();
                            }))
                    } else {
                        Button::new(SharedString::from(format!("rail-enable-prov-{}", pl.id)))
                            .label("启用")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &this.live {
                                    let _ = live.tx.send(Command::SetPluginEnabled {
                                        id: pid.clone(),
                                        host,
                                        enabled: true,
                                    });
                                }
                                cx.notify();
                            }))
                    };
                    scroll = scroll.child(
                        div()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(size::COMPACT_CONTROL_RADIUS))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(6.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        text(type_scale::SUB, p.text_primary, display)
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    )
                                    .child(text(
                                        type_scale::CAPTION,
                                        if needs_confirm {
                                            p.warn
                                        } else {
                                            p.text_tertiary
                                        },
                                        if needs_confirm {
                                            "待确认权限"
                                        } else {
                                            "已停用"
                                        },
                                    )),
                            )
                            .child(btn),
                    );
                }
            }
        }

        // 4. Footer `+ 自定义接口` CTA
        let custom_pid = params.custom_plugin_id;
        let footer = div()
            .flex_none()
            .p(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(6.))
            .child(
                Button::new("rail-add-custom-endpoint")
                    .label("+ 自定义接口")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(pid) = custom_pid.clone() {
                            this.open_custom_std_modal(pid, None, cx);
                        } else {
                            this.open_plugins(
                                PluginSection::Marketplace,
                                PluginCategory::Provider,
                                cx,
                            );
                        }
                    })),
            )
            .child(
                Button::new("rail-open-provider-market")
                    .label("插件市场")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_plugins(PluginSection::Marketplace, PluginCategory::Provider, cx);
                    })),
            );

        div()
            .debug_selector(|| "providers-left-rail".to_string())
            .w(px(260.))
            .flex_none()
            .h_full()
            .min_h_0()
            .bg(c(p.surface_container))
            .border_r_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .child(
                div()
                    .flex_none()
                    .p(px(10.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(search_bar)
                    .child(loc_tabs),
            )
            .child(scroll)
            .child(footer)
    }
}
