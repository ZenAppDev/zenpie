//! 系统抽屉分区 2：网络代理（`SystemSection::Network`）。

use gpui_kit::component::v_flex;
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled, Window, div,
};
use zenpie_api::NetworkConfigDto;

use super::SystemDrawerView;
use super::helpers::{network_mode_label, rem_px};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    SectionLabel, SegmentItem, SegmentedUnderline, SettingRow, StatusTone, ZpButton, ZpInput,
    blend_event_lit_color,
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

    /// 把当前表单写回网关（模式、代理地址、绕过规则）。成功后清除未生效标记。
    pub(super) fn commit_network(&mut self, cx: &mut Context<Self>) {
        let (draft, _) = self.read_network_draft(cx);
        let Some(next_cfg) = draft else {
            return;
        };
        match self
            .store
            .update(cx, |s, cx| s.save_network_config_flow(next_cfg, cx))
        {
            Ok(_) => {
                self.network_synced_key = self.current_network_form_key(cx);
                self.network_dirty = false;
                self.network_save_error = None;
            }
            Err(err) => {
                self.network_save_error = Some(err);
                self.refresh_network_dirty(cx);
            }
        }
        cx.notify();
    }

    /// 网络分区：一组 40px 设置行。模式切换立即生效，输入框回车或失焦时生效，
    /// 连通性测试的结果写在同一行的状态位（DESIGN.md Setting Row、The Cursor Path Rule）。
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

        let active_mode = match self
            .network_mode_draft
            .as_deref()
            .unwrap_or(cfg.mode.as_str())
        {
            "custom" => "custom",
            "direct" => "direct",
            _ => "system",
        };
        let mode_selector = SegmentedUnderline::new(
            "system-network-mode",
            vec![
                SegmentItem::new("system", "跟随系统"),
                SegmentItem::new("direct", "直连"),
                SegmentItem::new("custom", "自定义"),
            ],
            active_mode,
        )
        .on_select(cx.listener(|this, mode: &SharedString, _, cx| {
            let next_mode = mode.to_string();
            this.network_mode_draft = Some(next_mode.clone());
            // 自定义模式要等填好地址再生效，其余模式立即生效。
            if next_mode == "custom" {
                this.refresh_network_dirty(cx);
                cx.notify();
            } else {
                this.commit_network(cx);
            }
        }));

        let effective_source = cfg
            .effective_source
            .clone()
            .unwrap_or_else(|| network_mode_label(&cfg.mode).to_string());
        let effective_proxy = cfg
            .effective_proxy
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "直连".to_string());

        let mut rows: Vec<AnyElement> = vec![
            SectionLabel::new("代理").into_any_element(),
            SettingRow::new("system-network-mode-row", "代理方式")
                .control(mode_selector)
                .into_any_element(),
        ];
        if let Some(inputs) = self.inputs.as_ref() {
            if active_mode == "custom" {
                rows.push(
                    SettingRow::new("system-network-proxy-row", "代理地址")
                        .control(div().w(px_to_rems(240.0)).child(ZpInput::new(
                            "system-network-proxy-url",
                            &inputs.net_proxy_url,
                        )))
                        .into_any_element(),
                );
            }
            rows.push(
                SettingRow::new("system-network-no-proxy-row", "绕过规则")
                    .control(div().w(px_to_rems(240.0)).child(ZpInput::new(
                        "system-network-no-proxy",
                        &inputs.net_no_proxy,
                    )))
                    .into_any_element(),
            );
        }
        rows.push(if let Some(err) = &self.network_save_error {
            SettingRow::new("system-network-dirty", "当前生效")
                .status(err.clone(), StatusTone::Err)
                .into_any_element()
        } else if self.network_dirty {
            SettingRow::new("system-network-dirty", "当前生效")
                .status("有改动未生效，按回车保存", StatusTone::Warn)
                .into_any_element()
        } else {
            SettingRow::new("system-network-effective", "当前生效")
                .status(
                    format!("{effective_proxy}（{effective_source}）"),
                    StatusTone::Neutral,
                )
                .into_any_element()
        });

        if let Some(inputs) = self.inputs.as_ref() {
            rows.push(SectionLabel::new("连通性测试").into_any_element());
            rows.push(
                SettingRow::new("system-network-test-url-row", "测试地址")
                    .control(div().w(px_to_rems(240.0)).child(ZpInput::new(
                        "system-network-test-url",
                        &inputs.net_test_url,
                    )))
                    .into_any_element(),
            );
        }
        let lit_intensity = self.network_lit_intensity(self.store.read(cx).model());
        let reduced_motion = cx.reduce_motion();
        let (status_text, status_tone, lit_ok_color) = match &test_result {
            _ if testing => ("测试中…".to_string(), StatusTone::Neutral, None),
            Some(Ok(res)) => (
                format!("HTTP {}，{}ms", res.status, res.latency_ms),
                StatusTone::Neutral,
                Some(blend_event_lit_color(
                    c.ink_3,
                    c.live_fg,
                    lit_intensity,
                    &tokens.motion,
                    reduced_motion,
                )),
            ),
            Some(Err(_)) => ("连接失败".to_string(), StatusTone::Err, None),
            None => ("未测试".to_string(), StatusTone::Neutral, None),
        };
        let mut test_row =
            SettingRow::new("system-network-test-row", "连通性").status(status_text, status_tone);
        if let Some(color) = lit_ok_color {
            test_row = test_row.status_color(color);
        }
        rows.push(
            test_row
                .control(
                    ZpButton::new("system-network-test")
                        .small()
                        .fixed_width(rem_px(window, 72.0))
                        .label("测试连通")
                        .disabled(testing)
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.trigger_network_test(cx);
                        })),
                )
                .into_any_element(),
        );
        if let Some(Err(err)) = test_result {
            rows.push(
                div()
                    .id("system-network-test-err")
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.sm)
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.mono, &fonts)
                    .child(err)
                    .into_any_element(),
            );
        }

        v_flex()
            .id("system-section-network")
            .w_full()
            .pb(tokens.spacing.sm)
            .children(rows)
    }
}
