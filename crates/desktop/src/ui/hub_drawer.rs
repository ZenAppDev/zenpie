//! 原生黄页与手动接入抽屉：
//! - MCP 模式支持 3 页签：`MCP 黄页搜索`（Official MCP Registry）| `手动添加 HTTP` | `粘贴 JSON`（标准 `mcpServers` 导入）
//! - Skills 模式保留 `skills.sh 搜索` | `GitHub 链接` 完整审阅流。

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_agent::skills_discovery as skills;
use zenpie_api::{AddMcpServerRequest, McpAuthHeaderInput, McpServerInfo, mcp_registry as mcp};

use super::*;
use crate::hub::{Request, Response, find_installed_mcp_server, parse_mcp_servers_json};
use crate::matrix::Capability;
use crate::session::Command;

pub(super) type SelectExistingCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum McpTab {
    #[default]
    Registry,
    Manual,
    PasteJson,
}

#[derive(Default)]
enum Step {
    #[default]
    Catalog,
    McpReview(mcp::Preview),
    SkillsCandidates(Arc<skills::RepositorySkills>),
    SkillReview(Arc<skills::Review>),
    Added(String),
}

struct ManualHeaderRow {
    name: Entity<InputState>,
    secret: Entity<InputState>,
    bearer: bool,
}

struct DrawerView {
    capability: Capability,
    plugin: String,
    tx: UnboundedSender<Command>,
    agents: Vec<String>,
    existing_mcp: Vec<McpServerInfo>,
    on_select_existing: Option<SelectExistingCallback>,
    skipped_import_note: Option<String>,
    selected_agents: BTreeSet<String>,
    query: Entity<InputState>,
    repository: Entity<InputState>,
    github: bool,
    mcp_tab: McpTab,
    manual_label: Entity<InputState>,
    manual_url: Entity<InputState>,
    manual_headers: Vec<ManualHeaderRow>,
    json_input: Entity<TextareaState>,
    step: Step,
    candidates: Option<Arc<skills::RepositorySkills>>,
    mcp_page: mcp::SearchPage,
    skills_page: Option<skills::SearchPage>,
    endpoint: usize,
    credentials: BTreeMap<String, Entity<InputState>>,
    file: String,
    file_page: usize,
    busy: bool,
    refreshing: bool,
    error: Option<String>,
    request: Option<Task<()>>,
    _query_subscription: Subscription,
}

pub(super) struct DrawerConfig {
    pub(super) capability: Capability,
    pub(super) plugin: String,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) agents: Vec<String>,
    pub(super) existing_mcp: Vec<McpServerInfo>,
    pub(super) on_select_existing: Option<SelectExistingCallback>,
}

pub(super) fn open(window: &mut Window, cx: &mut App, config: DrawerConfig) {
    let DrawerConfig {
        capability,
        plugin,
        tx,
        agents,
        existing_mcp,
        on_select_existing,
    } = config;
    let query = cx.new(|cx| {
        InputState::new(window, cx).placeholder(match capability {
            Capability::Mcp => "搜索任意关键词（如 github / gh / context7 / notion / db）",
            Capability::Skills => "搜索 skills.sh 技能（如 rust / react / pdf）",
        })
    });
    let repository = cx.new(|cx| InputState::new(window, cx));
    let manual_label =
        cx.new(|cx| InputState::new(window, cx).placeholder("例如：Context7 / GitHub MCP"));
    let manual_url =
        cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.context7.com/mcp"));
    let json_input = cx.new(|cx| {
        TextareaState::new(window, cx).rows(9).placeholder(
            "{\n  \"mcpServers\": {\n    \"context7\": {\n      \"url\": \"https://mcp.context7.com/mcp\",\n      \"headers\": {\n        \"CONTEXT7_API_KEY\": \"ctx7sk-...\"\n      }\n    }\n  }\n}",
        )
    });
    let view = cx.new(|cx: &mut Context<DrawerView>| {
        let subscription =
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change)
                    && matches!(this.step, Step::Catalog)
                    && !this.github
                    && (this.capability != Capability::Mcp || this.mcp_tab == McpTab::Registry)
                {
                    this.mcp_page = mcp::SearchPage::default();
                    this.skills_page = None;
                    this.search(false, None, Duration::from_millis(250), window, cx);
                }
            });
        let mut this = DrawerView {
            capability,
            plugin,
            tx,
            agents,
            existing_mcp,
            on_select_existing,
            skipped_import_note: None,
            selected_agents: BTreeSet::new(),
            query: query.clone(),
            repository,
            github: false,
            mcp_tab: McpTab::Registry,
            manual_label,
            manual_url,
            manual_headers: Vec::new(),
            json_input,
            step: Step::default(),
            candidates: None,
            mcp_page: mcp::SearchPage::default(),
            skills_page: None,
            endpoint: 0,
            credentials: BTreeMap::new(),
            file: "SKILL.md".into(),
            file_page: 0,
            busy: false,
            refreshing: false,
            error: None,
            request: None,
            _query_subscription: subscription,
        };
        if capability == Capability::Mcp {
            this.search(false, None, Duration::ZERO, window, cx);
        }
        this
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            query.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(560.))
            .overlay_closable(false)
            .title(match capability {
                Capability::Mcp => "添加远程 MCP 服务",
                Capability::Skills => "发现并添加技能",
            })
            .child(view.clone())
    });
}

