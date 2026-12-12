//! 内置 5 引擎联网搜索配置抽屉（468px）及排序/开关/保存逻辑。

use std::collections::BTreeMap;

use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, Window, div,
};

use zenpie_api::WebSearchMode;

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SegmentItem, SegmentedUnderline, ZpButton, ZpCheckbox,
    ZpInput,
};
use crate::ui::state_capabilities::{reorder_search_engine, validate_search_engine_drafts};

use super::helpers::search_pool_display_label;
use super::{CapabilitiesView, register_test_target};

impl CapabilitiesView {
    /// 调整联网搜索抽屉内指定引擎的优先级顺序。
    pub fn move_search_engine(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        if reorder_search_engine(&mut self.search_drafts, index, delta) {
            self.search_form_error = None;
            cx.notify();
        }
    }

    /// 切换联网搜索抽屉内指定引擎的启用状态。
    pub fn toggle_search_engine(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.search_drafts.get_mut(index) {
            row.source.enabled = !row.source.enabled;
            self.search_form_error = None;
            cx.notify();
        }
    }

    /// 切换联网搜索配置抽屉手风琴的当前展开引擎（任意时刻最多展开 1 项）。
    pub fn toggle_search_engine_expanded(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.expanded_search_engine_id.as_deref() == Some(id) {
            self.expanded_search_engine_id = None;
        } else {
            self.expanded_search_engine_id = Some(id.to_string());
        }
        cx.notify();
    }

    /// 当前手风琴展开的联网搜索引擎 ID（供测试验证）。
    pub fn expanded_search_engine_id(&self) -> Option<&str> {
        self.expanded_search_engine_id.as_deref()
    }

