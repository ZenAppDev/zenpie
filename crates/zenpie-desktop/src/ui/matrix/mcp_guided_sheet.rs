//! MCP 市场 `520px` 密钥与分配引导页内浮动抽屉（掩码输入框 + `去官网获取密钥 ↗` + AI 工具勾选胶囊）。

use std::collections::BTreeMap;

use cpui::{Key, Ui};
use zenpie_api::{AddMcpServerRequest, McpOAuthAppInput, mcp_registry as mcp};

use super::WorkbenchProps;
use super::mcp_directory::{McpDirectoryState, McpHubOp};
use crate::hub::Request;
use crate::matrix::catalog::resolve_header_console_url;
use crate::tokens::type_scale;
use crate::ui::components::{
    c, drawer_header_bar, floating_page_drawer, hairline_h, label, mono_text, scroll_column,
    segmented_control, tonal_section, weight,
};
use crate::ui::hub_drawer::{HubStream, open_external_url};
use crate::ui::motion::motion_for;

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
        let is_open = self.guided.is_some();
        let progress = ui.animate_with(
            "mcp-guided-setup-drawer",
            if is_open { 1.0 } else { 0.0 },
            motion_for(props.reduce_motion, 0.18),
        );
        if !is_open || progress <= 0.0 {
            return;
        }

        let p = &props.palette;
        let busy = self.action_busy_name.is_some();
        let title = self
            .guided
            .as_ref()
            .map(|g| format!("添加 {} · 填写密钥与分配", g.preview.listing.title))
            .unwrap_or_default();

        let slide_offset = 24.0 * (1.0 - progress);
        let mut close_now = false;
        let mut submit_now = false;
        let mut next_ep_idx: Option<usize> = None;

        let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
            if drawer_header_bar(ui, p, &title, None).clicked() {
                close_now = true;
            }
            let Some(guided) = self.guided.as_mut() else {
                return;
            };
            let preview = &guided.preview;
            let has_ep = guided.endpoint_idx < preview.endpoints.len();

            scroll_column(ui)
                .px(20.0)
                .py(16.0)
                .gap(12.0)
                .children(|ui| {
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
                                let btn = ui.button(&ep.host);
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
                            mono_text(ui, p.text_primary, &ep.url).w_fill().selectable();
                        });

                        let auth_labels = [
                            if ep.headers.is_empty() {
                                "直接连接"
                            } else {
                                "API Key 密钥"
                            },
                            if guided.oauth_recommended {
                                "OAuth 浏览器登录（推荐）"
                            } else {
                                "OAuth 浏览器登录"
                            },
                        ];
                        if let Some(idx) = segmented_control(
                            ui,
                            p,
                            &auth_labels,
                            usize::from(guided.use_oauth),
                        ) {
                            guided.use_oauth = idx == 1;
                            self.error = None;
                        }

                        if guided.use_oauth {
                            tonal_section(ui, p).p(10.0).gap(4.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_primary,
                                    "添加服务后将立即打开浏览器完成 OAuth 2.1 授权登录，令牌经主密钥加密保存在本地 KeyPool。",
                                )
                                .w_fill();
                            });
                        } else {
                            for field in &ep.headers {
                                let console_url = resolve_header_console_url(
                                    &props.mcp_curated_meta,
                                    None,
                                    &preview.listing.name,
                                    &ep.host,
                                    field,
                                );
                                ui.column().w_fill().gap(6.0).children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .flex_wrap()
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
                                                    if field.required { "必填" } else { "选填" }
                                                ),
                                            )
                                            .font_weight(weight(600));
                                            if let Some(href) = console_url
                                                && ui.button("去官网获取密钥 ↗").ghost().clicked()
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
                    }

                    let active_cols: Vec<_> = if props.workspace_is_local {
                        props
                            .agent_columns
                            .iter()
                            .filter(|c| !c.stale_uninstalled)
                            .collect()
                    } else {
                        Vec::new()
                    };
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
                                if super::inspector::render_agent_toggle_chip(ui, p, &col.id, is_on)
                                    && !guided.selected_agents.remove(&col.id)
                                {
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
                                label(ui, type_scale::SUB, p.error, err).w_fill();
                            });
                    }
                });

            hairline_h(ui, p);
            ui.row()
                .w_fill()
                .px(20.0)
                .py(12.0)
                .justify_end()
                .gap(8.0)
                .children(|ui| {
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

        if drawer.outside_clicked || (!props.key_sheet_open && ui.take_key(Key::Escape)) {
            close_now = true;
        }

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
        if guided.use_oauth {
            let add_req = Request::McpAddManual(AddMcpServerRequest {
                plugin_id: Some(props.plugin_id.clone()),
                id: None,
                label: guided.preview.listing.title.clone(),
                url: ep.url.clone(),
                command: None,
                args: Vec::new(),
                env: Vec::new(),
                auth_headers: Vec::new(),
                agents: guided.selected_agents.iter().cloned().collect(),
                oauth: Some(McpOAuthAppInput {
                    enabled: true,
                    ..McpOAuthAppInput::default()
                }),
            });
            let name = guided.preview.listing.name.clone();
            self.dispatch_confirm(ui, props, name, add_req);
            return;
        }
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
            source: guided.preview.listing.source.clone().or_else(|| {
                props
                    .mcp_curated_meta
                    .find_source(&self.source_id)
                    .preview_hint
                    .clone()
            }),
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
