//! `520px` `Presence` 动效「手动添加 / 粘贴导入」弹窗（`ui/matrix/paste_import.rs`）。
//!
//! - 智能粘贴框自动识别 `mcpServers` JSON、`https://.../mcp` URL（含 `curl -H` 与查询令牌）或 `owner/repo` 技能仓库；
//! - 一旦检测到明文内联密钥，立即从粘贴文本框抹除明文并转入下方掩码加密输入框（`InputState::masked(true)`）；
//! - 技能审阅步骤渲染位于 `ui/matrix/paste_skill_steps.rs`。

use std::collections::BTreeSet;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_agent::skills_discovery as skills;
use zenpie_api::{AddMcpServerRequest, McpAuthHeaderInput, McpServerInfo};

use super::{MatrixWorkbenchView, friendly_tool_label};
use crate::hub::{Request, Response, find_installed_mcp_server};
use crate::matrix::Capability;
use crate::matrix::paste::{ParsedMcpPasteItem, RecognizedPaste, recognize_paste_input};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{LIGHT, Palette, size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, shadow_overlay, shadow_thumb, status_pill, text, tonal_section, weight,
};
use crate::ui::motion::{animate_sheet_enter, state_layer_hover};

pub(in crate::ui) type SelectExistingCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

/// 兼容 `ui/hub_drawer.rs` 转发薄层的弹窗启动参数。
pub(in crate::ui) struct DrawerConfig {
    pub(in crate::ui) capability: Capability,
    pub(in crate::ui) plugin: String,
    pub(in crate::ui) tx: UnboundedSender<Command>,
    pub(in crate::ui) agents: Vec<String>,
    pub(in crate::ui) existing_mcp: Vec<McpServerInfo>,
    pub(in crate::ui) on_select_existing: Option<SelectExistingCallback>,
    pub(in crate::ui) reduce_motion: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ImportMode {
    #[default]
    SmartPaste,
    ManualMcp,
}

struct MaskedHeaderRow {
    server_label: String,
    name: Entity<InputState>,
    secret: Entity<InputState>,
    bearer: bool,
}

pub(super) enum SheetStep {
    Compose,
    SkillCandidates(Arc<skills::RepositorySkills>),
    SkillReview(Arc<skills::Review>),
    Done(String),
}

pub(super) struct PasteImportView {
    pub(super) palette: Palette,
    pub(super) capability: Capability,
    pub(super) plugin: String,
    tx: UnboundedSender<Command>,
    agents: Vec<String>,
    existing_mcp: Vec<McpServerInfo>,
    on_select_existing: Option<SelectExistingCallback>,
    reduce_motion: bool,
    workbench: Option<WeakEntity<MatrixWorkbenchView>>,
    mode: ImportMode,
    pub(super) step: SheetStep,
    paste_area: Entity<TextareaState>,
    suppress_paste_event: bool,
    scrubbed_notice: bool,
    parsed_mcp_items: Vec<ParsedMcpPasteItem>,
    parsed_skill_repo: Option<(String, Option<String>)>,
    paste_headers: Vec<MaskedHeaderRow>,
    manual_label: Entity<InputState>,
    manual_url: Entity<InputState>,
    manual_headers: Vec<MaskedHeaderRow>,
    pub(super) selected_agents: BTreeSet<String>,
    pub(super) active_file: String,
    pub(super) busy: bool,
    error: Option<String>,
    _task: Option<Task<()>>,
    _sub: Subscription,
}

pub(super) fn wrap_modal_card(
    p: &Palette,
    entity: Entity<PasteImportView>,
    cx: &mut Context<MatrixWorkbenchView>,
) -> Div {
    div()
        .debug_selector(|| "matrix-paste-import-card".to_string())
        .w(px(520.))
        .max_h(px(640.))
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
                    "手动添加 / 粘贴导入",
                ))
                .child(
                    div()
                        .debug_selector(|| "paste-modal-close".to_string())
                        .child(
                            Button::new("paste-modal-close")
                                .icon(IconName::Close)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.paste_sheet_open = false;
                                    cx.notify();
                                })),
                        ),
                ),
        )
        .child(entity)
}