impl DrawerView {
    fn send(&mut self, request: Request, delay: Duration, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.refreshing = matches!(
            request,
            Request::McpSearch(_) | Request::SkillsSearch { .. }
        );
        self.error = None;
        let tx = self.tx.clone();
        self.request = Some(cx.spawn_in(window, async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let (reply, mut updates) = unbounded_channel();
            if tx
                .send(Command::Hub {
                    request: Box::new(request),
                    reply,
                })
                .is_ok()
            {
                while let Some((done, result)) = updates.recv().await {
                    if this
                        .update_in(cx, |view, window, cx| {
                            view.busy = !done;
                            view.refreshing &= !done;
                            match result {
                                Ok(response) => view.receive(response, window, cx),
                                Err(error) => view.error = Some(error),
                            }
                            cx.notify();
                        })
                        .is_err()
                    {
                        return;
                    }
                    if done {
                        return;
                    }
                }
            }
            let _ = this.update_in(cx, |view, _, cx| {
                view.error = Some("本机服务连接已关闭".into());
                view.busy = false;
                view.refreshing = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn search(
        &mut self,
        force: bool,
        cursor: Option<String>,
        delay: Duration,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.query.read(cx).value().to_string();
        if self.capability == Capability::Skills
            && query.chars().filter(|c| !c.is_whitespace()).count() < 2
        {
            self.reset_request();
            cx.notify();
            return;
        }
        let request = match self.capability {
            Capability::Mcp => Request::McpSearch(mcp::Search {
                query,
                cursor,
                cache_only: false,
                force,
            }),
            Capability::Skills => Request::SkillsSearch { query, force },
        };
        self.send(request, delay, window, cx);
    }

    fn reset_request(&mut self) {
        self.request = None;
        self.busy = false;
        self.refreshing = false;
        self.error = None;
    }

    fn receive(&mut self, response: Response, window: &mut Window, cx: &mut Context<Self>) {
        match response {
            Response::McpPage(page) => {
                if page.fetched_at.is_some() || !self.busy {
                    self.mcp_page = page;
                }
            }
            Response::SkillsPage(page) => self.skills_page = page,
            Response::McpPreview(preview) => {
                self.step = Step::McpReview(preview);
                self.set_endpoint(0, window, cx);
            }
            Response::McpServerSaved(info) => {
                self.step = Step::Added(format!("MCP 服务「{}」已保存", info.label));
            }
            Response::ProviderAuthorized(_) => {}
            Response::SkillsCandidates(repo) => {
                self.candidates = Some(repo.clone());
                self.step = Step::SkillsCandidates(repo);
            }
            Response::SkillsReview(review) => {
                self.step = Step::SkillReview(review);
                self.file = "SKILL.md".into();
                self.file_page = 0;
            }
            Response::Added(message) => {
                let final_msg = match self.skipped_import_note.take() {
                    Some(note) => format!("{message}（{note}）"),
                    None => message,
                };
                self.step = Step::Added(final_msg);
                self.credentials.clear();
            }
        }
    }

    fn set_endpoint(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.endpoint = index;
        self.credentials.clear();
        if let Step::McpReview(preview) = &self.step
            && let Some(endpoint) = preview.endpoints.get(index)
        {
            for field in &endpoint.headers {
                self.credentials.insert(
                    field.name.clone(),
                    cx.new(|cx| InputState::new(window, cx).masked(true)),
                );
            }
        }
    }

    fn add_manual_header(
        &mut self,
        default_name: &str,
        bearer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.manual_headers.push(ManualHeaderRow {
            name: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("如 authorization / CONTEXT7_API_KEY / x-api-key")
                    .default_value(default_name.to_string())
            }),
            secret: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("粘贴密钥（落盘即 AES-GCM 加密）")
            }),
            bearer,
        });
        cx.notify();
    }

    fn submit_manual(&mut self, window: &Window, cx: &mut Context<Self>) {
        let label = self.manual_label.read(cx).value().trim().to_string();
        let url = self.manual_url.read(cx).value().trim().to_string();
        if label.is_empty() || url.is_empty() {
            self.error = Some("请填写服务名称与 Streamable HTTP URL".into());
            cx.notify();
            return;
        }
        if let Some(existing) =
            find_installed_mcp_server(&self.existing_mcp, None, Some(&url), None, None)
        {
            self.error = Some(format!(
                "已存在相同地址的 MCP 服务「{}」（{}），请在列表里直接编辑",
                existing.label, existing.id
            ));
            cx.notify();
            return;
        }
        let mut auth_headers = Vec::new();
        for row in &self.manual_headers {
            let name = row.name.read(cx).value().trim().to_string();
            let secret = row.secret.read(cx).value().trim().to_string();
            if name.is_empty() {
                self.error = Some("存在空白请求头名，请填写或移除".into());
                cx.notify();
                return;
            }
            if secret.is_empty() {
                self.error = Some(format!("请填写请求头「{name}」的密钥"));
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
        let req = AddMcpServerRequest {
            plugin_id: Some(self.plugin.clone()),
            id: None,
            label,
            url,
            auth_headers,
            agents: self.selected_agents.iter().cloned().collect(),
        };
        self.skipped_import_note = None;
        self.send(Request::McpAddManual(req), Duration::ZERO, window, cx);
    }

    fn submit_json_import(&mut self, window: &Window, cx: &mut Context<Self>) {
        let raw = self.json_input.read(cx).value().to_string();
        match parse_mcp_servers_json(
            &raw,
            Some(self.plugin.clone()),
            self.selected_agents.iter().cloned().collect(),
        ) {
            Ok(list) => {
                let mut to_add = Vec::new();
                let mut skipped = Vec::new();
                for item in list {
                    if let Some(existing) = find_installed_mcp_server(
                        &self.existing_mcp,
                        item.id.as_deref(),
                        Some(&item.url),
                        None,
                        None,
                    ) {
                        skipped.push(existing.label.clone());
                    } else {
                        to_add.push(item);
                    }
                }
                if to_add.is_empty() {
                    self.error = Some(format!(
                        "JSON 中的 MCP 服务均已添加（{}），请在列表里直接编辑",
                        skipped.join("、")
                    ));
                    cx.notify();
                    return;
                }
                self.skipped_import_note = (!skipped.is_empty()).then(|| {
                    format!(
                        "已跳过 {} 个已安装服务：{}",
                        skipped.len(),
                        skipped.join("、")
                    )
                });
                self.send(Request::McpImportBatch(to_add), Duration::ZERO, window, cx);
            }
            Err(e) => {
                self.error = Some(e);
                cx.notify();
            }
        }
    }

    fn jump_to_existing(&self, server_id: String, window: &mut Window, cx: &mut App) {
        if let Some(cb) = &self.on_select_existing {
            cb(server_id, window, cx);
        } else {
            window.close_sheet(cx);
        }
    }

    fn back(&mut self, cx: &mut Context<Self>) {
        self.reset_request();
        self.step = if matches!(self.step, Step::SkillReview(_)) {
            self.candidates
                .clone()
                .map(Step::SkillsCandidates)
                .unwrap_or_default()
        } else {
            self.candidates = None;
            Step::Catalog
        };
        self.credentials.clear();
        self.selected_agents.clear();
        cx.notify();
    }

    fn buttons(&self, confirm: Option<Button>, cx: &mut Context<Self>) -> Div {
        div()
            .flex()
            .gap_2()
            .items_center()
            .child(
                Button::new("hub-back")
                    .label("返回")
                    .ghost()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .children(confirm)
    }

    fn targets(&self, cx: &mut Context<Self>) -> Div {
        let mut targets = div().flex().flex_col().gap_2().child("分发给哪些 Agent");
        if self.selected_agents.is_empty() {
            targets = targets.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("未勾选特定 Agent 时默认全局可用，添加后也可在分配矩阵调整。"),
            );
        }
        let mut agents = div().flex().flex_wrap().gap_3();
        for agent in &self.agents {
            let name = agent.clone();
            agents = agents.child(
                Checkbox::new(SharedString::from(format!("hub-agent-{agent}")))
                    .label(agent.clone())
                    .checked(self.selected_agents.contains(agent))
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if *checked {
                            this.selected_agents.insert(name.clone());
                        } else {
                            this.selected_agents.remove(&name);
                        }
                        cx.notify();
                    })),
            );
        }
        targets.child(agents)
    }

