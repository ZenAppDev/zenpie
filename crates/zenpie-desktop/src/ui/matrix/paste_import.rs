//! `520px` 通用插件驱动的「手动添加 / 粘贴导入」页内浮动抽屉（`ui/matrix/paste_import.rs`）。
//!
//! - 完全由活跃核心插件（`mcp-hub` / `skills-hub`）的 `zenpie-decl 1.1` `PluginUiDescribe` 驱动：
//!   - MCPs：`paste_mcp_import` + `add_mcp_server` 表单，`parse_mcp_import` + `prepare_mcp_server` 动作；
//!   - 技能库：`paste_skill_import` + `import_skill_repo` 表单，`parse_skill_import` 动作；
//! - 桌面端零硬编码协议或格式解析逻辑；明文密钥与环境变量值在插件剥离后立即转入掩码输入框
//!   （`.password().revealable()`），并以 `enc:v1:` 加密保存至网关 KeyPool（ADR-0022）；
//! - 技能审阅步骤渲染位于 `ui/matrix/paste_skill_steps.rs`。

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use cpui::{Key, Ui};
use serde_json::{Map, Value, json};
use zenpie_agent::skills_discovery as skills;
use zenpie_api::{AddMcpServerRequest, McpAuthHeaderInput, McpEnvInput};
use zenpie_decl::{ActionSpec, PluginUiDescribe};

use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::hub::{PreparedMcpSecret, Request, Response, find_installed_mcp_server};
use crate::matrix::Capability;
use crate::matrix::paste::{
    ParsedMcpImportResponse, ParsedMcpServerItem, decode_mcp_import_response,
    decode_skill_import_response,
};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    c, drawer_header_bar, floating_page_drawer, label, scroll_column, segmented_control,
    status_pill, tonal_section,
};
use crate::ui::hub_drawer::HubStream;
use crate::ui::motion::motion_for;
use crate::ui::plugins::decl_action_form::{DeclActionFormState, find_action};

