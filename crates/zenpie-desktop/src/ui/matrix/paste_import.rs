//! `520px`「手动添加 / 粘贴导入」弹窗（`ui/matrix/paste_import.rs`）。
//!
//! - 智能粘贴框自动识别 `mcpServers` JSON、`https://.../mcp` URL（含 `curl -H` 与查询令牌）或 `owner/repo` 技能仓库；
//! - 一旦检测到明文内联密钥，立即从粘贴文本框抹除明文并转入下方掩码加密输入框（`.password().revealable()`）；
//! - 技能审阅步骤渲染位于 `ui/matrix/paste_skill_steps.rs`。

use std::collections::BTreeSet;
use std::sync::Arc;

use cpui::{Side, Ui};
use zenpie_agent::skills_discovery as skills;
use zenpie_api::{AddMcpServerRequest, McpAuthHeaderInput, McpEnvInput, McpServerInfo};

use super::{MatrixSideEffect, MatrixWorkbenchState, PASTE_IMPORT_SHEET_KEY, WorkbenchProps};
use crate::hub::{Request, Response, find_installed_mcp_server};
use crate::matrix::Capability;
use crate::matrix::paste::{ParsedMcpPasteItem, RecognizedPaste, recognize_paste_input};
use crate::pages::Status;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, label, segmented_control, status_pill, tonal_section,
};
use crate::ui::hub_drawer::HubStream;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ImportMode {
    #[default]
    SmartPaste,
    ManualMcp,
}

struct MaskedHeaderRow {
    server_label: String,
    name: String,
    secret: String,
    bearer: bool,
    env: bool,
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
    mode: ImportMode,
    pub(super) step: SheetStep,
    pub(super) paste_text: String,
    last_ingested_text: String,
    pub(super) scrubbed_notice: bool,
    pub(super) parsed_mcp_items: Vec<ParsedMcpPasteItem>,
    pub(super) parsed_skill_repo: Option<(String, Option<String>)>,
    paste_headers: Vec<MaskedHeaderRow>,
    manual_label: String,
    manual_url: String,
    manual_headers: Vec<MaskedHeaderRow>,
    pub(super) selected_agents: BTreeSet<String>,
    pub(super) active_file: String,
    pub(super) busy: bool,
    pub(super) error: Option<String>,
    stream: Option<HubStream>,
}

impl PasteImportState {
    pub(super) fn new(
        capability: Capability,
        plugin: String,
        agents: Vec<String>,
        prefill: Option<String>,
    ) -> Self {
        let mut state = Self {
            capability,
            plugin,
            agents,
            mode: ImportMode::SmartPaste,
            step: SheetStep::Compose,
            paste_text: String::new(),
            last_ingested_text: String::new(),
            scrubbed_notice: false,
            parsed_mcp_items: Vec::new(),
            parsed_skill_repo: None,
            paste_headers: Vec::new(),
            manual_label: String::new(),
            manual_url: String::new(),
            manual_headers: Vec::new(),
            selected_agents: BTreeSet::new(),
            active_file: "SKILL.md".into(),
            busy: false,
            error: None,
            stream: None,
        };
        if let Some(raw) = prefill
            && !raw.trim().is_empty()
        {
            state.paste_text = raw.clone();
            state.ingest_paste_text(&raw);
        }
        state
    }

    pub(super) fn ingest_paste_text(&mut self, raw: &str) {
        self.error = None;
        if raw.trim().is_empty() {
            self.parsed_mcp_items.clear();
            self.parsed_skill_repo = None;
            self.paste_headers.clear();
            self.scrubbed_notice = false;
            self.last_ingested_text = self.paste_text.clone();
            return;
        }

        match recognize_paste_input(raw, self.capability) {
            Ok(RecognizedPaste::McpServers {
                items,
                scrubbed_text,
                had_inline_secrets,
            }) => {
                self.parsed_skill_repo = None;
                self.paste_headers.clear();
                if had_inline_secrets {
                    self.paste_text = scrubbed_text;
                    self.scrubbed_notice = true;
                    for item in &items {
                        for hdr in &item.headers {
                            self.paste_headers.push(MaskedHeaderRow {
                                server_label: item.label.clone(),
                                name: hdr.name.clone(),
                                secret: hdr.secret.clone(),
                                bearer: hdr.bearer,
                                env: false,
                            });
                        }
                        for var in &item.env {
                            self.paste_headers.push(MaskedHeaderRow {
                                server_label: item.label.clone(),
                                name: var.name.clone(),
                                secret: var.secret.clone(),
                                bearer: false,
                                env: true,
                            });
                        }
                    }
                }
                self.parsed_mcp_items = items;
            }
            Ok(RecognizedPaste::SkillRepository { repository, skill }) => {
                self.parsed_mcp_items.clear();
                self.paste_headers.clear();
                self.scrubbed_notice = false;
                self.parsed_skill_repo = Some((repository, skill));
            }
            Err(err) => {
                if !raw.contains("<已移入下方加密密钥栏>") {
                    self.parsed_mcp_items.clear();
                    self.parsed_skill_repo = None;
                }
                if err.contains("请切换到") {
                    self.error = Some(err);
                }
            }
        }
        self.last_ingested_text = self.paste_text.clone();
    }