    fn mcp_manual_tab(&self, cx: &mut Context<Self>) -> Div {
        let current_url = self.manual_url.read(cx).value().trim().to_string();
        let dup_existing = (!current_url.is_empty())
            .then(|| {
                find_installed_mcp_server(&self.existing_mcp, None, Some(&current_url), None, None)
            })
            .flatten();

        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().text_sm().font_medium().child("服务名称"))
            .child(Input::new(&self.manual_label))
            .child(
                div()
                    .text_sm()
                    .font_medium()
                    .child("Streamable HTTP 端点 URL"),
            )
            .child(Input::new(&self.manual_url));

        if let Some(existing) = dup_existing {
            let target_id = existing.id.clone();
            body = body.child(
                div()
                    .p_3()
                    .rounded_md()
                    .bg(cx.theme().warning.opacity(0.12))
                    .border_1()
                    .border_color(cx.theme().warning.opacity(0.35))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(cx.theme().warning)
                            .child(format!(
                                "已存在相同地址的 MCP 服务「{}」（{}），请在列表里直接编辑",
                                existing.label, existing.id
                            )),
                    )
                    .child(
                        Button::new("manual-dup-goto-edit")
                            .label("去编辑")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.jump_to_existing(target_id.clone(), window, cx);
                            })),
                    ),
            );
        }

        body = body.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .font_medium()
                        .child("鉴权请求头与密钥（可选）"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("manual-add-bearer")
                                .label("+ Bearer 令牌")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_manual_header("authorization", true, window, cx);
                                })),
                        )
                        .child(
                            Button::new("manual-add-custom")
                                .label("+ 自定义请求头")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.add_manual_header("CONTEXT7_API_KEY", false, window, cx);
                                })),
                        ),
                ),
        );
        for (idx, row) in self.manual_headers.iter().enumerate() {
            body = body.child(
                div()
                    .p_3()
                    .rounded_md()
                    .border_1()
                    .border_color(cx.theme().border)
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().flex_1().child(Input::new(&row.name)))
                            .child(
                                Checkbox::new(SharedString::from(format!("manual-bearer-{idx}")))
                                    .label("Bearer")
                                    .checked(row.bearer)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(h) = this.manual_headers.get_mut(idx) {
                                            h.bearer = *checked;
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new(SharedString::from(format!("manual-rm-{idx}")))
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
        body.child(self.targets(cx)).child(
            div().pt_2().flex().justify_end().child(
                Button::new("manual-mcp-submit")
                    .label("添加并授权主机")
                    .primary()
                    .disabled(self.busy || dup_existing.is_some())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_manual(window, cx);
                    })),
            ),
        )
    }

    fn mcp_paste_json_tab(&self, cx: &mut Context<Self>) -> Div {
        let raw = self.json_input.read(cx).value().to_string();
        let preview = if raw.trim().is_empty() {
            None
        } else {
            Some(parse_mcp_servers_json(
                &raw,
                Some(self.plugin.clone()),
                vec![],
            ))
        };

        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("粘贴标准 `mcpServers` JSON 片段，自动提取端点与自定义鉴权头并加密写入 KeyPool。"),
            )
            .child(Textarea::new(&self.json_input));

        let mut new_import_count = 0usize;
        if let Some(Ok(items)) = &preview {
            let mut dup_count = 0usize;
            let mut rows_preview = Vec::with_capacity(items.len());
            for item in items {
                let dup = find_installed_mcp_server(
                    &self.existing_mcp,
                    item.id.as_deref(),
                    Some(&item.url),
                    None,
                    None,
                );
                if dup.is_some() {
                    dup_count += 1;
                } else {
                    new_import_count += 1;
                }
                rows_preview.push((item, dup));
            }
            let summary = if new_import_count == 0 {
                format!(
                    "已识别 {} 个服务，但均已安装（请在列表里直接编辑）",
                    items.len()
                )
            } else if dup_count > 0 {
                format!(
                    "已识别 {} 个服务（将导入 {} 个新服务，自动跳过 {} 个已安装服务）：",
                    items.len(),
                    new_import_count,
                    dup_count
                )
            } else {
                format!("已识别 {} 个可导入的远程 MCP 服务：", items.len())
            };
            let mut box_div = div()
                .p_3()
                .rounded_md()
                .bg(cx.theme().muted)
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().font_medium().child(summary));
            for (item, dup) in rows_preview {
                if let Some(existing) = dup {
                    box_div = box_div.child(div().text_xs().text_color(cx.theme().warning).child(
                        format!(
                            "• {} — {} [已添加：{}，将跳过]",
                            item.label, item.url, existing.id
                        ),
                    ));
                } else {
                    let hdr_desc = if item.auth_headers.is_empty() {
                        "无鉴权头".to_string()
                    } else {
                        item.auth_headers
                            .iter()
                            .map(|h| {
                                if h.bearer {
                                    format!("{} (Bearer)", h.name)
                                } else {
                                    h.name.clone()
                                }
                            })
                            .collect::<Vec<_>>()
                            .join("、")
                    };
                    box_div = box_div.child(
                        div()
                            .text_xs()
                            .child(format!("• {} — {} [{}]", item.label, item.url, hdr_desc)),
                    );
                }
            }
            body = body.child(box_div);
        } else if let Some(Err(msg)) = &preview {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().danger)
                    .child(msg.clone()),
            );
        }

        body.child(self.targets(cx)).child(
            div().pt_2().flex().justify_end().child(
                Button::new("json-mcp-import")
                    .label(if new_import_count > 0 {
                        format!("解析并导入 ({new_import_count})")
                    } else {
                        "解析并批量导入".to_string()
                    })
                    .primary()
                    .disabled(self.busy || new_import_count == 0)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_json_import(window, cx);
                    })),
            ),
        )
    }

    fn catalog(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_3();
        if self.capability == Capability::Mcp {
            body = body.child(
                div().flex().gap_2().children(
                    [
                        (McpTab::Registry, "MCP 黄页搜索"),
                        (McpTab::Manual, "手动添加 HTTP"),
                        (McpTab::PasteJson, "粘贴 JSON"),
                    ]
                    .map(|(tab, title)| {
                        let active = self.mcp_tab == tab;
                        Button::new(match tab {
                            McpTab::Registry => "hub-mcp-tab-registry",
                            McpTab::Manual => "hub-mcp-tab-manual",
                            McpTab::PasteJson => "hub-mcp-tab-json",
                        })
                        .label(title)
                        .when(active, |b| b.primary())
                        .when(!active, |b| b.outline())
                        .compact()
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.mcp_tab = tab;
                                this.reset_request();
                                if tab == McpTab::Registry && this.mcp_page.items.is_empty() {
                                    this.search(false, None, Duration::ZERO, window, cx);
                                }
                                cx.notify();
                            },
                        ))
                    }),
                ),
            );
            match self.mcp_tab {
                McpTab::Manual => return body.child(self.mcp_manual_tab(cx)),
                McpTab::PasteJson => return body.child(self.mcp_paste_json_tab(cx)),
                McpTab::Registry => {}
            }
        }
        if self.capability == Capability::Skills {
            body = body.child(div().flex().gap_2().children(
                [(false, "skills.sh 搜索"), (true, "GitHub 链接")].map(|(github, title)| {
                    Button::new(if github {
                        "hub-github"
                    } else {
                        "hub-skills-sh"
                    })
                    .label(title)
                    .when(github == self.github, |button| button.primary())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.github = github;
                        this.reset_request();
                        if !github {
                            this.search(false, None, Duration::ZERO, window, cx);
                        }
                        cx.notify();
                    }))
                }),
            ));
        }
        if self.github {
            return body
                .child("GitHub 仓库或技能目录")
                .child(Input::new(&self.repository))
                .child(
                    Button::new("github-discover")
                        .label("查找技能")
                        .primary()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let repository = this.repository.read(cx).value().to_string();
                            this.send(
                                Request::SkillsDiscover {
                                    repository,
                                    skill: None,
                                },
                                Duration::ZERO,
                                window,
                                cx,
                            );
                        })),
                );
        }
        let (sync, offline) = match self.capability {
            Capability::Mcp => (self.mcp_page.fetched_at, self.mcp_page.offline),
            Capability::Skills => (
                self.skills_page.as_ref().map(|page| page.fetched_at),
                self.skills_page.as_ref().is_some_and(|page| page.offline),
            ),
        };
        body = body.child("搜索关键词").child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(div().flex_1().child(Input::new(&self.query)))
                .child(
                    Button::new("hub-reload")
                        .label("同步远端")
                        .outline()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search(true, None, Duration::ZERO, window, cx);
                        })),
                ),
        );
        if sync.is_some() || self.capability == Capability::Mcp {
            let sync_desc = if sync.is_some() {
                let label = super::live::format_synced_ago(sync);
                if offline {
                    format!("离线模式 · {label}")
                } else {
                    label
                }
            } else {
                String::new()
            };
            let source_line = if self.capability == Capability::Mcp {
                if sync_desc.is_empty() {
                    "数据源：官方精选远程 MCP + Official MCP Registry (registry.modelcontextprotocol.io)".to_string()
                } else {
                    format!("数据源：官方精选远程 MCP + Official MCP Registry · {sync_desc}")
                }
            } else {
                sync_desc
            };
            body = body.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(source_line),
            );
        }
        let word = self.query.read(cx).value();
        let len = word.chars().filter(|c| !c.is_whitespace()).count();
        if self.capability == Capability::Mcp {
            if self.mcp_page.items.is_empty() && !self.busy {
                body = body.child("没有匹配的服务，可尝试切换至「手动添加 HTTP」或「粘贴 JSON」");
            }
            for (i, hit) in self.mcp_page.items.iter().enumerate() {
                let installed = find_installed_mcp_server(
                    &self.existing_mcp,
                    None,
                    None,
                    Some(&hit.name),
                    Some(&hit.title),
                );
                let action_el = if let Some(existing) = installed {
                    let target_id = existing.id.clone();
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .px_2()
                                .py(px(2.))
                                .rounded_sm()
                                .bg(cx.theme().success.opacity(0.14))
                                .text_xs()
                                .text_color(cx.theme().success)
                                .child("已添加"),
                        )
                        .child(
                            Button::new(SharedString::from(format!("hub-mcp-edit-{i}")))
                                .label("去编辑")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.jump_to_existing(target_id.clone(), window, cx);
                                })),
                        )
                        .into_any_element()
                } else {
                    let req = mcp::PreviewRequest {
                        name: hit.name.clone(),
                        version: hit.version.clone(),
                    };
                    Button::new(SharedString::from(format!("hub-mcp-{i}")))
                        .label("查看详情")
                        .disabled(self.busy && !self.refreshing)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.send(Request::McpPreview(req.clone()), Duration::ZERO, window, cx)
                        }))
                        .into_any_element()
                };
                body = body.child(result_row(
                    &hit.title,
                    format!(
                        "{} · {} · {}",
                        hit.name,
                        hit.version,
                        if hit.streamable_http {
                            "Streamable HTTP"
                        } else {
                            "其他传输"
                        }
                    ),
                    &hit.description,
                    action_el,
                    cx,
                ));
            }
            if let Some(cursor) = &self.mcp_page.next_cursor {
                let cursor = cursor.clone();
                body = body.child(
                    Button::new("hub-mcp-next")
                        .label("下一页")
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.search(false, Some(cursor.clone()), Duration::ZERO, window, cx);
                        })),
                );
            }
        } else if len < 2 {
            body = body.child("输入至少 2 个字符可搜索 skills.sh。");
        } else if let Some(page) = &self.skills_page {
            if page.data.is_empty() && !self.busy {
                body = body.child("没有匹配的技能");
            }
            for (i, hit) in page.data.iter().enumerate() {
                let repository = hit.repository.clone();
                let skill = hit.skill_id.clone();
                body = body.child(result_row(
                    &skills::review_text(&hit.name),
                    hit.repository.clone(),
                    "",
                    Button::new(SharedString::from(format!("hub-skill-{i}")))
                        .label("查看来源")
                        .disabled(self.busy && !self.refreshing)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.send(
                                Request::SkillsDiscover {
                                    repository: repository.clone(),
                                    skill: Some(skill.clone()),
                                },
                                Duration::ZERO,
                                window,
                                cx,
                            )
                        }))
                        .into_any_element(),
                    cx,
                ));
            }
        }
        body
    }

    fn mcp_review(&self, preview: &mcp::Preview, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().font_semibold().child(preview.listing.title.clone()))
            .child(format!(
                "{} · {}",
                preview.listing.name, preview.listing.version
            ))
            .child(preview.listing.description.clone());
        for (i, endpoint) in preview.endpoints.iter().enumerate() {
            body = body.child(
                Button::new(SharedString::from(format!("hub-remote-{i}")))
                    .label(endpoint.host.clone())
                    .when(i == self.endpoint, |button| button.primary())
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.set_endpoint(i, window, cx);
                        cx.notify();
                    })),
            );
        }
        for reason in &preview.unavailable {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("当前版本无法接入 · {reason}")),
            );
        }
        let Some(endpoint) = preview.endpoints.get(self.endpoint) else {
            return body.child(self.buttons(None, cx));
        };
        let dup_existing = find_installed_mcp_server(
            &self.existing_mcp,
            None,
            Some(&endpoint.url),
            Some(&preview.listing.name),
            Some(&preview.listing.title),
        );
        body = body.child(div().text_sm().child(endpoint.url.clone()));
        if let Some(existing) = dup_existing {
            let target_id = existing.id.clone();
            let goto_btn = Button::new("hub-mcp-review-goto-edit")
                .label("去编辑现有服务")
                .primary()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.jump_to_existing(target_id.clone(), window, cx);
                }));
            return body
                .child(
                    div()
                        .p_3()
                        .rounded_md()
                        .bg(cx.theme().warning.opacity(0.12))
                        .border_1()
                        .border_color(cx.theme().warning.opacity(0.35))
                        .text_sm()
                        .text_color(cx.theme().warning)
                        .child(format!(
                            "已存在相同服务或端点的 MCP：「{}」（{}），无需重复添加。",
                            existing.label, existing.id
                        )),
                )
                .child(self.buttons(Some(goto_btn), cx));
        }
        body = body.child(format!(
            "确认后授权连接 {}，并执行一次 tools/list 连通测试。",
            endpoint.host
        ));
        for field in &endpoint.headers {
            if let Some(input) = self.credentials.get(&field.name) {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(format!(
                            "{} · {}",
                            field.name,
                            if field.required { "必填" } else { "选填" }
                        ))
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(field.description.clone()),
                        )
                        .child(Input::new(input).mask_toggle()),
                );
            }
        }
        let record = mcp::PreviewRequest {
            name: preview.listing.name.clone(),
            version: preview.listing.version.clone(),
        };
        let (hash, url) = (preview.sha256.clone(), endpoint.url.clone());
        let confirm = Button::new("hub-mcp-confirm")
            .label("确认并添加")
            .primary()
            .disabled(self.busy)
            .on_click(cx.listener(move |this, _, window, cx| {
                let headers = this
                    .credentials
                    .iter()
                    .filter_map(|(name, input)| {
                        let value = input.read(cx).value();
                        (!value.trim().is_empty()).then(|| (name.clone(), value.to_string()))
                    })
                    .collect();
                this.send(
                    Request::McpConfirm(mcp::Confirm {
                        plugin_id: this.plugin.clone(),
                        record: record.clone(),
                        sha256: hash.clone(),
                        url: url.clone(),
                        agents: this.selected_agents.iter().cloned().collect(),
                        headers,
                    }),
                    Duration::ZERO,
                    window,
                    cx,
                );
            }));
        body.child(self.targets(cx))
            .child(self.buttons(Some(confirm), cx))
    }

    fn repo_candidates(&self, repo: &Arc<skills::RepositorySkills>, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(repo.repository())
            .child(format!("提交 {}", repo.commit()));
        for (i, path) in repo.candidates().iter().enumerate() {
            let (repository, selected) = (repo.clone(), path.clone());
            body = body.child(result_row(
                if path.is_empty() {
                    "仓库根目录"
                } else {
                    path
                },
                "SKILL.md".into(),
                "",
                Button::new(SharedString::from(format!("hub-candidate-{i}")))
                    .label("审阅文件")
                    .disabled(self.busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.send(
                            Request::SkillsReview {
                                repository: repository.clone(),
                                path: selected.clone(),
                            },
                            Duration::ZERO,
                            window,
                            cx,
                        )
                    }))
                    .into_any_element(),
                cx,
            ));
        }
        body.child(self.buttons(None, cx))
    }

    fn skill_review(&self, review: &Arc<skills::Review>, cx: &mut Context<Self>) -> Div {
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(div().font_semibold().child(review.name().to_string()))
            .child(review.repository().to_owned())
            .when(!review.subpath().is_empty(), |d| {
                d.child(review.subpath().to_owned())
            })
            .child(div().text_sm().child(format!("提交 {}", review.commit())))
            .child(
                div()
                    .text_sm()
                    .child(format!("SHA-256 {}", review.sha256())),
            )
            .child(if review.findings().is_empty() {
                "静态规则未发现风险信号".into()
            } else {
                format!("静态审阅发现 {} 条信号", review.findings().len())
            });
        for finding in review.findings() {
            let line = finding
                .line
                .map(|line| format!(" · 第 {line} 行"))
                .unwrap_or_default();
            body = body.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().warning)
                    .child(format!("{}{} · {}", finding.path, line, finding.reason)),
            );
        }
        body = body.child("文件清单");
        let mut paths = div().flex().flex_wrap().gap_2();
        for (i, path) in review.paths().enumerate() {
            let file = path.to_owned();
            paths = paths.child(
                Button::new(SharedString::from(format!("hub-file-{i}")))
                    .label(path.to_owned())
                    .when(path == self.file, |button| button.primary())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.file = file.clone();
                        this.file_page = 0;
                        cx.notify();
                    })),
            );
        }
        body = body.child(paths);
        if let Some(file) = review.file(&self.file) {
            const PAGE: usize = 12_000;
            let start = file.floor_char_boundary(self.file_page * PAGE);
            let end = file.floor_char_boundary(((self.file_page + 1) * PAGE).min(file.len()));
            body = body.child(
                div()
                    .bg(cx.theme().muted)
                    .rounded_md()
                    .p_3()
                    .text_sm()
                    .font_family(cx.theme().mono_font_family.clone())
                    .child(skills::review_text(&file[start..end])),
            );
            if file.len() > PAGE {
                body = body.child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("hub-file-prev")
                                .label("上一段")
                                .disabled(self.file_page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.file_page = this.file_page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("hub-file-next")
                                .label("下一段")
                                .disabled(end == file.len())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.file_page += 1;
                                    cx.notify();
                                })),
                        ),
                );
            }
        }
        let review = review.clone();
        let confirm = Button::new("hub-skill-confirm")
            .label("确认并添加")
            .primary()
            .disabled(self.busy)
            .on_click(cx.listener(move |this, _, window, cx| {
                this.send(
                    Request::SkillsConfirm {
                        plugin: this.plugin.clone(),
                        review: review.clone(),
                        agents: this.selected_agents.iter().cloned().collect(),
                    },
                    Duration::ZERO,
                    window,
                    cx,
                )
            }));
        body.child(self.targets(cx))
            .child(self.buttons(Some(confirm), cx))
    }
}

