//! MCP 黄页 `480px` `Presence` 密钥与分配引导弹窗（掩码输入框 + `去官网获取密钥 ↗` + AI 工具勾选胶囊）。

use std::collections::BTreeMap;

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_api::mcp_registry as mcp;

use super::friendly_tool_label;
use super::mcp_directory::McpDirectoryView;
use crate::hub::{Request, Response};
use crate::matrix::catalog::resolve_header_console_url;
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, mono, shadow_overlay, text, tonal_section, weight,
};
use crate::ui::motion::state_layer_hover;

impl McpDirectoryView {
    fn select_guided_endpoint(&mut self, idx: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guided) = &mut self.guided else {
            return;
        };
        let Some(ep) = guided.preview.endpoints.get(idx) else {
            return;
        };
        guided.endpoint_idx = idx;
        guided.secret_inputs.clear();
        for field in &ep.headers {
            guided.secret_inputs.insert(
                field.name.clone(),
                cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .placeholder(if field.required {
                            "必填密钥（自动加密存储）"
                        } else {
                            "选填密钥（留空则免密钥连接）"
                        })
                }),
            );
        }
        cx.notify();
    }

    fn submit_guided_setup(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(guided) = &self.guided else {
            return;
        };
        let Some(ep) = guided.preview.endpoints.get(guided.endpoint_idx) else {
            self.error = Some("当前服务没有可用的远程 HTTP 端点".into());
            cx.notify();
            return;
        };
        let mut headers = BTreeMap::new();
        for field in &ep.headers {
            let val = guided
                .secret_inputs
                .get(&field.name)
                .map(|ent| ent.read(cx).value().trim().to_string())
                .unwrap_or_default();
            if field.required && val.is_empty() {
                self.error = Some(format!("请填写必填密钥「{}」", field.name));
                cx.notify();
                return;
            }
            if !val.is_empty() {
                headers.insert(field.name.clone(), val);
            }
        }

        let record = mcp::PreviewRequest {
            name: guided.preview.listing.name.clone(),
            version: guided.preview.listing.version.clone(),
            source: guided
                .preview
                .listing
                .source
                .clone()
                .or_else(|| self.source.preview_hint()),
        };
        let confirm = Request::McpConfirm(mcp::Confirm {
            plugin_id: self.props.plugin_id.clone(),
            record,
            sha256: guided.preview.sha256.clone(),
            url: ep.url.clone(),
            agents: guided.selected_agents.iter().cloned().collect(),
            headers,
        });
        let name = guided.preview.listing.name.clone();
        self.dispatch_confirm(name, confirm, window, cx);
    }

    pub(super) fn dispatch_confirm(
        &mut self,
        busy_name: String,
        request: Request,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.action_busy_name = Some(busy_name);
        self.error = None;
        let tx = self.props.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, mut rx) = unbounded_channel();
            if tx
                .send(Command::Hub {
                    request: Box::new(request),
                    reply,
                })
                .is_ok()
            {
                while let Some((done, res)) = rx.recv().await {
                    let _ = this.update_in(cx, |view, _, cx| {
                        if done {
                            view.action_busy_name = None;
                        }
                        match res {
                            Ok(Response::Added(msg)) => {
                                view.guided_open = false;
                                view.notice = Some(msg);
                            }
                            Ok(_) => {}
                            Err(err) => view.error = Some(err),
                        }
                        cx.notify();
                    });
                    if done {
                        return;
                    }
                }
            }
        }));
        cx.notify();
    }

    pub(super) fn build_guided_sheet_card(
        &self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.props.palette;
        let Some(guided) = &self.guided else {
            return div().w(px(480.));
        };
        let preview = &guided.preview;
        let ep_opt = preview.endpoints.get(guided.endpoint_idx);

        let mut body = bounded_scroll_box("mcp-guided-sheet-scroll", 500.0)
            .p(px(20.))
            .gap(px(12.))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                preview.listing.description.clone(),
            ));

        if preview.endpoints.len() > 1 {
            let mut eps = div().flex().flex_wrap().gap(px(6.));
            for (idx, ep) in preview.endpoints.iter().enumerate() {
                let active = idx == guided.endpoint_idx;
                eps = eps.child(
                    Button::new(SharedString::from(format!("guided-ep-{idx}")))
                        .label(ep.host.clone())
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.outline())
                        .compact()
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.select_guided_endpoint(idx, window, cx);
                        })),
                );
            }
            body = body.child(eps);
        }

        if let Some(ep) = ep_opt {
            body = body.child(
                tonal_section(p)
                    .p(px(10.))
                    .gap(px(4.))
                    .child(text(
                        type_scale::CAPTION,
                        p.text_tertiary,
                        "即将授权连接的远程地址",
                    ))
                    .child(mono(p.text_primary, ep.url.clone(), cx)),
            );

            for field in &ep.headers {
                let console_url =
                    resolve_header_console_url(None, &preview.listing.name, &ep.host, field);
                let mut hdr_col = div().flex().flex_col().gap(px(6.)).child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            text(
                                type_scale::BODY,
                                p.text_primary,
                                format!(
                                    "{}（{}）",
                                    field.name,
                                    if field.required { "必填" } else { "选填" }
                                ),
                            )
                            .font_weight(weight(600)),
                        )
                        .when_some(console_url, |d, href| {
                            d.child(
                                Button::new(SharedString::from(format!(
                                    "guided-console-{}",
                                    field.name
                                )))
                                .label("去官网获取密钥 ↗")
                                .ghost()
                                .compact()
                                .on_click(move |_, _, cx| cx.open_url(&href)),
                            )
                        }),
                );
                if !field.description.trim().is_empty() {
                    hdr_col = hdr_col.child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        field.description.clone(),
                    ));
                }
                if let Some(input) = guided.secret_inputs.get(&field.name) {
                    hdr_col = hdr_col.child(Input::new(input).mask_toggle());
                }
                body = body.child(hdr_col);
            }
        }

        if !self.props.agent_columns.is_empty() {
            let mut pills = div().flex().flex_wrap().gap(px(6.));
            for col in self
                .props
                .agent_columns
                .iter()
                .filter(|c| !c.stale_uninstalled)
            {
                let id = col.id.clone();
                let is_on = guided.selected_agents.contains(&id);
                let hover_bg = state_layer_hover(p, is_on);
                pills = pills.child(
                    div()
                        .id(SharedString::from(format!("guided-agent-{id}")))
                        .h(px(28.))
                        .px(px(11.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .cursor_pointer()
                        .bg(if is_on {
                            c(p.primary_container)
                        } else {
                            c(p.surface_container_high)
                        })
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .when(is_on, |d| {
                            d.child(
                                Icon::new(IconName::Check)
                                    .size(px(11.))
                                    .text_color(c(p.on_primary_container)),
                            )
                        })
                        .child(
                            text(
                                type_scale::SUB,
                                if is_on {
                                    p.on_primary_container
                                } else {
                                    p.text_primary
                                },
                                friendly_tool_label(&id),
                            )
                            .font_weight(weight(if is_on {
                                600
                            } else {
                                500
                            })),
                        )
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(g) = &mut this.guided
                                && !g.selected_agents.remove(&id)
                            {
                                g.selected_agents.insert(id.clone());
                            }
                            cx.notify();
                        })),
                );
            }
            body = body
                .child(hairline_h(p))
                .child(text(
                    type_scale::SUB,
                    p.text_primary,
                    "启用到哪些 AI 工具（不选则默认全部可用）",
                ))
                .child(pills);
        }

        if let Some(err) = &self.error {
            body = body.child(
                div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.error_soft))
                    .child(text(type_scale::SUB, p.error, err.clone())),
            );
        }

        let busy = self.action_busy_name.is_some();
        div()
            .debug_selector(|| "mcp-guided-setup-card".to_string())
            .w(px(480.))
            .max_h(px(620.))
            .rounded(px(size::SHEET_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .shadow(shadow_overlay(p))
            .overflow_hidden()
            .flex()
            .flex_col()
            .child(
                div()
                    .px(px(20.))
                    .py(px(14.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("添加 {} · 填写密钥与分配", preview.listing.title),
                    ))
                    .child(
                        Button::new("guided-close")
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.guided_open = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(body)
            .child(
                div()
                    .px(px(20.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(Button::new("guided-cancel").label("取消").ghost().on_click(
                        cx.listener(|this, _, _, cx| {
                            this.guided_open = false;
                            cx.notify();
                        }),
                    ))
                    .child(
                        Button::new("guided-confirm")
                            .label(if busy {
                                "正在连接验证…"
                            } else {
                                "确认并添加"
                            })
                            .primary()
                            .disabled(busy || ep_opt.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit_guided_setup(window, cx);
                            })),
                    ),
            )
    }
}
