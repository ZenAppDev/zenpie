use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    ModalSize, c, label, modal_header_bar, modal_window, scroll_column, segmented_control,
    status_pill, tonal_section,
};
use crate::ui::hub_drawer::HubStream;
use crate::ui::motion::modal_progress;
use crate::ui::plugins::decl_action_form::{DeclActionFormState, find_action};
use cpui::Ui;
use desktop_model::hub::{Request, Response};
use desktop_model::matrix::Capability;
use desktop_model::matrix::paste::{
    ParsedMcpImportResponse, ParsedMcpServerItem, decode_mcp_import_response,
    decode_skill_import_response,
};
use desktop_model::pages::Status;
use desktop_model::session::Command;
use desktop_model::tokens::{Palette, type_scale};
use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;
use zenpie_api::json::{Map, Value, json};
use zenpie_api::{RepositorySkillsDto, SkillReviewDto};
use zenpie_decl::{ActionSpec, PluginUiDescribe};

pub const ACTION_PASTE_MCP: &str = "paste_mcp_import";
pub const ACTION_ADD_MCP: &str = "add_mcp_server";
pub const ACTION_PARSE_MCP: &str = "parse_mcp_import";
pub const ACTION_PASTE_SKILL: &str = "paste_skill_import";
pub const ACTION_IMPORT_SKILL_REPO: &str = "import_skill_repo";
pub const ACTION_PARSE_SKILL: &str = "parse_skill_import";