    pub(super) fn send_hub(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps, request: Request) {
        self.busy = true;
        self.error = None;
        match HubStream::send(&props.tx, ui.waker(), request) {
            Ok(stream) => self.stream = Some(stream),
            Err(err) => {
                self.busy = false;
                self.error = Some(err);
            }
        }
    }

    fn poll_stream(&mut self) {
        let Some(stream) = self.stream.take() else {
            return;
        };
        let (events, disconnected) = stream.drain();
        let mut finished = false;
        for (done, res) in events {
            self.busy = !done;
            if done {
                finished = true;
            }
            match res {
                Ok(Response::SkillsCandidates(repo)) => {
                    self.step = SheetStep::SkillCandidates(repo);
                }
                Ok(Response::SkillsReview(review)) => {
                    self.active_file = "SKILL.md".into();
                    self.step = SheetStep::SkillReview(review);
                }
                Ok(Response::Added(msg)) => {
                    self.paste_headers.clear();
                    self.manual_headers.clear();
                    self.step = SheetStep::Done(msg);
                }
                Ok(Response::McpServerSaved(info)) => {
                    self.step = SheetStep::Done(format!("已保存 MCP 服务「{}」", info.label));
                }
                Ok(_) => {}
                Err(err) => self.error = Some(err),
            }
        }
        if !finished && !disconnected {
            self.stream = Some(stream);
        } else if disconnected && !finished {
            self.busy = false;
            self.error = Some("本地服务连接已断开，请稍后重试".into());
        }
    }

