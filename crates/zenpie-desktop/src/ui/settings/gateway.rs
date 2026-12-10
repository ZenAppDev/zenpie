use std::cell::Cell;

use gpui_kit::component::IconName;

use super::sheets_keys::open_api_key_sheet;
use super::{gateway_snippet_code, normalize_http_url};
use crate::session::Command;
use crate::ui::components::{
    c, mono, mono_chip, page_header_bar, scroll_column, section_heading, status_pill, text,
    tonal_section,
};
use crate::ui::state::LiveMatrix;
use crate::ui::*;

thread_local! {
    static GATEWAY_SNIPPET_TAB: Cell<usize> = const { Cell::new(0) };
}

impl ShellView {
    /// Dedicated Google-style local service & keys page (`PageId::Gateway`).
    #[inline(never)]
    pub(in crate::ui) fn live_gateway_bridge(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let tx_api = live.tx.clone();
        let zone_profiles = live.zone_profiles.clone();
        let agents = live.agents.clone();

        let header = page_header_bar(
            p,
            "本地服务与密钥",
            Some("查看本地服务运行状态与接口地址，创建 AI 调用密钥并复制快速接入代码".into()),
            Some(
                Button::new("gateway-add-api-key")
                    .label("创建 AI 调用密钥")
                    .icon(IconName::Plus)
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_api_key_sheet(
                            window,
                            cx,
                            tx_api.clone(),
                            zone_profiles.clone(),
                            agents.clone(),
                        );
                    }))
                    .into_any_element(),
            ),
        );

        let centered = div()
            .w_full()
            .max_w(px(860.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(20.))
            .child(header)
            .child(self.gateway_status_section(live, cx))
            .child(self.settings_access_keys_card(live, cx))
            .child(self.gateway_snippets_section(live, cx))
            .child(self.settings_zone_profiles_card(live, cx));

        self.padded()
            .child(scroll_column("live-gateway-scroll").child(centered))
            .into_any_element()
    }

    #[inline(never)]
    fn gateway_status_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let (inf_addr, admin_addr, safe_mode) = match &live.overview {
            Some(ov) => (
                normalize_http_url(&ov.status.inference_addr),
                normalize_http_url(&ov.status.admin_addr),
                ov.status.safe_mode,
            ),
            None => (
                "http://127.0.0.1:3625".to_string(),
                "http://127.0.0.1:3626".to_string(),
                false,
            ),
        };
        let status_label = match live.status {
            Status::Ok => "运行中",
            Status::Warn => "运行受限",
            Status::Error => "未连接",
            Status::Idle => "连接中",
        };
        let inf_copy = inf_addr.clone();
        let admin_copy = admin_addr.clone();

        let mut section = tonal_section(p)
            .p(px(20.))
            .gap(px(14.))
            .child(section_heading(
                p,
                IconName::Globe,
                "本地服务状态",
                Some(status_pill(p, live.status, status_label).into_any_element()),
            ));

        if safe_mode {
            section = section.child(self.settings_safe_mode_banner());
        }

        section = section
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "AI 接口地址"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "同时支持 OpenAI Chat、OpenAI Responses、Anthropic 与 Gemini 4 套格式，不同格式自动转换",
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono_chip(p, inf_addr, cx))
                            .child(
                                Button::new("gw-protocol-detail")
                                    .label("格式转换详情")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        if let Some(live) = &this.live {
                                            this.open_protocol_details(live, window, cx);
                                        }
                                    })),
                            )
                            .child(
                                Button::new("gw-copy-inf")
                                    .label("复制")
                                    .icon(IconName::Copy)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            inf_copy.clone(),
                                        ));
                                        if let Some(live) = &mut this.live {
                                            live.message = Some("已复制 AI 接口地址".into());
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(type_scale::BODY, p.text_primary, "管理接口地址"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "仅用于桌面应用或受信任脚本管理本机配置",
                            )),
                    )
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono_chip(p, admin_addr, cx))
                            .child(
                                Button::new("gw-copy-admin")
                                    .label("复制")
                                    .icon(IconName::Copy)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            admin_copy.clone(),
                                        ));
                                        if let Some(live) = &mut this.live {
                                            live.message = Some("已复制管理接口地址".into());
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "如遇到网络或插件状态异常，可随时重启本地服务",
                    ))
                    .child(
                        div()
                            .flex_none()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("gw-restart-svc")
                                    .label("重启本地服务")
                                    .icon(IconName::RotateCw)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RestartDaemon);
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("gw-stop-svc")
                                    .label("停止本地服务")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ShutdownDaemon);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        section.into_any_element()
    }

    #[inline(never)]
    fn gateway_snippets_section(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tab = GATEWAY_SNIPPET_TAB.with(Cell::get);
        let base_url = live
            .overview
            .as_ref()
            .map(|ov| normalize_http_url(&ov.status.inference_addr))
            .unwrap_or_else(|| "http://127.0.0.1:3625".to_string());
        let code = gateway_snippet_code(tab, &base_url);
        let code_copy = code.clone();

        let tabs = self.segmented(
            "gw-snippet-tab",
            &[
                "OpenAI Chat".to_string(),
                "Anthropic".to_string(),
                "curl 示例".to_string(),
                "Responses".to_string(),
                "Gemini".to_string(),
            ],
            tab,
            |_this, idx, _, _| {
                GATEWAY_SNIPPET_TAB.with(|c| c.set(idx));
            },
            cx,
        );

        tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::SquareTerminal,
                "快速接入代码",
                Some(
                    Button::new("gw-copy-snippet")
                        .label("复制代码")
                        .icon(IconName::Copy)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(code_copy.clone()));
                            if let Some(live) = &mut this.live {
                                live.message = Some("已复制接入代码到剪贴板".into());
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ))
            .child(tabs)
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "以上 4 套接口格式共用同一个 AI 接口地址与 AI 调用密钥：调用方与目标模型供应商格式不同时会自动转换。",
            ))
            .child(
                div()
                    .p(px(14.))
                    .rounded(px(10.))
                    .bg(c(p.surface_container_high()))
                    .child(mono(p.text_primary, code, cx)),
            )
            .into_any_element()
    }
}