fn cap_actions(cap: Capability) -> (&'static str, &'static str) {
    match cap {
        Capability::Mcp => (ACTION_PASTE_MCP, ACTION_ADD_MCP),
        Capability::Skills => (ACTION_PASTE_SKILL, ACTION_IMPORT_SKILL_REPO),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImportMode {
    #[default]
    SmartPaste,
    ManualForm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PendingActionKind {
    ParseMcp,
    ParseSkill,
    Other,
}

pub struct MaskedSecretRow {
    pub item_index: usize,
    pub server_label: String,
    pub kind: String,
    pub name: String,
    pub secret: String,
    pub bearer: bool,
}

impl fmt::Debug for MaskedSecretRow {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MaskedSecretRow")
            .field("item_index", &self.item_index)
            .field("server_label", &self.server_label)
            .field("kind", &self.kind)
            .field("name", &self.name)
            .field("secret", &"<redacted>")
            .field("bearer", &self.bearer)
            .finish()
    }
}

pub enum SheetStep {
    Compose,
    SkillCandidates(Arc<RepositorySkillsDto>),
    SkillReview(Arc<SkillReviewDto>),
    Done(String),
}

pub struct PasteImportState {
    pub capability: Capability,
    pub plugin: String,
    pub agents: Vec<String>,
    pub mode: ImportMode,
    pub step: SheetStep,
    pub paste_form: DeclActionFormState,
    pub manual_form: DeclActionFormState,
    pub auto_parse_prefill: bool,
    pub scrubbed_notice: bool,
    pub parsed_mcp_items: Vec<ParsedMcpServerItem>,
    pub paste_secrets: Vec<MaskedSecretRow>,
    pub manual_secrets: Vec<MaskedSecretRow>,
    pub oauth_client_secret: String,
    pub oauth_launch_server: Option<zenpie_api::McpServerInfo>,
    pub selected_agents: BTreeSet<String>,
    pub active_file: String,
    pub busy: bool,
    pub error: Option<String>,
    pub pending_kind: PendingActionKind,
    pub stream: Option<HubStream>,
}

fn tone_banner(ui: &mut Ui<'_>, bg: u32, fg: u32, msg: &str) {
    ui.row().w_fill().p(10.0).rounded(8.0).bg(c(bg)).show(|ui| {
        label(ui, type_scale::SUB, fg, msg).w_fill();
    });
}

fn reload_notice(ui: &mut Ui<'_>, props: &WorkbenchProps, msg: &str, show_reload: bool) {
    tonal_section(ui, &props.palette)
        .p(14.0)
        .gap(8.0)
        .show(|ui| {
            label(ui, type_scale::SUB, props.palette.text_secondary, msg).w_fill();
            if show_reload && ui.button("重新加载").outline().clicked() {
                let _ = props
                    .tx
                    .send(Command::LoadPluginUi(props.plugin_id.clone()));
            }
        });
}

#[inline(never)]
fn render_secret_list(
    ui: &mut Ui<'_>,
    p: &Palette,
    rows: &mut Vec<MaskedSecretRow>,
    target_kind: Option<&str>,
    is_stdio: bool,
) {
    let is_manual = target_kind.is_some();
    let key_tag = if is_manual { "man-sec" } else { "paste-sec" };
    let mut remove_idx = None;
    for (idx, row) in rows.iter_mut().enumerate() {
        if target_kind.is_some_and(|k| row.kind != k) {
            continue;
        }
        ui.key((key_tag, idx), |ui| {
            tonal_section(ui, p).p(10.0).gap(6.0).show(|ui| {
                let mut hdr = ui.row().w_fill().items_center().gap(8.0);
                hdr = if is_manual {
                    hdr.flex_wrap()
                } else {
                    hdr.justify_between()
                };
                hdr.show(|ui| {
                    if is_manual {
                        let ph = if is_stdio {
                            "环境变量名，例如 API_KEY"
                        } else {
                            "请求头名称"
                        };
                        ui.column().w_fill().min_w(140.0).show(|ui| {
                            ui.text_input(&mut row.name).placeholder(ph).w_fill();
                        });
                        if !is_stdio {
                            ui.checkbox(&mut row.bearer, "Bearer");
                        }
                        if ui.button("移除").danger().clicked() {
                            remove_idx = Some(idx);
                        }
                    } else {
                        let kind = if row.kind == "env" {
                            "加密环境变量"
                        } else {
                            "加密请求头密钥"
                        };
                        let title = format!("{} · {kind}", row.server_label);
                        label(ui, type_scale::SUB, p.text_primary, title);
                        if ui.button("移除").danger().ghost().clicked() {
                            remove_idx = Some(idx);
                        }
                    }
                });
                if !is_manual {
                    ui.text_input(&mut row.name).w_fill();
                }
                let secret = ui
                    .text_input(&mut row.secret)
                    .password()
                    .revealable()
                    .w_fill();
                if is_manual {
                    let ph = if is_stdio {
                        "填写环境变量值（本地加密存储）"
                    } else {
                        "粘贴访问密钥（本地加密存储）"
                    };
                    secret.placeholder(ph);
                }
            });
        });
    }
    if let Some(idx) = remove_idx {
        rows.remove(idx);
    }
}

impl PasteImportState {
    pub fn new(
        capability: Capability,
        plugin: String,
        agents: Vec<String>,
        describe: Option<&PluginUiDescribe>,
        prefill: Option<String>,
    ) -> Self {
        let mut paste_init = Map::new();
        let has_prefill = prefill.as_deref().is_some_and(|s| !s.trim().is_empty());
        if let Some(raw) = prefill
            && !raw.trim().is_empty()
        {
            paste_init.insert("raw".into(), Value::String(raw));
        }
        let (paste_act, manual_act) = cap_actions(capability);
        let inputs_of = |act: &str| {
            describe
                .and_then(|d| find_action(d, act))
                .map(|a| a.inputs.as_slice())
                .unwrap_or(&[])
        };
        let mut paste_form =
            DeclActionFormState::from_inputs(inputs_of(paste_act), &paste_init, Map::new());
        if let Some(raw_val) = paste_init.get("raw").and_then(Value::as_str) {
            paste_form.text.insert("raw".into(), raw_val.to_string());
        }
        let manual_form =
            DeclActionFormState::from_inputs(inputs_of(manual_act), &Map::new(), Map::new());
        Self {
            capability,
            plugin,
            agents,
            mode: ImportMode::SmartPaste,
            step: SheetStep::Compose,
            paste_form,
            manual_form,
            auto_parse_prefill: has_prefill,
            scrubbed_notice: false,
            parsed_mcp_items: Vec::new(),
            paste_secrets: Vec::new(),
            manual_secrets: Vec::new(),
            oauth_client_secret: String::new(),
            oauth_launch_server: None,
            selected_agents: BTreeSet::new(),
            active_file: "SKILL.md".into(),
            busy: false,
            error: None,
            pending_kind: PendingActionKind::Other,
            stream: None,
        }
    }

    pub fn apply_parsed_mcp_import(&mut self, parsed: ParsedMcpImportResponse) {
        self.paste_secrets.clear();
        if parsed.had_inline_secrets && !parsed.scrubbed_text.is_empty() {
            self.paste_form
                .text
                .insert("raw".into(), parsed.scrubbed_text);
        }
        self.scrubbed_notice = parsed.had_inline_secrets;
        for (item_index, item) in parsed.servers.iter().enumerate() {
            for sec in item.secrets.iter().filter(|s| !s.value.is_empty()) {
                self.paste_secrets.push(MaskedSecretRow {
                    item_index,
                    server_label: item.label.clone(),
                    kind: sec.kind.clone(),
                    name: sec.name.clone(),
                    secret: sec.value.clone(),
                    bearer: sec.bearer,
                });
            }
        }
        self.parsed_mcp_items = parsed.servers;
    }

    pub fn send_hub(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps, request: Request) {
        self.send_hub_with_kind(ui, props, request, PendingActionKind::Other);
    }

    pub fn send_hub_with_kind(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        request: Request,
        kind: PendingActionKind,
    ) {
        self.busy = true;
        self.error = None;
        self.pending_kind = kind;
        match HubStream::send(&props.tx, request) {
            Ok(stream) => self.stream = Some(stream),
            Err(err) => {
                self.busy = false;
                self.pending_kind = PendingActionKind::Other;
                self.error = Some(err);
            }
        }
    }

    pub fn poll_stream(&mut self) -> Option<Request> {
        let stream = self.stream.take()?;
        let (events, disconnected) = stream.drain();
        let (mut finished, mut follow_up) = (false, None);
        for (done, res) in events {
            self.busy = !done;
            finished |= done;
            match res {
                Ok(Response::PluginUiAction(val)) => match self.pending_kind {
                    PendingActionKind::ParseMcp => match decode_mcp_import_response(&val) {
                        Ok(parsed) => self.apply_parsed_mcp_import(parsed),
                        Err(err) => self.error = Some(err),
                    },
                    PendingActionKind::ParseSkill => match decode_skill_import_response(&val) {
                        Ok(parsed) => {
                            follow_up = Some(Request::SkillsDiscover {
                                repository: parsed.repository,
                                skill: parsed.skill,
                            });
                        }
                        Err(err) => self.error = Some(err),
                    },
                    PendingActionKind::Other => {}
                },
                Ok(Response::SkillsCandidates(repo)) => {
                    self.step = SheetStep::SkillCandidates(Arc::new(repo));
                }
                Ok(Response::SkillsReview(review)) => {
                    self.active_file = "SKILL.md".into();
                    self.step = SheetStep::SkillReview(Arc::new(review));
                }
                Ok(Response::Added(msg)) => {
                    self.paste_secrets.clear();
                    self.manual_secrets.clear();
                    self.step = SheetStep::Done(msg);
                }
                Ok(Response::McpServerSaved(info)) => {
                    self.paste_secrets.clear();
                    self.manual_secrets.clear();
                    self.oauth_client_secret.clear();
                    if info
                        .oauth
                        .as_ref()
                        .is_some_and(|o| o.enabled && !o.signed_in)
                    {
                        self.oauth_launch_server = Some(info);
                    } else {
                        self.step = SheetStep::Done(format!("已保存 MCPs「{}」", info.label));
                    }
                }
                Ok(_) => {}
                Err(err) => self.error = Some(err),
            }
        }
        if !finished && !disconnected {
            self.stream = Some(stream);
        } else {
            self.pending_kind = PendingActionKind::Other;
            if disconnected && !finished {
                self.busy = false;
                self.error = Some("本地服务连接已断开，请稍后重试".into());
            }
        }
        follow_up
    }

    pub fn invoke_paste_parse(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        action_spec: &ActionSpec,
    ) {
        let values = match self.paste_form.build_values(&action_spec.inputs) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        let (action_name, kind) = match self.capability {
            Capability::Mcp => (ACTION_PARSE_MCP, PendingActionKind::ParseMcp),
            Capability::Skills => (ACTION_PARSE_SKILL, PendingActionKind::ParseSkill),
        };
        let call = json!({ "action": action_name, "input": Value::Object(values) });
        let req = Request::PluginUiAction {
            plugin_id: self.plugin.clone(),
            module: "default".into(),
            call,
        };
        self.send_hub_with_kind(ui, props, req, kind);
    }

    pub fn render_agent_pills(&mut self, ui: &mut Ui<'_>, p: &Palette) {
        if self.agents.is_empty() {
            return;
        }
        ui.column().w_fill().gap(6.0).show(|ui| {
            let title = "启用到哪些 AI 工具（不选则默认全部可用）";
            label(ui, type_scale::SUB, p.text_primary, title);
            ui.row().w_fill().flex_wrap().gap(6.0).show(|ui| {
                for agent in &self.agents {
                    let on = self.selected_agents.contains(agent);
                    if super::inspector::render_agent_toggle_chip(ui, p, agent, on)
                        && !self.selected_agents.remove(agent)
                    {
                        self.selected_agents.insert(agent.clone());
                    }
                }
            });
        });
    }

    pub fn render_compose(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        jump_existing: &mut Option<String>,
        trigger_parse: &mut bool,
        trigger_import_parsed: &mut bool,
        trigger_manual_submit: &mut bool,
    ) {
        let p = &props.palette;
        let Some(describe) = props.plugin_ui.as_ref() else {
            let msg = if props.plugin_ui_loading {
                "正在加载核心插件声明式表单定义…".into()
            } else if let Some(err) = &props.plugin_ui_error {
                format!("加载插件表单定义失败：{err}")
            } else {
                format!(
                    "核心插件「{}」尚未就绪，请先确认已安装并启用。",
                    props.plugin_id
                )
            };
            reload_notice(ui, props, &msg, !props.plugin_ui_loading);
            return;
        };

        let is_mcp = self.capability == Capability::Mcp;
        let (paste_act, manual_act) = cap_actions(self.capability);
        let (paste_spec, manual_spec) = (
            find_action(describe, paste_act),
            find_action(describe, manual_act),
        );
        if paste_spec.is_none() && manual_spec.is_none() {
            let msg = "当前版本插件未声明导入动作，请在「插件管理」更新该核心插件。";
            reload_notice(ui, props, msg, true);
            return;
        }
        if let (Some(ps), Some(ms)) = (paste_spec, manual_spec) {
            let labels = [ps.label.as_str(), ms.label.as_str()];
            let cur = usize::from(self.mode == ImportMode::ManualForm);
            if let Some(idx) = segmented_control(ui, p, &labels, cur) {
                self.mode = if idx == 1 {
                    ImportMode::ManualForm
                } else {
                    ImportMode::SmartPaste
                };
                self.error = None;
            }
        } else {
            self.mode = if paste_spec.is_none() {
                ImportMode::ManualForm
            } else {
                ImportMode::SmartPaste
            };
        }

        if self.mode == ImportMode::ManualForm
            && let Some(spec) = manual_spec
        {
            self.manual_form
                .render(ui, p, "paste-manual", &spec.inputs, self.busy);
            let mut blocked = false;
            if is_mcp {
                let is_stdio =
                    self.manual_form.select.get("transport").map(String::as_str) == Some("stdio");
                if !props.workspace_is_local && is_stdio {
                    blocked = true;
                    let msg = "远程服务器工作区不支持添加本地命令行（stdio）MCP。请将连接方式切回 HTTP / SSE 远程地址，或切回本机工作区后再添加。";
                    tone_banner(ui, p.warn_soft, p.warn, msg);
                }
                let auth_mode = self
                    .manual_form
                    .select
                    .get("auth_mode")
                    .map(String::as_str)
                    .unwrap_or("headers");
                if !blocked && !is_stdio && auth_mode == "oauth" {
                    super::mcp_oauth_sheet::render_manual_oauth_secret_input(
                        ui,
                        p,
                        &mut self.oauth_client_secret,
                        self.busy,
                    );
                } else if !blocked && (is_stdio || auth_mode != "none") {
                    let target_kind = if is_stdio { "env" } else { "header" };
                    let heading = if is_stdio {
                        "环境变量（选填，值加密保存）"
                    } else {
                        "访问密钥 / 请求头（选填）"
                    };
                    let presets: &[(&str, &str, &str, bool)] = if is_stdio {
                        &[("+ 环境变量", "env", "API_KEY", false)]
                    } else {
                        &[
                            ("+ Bearer 密钥", "header", "authorization", true),
                            ("+ 自定义请求头", "header", "X-API-Key", false),
                        ]
                    };
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, heading);
                            ui.row().flex_wrap().gap(6.0).show(|ui| {
                                for &(btn_lbl, kind, name, bearer) in presets {
                                    if ui.button(btn_lbl).outline().clicked() {
                                        self.manual_secrets.push(MaskedSecretRow {
                                            item_index: 0,
                                            server_label: String::new(),
                                            kind: kind.into(),
                                            name: name.into(),
                                            secret: String::new(),
                                            bearer,
                                        });
                                    }
                                }
                            });
                        });
                    render_secret_list(
                        ui,
                        p,
                        &mut self.manual_secrets,
                        Some(target_kind),
                        is_stdio,
                    );
                }
            }
            self.render_agent_pills(ui, p);
            let submit_lbl = if is_mcp {
                "添加服务"
            } else {
                "查找并安全审阅技能"
            };
            ui.row().w_fill().pt(4.0).justify_end().show(|ui| {
                if ui
                    .button(submit_lbl)
                    .primary()
                    .disabled(self.busy || blocked)
                    .clicked()
                {
                    *trigger_manual_submit = true;
                }
            });
            return;
        }

        if let Some(spec) = paste_spec {
            self.paste_form
                .render(ui, p, "paste-smart", &spec.inputs, self.busy);
            if self.auto_parse_prefill && !self.busy {
                self.auto_parse_prefill = false;
                *trigger_parse = true;
            }
            if is_mcp && self.scrubbed_notice {
                let msg = "已自动将文本中的密钥拆分到下方加密输入框";
                ui.row().show(|ui| status_pill(ui, p, Status::Ok, msg));
            }
            if is_mcp && !self.parsed_mcp_items.is_empty() {
                self.render_parsed_mcp_preview(ui, props, jump_existing);
            }
            if is_mcp {
                render_secret_list(ui, p, &mut self.paste_secrets, None, false);
            }
            self.render_agent_pills(ui, p);
            ui.row().w_fill().pt(4.0).justify_end().gap(8.0).show(|ui| {
                if is_mcp && !self.parsed_mcp_items.is_empty() {
                    if ui
                        .button("重新解析")
                        .outline()
                        .disabled(self.busy)
                        .clicked()
                    {
                        *trigger_parse = true;
                    }
                    let lbl = format!("导入 {} 个 MCPs", self.parsed_mcp_items.len());
                    if ui.button(lbl).primary().disabled(self.busy).clicked() {
                        *trigger_import_parsed = true;
                    }
                } else {
                    let cta = if is_mcp {
                        "解析配置"
                    } else {
                        "解析并查找技能"
                    };
                    if ui.button(cta).primary().disabled(self.busy).clicked() {
                        *trigger_parse = true;
                    }
                }
            });
        }
    }
}

