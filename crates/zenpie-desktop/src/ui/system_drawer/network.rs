//! 系统抽屉分区 2：网络代理（`SystemSection::Network`）。

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString, Styled,
    TestSupportExt as _, Window, div,
};
use zenpie_api::NetworkConfigDto;

use super::SystemDrawerView;
use super::helpers::{
    field_label, kv_row, network_mode_label, rem_px, section_heading, unsaved_changes_indicator,
};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::ui::components::{
    SegmentItem, SegmentedUnderline, ZpButton, ZpInput, blend_event_lit_color, event_lit_alpha,
};

impl SystemDrawerView {
    fn current_network_form_key(&self, cx: &App) -> Option<(String, String, String)> {
        let inputs = self.inputs.as_ref()?;
        let cfg = self.store.read(cx).model().network_config();
        let mode = self
            .network_mode_draft
            .clone()
            .unwrap_or_else(|| cfg.mode.clone());
        let proxy_val = inputs.net_proxy_url.read(cx).value().trim().to_string();
        let no_proxy = inputs.net_no_proxy.read(cx).value().trim().to_string();
        Some((mode, proxy_val, no_proxy))
    }

    pub(super) fn refresh_network_dirty(&mut self, cx: &App) {
        if let Some(cur) = self.current_network_form_key(cx) {
            self.network_dirty = self.network_synced_key.as_ref() != Some(&cur);
        }
    }

    pub(super) fn read_network_draft(
        &self,
        cx: &App,
    ) -> (Option<NetworkConfigDto>, Option<String>) {
        let current = self.store.read(cx).model().network_config().clone();
        let Some(inputs) = self.inputs.as_ref() else {
            return (None, None);
        };
        let mode = self
            .network_mode_draft
            .clone()
            .unwrap_or_else(|| current.mode.clone());
        let proxy_raw = inputs.net_proxy_url.read(cx).value().trim().to_string();
        let no_proxy = inputs.net_no_proxy.read(cx).value().trim().to_string();
        let test_url_raw = inputs.net_test_url.read(cx).value().trim().to_string();

        let draft = NetworkConfigDto {
            mode: mode.clone(),
            http_proxy: None,
            https_proxy: None,
            all_proxy: if mode == "custom" && !proxy_raw.is_empty() {
                Some(proxy_raw)
            } else {
                None
            },
            no_proxy,
            effective_source: current.effective_source,
            effective_proxy: current.effective_proxy,
        };
        let test_url = if test_url_raw.is_empty() {
            None
        } else {
            Some(test_url_raw)
        };
        (Some(draft), test_url)
    }

    pub(super) fn render_network_section(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let cfg = model.network_config().clone();
        let testing = model.is_network_testing();
        let test_result = model.network_test_result().cloned();
        let lit_intensity = self.network_lit_intensity(model);
        let reduced_motion = cx.reduce_motion();
        let lit_alpha = event_lit_alpha(lit_intensity, &tokens.motion, reduced_motion);

        let active_mode = match self
            .network_mode_draft
            .as_deref()
            .unwrap_or(cfg.mode.as_str())
        {
            "custom" => "custom",
            "direct" => "direct",
            _ => "system",
        };
        let mode_items = vec![
            SegmentItem::new("system", "跟随系统"),
            SegmentItem::new("direct", "直连"),
            SegmentItem::new("custom", "自定义代理"),
        ];

        let mode_selector = SegmentedUnderline::new("system-network-mode", mode_items, active_mode)
            .on_select(cx.listener(|this, mode: &SharedString, _, cx| {
                let next_mode = mode.to_string();
                this.network_mode_draft = Some(next_mode.clone());
                if next_mode != "custom" {
                    let (draft, _) = this.read_network_draft(cx);
                    if let Some(mut next_cfg) = draft {
                        next_cfg.mode = next_mode;
                        let saved = this
                            .store
                            .update(cx, |s, cx| s.save_network_config_flow(next_cfg, cx))
                            .is_ok();
                        if saved {
                            this.network_synced_key = this.current_network_form_key(cx);
                            this.network_dirty = false;
                        } else {
                            this.refresh_network_dirty(cx);
                        }
                    }
                } else {
                    this.refresh_network_dirty(cx);
                }
                cx.notify();
            }));

        let effective_source = cfg
            .effective_source
            .clone()
            .unwrap_or_else(|| network_mode_label(&cfg.mode).to_string());
        let effective_proxy = cfg
            .effective_proxy
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "无（直连）".to_string());

