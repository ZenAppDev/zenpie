//! MCP 黄页 `480px` 密钥与分配引导弹窗（掩码输入框 + `去官网获取密钥 ↗` + AI 工具勾选胶囊）。

use std::collections::BTreeMap;

use cpui::{Side, Ui};
use cpui_icons::IconName;
use zenpie_api::mcp_registry as mcp;

use super::WorkbenchProps;
use super::mcp_directory::{MCP_GUIDED_SHEET_KEY, McpDirectoryState, McpHubOp};
use super::skill_meta::friendly_tool_label;
use crate::hub::Request;
use crate::matrix::catalog::resolve_header_console_url;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, label, mono_text, pointer_on_hover, state_layer_hover,
    tonal_section, weight,
};
use crate::ui::hub_drawer::{HubStream, open_external_url};

impl McpDirectoryState {
    pub(super) fn dispatch_confirm(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        busy_name: String,
        request: Request,
    ) {
        self.action_busy_name = Some(busy_name);
        self.error = None;
        match HubStream::send(&props.tx, ui.waker(), request) {
            Ok(stream) => {
                self.active_stream = Some((McpHubOp::Confirm, stream));
            }
            Err(err) => {
                self.action_busy_name = None;
                self.error = Some(err);
            }
        }
    }

    pub(super) fn render_guided_sheet(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        if ui.dialog_dismissed(MCP_GUIDED_SHEET_KEY) {
            self.guided = None;
            return;
        }
        if self.guided.is_none() {
            return;
        }

        let p = &props.palette;
        let busy = self.action_busy_name.is_some();
        let title = self
            .guided
            .as_ref()
            .map(|g| format!("添加 {} · 填写密钥与分配", g.preview.listing.title))
            .unwrap_or_default();

        let mut close_now = false;
        let mut submit_now = false;
        let mut next_ep_idx: Option<usize> = None;

        ui.sheet(MCP_GUIDED_SHEET_KEY)
            .title(&title)
            .side(Side::Right)
            .size(480.0)
            .children(|ui| {
                let Some(guided) = self.guided.as_mut() else {
                    return;
                };
                let preview = &guided.preview;
                let has_ep = guided.endpoint_idx < preview.endpoints.len();

                ui.column().fill().gap(12.0).children(|ui| {
                    bounded_scroll_box(ui, 520.0).gap(12.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            &preview.listing.description,
                        );

                        if preview.endpoints.len() > 1 {
                            ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                                for (idx, ep) in preview.endpoints.iter().enumerate() {
                                    let active = idx == guided.endpoint_idx;
                                    let btn = ui.button(&ep.host).small();
                                    let clicked = if active {
                                        btn.primary().clicked()
                                    } else {
                                        btn.outline().clicked()
                                    };
                                    if clicked && idx != guided.endpoint_idx {
                                        next_ep_idx = Some(idx);
                                    }
                                }
                            });
                        }

                        if let Some(ep) = preview.endpoints.get(guided.endpoint_idx) {
                            tonal_section(ui, p).p(10.0).gap(4.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_tertiary,
                                    "即将授权连接的远程地址",
                                );
                                mono_text(ui, p.text_primary, &ep.url).truncate();
                            });

                            for field in &ep.headers {
                                let console_url = resolve_header_console_url(
                                    None,
                                    &preview.listing.name,
                                    &ep.host,
                                    field,
                                );
                                ui.column().w_fill().gap(6.0).children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .items_center()
                                        .justify_between()
                                        .gap(8.0)
                                        .children(|ui| {
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                format!(
                                                    "{}（{}）",
                                                    field.name,
                                                    if field.required {
                                                        "必填"
                                                    } else {
                                                        "选填"
                                                    }
                                                ),
                                            )
                                            .font_weight(weight(600));
                                            if let Some(href) = console_url
                                                && ui
                                                    .button("去官网获取密钥 ↗")
                                                    .ghost()
                                                    .small()
                                                    .clicked()
                                            {
                                                open_external_url(&href);
                                            }
                                        });
                                    if !field.description.trim().is_empty() {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_secondary,
                                            &field.description,
                                        );
                                    }
                                    let val =
                                        guided.secret_values.entry(field.name.clone()).or_default();
                                    ui.text_input(val).password().revealable().placeholder(
                                        if field.required {
                                            "必填密钥（自动加密存储）"
                                        } else {
                                            "选填密钥（留空则免密钥连接）"
                                        },
                                    );
                                });
                            }
                        }

                        let active_cols: Vec<_> = props
                            .agent_columns
                            .iter()
                            .filter(|c| !c.stale_uninstalled)
                            .collect();
                        if !active_cols.is_empty() {
                            hairline_h(ui, p);
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "启用到哪些 AI 工具（不选则默认全部可用）",
                            );
                            ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                                for col in active_cols {
                                    let is_on = guided.selected_agents.contains(&col.id);
                                    let hover_bg = state_layer_hover(p, is_on);
                                    let (_, resp) = ui
                                        .row()
                                        .h(28.0)
                                        .px(11.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .bg(c(if is_on {
                                            p.primary_container
                                        } else {
                                            p.surface_container_high
                                        }))
                                        .hover(|s| s.bg(hover_bg))
                                        .items_center()
                                        .gap(5.0)
                                        .children_with_response(|ui| {
                                            if is_on {
                                                ui.icon(IconName::Check)
                                                    .size(11.0)
                                                    .text_color(c(p.on_primary_container));
                                            }
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                if is_on {
                                                    p.on_primary_container
                                                } else {
                                                    p.text_primary
                                                },
                                                friendly_tool_label(&col.id),
                                            )
                                            .font_weight(weight(if is_on { 600 } else { 500 }));
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() && !guided.selected_agents.remove(&col.id) {
                                        guided.selected_agents.insert(col.id.clone());
                                    }
                                }
                            });
                        }

                        if let Some(err) = &self.error {
                            ui.row()
                                .w_fill()
                                .p(10.0)
                                .rounded(8.0)
                                .bg(c(p.error_soft))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.error, err);
                                });
                        }
                    });

                    ui.spacer();
                    hairline_h(ui, p);
                    ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                        if ui.button("取消").ghost().clicked() {
                            close_now = true;
                        }
                        if ui
                            .button(if busy {
                                "正在连接验证…"
                            } else {
                                "确认并添加"
                            })
                            .primary()
                            .disabled(busy || !has_ep)
                            .clicked()
                        {
                            submit_now = true;
                        }
                    });
                });
            });

        if let Some(idx) = next_ep_idx
            && let Some(guided) = &mut self.guided
            && let Some(ep) = guided.preview.endpoints.get(idx)
        {
            guided.endpoint_idx = idx;
            guided.secret_values.clear();
            for field in &ep.headers {
                guided
                    .secret_values
                    .insert(field.name.clone(), String::new());
            }
        }

        if close_now {
            self.guided = None;
            ui.close_dialog(MCP_GUIDED_SHEET_KEY);
        } else if submit_now {
            self.submit_guided_setup(ui, props);
        }
    }

    fn submit_guided_setup(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let Some(guided) = &self.guided else {
            return;
        };
        let Some(ep) = guided.preview.endpoints.get(guided.endpoint_idx) else {
            self.error = Some("当前服务没有可用的远程 HTTP 端点".into());
            return;
        };
        let mut headers = BTreeMap::new();
        for field in &ep.headers {
            let val = guided
                .secret_values
                .get(&field.name)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if field.required && val.is_empty() {
                self.error = Some(format!("请填写必填密钥「{}」", field.name));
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
            plugin_id: props.plugin_id.clone(),
            record,
            sha256: guided.preview.sha256.clone(),
            url: ep.url.clone(),
            agents: guided.selected_agents.iter().cloned().collect(),
            headers,
        });
        let name = guided.preview.listing.name.clone();
        self.dispatch_confirm(ui, props, name, confirm);
    }
}