impl MatrixWorkbenchState {
    pub fn render_paste_import_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        _effects: &mut Vec<MatrixSideEffect>,
    ) {
        let is_open = self.paste_sheet.is_some();
        let progress = modal_progress(
            ui,
            "matrix-paste-import-drawer",
            is_open,
            props.reduce_motion,
        );
        if !is_open || progress <= 0.0 {
            return;
        }
        let (mut follow_up_req, mut oauth_launch) = (None, None);
        if let Some(sheet) = &mut self.paste_sheet {
            follow_up_req = sheet.poll_stream();
            oauth_launch = sheet.oauth_launch_server.take();
        }
        if let Some(srv) = oauth_launch {
            self.paste_sheet = None;
            self.jump_to_assigned_entry(ui, Capability::Mcp, srv.id.clone());
            self.open_mcp_oauth_sheet(srv);
            return;
        }
        if let Some(req) = follow_up_req
            && let Some(sheet) = &mut self.paste_sheet
        {
            sheet.send_hub(ui, props, req);
        }

        let p = &props.palette;
        let (mut close_now, mut jump_existing, mut pending_hub_req) = (false, None, None);
        let (mut trigger_parse, mut trigger_import, mut trigger_manual) = (false, false, false);

        let modal = modal_window(
            ui,
            p,
            ModalSize::Standard,
            progress,
            !props.key_sheet_open,
            |ui| {
                if modal_header_bar(ui, p, "手动添加 / 粘贴导入", None).clicked() {
                    close_now = true;
                }
                let Some(sheet) = self.paste_sheet.as_mut() else {
                    return;
                };
                scroll_column(ui).px(20.0).py(16.0).gap(10.0).show(|ui| {
                    if sheet.busy {
                        ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                            ui.spinner().size(13.0);
                            label(ui, type_scale::SUB, p.text_secondary, "正在调用插件处理…");
                        });
                    }
                    if let Some(err) = &sheet.error {
                        tone_banner(ui, p.error_soft, p.error, err);
                    }
                    let step = match &sheet.step {
                        SheetStep::Compose => SheetStep::Compose,
                        SheetStep::SkillCandidates(r) => SheetStep::SkillCandidates(r.clone()),
                        SheetStep::SkillReview(r) => SheetStep::SkillReview(r.clone()),
                        SheetStep::Done(m) => SheetStep::Done(m.clone()),
                    };
                    match step {
                        SheetStep::Compose => sheet.render_compose(
                            ui,
                            props,
                            &mut jump_existing,
                            &mut trigger_parse,
                            &mut trigger_import,
                            &mut trigger_manual,
                        ),
                        SheetStep::SkillCandidates(repo) => {
                            pending_hub_req = sheet.render_skill_candidates(ui, p, &repo);
                        }
                        SheetStep::SkillReview(rev) => {
                            pending_hub_req = sheet.render_skill_review(ui, p, &rev);
                        }
                        SheetStep::Done(msg) => {
                            ui.column().w_fill().gap(12.0).show(|ui| {
                                ui.row()
                                    .show(|ui| status_pill(ui, p, Status::Ok, "导入完成"));
                                label(ui, type_scale::BODY, p.text_primary, &msg).w_fill();
                                ui.row().w_fill().justify_end().show(|ui| {
                                    if ui.button("完成").primary().clicked() {
                                        close_now = true;
                                    }
                                });
                            });
                        }
                    }
                });
            },
        );

        if modal.should_close() {
            close_now = true;
        }
        if let Some(existing_id) = jump_existing {
            self.jump_to_assigned_entry(ui, props.capability, existing_id);
            return;
        }
        if close_now {
            self.paste_sheet = None;
            return;
        }
        if let Some(sheet) = &mut self.paste_sheet {
            let (paste_act, manual_act) = cap_actions(sheet.capability);
            let spec_for = |act: &str| props.plugin_ui.as_ref().and_then(|d| find_action(d, act));
            if let Some(req) = pending_hub_req {
                sheet.send_hub(ui, props, req);
            } else if trigger_parse && let Some(spec) = spec_for(paste_act) {
                sheet.invoke_paste_parse(ui, props, spec);
            } else if trigger_import {
                sheet.submit_parsed_mcp_items(ui, props);
            } else if trigger_manual && let Some(spec) = spec_for(manual_act) {
                sheet.submit_manual_form(ui, props, spec);
            }
        }
    }
}