const ACTION_PASTE_MCP: &str = "paste_mcp_import";
const ACTION_ADD_MCP: &str = "add_mcp_server";
const ACTION_PARSE_MCP: &str = "parse_mcp_import";
const ACTION_PASTE_SKILL: &str = "paste_skill_import";
const ACTION_IMPORT_SKILL_REPO: &str = "import_skill_repo";
const ACTION_PARSE_SKILL: &str = "parse_skill_import";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) enum ImportMode {
    #[default]
    SmartPaste,
    ManualForm,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PendingActionKind {
    ParseMcp,
    ParseSkill,
    Other,
}

pub(super) struct MaskedSecretRow {
    pub(super) item_index: usize,
    pub(super) server_label: String,
    /// `"header"` or `"env"`.
    pub(super) kind: String,
    pub(super) name: String,
    pub(super) secret: String,
    pub(super) bearer: bool,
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

pub(super) enum SheetStep {
    Compose,
    SkillCandidates(Arc<skills::RepositorySkills>),
    SkillReview(Arc<skills::Review>),
    Done(String),
}

pub(super) struct PasteImportState {
    pub(super) capability: Capability,
    pub(super) plugin: String,
    agents: Vec<String>,
    pub(super) mode: ImportMode,
    pub(super) step: SheetStep,
    pub(super) paste_form: DeclActionFormState,
    pub(super) manual_form: DeclActionFormState,
    auto_parse_prefill: bool,
    pub(super) scrubbed_notice: bool,
    pub(super) parsed_mcp_items: Vec<ParsedMcpServerItem>,
    pub(super) paste_secrets: Vec<MaskedSecretRow>,
    pub(super) manual_secrets: Vec<MaskedSecretRow>,
    pub(super) oauth_client_secret: String,
    pub(super) oauth_launch_server: Option<zenpie_api::McpServerInfo>,
    pub(super) selected_agents: BTreeSet<String>,
    pub(super) active_file: String,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    pending_kind: PendingActionKind,
    stream: Option<HubStream>,
}

impl PasteImportState {
    pub(super) fn new(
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

        let paste_inputs = describe
            .and_then(|d| {
                find_action(
                    d,
                    match capability {
                        Capability::Mcp => ACTION_PASTE_MCP,
                        Capability::Skills => ACTION_PASTE_SKILL,
                    },
                )
            })
            .map(|a| a.inputs.as_slice())
            .unwrap_or(&[]);
        let manual_inputs = describe
            .and_then(|d| {
                find_action(
                    d,
                    match capability {
                        Capability::Mcp => ACTION_ADD_MCP,
                        Capability::Skills => ACTION_IMPORT_SKILL_REPO,
                    },
                )
            })
            .map(|a| a.inputs.as_slice())
            .unwrap_or(&[]);

        let mut paste_form =
            DeclActionFormState::from_inputs(paste_inputs, &paste_init, Map::new());
        if let Some(raw_val) = paste_init.get("raw").and_then(Value::as_str) {
            paste_form.text.insert("raw".into(), raw_val.to_string());
        }
        let manual_form = DeclActionFormState::from_inputs(manual_inputs, &Map::new(), Map::new());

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

    /// Apply decoded `parse_mcp_import` plugin response into scrubbed form + masked secret rows.
    pub(super) fn apply_parsed_mcp_import(&mut self, parsed: ParsedMcpImportResponse) {
        self.paste_secrets.clear();
        if parsed.had_inline_secrets && !parsed.scrubbed_text.is_empty() {
            self.paste_form
                .text
                .insert("raw".into(), parsed.scrubbed_text);
            self.scrubbed_notice = true;
        } else {
            self.scrubbed_notice = parsed.had_inline_secrets;
        }
        for (item_index, item) in parsed.servers.iter().enumerate() {
            for sec in &item.secrets {
                if sec.value.is_empty() {
                    continue;
                }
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

    pub(super) fn send_hub(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps, request: Request) {
        self.send_hub_with_kind(ui, props, request, PendingActionKind::Other);
    }

    fn send_hub_with_kind(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        request: Request,
        kind: PendingActionKind,
    ) {
        self.busy = true;
        self.error = None;
        self.pending_kind = kind;
        match HubStream::send(&props.tx, ui.waker(), request) {
            Ok(stream) => self.stream = Some(stream),
            Err(err) => {
                self.busy = false;
                self.pending_kind = PendingActionKind::Other;
                self.error = Some(err);
            }
        }
    }

    fn poll_stream(&mut self) -> Option<Request> {
        let stream = self.stream.take()?;
        let (events, disconnected) = stream.drain();
        let mut finished = false;
        let mut follow_up: Option<Request> = None;
        for (done, res) in events {
            self.busy = !done;
            if done {
                finished = true;
            }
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
                    self.step = SheetStep::SkillCandidates(repo);
                }
                Ok(Response::SkillsReview(review)) => {
                    self.active_file = "SKILL.md".into();
                    self.step = SheetStep::SkillReview(review);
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

    fn invoke_paste_parse(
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
        self.send_hub_with_kind(
            ui,
            props,
            Request::PluginUiAction {
                plugin_id: self.plugin.clone(),
                module: "default".into(),
                call: json!({
                    "action": action_name,
                    "input": Value::Object(values),
                }),
            },
            kind,
        );
    }

    fn submit_parsed_mcp_items(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let agents: Vec<String> = self.selected_agents.iter().cloned().collect();
        let mut requests = Vec::new();
        let mut skipped = Vec::new();

        for (item_index, item) in self.parsed_mcp_items.iter().enumerate() {
            if let Some(dup) = find_installed_mcp_server(
                &props.mcp_servers,
                item.id_opt(),
                (!item.url.is_empty()).then_some(item.url.as_str()),
                None,
                None,
            ) {
                skipped.push(dup.label.clone());
                continue;
            }
            let mut auth_headers = Vec::new();
            let mut env = Vec::new();
            for row in self
                .paste_secrets
                .iter()
                .filter(|r| r.item_index == item_index)
            {
                let name = row.name.trim().to_string();
                let is_env = row.kind == "env";
                let secret = if is_env {
                    row.secret.clone()
                } else {
                    row.secret.trim().to_string()
                };
                if name.is_empty() && secret.is_empty() {
                    continue;
                }
                if name.is_empty() || secret.is_empty() {
                    self.error = Some(format!("{} 存在未填写完整的密钥或环境变量行", item.label));
                    return;
                }
                if is_env {
                    env.push(McpEnvInput {
                        name: name.clone(),
                        pool: None,
                        secret: Some(secret),
                        label: Some(name),
                    });
                } else {
                    auth_headers.push(McpAuthHeaderInput {
                        name: name.clone(),
                        bearer: row.bearer,
                        pool: None,
                        secret: Some(secret),
                        label: Some(name),
                    });
                }
            }
            requests.push(AddMcpServerRequest {
                plugin_id: Some(self.plugin.clone()),
                id: item.id_opt().map(str::to_string),
                label: item.label.clone(),
                url: item.url.clone(),
                command: item.command_opt().map(str::to_string),
                args: item.args.clone(),
                env,
                auth_headers,
                agents: agents.clone(),
                oauth: None,
            });
        }

        if requests.is_empty() {
            self.error = Some(format!(
                "识别到的服务均已添加过（{}），可直接在矩阵列表中管理。",
                skipped.join("、")
            ));
            return;
        }
        if requests.len() == 1 {
            self.send_hub(ui, props, Request::McpAddManual(requests.remove(0)));
        } else {
            self.send_hub(ui, props, Request::McpImportBatch(requests));
        }
    }

    fn submit_manual_form(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        action_spec: &ActionSpec,
    ) {
        let values = match self.manual_form.build_values(&action_spec.inputs) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };

        match self.capability {
            Capability::Skills => {
                let repository = values
                    .get("repository")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let skill = values
                    .get("skill")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                self.send_hub(ui, props, Request::SkillsDiscover { repository, skill });
            }
            Capability::Mcp => {
                let transport = values
                    .get("transport")
                    .and_then(Value::as_str)
                    .unwrap_or("http");
                let auth_mode = values
                    .get("auth_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("headers");
                let target_kind = if transport == "stdio" {
                    "env"
                } else {
                    "header"
                };
                let mut secrets = Vec::new();
                if transport != "stdio" && auth_mode == "oauth" {
                    let cs = self.oauth_client_secret.trim();
                    if !cs.is_empty() {
                        secrets.push(PreparedMcpSecret {
                            kind: "oauth_client_secret".into(),
                            name: "oauth_client_secret".into(),
                            bearer: false,
                            secret: Some(cs.to_string()),
                            existing_pool: None,
                            has_existing_secret: false,
                        });
                    }
                } else if transport == "stdio" || auth_mode != "none" {
                    for row in self.manual_secrets.iter().filter(|r| r.kind == target_kind) {
                        let name = row.name.trim().to_string();
                        let secret = if target_kind == "env" {
                            row.secret.clone()
                        } else {
                            row.secret.trim().to_string()
                        };
                        if name.is_empty() || secret.is_empty() {
                            self.error = Some("请补全名称与密钥/环境变量值，或移除空白行".into());
                            return;
                        }
                        secrets.push(PreparedMcpSecret {
                            kind: target_kind.to_string(),
                            name,
                            bearer: row.bearer,
                            secret: Some(secret),
                            existing_pool: None,
                            has_existing_secret: false,
                        });
                    }
                }
                self.send_hub(
                    ui,
                    props,
                    Request::McpPrepareAndAdd {
                        plugin_id: self.plugin.clone(),
                        values,
                        secrets,
                        agents: self.selected_agents.iter().cloned().collect(),
                    },
                );
            }
        }
    }

    fn render_agent_pills(&mut self, ui: &mut Ui<'_>, p: &Palette) {
        if self.agents.is_empty() {
            return;
        }
        ui.column().w_fill().gap(6.0).children(|ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_primary,
                "启用到哪些 AI 工具（不选则默认全部可用）",
            );
            ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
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

    fn render_compose(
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
            tonal_section(ui, p).p(14.0).gap(8.0).children(|ui| {
                let msg = if props.plugin_ui_loading {
                    "正在加载核心插件声明式表单定义…".to_string()
                } else if let Some(err) = &props.plugin_ui_error {
                    format!("加载插件表单定义失败：{err}")
                } else {
                    format!(
                        "核心插件「{}」尚未就绪，请先确认已安装并启用。",
                        props.plugin_id
                    )
                };
                label(ui, type_scale::SUB, p.text_secondary, msg).w_fill();
                if !props.plugin_ui_loading && ui.button("重新加载").outline().clicked() {
                    let _ = props
                        .tx
                        .send(Command::LoadPluginUi(props.plugin_id.clone()));
                }
            });
            return;
        };

        let is_mcp = self.capability == Capability::Mcp;
        let paste_spec = find_action(
            describe,
            if is_mcp {
                ACTION_PASTE_MCP
            } else {
                ACTION_PASTE_SKILL
            },
        );
        let manual_spec = find_action(
            describe,
            if is_mcp {
                ACTION_ADD_MCP
            } else {
                ACTION_IMPORT_SKILL_REPO
            },
        );

        if paste_spec.is_none() && manual_spec.is_none() {
            tonal_section(ui, p).p(14.0).gap(8.0).children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "当前版本插件未声明导入动作，请在「插件管理」更新该核心插件。",
                )
                .w_fill();
                if ui.button("重新加载").outline().clicked() {
                    let _ = props
                        .tx
                        .send(Command::LoadPluginUi(props.plugin_id.clone()));
                }
            });
            return;
        }

        if let (Some(ps), Some(ms)) = (paste_spec, manual_spec) {
            let labels = [ps.label.as_str(), ms.label.as_str()];
            if let Some(idx) = segmented_control(
                ui,
                p,
                &labels,
                usize::from(self.mode == ImportMode::ManualForm),
            ) {
                self.mode = if idx == 1 {
                    ImportMode::ManualForm
                } else {
                    ImportMode::SmartPaste
                };
                self.error = None;
            }
        } else if paste_spec.is_none() {
            self.mode = ImportMode::ManualForm;
        } else {
            self.mode = ImportMode::SmartPaste;
        }

        if self.mode == ImportMode::ManualForm
            && let Some(spec) = manual_spec
        {
            self.manual_form
                .render(ui, p, "paste-manual", &spec.inputs, self.busy);

            if is_mcp {
                let is_stdio =
                    self.manual_form.select.get("transport").map(String::as_str) == Some("stdio");
                let auth_mode = self
                    .manual_form
                    .select
                    .get("auth_mode")
                    .map(String::as_str)
                    .unwrap_or("headers");
                if !is_stdio && auth_mode == "oauth" {
                    super::mcp_oauth_sheet::render_manual_oauth_secret_input(
                        ui,
                        p,
                        &mut self.oauth_client_secret,
                        self.busy,
                    );
                } else if is_stdio || auth_mode != "none" {
                    let target_kind = if is_stdio { "env" } else { "header" };
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                if is_stdio {
                                    "环境变量（选填，值加密保存）"
                                } else {
                                    "访问密钥 / 请求头（选填）"
                                },
                            );
                            ui.row().flex_wrap().gap(6.0).children(|ui| {
                                if is_stdio {
                                    if ui.button("+ 环境变量").outline().clicked() {
                                        self.manual_secrets.push(MaskedSecretRow {
                                            item_index: 0,
                                            server_label: String::new(),
                                            kind: "env".into(),
                                            name: "API_KEY".into(),
                                            secret: String::new(),
                                            bearer: false,
                                        });
                                    }
                                } else {
                                    if ui.button("+ Bearer 密钥").outline().clicked() {
                                        self.manual_secrets.push(MaskedSecretRow {
                                            item_index: 0,
                                            server_label: String::new(),
                                            kind: "header".into(),
                                            name: "authorization".into(),
                                            secret: String::new(),
                                            bearer: true,
                                        });
                                    }
                                    if ui.button("+ 自定义请求头").outline().clicked() {
                                        self.manual_secrets.push(MaskedSecretRow {
                                            item_index: 0,
                                            server_label: String::new(),
                                            kind: "header".into(),
                                            name: "X-API-Key".into(),
                                            secret: String::new(),
                                            bearer: false,
                                        });
                                    }
                                }
                            });
                        });

                    let mut remove_idx = None;
                    for (idx, row) in self.manual_secrets.iter_mut().enumerate() {
                        if row.kind != target_kind {
                            continue;
                        }
                        ui.key(("man-sec", idx), |ui| {
                            tonal_section(ui, p).p(10.0).gap(6.0).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(8.0)
                                    .children(|ui| {
                                        ui.column().w_fill().min_w(140.0).children(|ui| {
                                            ui.text_input(&mut row.name)
                                                .placeholder(if is_stdio {
                                                    "环境变量名，例如 API_KEY"
                                                } else {
                                                    "请求头名称"
                                                })
                                                .w_fill();
                                        });
                                        if !is_stdio {
                                            ui.checkbox(&mut row.bearer, "Bearer");
                                        }
                                        if ui.button("移除").danger().clicked() {
                                            remove_idx = Some(idx);
                                        }
                                    });
                                ui.text_input(&mut row.secret)
                                    .password()
                                    .revealable()
                                    .placeholder(if is_stdio {
                                        "填写环境变量值（本地加密存储）"
                                    } else {
                                        "粘贴访问密钥（本地加密存储）"
                                    });
                            });
                        });
                    }
                    if let Some(idx) = remove_idx {
                        self.manual_secrets.remove(idx);
                    }
                }
            }

            self.render_agent_pills(ui, p);

            let submit_lbl = if is_mcp {
                "添加服务"
            } else {
                "查找并安全审阅技能"
            };
            ui.row().w_fill().pt(4.0).justify_end().children(|ui| {
                if ui
                    .button(submit_lbl)
                    .primary()
                    .disabled(self.busy)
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
                ui.row().children(|ui| {
                    status_pill(ui, p, Status::Ok, "已由插件将明文密钥剥离至下方加密输入框");
                });
            }

            if is_mcp && !self.parsed_mcp_items.is_empty() {
                tonal_section(ui, p).p(12.0).gap(6.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        format!("识别到 {} 个 MCPs：", self.parsed_mcp_items.len()),
                    );
                    for item in &self.parsed_mcp_items {
                        let dup = find_installed_mcp_server(
                            &props.mcp_servers,
                            item.id_opt(),
                            (!item.url.is_empty()).then_some(item.url.as_str()),
                            None,
                            None,
                        );
                        let endpoint = item.endpoint();
                        let line = match dup {
                            Some(ex) => {
                                format!("· {} ({}) — 已添加（{}）", item.label, endpoint, ex.id)
                            }
                            None => format!("· {} ({})", item.label, endpoint),
                        };
                        ui.row()
                            .w_fill()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                ui.column().w_fill().min_w(180.0).children(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, &line).w_fill();
                                });
                                if let Some(ex) = dup
                                    && ui.button("去管理").outline().clicked()
                                {
                                    *jump_existing = Some(ex.id.clone());
                                }
                            });
                    }
                });
            }

            if is_mcp {
                let mut remove_idx = None;
                for (idx, row) in self.paste_secrets.iter_mut().enumerate() {
                    ui.key(("paste-sec", idx), |ui| {
                        tonal_section(ui, p).p(10.0).gap(6.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_primary,
                                        format!(
                                            "{} · {}",
                                            row.server_label,
                                            if row.kind == "env" {
                                                "加密环境变量"
                                            } else {
                                                "加密请求头密钥"
                                            }
                                        ),
                                    );
                                    if ui.button("移除").danger().ghost().clicked() {
                                        remove_idx = Some(idx);
                                    }
                                });
                            ui.text_input(&mut row.name);
                            ui.text_input(&mut row.secret).password().revealable();
                        });
                    });
                }
                if let Some(idx) = remove_idx {
                    self.paste_secrets.remove(idx);
                }
            }

            self.render_agent_pills(ui, p);

            ui.row()
                .w_fill()
                .pt(4.0)
                .justify_end()
                .gap(8.0)
                .children(|ui| {
                    if is_mcp && !self.parsed_mcp_items.is_empty() {
                        if ui
                            .button("重新解析")
                            .outline()
                            .disabled(self.busy)
                            .clicked()
                        {
                            *trigger_parse = true;
                        }
                        if ui
                            .button(format!("导入 {} 个 MCPs", self.parsed_mcp_items.len()))
                            .primary()
                            .disabled(self.busy)
                            .clicked()
                        {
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
    pub(super) fn render_paste_import_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        _effects: &mut Vec<MatrixSideEffect>,
    ) {
        let is_open = self.paste_sheet.is_some();
        let progress = ui.animate_with(
            "matrix-paste-import-drawer",
            if is_open { 1.0 } else { 0.0 },
            motion_for(props.reduce_motion, 0.18),
        );
        if !is_open || progress <= 0.0 {
            return;
        }

        let mut follow_up_req: Option<Request> = None;
        let mut oauth_launch: Option<zenpie_api::McpServerInfo> = None;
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
        let slide_offset = 24.0 * (1.0 - progress);
        let mut close_now = false;
        let mut jump_existing: Option<String> = None;
        let mut trigger_parse = false;
        let mut trigger_import_parsed = false;
        let mut trigger_manual_submit = false;
        let mut pending_hub_req: Option<Request> = None;

        let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
            if drawer_header_bar(ui, p, "手动添加 / 粘贴导入", None).clicked() {
                close_now = true;
            }
            let Some(sheet) = self.paste_sheet.as_mut() else {
                return;
            };
            scroll_column(ui)
                .px(20.0)
                .py(16.0)
                .gap(10.0)
                .children(|ui| {
                    if sheet.busy {
                        label(ui, type_scale::SUB, p.text_secondary, "正在调用插件处理…");
                    }
                    if let Some(err) = &sheet.error {
                        ui.row()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c(p.error_soft))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.error, err).w_fill();
                            });
                    }

                    let step_kind = match &sheet.step {
                        SheetStep::Compose => 0,
                        SheetStep::SkillCandidates(_) => 1,
                        SheetStep::SkillReview(_) => 2,
                        SheetStep::Done(_) => 3,
                    };
                    match step_kind {
                        0 => {
                            sheet.render_compose(
                                ui,
                                props,
                                &mut jump_existing,
                                &mut trigger_parse,
                                &mut trigger_import_parsed,
                                &mut trigger_manual_submit,
                            );
                        }
                        1 => {
                            if let SheetStep::SkillCandidates(repo) = &sheet.step {
                                let repo_arc = repo.clone();
                                if let Some(req) = sheet.render_skill_candidates(ui, p, &repo_arc) {
                                    pending_hub_req = Some(req);
                                }
                            }
                        }
                        2 => {
                            if let SheetStep::SkillReview(rev) = &sheet.step {
                                let rev_arc = rev.clone();
                                if let Some(req) = sheet.render_skill_review(ui, p, &rev_arc) {
                                    pending_hub_req = Some(req);
                                }
                            }
                        }
                        _ => {
                            if let SheetStep::Done(msg) = &sheet.step {
                                ui.column().w_fill().gap(12.0).children(|ui| {
                                    ui.row().children(|ui| {
                                        status_pill(ui, p, Status::Ok, "导入完成");
                                    });
                                    label(ui, type_scale::BODY, p.text_primary, msg).w_fill();
                                    ui.row().w_fill().justify_end().children(|ui| {
                                        if ui.button("完成").primary().clicked() {
                                            close_now = true;
                                        }
                                    });
                                });
                            }
                        }
                    }
                });
        });

        if drawer.outside_clicked || (!props.key_sheet_open && ui.take_key(Key::Escape)) {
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
            if let Some(req) = pending_hub_req {
                sheet.send_hub(ui, props, req);
            } else if trigger_parse
                && let Some(desc) = props.plugin_ui.as_ref()
                && let Some(spec) = find_action(
                    desc,
                    if sheet.capability == Capability::Mcp {
                        ACTION_PASTE_MCP
                    } else {
                        ACTION_PASTE_SKILL
                    },
                )
            {
                sheet.invoke_paste_parse(ui, props, spec);
            } else if trigger_import_parsed {
                sheet.submit_parsed_mcp_items(ui, props);
            } else if trigger_manual_submit
                && let Some(desc) = props.plugin_ui.as_ref()
                && let Some(spec) = find_action(
                    desc,
                    if sheet.capability == Capability::Mcp {
                        ACTION_ADD_MCP
                    } else {
                        ACTION_IMPORT_SKILL_REPO
                    },
                )
            {
                sheet.submit_manual_form(ui, props, spec);
            }
        }
    }
}