        let mut config_block = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("本机代理配置", cx))
            .child(mode_selector)
            .child(kv_row("生效来源", effective_source, true, cx))
            .child(kv_row("生效代理", effective_proxy, true, cx));

        if let Some(inputs) = self.inputs.as_ref() {
            if active_mode == "custom" {
                config_block = config_block.child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(field_label("自定义代理地址", cx))
                        .child(ZpInput::new(
                            "system-network-proxy-url",
                            &inputs.net_proxy_url,
                        )),
                );
            }
            config_block = config_block
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(field_label("绕过规则（NO_PROXY）", cx))
                        .child(ZpInput::new(
                            "system-network-no-proxy",
                            &inputs.net_no_proxy,
                        )),
                )
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .pt(tokens.spacing.xs)
                        .child(if self.network_dirty {
                            unsaved_changes_indicator("system-network-dirty", cx).into_any_element()
                        } else {
                            div().into_any_element()
                        })
                        .child(
                            ZpButton::new("system-network-save")
                                .when(self.network_dirty, ZpButton::primary)
                                .small()
                                .label("保存代理配置")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let (draft, _) = this.read_network_draft(cx);
                                    if let Some(next_cfg) = draft {
                                        let saved = this
                                            .store
                                            .update(cx, |s, cx| {
                                                s.save_network_config_flow(next_cfg, cx)
                                            })
                                            .is_ok();
                                        if saved {
                                            this.network_synced_key =
                                                this.current_network_form_key(cx);
                                            this.network_dirty = false;
                                            cx.notify();
                                        }
                                    }
                                })),
                        ),
                );
        }

        let test_section = v_flex()
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.lg)
                    .pb(tokens.spacing.sm)
                    .gap(tokens.spacing.sm)
                    .child(section_heading("测试连通", cx))
                    .when_some(self.inputs.as_ref(), |this, inputs| {
                        this.child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(field_label("测试目标 URL", cx))
                                .child(ZpInput::new(
                                    "system-network-test-url",
                                    &inputs.net_test_url,
                                )),
                        )
                    })
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_end()
                            .pt(tokens.spacing.xs)
                            .child(
                                ZpButton::new("system-network-test")
                                    .small()
                                    .fixed_width(rem_px(window, 96.0))
                                    .label(if testing {
                                        "测试中…"
                                    } else {
                                        "测试代理连通"
                                    })
                                    .disabled(testing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.trigger_network_test(cx);
                                    })),
                            ),
                    ),
            )
            .child(match test_result {
                Some(Ok(res)) => {
                    let tone_color = blend_event_lit_color(
                        c.ink,
                        c.live_fg,
                        lit_intensity,
                        &tokens.motion,
                        reduced_motion,
                    );
                    v_flex()
                        .id("system-network-test-ok")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.md)
                        .border_t_1()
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
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("测试结果"),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            div()
                                                .id("system-network-live-dot")
                                                .test_support()
                                                .size(tokens.layout.status_dot_size)
                                                .rounded(tokens.radius.full)
                                                .flex_shrink_0()
                                                .bg(c.live)
                                                .opacity(lit_alpha),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(tone_color)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("HTTP {}", res.status)),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(tone_color)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("{}ms", res.latency_ms)),
                                        ),
                                ),
                        )
                        .child(kv_row("测试目标", res.test_url, true, cx))
                        .child(kv_row("代理来源", res.source, true, cx))
                        .into_any_element()
                }
                Some(Err(err)) => v_flex()
                    .id("system-network-test-err")
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .bg(c.err_soft)
                    .border_t_1()
                    .border_b_1()
                    .border_color(c.err_line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                            .child(
                                div()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("代理连通测试失败"),
                            ),
                    )
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(err),
                    )
                    .into_any_element(),
                None => div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未执行代理连通测试")
                    .into_any_element(),
            });

        v_flex()
            .id("system-section-network")
            .w_full()
            .child(config_block)
            .child(test_section)
    }
}