impl Render for DrawerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match &self.step {
            Step::Catalog => self.catalog(cx),
            Step::McpReview(preview) => self.mcp_review(preview, cx),
            Step::SkillsCandidates(repo) => self.repo_candidates(repo, cx),
            Step::SkillReview(review) => self.skill_review(review, cx),
            Step::Added(message) => div()
                .flex()
                .flex_col()
                .gap_3()
                .child(message.clone())
                .child(
                    Button::new("hub-done")
                        .label("完成")
                        .primary()
                        .on_click(|_, window, cx| window.close_sheet(cx)),
                ),
        };
        div()
            .flex()
            .flex_col()
            .gap_3()
            .pb_4()
            .when(self.busy, |d| {
                d.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(if self.refreshing {
                            "正在同步远端目录…"
                        } else {
                            "正在处理…"
                        }),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_color(cx.theme().danger).child(error))
            })
            .child(body)
    }
}

fn result_row(
    title: &str,
    subtitle: String,
    description: &str,
    action: AnyElement,
    cx: &App,
) -> Div {
    div()
        .flex()
        .items_start()
        .justify_between()
        .gap_3()
        .border_b_1()
        .border_color(cx.theme().border)
        .pb_3()
        .child(
            div()
                .flex()
                .flex_1()
                .min_w_0()
                .flex_col()
                .gap_1()
                .child(div().font_semibold().child(title.to_owned()))
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(subtitle),
                )
                .when(!description.is_empty(), |d| {
                    d.child(div().text_sm().child(description.to_owned()))
                }),
        )
        .child(action)
}