    fn submit_smart_paste(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        if let Some((repository, skill)) = self.parsed_skill_repo.clone() {
            self.send_hub(ui, props, Request::SkillsDiscover { repository, skill });
            return;
        }
        if self.parsed_mcp_items.is_empty() {
            if let Err(err) = recognize_paste_input(&self.paste_text, self.capability) {
                self.error = Some(err);
            }
            return;
        }

        let mcp_plugin = if self.capability == Capability::Mcp {
            Some(self.plugin.clone())
        } else {
            Some("mcp-hub".to_string())
        };
        let agents: Vec<String> = self.selected_agents.iter().cloned().collect();
        let mut requests = Vec::new();
        let mut skipped = Vec::new();

        for item in &self.parsed_mcp_items {
            if let Some(dup) = find_installed_mcp_server(
                &props.mcp_servers,
                item.id.as_deref(),
                Some(&item.url),
                None,
                None,
            ) {
                skipped.push(dup.label.clone());
                continue;
            }
            let mut auth_headers = Vec::new();
            let mut env = Vec::new();
            for row in self
                .paste_headers
                .iter()
                .filter(|r| r.server_label == item.label)
            {
                let name = row.name.trim().to_string();
                let secret = if row.env {
                    row.secret.clone()
                } else {
                    row.secret.trim().to_string()
                };
                if !name.is_empty() && !secret.is_empty() {
                    if row.env {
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
            }
            requests.push(AddMcpServerRequest {
                plugin_id: mcp_plugin.clone(),
                id: item.id.clone(),
                label: item.label.clone(),
                url: item.url.clone(),
                command: item.command.clone(),
                args: item.args.clone(),
                env,
                auth_headers,
                agents: agents.clone(),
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

    fn submit_manual_mcp(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let lbl = self.manual_label.trim().to_string();
        let url = self.manual_url.trim().to_string();
        if lbl.is_empty() || url.is_empty() {
            self.error = Some("请填写服务名称与 HTTP(S) 接口地址".into());
            return;
        }
        if let Some(dup) =
            find_installed_mcp_server(&props.mcp_servers, None, Some(&url), None, None)
        {
            self.error = Some(format!(
                "已存在相同地址的服务「{}」（{}）",
                dup.label, dup.id
            ));
            return;
        }
        let mut auth_headers = Vec::new();
        for row in &self.manual_headers {
            let name = row.name.trim().to_string();
            let secret = row.secret.trim().to_string();
            if name.is_empty() || secret.is_empty() {
                self.error = Some("请补全请求头名称与密钥，或移除空白行".into());
                return;
            }
            auth_headers.push(McpAuthHeaderInput {
                name: name.clone(),
                bearer: row.bearer,
                pool: None,
                secret: Some(secret),
                label: Some(name),
            });
        }
        let plugin_id = if self.capability == Capability::Mcp {
            Some(self.plugin.clone())
        } else {
            Some("mcp-hub".to_string())
        };
        self.send_hub(
            ui,
            props,
            Request::McpAddManual(AddMcpServerRequest {
                plugin_id,
                id: None,
                label: lbl,
                url,
                auth_headers,
                agents: self.selected_agents.iter().cloned().collect(),
                ..AddMcpServerRequest::default()
            }),
        );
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
        p: &Palette,
        existing_mcp: &[McpServerInfo],
        jump_existing: &mut Option<String>,
        submit_smart: &mut bool,
        submit_manual: &mut bool,
    ) {
        let is_mcp = self.capability == Capability::Mcp;

        if is_mcp
            && let Some(idx) = segmented_control(
                ui,
                p,
                &["智能粘贴识别", "手动填写 MCP"],
                usize::from(self.mode == ImportMode::ManualMcp),
            )
        {
            self.mode = if idx == 1 {
                ImportMode::ManualMcp
            } else {
                ImportMode::SmartPaste
            };
            self.error = None;
        }

        if is_mcp && self.mode == ImportMode::ManualMcp {
            label(ui, type_scale::SUB, p.text_secondary, "服务名称");
            ui.text_input(&mut self.manual_label)
                .placeholder("例如：Context7 / 自建团队服务");

            label(ui, type_scale::SUB, p.text_secondary, "远程 HTTP 接口地址");
            ui.text_input(&mut self.manual_url)
                .placeholder("https://mcp.example.com/mcp 或 http://127.0.0.1:17321/mcp");

            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "访问密钥 / 请求头（选填）",
                    );
                    ui.row().gap(6.0).children(|ui| {
                        if ui.button("+ Bearer 密钥").outline().small().clicked() {
                            self.manual_headers.push(MaskedHeaderRow {
                                server_label: String::new(),
                                name: "authorization".into(),
                                secret: String::new(),
                                bearer: true,
                                env: false,
                            });
                        }
                        if ui.button("+ 自定义请求头").outline().small().clicked() {
                            self.manual_headers.push(MaskedHeaderRow {
                                server_label: String::new(),
                                name: "X-API-Key".into(),
                                secret: String::new(),
                                bearer: false,
                                env: false,
                            });
                        }
                    });
                });

            let mut remove_idx = None;
            for (idx, row) in self.manual_headers.iter_mut().enumerate() {
                ui.key(("man-hdr", idx), |ui| {
                    tonal_section(ui, p).p(10.0).gap(6.0).children(|ui| {
                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                            ui.text_input(&mut row.name).w_fill();
                            ui.checkbox(&mut row.bearer, "Bearer");
                            if ui.button("移除").danger().small().clicked() {
                                remove_idx = Some(idx);
                            }
                        });
                        ui.text_input(&mut row.secret)
                            .password()
                            .revealable()
                            .placeholder("粘贴访问密钥（本地加密存储）");
                    });
                });
            }
            if let Some(idx) = remove_idx {
                self.manual_headers.remove(idx);
            }

            self.render_agent_pills(ui, p);

            ui.row().w_fill().pt(4.0).justify_end().children(|ui| {
                if ui
                    .button("添加服务")
                    .primary()
                    .disabled(self.busy)
                    .clicked()
                {
                    *submit_manual = true;
                }
            });
            return;
        }

        let paste_placeholder = match self.capability {
            Capability::Skills => {
                "粘贴 GitHub 技能仓库地址：\n• owner/repo（如 anthropics/skills）\n• https://github.com/owner/repo/tree/main/skills/...\n• npx skills add owner/repo --skill <技能名>"
            }
            Capability::Mcp => {
                "直接粘贴任意一种 MCP 配置：\n• HTTP 或 stdio 的 mcpServers JSON 配置片段\n• https://mcp.context7.com/mcp 或 http://127.0.0.1:17321/mcp（或 curl 命令）"
            }
        };
        ui.textarea(&mut self.paste_text)
            .multiline(6)
            .mono()
            .placeholder(paste_placeholder);

        if self.paste_text != self.last_ingested_text {
            let snapshot = self.paste_text.clone();
            self.ingest_paste_text(&snapshot);
        }

        if is_mcp && self.scrubbed_notice {
            ui.row().children(|ui| {
                status_pill(
                    ui,
                    p,
                    Status::Ok,
                    "已自动将明文中的密钥剥离至下方加密输入框",
                );
            });
        }

        if is_mcp && !self.parsed_mcp_items.is_empty() {
            tonal_section(ui, p).p(12.0).gap(6.0).children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_primary,
                    format!("识别到 {} 个 MCP 服务：", self.parsed_mcp_items.len()),
                );
                for item in &self.parsed_mcp_items {
                    let dup = find_installed_mcp_server(
                        existing_mcp,
                        item.id.as_deref(),
                        Some(&item.url),
                        None,
                        None,
                    );
                    let endpoint = item.command.as_ref().map_or_else(
                        || item.url.clone(),
                        |command| {
                            std::iter::once(command.clone())
                                .chain(item.args.iter().cloned())
                                .collect::<Vec<_>>()
                                .join(" ")
                        },
                    );
                    let line = match dup {
                        Some(ex) => {
                            format!("· {} ({}) — 已添加（{}）", item.label, endpoint, ex.id)
                        }
                        None => format!("· {} ({})", item.label, endpoint),
                    };
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, &line)
                                .w_fill()
                                .truncate();
                            if let Some(ex) = dup
                                && ui.button("去管理").outline().small().clicked()
                            {
                                *jump_existing = Some(ex.id.clone());
                            }
                        });
                }
            });
        }

        if is_mcp {
            for (idx, row) in self.paste_headers.iter_mut().enumerate() {
                ui.key(("paste-hdr", idx), |ui| {
                    tonal_section(ui, p).p(10.0).gap(6.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_primary,
                            format!(
                                "{} · {}",
                                row.server_label,
                                if row.env {
                                    "加密环境变量"
                                } else {
                                    "加密请求头密钥"
                                }
                            ),
                        );
                        ui.text_input(&mut row.name);
                        ui.text_input(&mut row.secret).password().revealable();
                    });
                });
            }
        }

        if !is_mcp && let Some((repo, skill)) = &self.parsed_skill_repo {
            let desc = match skill {
                Some(sk) => format!("识别到 GitHub 技能仓库：{repo}（指定技能：{sk}）"),
                None => format!("识别到 GitHub 技能仓库：{repo}（将拉取提交并执行静态安全检查）"),
            };
            tonal_section(ui, p).p(12.0).children(|ui| {
                label(ui, type_scale::SUB, p.text_primary, desc);
            });
        }

        self.render_agent_pills(ui, p);

        let cta_label = if !is_mcp {
            if self.parsed_skill_repo.is_some() {
                "查找并安全审阅技能".to_string()
            } else {
                "解析并查找技能".to_string()
            }
        } else if !self.parsed_mcp_items.is_empty() {
            format!("导入 {} 个 MCP 服务", self.parsed_mcp_items.len())
        } else {
            "解析并导入".to_string()
        };

        ui.row().w_fill().pt(4.0).justify_end().children(|ui| {
            if ui
                .button(&cta_label)
                .primary()
                .disabled(self.busy)
                .clicked()
            {
                *submit_smart = true;
            }
        });
    }
}