impl PasteImportView {
    pub(super) fn new(
        config: DrawerConfig,
        prefill: Option<String>,
        workbench: Option<WeakEntity<MatrixWorkbenchView>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let paste_placeholder = match config.capability {
            Capability::Skills => {
                "粘贴 GitHub 技能仓库地址：\n• owner/repo（如 anthropics/skills）\n• https://github.com/owner/repo/tree/main/skills/...\n• npx skills add owner/repo --skill <技能名>"
            }
            Capability::Mcp => {
                "直接粘贴任意一种 MCP 配置：\n• mcpServers JSON 配置片段\n• https://mcp.context7.com/mcp 远程地址（或 curl 命令）"
            }
        };
        let paste_area = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(6)
                .placeholder(paste_placeholder)
        });
        let manual_label =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如：Context7 / 自建团队服务"));
        let manual_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.example.com/mcp"));

        paste_area.focus_handle(cx).focus(window, cx);

        let sub = cx.subscribe_in(
            &paste_area,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::Change) || this.suppress_paste_event {
                    return;
                }
                let raw = state.read(cx).value().to_string();
                this.ingest_paste_text(&raw, window, cx);
            },
        );

        let mut view = Self {
            palette: LIGHT,
            capability: config.capability,
            plugin: config.plugin,
            tx: config.tx,
            agents: config.agents,
            existing_mcp: config.existing_mcp,
            on_select_existing: config.on_select_existing,
            reduce_motion: config.reduce_motion,
            workbench,
            mode: ImportMode::SmartPaste,
            step: SheetStep::Compose,
            paste_area,
            suppress_paste_event: false,
            scrubbed_notice: false,
            parsed_mcp_items: Vec::new(),
            parsed_skill_repo: None,
            paste_headers: Vec::new(),
            manual_label,
            manual_url,
            manual_headers: Vec::new(),
            selected_agents: BTreeSet::new(),
            active_file: "SKILL.md".into(),
            busy: false,
            error: None,
            _task: None,
            _sub: sub,
        };

        if let Some(raw) = prefill
            && !raw.trim().is_empty()
        {
            view.suppress_paste_event = true;
            view.paste_area
                .update(cx, |st, cx| st.set_value(raw.clone(), window, cx));
            view.suppress_paste_event = false;
            view.ingest_paste_text(&raw, window, cx);
        }
        view
    }

    pub(super) fn sync_context(
        &mut self,
        palette: Palette,
        existing_mcp: Vec<McpServerInfo>,
        cx: &mut Context<Self>,
    ) {
        if self.palette != palette || self.existing_mcp != existing_mcp {
            self.palette = palette;
            self.existing_mcp = existing_mcp;
            cx.notify();
        }
    }

    fn ingest_paste_text(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.error = None;
        if raw.trim().is_empty() {
            self.parsed_mcp_items.clear();
            self.parsed_skill_repo = None;
            self.paste_headers.clear();
            self.scrubbed_notice = false;
            cx.notify();
            return;
        }

        match recognize_paste_input(raw, self.capability) {
            Ok(RecognizedPaste::McpServers {
                items,
                scrubbed_text,
                had_inline_secrets,
            }) => {
                self.parsed_skill_repo = None;
                if had_inline_secrets {
                    self.suppress_paste_event = true;
                    self.paste_area
                        .update(cx, |st, cx| st.set_value(scrubbed_text, window, cx));
                    self.suppress_paste_event = false;
                    self.scrubbed_notice = true;
                    self.paste_headers.clear();
                    for item in &items {
                        for hdr in &item.headers {
                            let label_clone = item.label.clone();
                            let hname = hdr.name.clone();
                            let hsec = hdr.secret.clone();
                            self.paste_headers.push(MaskedHeaderRow {
                                server_label: label_clone,
                                name: cx.new(|cx| InputState::new(window, cx).default_value(hname)),
                                secret: cx.new(|cx| {
                                    InputState::new(window, cx).masked(true).default_value(hsec)
                                }),
                                bearer: hdr.bearer,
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
        cx.notify();
    }

    fn close_self(&self, cx: &mut Context<Self>) {
        if let Some(wb) = &self.workbench {
            let _ = wb.update(cx, |w, cx| {
                w.paste_sheet_open = false;
                cx.notify();
            });
        }
    }

    pub(super) fn send_hub(&mut self, request: Request, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let tx = self.tx.clone();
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
                        view.busy = !done;
                        match res {
                            Ok(Response::SkillsCandidates(repo)) => {
                                view.step = SheetStep::SkillCandidates(repo);
                            }
                            Ok(Response::SkillsReview(review)) => {
                                view.active_file = "SKILL.md".into();
                                view.step = SheetStep::SkillReview(review);
                            }
                            Ok(Response::Added(msg)) => {
                                view.paste_headers.clear();
                                view.manual_headers.clear();
                                view.step = SheetStep::Done(msg);
                            }
                            Ok(Response::McpServerSaved(info)) => {
                                view.step =
                                    SheetStep::Done(format!("已保存 MCP 服务「{}」", info.label));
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
            let _ = this.update_in(cx, |view, _, cx| {
                view.busy = false;
                view.error = Some("本地服务连接已断开，请稍后重试".into());
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn submit_smart_paste(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some((repository, skill)) = self.parsed_skill_repo.clone() {
            self.send_hub(Request::SkillsDiscover { repository, skill }, window, cx);
            return;
        }
        if self.parsed_mcp_items.is_empty() {
            let raw = self.paste_area.read(cx).value().to_string();
            if let Err(err) = recognize_paste_input(&raw, self.capability) {
                self.error = Some(err);
                cx.notify();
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
                &self.existing_mcp,
                item.id.as_deref(),
                Some(&item.url),
                None,
                None,
            ) {
                skipped.push(dup.label.clone());
                continue;
            }
            let mut auth_headers = Vec::new();
            for row in self
                .paste_headers
                .iter()
                .filter(|r| r.server_label == item.label)
            {
                let name = row.name.read(cx).value().trim().to_string();
                let secret = row.secret.read(cx).value().trim().to_string();
                if !name.is_empty() && !secret.is_empty() {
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
                plugin_id: mcp_plugin.clone(),
                id: item.id.clone(),
                label: item.label.clone(),
                url: item.url.clone(),
                auth_headers,
                agents: agents.clone(),
            });
        }

        if requests.is_empty() {
            self.error = Some(format!(
                "识别到的服务均已添加过（{}），可直接在矩阵列表中管理。",
                skipped.join("、")
            ));
            cx.notify();
            return;
        }
        if requests.len() == 1 {
            self.send_hub(Request::McpAddManual(requests.remove(0)), window, cx);
        } else {
            self.send_hub(Request::McpImportBatch(requests), window, cx);
        }
    }

    fn add_manual_header(&mut self, bearer: bool, window: &mut Window, cx: &mut Context<Self>) {
        let def_name = if bearer { "authorization" } else { "X-API-Key" };
        self.manual_headers.push(MaskedHeaderRow {
            server_label: String::new(),
            name: cx.new(|cx| InputState::new(window, cx).default_value(def_name.to_string())),
            secret: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("粘贴访问密钥（本地加密存储）")
            }),
            bearer,
        });
        cx.notify();
    }

    fn submit_manual_mcp(&mut self, window: &Window, cx: &mut Context<Self>) {
        let label = self.manual_label.read(cx).value().trim().to_string();
        let url = self.manual_url.read(cx).value().trim().to_string();
        if label.is_empty() || url.is_empty() {
            self.error = Some("请填写服务名称与 https:// 接口地址".into());
            cx.notify();
            return;
        }
        if let Some(dup) =
            find_installed_mcp_server(&self.existing_mcp, None, Some(&url), None, None)
        {
            self.error = Some(format!(
                "已存在相同地址的服务「{}」（{}）",
                dup.label, dup.id
            ));
            cx.notify();
            return;
        }
        let mut auth_headers = Vec::new();
        for row in &self.manual_headers {
            let name = row.name.read(cx).value().trim().to_string();
            let secret = row.secret.read(cx).value().trim().to_string();
            if name.is_empty() || secret.is_empty() {
                self.error = Some("请补全请求头名称与密钥，或移除空白行".into());
                cx.notify();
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
            Request::McpAddManual(AddMcpServerRequest {
                plugin_id,
                id: None,
                label,
                url,
                auth_headers,
                agents: self.selected_agents.iter().cloned().collect(),
            }),
            window,
            cx,
        );
    }

    fn render_agent_pills(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let mut pills = div().flex().flex_wrap().gap(px(6.));
        for agent in &self.agents {
            let id = agent.clone();
            let on = self.selected_agents.contains(agent);
            let hover_bg = state_layer_hover(p, on);
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("paste-target-{agent}")))
                    .h(px(28.))
                    .px(px(11.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .cursor_pointer()
                    .bg(if on {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container_high)
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .when(on, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(11.))
                                .text_color(c(p.on_primary_container)),
                        )
                    })
                    .child(
                        text(
                            type_scale::SUB,
                            if on {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            },
                            friendly_tool_label(agent),
                        )
                        .font_weight(weight(if on { 600 } else { 500 })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if !this.selected_agents.remove(&id) {
                            this.selected_agents.insert(id.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(text(
                type_scale::SUB,
                p.text_primary,
                "启用到哪些 AI 工具（不选则默认全部可用）",
            ))
            .child(pills)
    }

    fn render_compose(&self, cx: &mut Context<Self>) -> Div {
        let p = &self.palette;
        let is_mcp = self.capability == Capability::Mcp;
        let mut col = div().flex().flex_col().gap(px(12.));

        if is_mcp {
            let thumb = shadow_thumb(p);
            let mode_bar =
                div()
                    .flex()
                    .p(px(size::TRACK_PADDING))
                    .gap(px(2.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .bg(c(p.segment_track))
                    .children(
                        [
                            ("智能粘贴识别", ImportMode::SmartPaste),
                            ("手动填写 MCP", ImportMode::ManualMcp),
                        ]
                        .into_iter()
                        .enumerate()
                        .map(|(idx, (lbl, m))| {
                            let active = self.mode == m;
                            let shadows = thumb.clone();
                            div()
                                .id(SharedString::from(format!("paste-mode-tab-{idx}")))
                                .h(px(26.))
                                .px(px(12.))
                                .rounded(px(size::COMPACT_CONTROL_RADIUS))
                                .cursor_pointer()
                                .when(active, move |d| d.bg(c(p.segment_thumb)).shadow(shadows))
                                .flex()
                                .items_center()
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if active {
                                            p.text_primary
                                        } else {
                                            p.text_secondary
                                        },
                                        lbl,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 })),
                                )
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.mode = m;
                                    this.error = None;
                                    cx.notify();
                                }))
                        }),
                    );
            col = col.child(div().flex().child(mode_bar));
        }

        if is_mcp && self.mode == ImportMode::ManualMcp {
            col = col
                .child(text(type_scale::SUB, p.text_secondary, "服务名称"))
                .child(Input::new(&self.manual_label))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "远程 HTTP 接口地址",
                ))
                .child(Input::new(&self.manual_url))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "访问密钥 / 请求头（选填）",
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new("man-add-bearer")
                                        .label("+ Bearer 密钥")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.add_manual_header(true, window, cx);
                                        })),
                                )
                                .child(
                                    Button::new("man-add-hdr")
                                        .label("+ 自定义请求头")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.add_manual_header(false, window, cx);
                                        })),
                                ),
                        ),
                );
            for (idx, row) in self.manual_headers.iter().enumerate() {
                col = col.child(
                    tonal_section(p)
                        .p(px(10.))
                        .gap(px(6.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(div().flex_1().child(Input::new(&row.name)))
                                .child(
                                    Checkbox::new(SharedString::from(format!("man-br-{idx}")))
                                        .label("Bearer")
                                        .checked(row.bearer)
                                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                            if let Some(r) = this.manual_headers.get_mut(idx) {
                                                r.bearer = *v;
                                            }
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("man-rm-{idx}")))
                                        .label("移除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if idx < this.manual_headers.len() {
                                                this.manual_headers.remove(idx);
                                            }
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(Input::new(&row.secret).mask_toggle()),
                );
            }
            if !self.agents.is_empty() {
                col = col.child(self.render_agent_pills(cx));
            }
            return col.child(
                div().pt(px(4.)).flex().justify_end().gap(px(8.)).child(
                    Button::new("man-submit-btn")
                        .label("添加服务")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_manual_mcp(window, cx);
                        })),
                ),
            );
        }

        col = col.child(Textarea::new(&self.paste_area));

        if is_mcp && self.scrubbed_notice {
            col = col.child(status_pill(
                p,
                Status::Ok,
                "已自动将明文中的密钥剥离至下方加密输入框",
            ));
        }

        if is_mcp && !self.parsed_mcp_items.is_empty() {
            let mut preview_card = tonal_section(p).p(px(12.)).gap(px(6.)).child(text(
                type_scale::SUB,
                p.text_primary,
                format!("识别到 {} 个远程 MCP 服务：", self.parsed_mcp_items.len()),
            ));
            for item in &self.parsed_mcp_items {
                let dup = find_installed_mcp_server(
                    &self.existing_mcp,
                    item.id.as_deref(),
                    Some(&item.url),
                    None,
                    None,
                );
                let line = match dup {
                    Some(ex) => format!("· {} ({}) — 已添加（{}）", item.label, item.url, ex.id),
                    None => format!("· {} ({})", item.label, item.url),
                };
                preview_card = preview_card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(text(type_scale::SUB, p.text_secondary, line))
                        .when_some(dup.map(|d| d.id.clone()), |d, existing_id| {
                            let cb = self.on_select_existing.clone();
                            d.child(
                                Button::new(SharedString::from(format!(
                                    "paste-goto-{existing_id}"
                                )))
                                .label("去管理")
                                .outline()
                                .compact()
                                .on_click(
                                    move |_, window, cx| {
                                        if let Some(cb) = &cb {
                                            cb(existing_id.clone(), window, cx);
                                        }
                                    },
                                ),
                            )
                        }),
                );
            }
            col = col.child(preview_card);
        }

        if is_mcp {
            for row in &self.paste_headers {
                col = col.child(
                    tonal_section(p)
                        .p(px(10.))
                        .gap(px(6.))
                        .child(text(
                            type_scale::SUB,
                            p.text_primary,
                            format!("{} · 加密请求头密钥", row.server_label),
                        ))
                        .child(Input::new(&row.name))
                        .child(Input::new(&row.secret).mask_toggle()),
                );
            }
        }

        if !is_mcp && let Some((repo, skill)) = &self.parsed_skill_repo {
            let desc = match skill {
                Some(sk) => format!("识别到 GitHub 技能仓库：{repo}（指定技能：{sk}）"),
                None => format!("识别到 GitHub 技能仓库：{repo}（将拉取提交并执行静态安全检查）"),
            };
            col = col.child(tonal_section(p).p(px(12.)).child(text(
                type_scale::SUB,
                p.text_primary,
                desc,
            )));
        }

        if !self.agents.is_empty() {
            col = col.child(self.render_agent_pills(cx));
        }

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

        col.child(
            div().pt(px(4.)).flex().justify_end().child(
                Button::new("paste-smart-submit")
                    .label(cta_label)
                    .primary()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_smart_paste(window, cx);
                    })),
            ),
        )
    }
}