    /// 读取并校验 5 家内置联网搜索引擎表单与内联 API Key，保存至 `DesktopStore`。
    pub fn save_search_drawer_config(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut inline_keys = BTreeMap::new();
        for row in &mut self.search_drafts {
            if let Some(url_input) = self.search_url_inputs.get(&row.source.id) {
                row.source.base_url = url_input.read(cx).value().trim().to_string();
            }
            if let Some(key_input) = self.search_key_inputs.get(&row.source.id) {
                let secret = key_input.read(cx).value().trim().to_string();
                if !secret.is_empty() {
                    inline_keys.insert(row.source.id.clone(), secret);
                }
            }
        }

        match validate_search_engine_drafts(&self.search_drafts, &inline_keys) {
            Ok((sources, key_bindings)) => {
                self.search_form_error = None;
                for key_input in self.search_key_inputs.values() {
                    key_input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                }
                self.store.update(cx, |s, cx| {
                    s.save_search_sources_with_keys(sources, key_bindings, cx);
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                if let Some(bad) = self
                    .search_drafts
                    .iter()
                    .find(|d| err.contains(d.display_name) || err.contains(&d.source.id))
                {
                    self.expanded_search_engine_id = Some(bad.source.id.clone());
                }
                self.search_form_error = Some(SharedString::from(err.clone()));
                cx.notify();
                Err(err)
            }
        }
    }

    // ---------------------------------------------------------------- 6. Built-in 5-Engine WebSearch Drawer (468px)

    pub(super) fn render_search_config_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let policy_mode = model.web_search_policy().mode;
        let policy_desc = match policy_mode {
            WebSearchMode::Auto => "优先透传模型原生联网搜索，不支持时自动回退下方网关引擎",
            WebSearchMode::NativeOnly => "仅使用模型与供应商原生联网能力，绝不回退网关搜索引擎",
            WebSearchMode::Emulate => "拦截模型原生搜索参数，统一改由下方网关搜索引擎执行",
            WebSearchMode::Off => "关闭网关联网搜索注入与模拟，仅保留常规函数调用",
            _ => "优先透传模型原生联网搜索，不支持时自动回退下方网关引擎",
        };
        let store_policy = self.store.clone();
        let policy_section = v_flex()
            .id("cap-search-policy-section")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.control, &fonts)
                            .child("搜索模式"),
                    )
                    .child(register_test_target(
                        div().id("cap-search-policy-wrap").child(
                            SegmentedUnderline::new(
                                "cap-search-policy-mode",
                                vec![
                                    SegmentItem::new(WebSearchMode::Auto.as_str(), "自动"),
                                    SegmentItem::new(
                                        WebSearchMode::NativeOnly.as_str(),
                                        "仅模型原生",
                                    ),
                                    SegmentItem::new(WebSearchMode::Emulate.as_str(), "网关模拟"),
                                    SegmentItem::new(WebSearchMode::Off.as_str(), "关闭"),
                                ],
                                policy_mode.as_str(),
                            )
                            .on_select(
                                move |val: &SharedString, _, cx| {
                                    if let Some(next_mode) = WebSearchMode::parse(val.as_ref()) {
                                        store_policy.update(cx, |s, cx| {
                                            s.set_web_search_mode_flow(next_mode, cx);
                                        });
                                    }
                                },
                            ),
                        ),
                    )),
            )
            .child(
                div()
                    .text_color(if matches!(policy_mode, WebSearchMode::Off) {
                        c.warn_fg
                    } else {
                        c.ink_3
                    })
                    .zp_text(tokens.typography.label, &fonts)
                    .child(policy_desc),
            );

        let enabled_count = self
            .search_drafts
            .iter()
            .filter(|d| d.source.enabled)
            .count();
        let total_count = self.search_drafts.len();

        let mut list = v_flex().id("cap-search-engines-list").w_full();
        for (ix, row) in self.search_drafts.iter().enumerate() {
            let id = row.source.id.clone();
            let id_for_toggle = id.clone();
            let is_searxng = row.source.kind == "searxng";
            let is_enabled = row.source.enabled;
            let is_expanded = self.expanded_search_engine_id.as_deref() == Some(id.as_str());
            let pool_name = row
                .source
                .required_or_effective_pool()
                .unwrap_or(&row.source.id);
            let pool_label = search_pool_display_label(row.display_name);
            let configured_keys = model.search_pool_key_count(pool_name);
            let url_val = self
                .search_url_inputs
                .get(&id)
                .map(|inp| inp.read(cx).value().trim().to_string())
                .unwrap_or_else(|| row.source.base_url.clone());
            let searxng_missing_url = is_searxng && is_enabled && url_val.is_empty();

            let key_status = if searxng_missing_url {
                ("需填写 URL".to_string(), c.warn_fg)
            } else if configured_keys > 0 {
                (format!("已配置 {configured_keys} 把密钥"), c.ink_3)
            } else if row.allows_anonymous {
                ("支持免密钥".to_string(), c.ink_3)
            } else if is_enabled {
                ("需配置 API Key".to_string(), c.warn_fg)
            } else {
                ("未配置密钥".to_string(), c.ink_3)
            };

            let cap_note = if row.supports_extract {
                "支持联网搜索与网页抓取"
            } else {
                "仅支持联网搜索"
            };

            let url_input_el = is_expanded
                .then(|| {
                    self.search_url_inputs.get(&id).map(|inp| {
                        ZpInput::new(SharedString::from(format!("cap-search-url-{id}")), inp)
                    })
                })
                .flatten();
            let key_input_el = is_expanded
                .then(|| {
                    self.search_key_inputs.get(&id).map(|inp| {
                        ZpInput::new(SharedString::from(format!("cap-search-key-{id}")), inp)
                    })
                })
                .flatten();

            let summary_row = register_test_target(
                h_flex()
                    .id(SharedString::from(format!(
                        "cap-search-engine-summary-{id}"
                    )))
                    .w_full()
                    .h(px_to_rems(48.0))
                    .px(tokens.spacing.xl)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .hover(move |s| s.bg(c.hover_on(c.slab)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_search_engine_expanded(&id_for_toggle, cx);
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div().flex_shrink_0().child(
                                    Icon::new(if is_expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(px_to_rems(12.0))
                                    .text_color(c.ink_3),
                                ),
                            )
                            .child(
                                div()
                                    .w(px_to_rems(20.0))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("#{}", ix + 1)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(if is_enabled { c.ink } else { c.ink_3 })
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child(row.display_name),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("cap-search-status-{id}")),
                                    key_status.0.clone(),
                                )
                                .role(tokens.typography.label)
                                .color(key_status.1)
                                .tabular_nums(true)
                                .flex_1(),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                ZpButton::new(SharedString::from(format!("cap-search-up-{id}")))
                                    .ghost()
                                    .icon_only()
                                    .icon(IconName::ChevronUp)
                                    .disabled(ix == 0)
                                    .tooltip("提高优先级")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.move_search_engine(ix, -1, cx);
                                    })),
                            )
                            .child(
                                ZpButton::new(SharedString::from(format!("cap-search-down-{id}")))
                                    .ghost()
                                    .icon_only()
                                    .icon(IconName::ChevronDown)
                                    .disabled(ix + 1 >= total_count)
                                    .tooltip("降低优先级")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.move_search_engine(ix, 1, cx);
                                    })),
                            )
                            .child(
                                ZpCheckbox::new(
                                    SharedString::from(format!("cap-search-toggle-{id}")),
                                    is_enabled,
                                )
                                .accessibility_label(format!("启用 {}", row.display_name))
                                .on_toggle(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_search_engine(ix, cx);
                                    },
                                )),
                            ),
                    ),
            );

            let expanded_panel = is_expanded.then(|| {
                register_test_target(
                    v_flex()
                        .id(SharedString::from(format!("cap-search-engine-detail-{id}")))
                        .w_full()
                        .px(tokens.spacing.xl)
                        .pt(tokens.spacing.xs)
                        .pb(tokens.spacing.md)
                        .bg(c.bench)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(cap_note),
                        )
                        // 自定义接口地址（SearXNG 启用时高亮必填提示，图标使用 WCAG AA 合规 c.warn_fg）
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_color(if searxng_missing_url {
                                                    c.warn_fg
                                                } else {
                                                    c.ink_3
                                                })
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(if is_searxng {
                                                    "自建实例地址（必填）"
                                                } else {
                                                    "自定义接口地址（可选）"
                                                }),
                                        )
                                        .when(searxng_missing_url, |el| {
                                            el.child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(tokens.spacing.xs)
                                                    .child(
                                                        Icon::new(IconName::TriangleAlert)
                                                            .size(px_to_rems(11.0))
                                                            .text_color(c.warn_fg),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(c.warn_fg)
                                                            .zp_text(
                                                                tokens.typography.label,
                                                                &fonts,
                                                            )
                                                            .child("启用 SearXNG 必须填写 URL"),
                                                    ),
                                            )
                                        }),
                                )
                                .when_some(url_input_el, |el, inp| el.child(inp)),
                        )
                        // 内联 API Key（用户可读密钥池标签）
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(pool_label),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(key_status.1)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(key_status.0),
                                        ),
                                )
                                .when_some(key_input_el, |el, inp| el.child(inp)),
                        ),
                )
            });

            list = list.child(
                v_flex()
                    .id(SharedString::from(format!("cap-search-engine-{id}")))
                    .w_full()
                    .border_b_1()
                    .border_color(c.line)
                    .child(summary_row)
                    .when_some(expanded_panel, |el, panel| el.child(panel)),
            );
        }

        let footer_note = self.search_form_error.clone().unwrap_or_else(|| {
            SharedString::from(format!("已启用 {enabled_count} / {total_count} 家搜索引擎"))
        });
        let footer_note_color = if self.search_form_error.is_some() {
            c.err_fg
        } else {
            c.ink_3
        };

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                OverflowTooltipText::new("cap-search-footer-note", footer_note)
                    .role(tokens.typography.label)
                    .color(footer_note_color)
                    .flex_1(),
            )
            .child(register_test_target(
                div().id("cap-search-save-wrap").flex_shrink_0().child(
                    ZpButton::new("cap-search-save")
                        .primary()
                        .label("保存搜索源")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            let _ = this.save_search_drawer_config(window, cx);
                        })),
                ),
            ));

        let search_plugin_status =
            model.capability_plugin_status(crate::matrix::WEB_SEARCH_PLUGIN_ID);
        let search_plugin_banner = match search_plugin_status {
            crate::ui::state::CapabilityPluginStatus::Active
            | crate::ui::state::CapabilityPluginStatus::Unknown => None,
            crate::ui::state::CapabilityPluginStatus::NotInstalled => {
                Some(self.render_plugin_warning_banner(
                    "cap-search-plugin-missing-banner",
                    "cap-search-goto-plugins",
                    "尚未安装 tools-web-search 插件，保存前请先安装并启用",
                    "前往插件页安装",
                    Some(crate::matrix::WEB_SEARCH_PLUGIN_ID.to_string()),
                    cx,
                ))
            }
            crate::ui::state::CapabilityPluginStatus::Disabled => {
                Some(self.render_plugin_warning_banner(
                    "cap-search-plugin-missing-banner",
                    "cap-search-goto-plugins",
                    "tools-web-search 插件未启用，启用后即可生效",
                    "前往插件页启用",
                    Some(crate::matrix::WEB_SEARCH_PLUGIN_ID.to_string()),
                    cx,
                ))
            }
            crate::ui::state::CapabilityPluginStatus::NeedsAttention => {
                Some(self.render_plugin_warning_banner(
                    "cap-search-plugin-missing-banner",
                    "cap-search-goto-plugins",
                    "tools-web-search 插件未成功激活，请前往插件页检查状态",
                    "查看插件状态",
                    Some(crate::matrix::WEB_SEARCH_PLUGIN_ID.to_string()),
                    cx,
                ))
            }
        };

        DetailDrawer::new("cap-detail-drawer", "联网搜索配置")
            .icon_path("icons/search.svg")
            .content_key("search-config")
            .instant_swap(self.keyboard_nav_active)
            .instant_open(self.keyboard_nav_active)
            .presence_progress(presence_progress)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .when_some(search_plugin_banner, |d, banner| d.child(banner))
            .child(policy_section)
            .child(list)
            .footer(footer)
    }
}
