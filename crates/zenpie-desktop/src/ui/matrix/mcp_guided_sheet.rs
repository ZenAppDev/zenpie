use super::WorkbenchProps;
use super::mcp_directory::{McpActionOp, McpDirectoryState};
use crate::ui::components::{
    ContainerDynExt, hairline_h, label, modal_footer_bar, modal_header_bar, modal_window_sized,
    mono_text, scroll_column, segmented_control, tonal_section, weight,
};
use crate::ui::key_sheet::{sheet_cancel_save_ex, sheet_error_box};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use desktop_model::hub::Request;
use desktop_model::matrix::catalog::resolve_header_console_url;
use desktop_model::tokens::{Palette, type_scale};
use desktop_model::util::open_external_url;
use std::collections::{BTreeMap, BTreeSet};
use zenpie_api::{AddMcpServerRequest, McpOAuthAppInput, mcp_registry as mcp};

pub(super) fn render_agent_selection_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    agent_ids: impl IntoIterator<Item = impl AsRef<str>>,
    selected: &mut BTreeSet<String>,
) {
    let ids: Vec<String> = agent_ids
        .into_iter()
        .map(|s| s.as_ref().to_string())
        .collect();
    if ids.is_empty() {
        return;
    }
    hairline_h(ui, p);
    label(
        ui,
        type_scale::SUB,
        p.text_primary,
        "启用到哪些 AI 工具（不选则默认全部可用）",
    );
    ui.row().w_fill().flex_wrap().gap(6.0).show(|ui| {
        for id in ids {
            let on = selected.contains(&id);
            if super::inspector::render_agent_toggle_chip(ui, p, &id, on) && !selected.remove(&id) {
                selected.insert(id);
            }
        }
    });
}

impl McpDirectoryState {
    pub fn dispatch_confirm(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        busy_name: String,
        request: Request,
    ) {
        self.action_busy_name = Some(busy_name);
        self.error = None;
        match props.tx.hub(request) {
            Ok(stream) => self.action_stream = Some((McpActionOp::Confirm, stream)),
            Err(err) => {
                self.action_busy_name = None;
                self.error = Some(err);
            }
        }
    }

    pub fn render_guided_sheet(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let is_open = self.guided.is_some();
        let progress = modal_progress(ui, "mcp-guided-setup-drawer", is_open, props.reduce_motion);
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
        let (mut close_now, mut submit_now) = (false, false);
        let mut next_ep_idx = None;

        let modal = modal_window_sized(
            ui,
            p,
            540.0,
            620.0,
            progress,
            !props.key_sheet_open,
            |ui| {
                close_now |= modal_header_bar(ui, p, &title, None).clicked();
                let Some(guided) = self.guided.as_mut() else {
                    return;
                };
                let preview = &guided.preview;
                let has_ep = guided.endpoint_idx < preview.endpoints.len();

                scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, &preview.listing.description).w_fill();
                if preview.endpoints.len() > 1 {
                    ui.row().w_fill().flex_wrap().gap(6.0).show(|ui| {
                        for (idx, ep) in preview.endpoints.iter().enumerate() {
                            let btn = ui.button(&ep.host);
                            let clicked = if idx == guided.endpoint_idx { btn.primary().clicked() } else { btn.outline().clicked() };
                            if clicked && idx != guided.endpoint_idx {
                                next_ep_idx = Some(idx);
                            }
                        }
                    });
                }
                if let Some(ep) = preview.endpoints.get(guided.endpoint_idx) {
                    tonal_section(ui, p).p(10.0).gap(4.0).show(|ui| {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "即将授权连接的远程地址");
                        mono_text(ui, p.text_primary, &ep.url).w_fill().selectable();
                    });
                    let auth_labels = [
                        if ep.headers.is_empty() { "直接连接" } else { "API Key 密钥" },
                        if guided.oauth_recommended { "OAuth 浏览器登录（推荐）" } else { "OAuth 浏览器登录" },
                    ];
                    if let Some(idx) = segmented_control(ui, p, &auth_labels, usize::from(guided.use_oauth)) {
                        guided.use_oauth = idx == 1;
                        self.error = None;
                    }
                    if guided.use_oauth {
                        tonal_section(ui, p).p(10.0).gap(4.0).show(|ui| {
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
                            ui.column().w_fill().gap(6.0).show(|ui| {
                                ui.row().w_fill().items_center().justify_between().gap(8.0).show(|ui| {
                                    label(
                                        ui,
                                        type_scale::BODY,
                                        p.text_primary,
                                        format!("{}（{}）", field.name, if field.required { "必填" } else { "选填" }),
                                    )
                                    .font_weight(weight(600))
                                    .w_fill()
                                    .truncate();
                                    if let Some(href) = console_url && ui.button("去官网获取密钥 ↗").ghost().clicked() {
                                        open_external_url(&href);
                                    }
                                });
                                if !field.description.trim().is_empty() {
                                    label(ui, type_scale::SUB, p.text_secondary, &field.description).w_fill();
                                }
                                let val = guided.secret_values.entry(field.name.clone()).or_default();
                                ui.text_input(val).password().revealable().w_fill().placeholder(
                                    if field.required { "必填密钥（自动加密存储）" } else { "选填密钥（留空则免密钥连接）" },
                                );
                            });
                        }
                    }
                }
                if props.workspace_is_local {
                    render_agent_selection_section(
                        ui,
                        p,
                        props.agent_columns.iter().map(|c| c.id.as_str()),
                        &mut guided.selected_agents,
                    );
                }
                if let Some(err) = &self.error {
                    sheet_error_box(ui, p, err);
                }
            });

                modal_footer_bar(ui, p, |ui| {
                    let (c, s) = sheet_cancel_save_ex(
                        ui,
                        busy,
                        busy || !has_ep,
                        busy,
                        if busy {
                            "正在连接验证…"
                        } else {
                            "确认并添加"
                        },
                    );
                    close_now |= c;
                    submit_now |= s;
                });
            },
        );

        close_now |= modal.should_close();
        if let Some(idx) = next_ep_idx
            && let Some(guided) = &mut self.guided
            && let Some(ep) = guided.preview.endpoints.get(idx)
        {
            guided.endpoint_idx = idx;
            guided.secret_values = ep
                .headers
                .iter()
                .map(|f| (f.name.clone(), String::new()))
                .collect();
        }
        if close_now {
            self.guided = None;
        } else if submit_now {
            self.submit_guided_setup(ui, props);
        }
    }

    pub fn submit_guided_setup(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let Some(guided) = &self.guided else {
            return;
        };
        let Some(ep) = guided.preview.endpoints.get(guided.endpoint_idx) else {
            self.error = Some("当前服务没有可用的远程 HTTP 端点".into());
            return;
        };
        let name = guided.preview.listing.name.clone();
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
        self.dispatch_confirm(ui, props, name, confirm);
    }
}