impl Render for PasteImportView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette;
        let inner = match &self.step {
            SheetStep::Compose => self.render_compose(cx),
            SheetStep::SkillCandidates(repo) => self.render_skill_candidates(&repo.clone(), cx),
            SheetStep::SkillReview(rev) => self.render_skill_review(&rev.clone(), cx),
            SheetStep::Done(msg) => div()
                .flex()
                .flex_col()
                .gap(px(12.))
                .child(status_pill(&p, Status::Ok, "导入完成"))
                .child(text(type_scale::BODY, p.text_primary, msg.clone()))
                .child(
                    div().flex().justify_end().child(
                        Button::new("paste-done-close")
                            .label("完成")
                            .primary()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.close_self(cx);
                            })),
                    ),
                ),
        };

        let container = bounded_scroll_box("paste-import-body-scroll", 560.0)
            .p(px(20.))
            .gap(px(10.))
            .when(self.busy, |d| {
                d.child(text(type_scale::SUB, p.text_secondary, "正在连接并校验…"))
            })
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(c(p.error_soft))
                        .child(text(type_scale::SUB, p.error, err)),
                )
            })
            .child(inner);

        animate_sheet_enter(
            div().w_full().child(container),
            "paste-sheet-enter",
            self.reduce_motion,
        )
    }
}