impl MatrixWorkbenchState {
    pub(super) fn render_paste_import_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        _effects: &mut Vec<MatrixSideEffect>,
    ) {
        if ui.dialog_dismissed(PASTE_IMPORT_SHEET_KEY) {
            self.paste_sheet = None;
            return;
        }
        if self.paste_sheet.is_none() {
            return;
        }

        if let Some(sheet) = &mut self.paste_sheet {
            sheet.poll_stream();
        }

        let p = &props.palette;
        let mut close_now = false;
        let mut jump_existing: Option<String> = None;
        let mut submit_smart = false;
        let mut submit_manual = false;
        let mut pending_hub_req: Option<Request> = None;

        ui.sheet(PASTE_IMPORT_SHEET_KEY)
            .title("手动添加 / 粘贴导入")
            .side(Side::Right)
            .size(520.0)
            .children(|ui| {
                let Some(sheet) = self.paste_sheet.as_mut() else {
                    return;
                };
                bounded_scroll_box(ui, 600.0).gap(10.0).children(|ui| {
                    if sheet.busy {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接并校验…");
                    }
                    if let Some(err) = &sheet.error {
                        ui.row()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c(p.error_soft))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.error, err);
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
                                p,
                                &props.mcp_servers,
                                &mut jump_existing,
                                &mut submit_smart,
                                &mut submit_manual,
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
                                    label(ui, type_scale::BODY, p.text_primary, msg);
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

        if let Some(existing_id) = jump_existing {
            self.jump_to_assigned_entry(ui, props.capability, existing_id);
            return;
        }
        if close_now {
            self.paste_sheet = None;
            ui.close_dialog(PASTE_IMPORT_SHEET_KEY);
            return;
        }
        if let Some(sheet) = &mut self.paste_sheet {
            if let Some(req) = pending_hub_req {
                sheet.send_hub(ui, props, req);
            } else if submit_smart {
                sheet.submit_smart_paste(ui, props);
            } else if submit_manual {
                sheet.submit_manual_mcp(ui, props);
            }
        }
    }
}
