//! Material 3 add-new drawer for `MCP 工具` & `技能库 Skills`.
//!
//! - MCP mode: `在线搜索` | `手动添加` | `粘贴配置` (`mcpServers` JSON import)
//! - Skills mode: `skills.sh 搜索` | `GitHub 链接` with full file & safety review

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName, WindowExt};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_agent::skills_discovery as skills;
use zenpie_api::{AddMcpServerRequest, McpAuthHeaderInput, McpServerInfo, mcp_registry as mcp};

use super::components::weight;
use super::motion::animate_sheet_enter;
use super::*;
use crate::hub::{Request, Response, find_installed_mcp_server, parse_mcp_servers_json};
use crate::matrix::Capability;
use crate::session::Command;

pub(super) type SelectExistingCallback = Rc<dyn Fn(String, &mut Window, &mut App)>;

fn friendly_tool_label(raw: &str) -> String {
    let key = raw.trim().strip_prefix("agent-").unwrap_or(raw.trim());
    match key.to_ascii_lowercase().as_str() {
        "claude" | "claude-code" => "Claude Code".into(),
        "codex" => "Codex".into(),
        "opencode" => "OpenCode".into(),
        "zed" => "Zed".into(),
        "pi" => "Pi".into(),
        "dsh" => "DSH".into(),
        _ => raw.to_string(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum McpTab {
    #[default]
    Registry,
    Manual,
    PasteJson,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum McpRegistrySource {
    #[default]
    All,
    Curated,
    Official,
    Glama,
    Smithery,
}

impl McpRegistrySource {
    const ALL: [Self; 5] = [
        Self::All,
        Self::Curated,
        Self::Official,
        Self::Glama,
        Self::Smithery,
    ];

    fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Curated => "精选",
            Self::Official => "Official",
            Self::Glama => "Glama",
            Self::Smithery => "Smithery",
        }
    }

    fn api_value(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Curated => "curated",
            Self::Official => "official",
            Self::Glama => "glama",
            Self::Smithery => "smithery",
        }
    }

    fn preview_hint(self) -> Option<String> {
        (!matches!(self, Self::All)).then(|| self.api_value().to_string())
    }

    fn source_line_label(self) -> &'static str {
        match self {
            Self::All => "来源：精选 / Official / Glama / Smithery",
            Self::Curated => "来源：ZenPie 官方精选目录",
            Self::Official => "来源：Official MCP Registry",
            Self::Glama => "来源：Glama MCP 目录（glama.ai）",
            Self::Smithery => "来源：Smithery MCP 目录",
        }
    }
}

fn mcp_source_badge(source: Option<&str>) -> Option<&'static str> {
    match source.map(str::trim)?.to_ascii_lowercase().as_str() {
        "curated" => Some("精选"),
        "official" => Some("Official"),
        "glama" => Some("Glama"),
        "smithery" => Some("Smithery"),
        _ => None,
    }
}

/// Normalize a listing/preview `attribution` string into `(display_label, optional_safe_http_url)`.
fn attribution_display_and_url(raw: &str) -> Option<(String, Option<String>)> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let has_unsafe_chars = trimmed.chars().any(|c| c.is_control() || c.is_whitespace());
    if !has_unsafe_chars && (trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        let host = trimmed
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .split(['/', '?', '#'])
            .next()
            .filter(|h| !h.is_empty())
            .unwrap_or(trimmed);
        return Some((host.to_string(), Some(trimmed.to_string())));
    }
    let looks_like_domain = !has_unsafe_chars
        && trimmed.contains('.')
        && trimmed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '/' | '_'));
    if looks_like_domain {
        return Some((trimmed.to_string(), Some(format!("https://{trimmed}"))));
    }
    Some((trimmed.to_string(), None))
}

#[derive(Default)]
enum Step {
    #[default]
    Catalog,
    McpReview(Box<mcp::Preview>),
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
    reduce_motion: bool,
    skipped_import_note: Option<String>,
    selected_agents: BTreeSet<String>,
    query: Entity<InputState>,
    repository: Entity<InputState>,
    github: bool,
    mcp_tab: McpTab,
    mcp_source: McpRegistrySource,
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
    pub(super) reduce_motion: bool,
}

pub(super) fn open(window: &mut Window, cx: &mut App, config: DrawerConfig) {
    let DrawerConfig {
        capability,
        plugin,
        tx,
        agents,
        existing_mcp,
        on_select_existing,
        reduce_motion,
    } = config;
    let query = cx.new(|cx| {
        InputState::new(window, cx).placeholder(match capability {
            Capability::Mcp => "输入关键词搜索（如 github / context7 / notion）",
            Capability::Skills => "搜索 skills.sh 技能（如 rust / react / pdf）",
        })
    });
    let repository = cx.new(|cx| {
        InputState::new(window, cx).placeholder("粘贴 GitHub 仓库地址，如 owner/repo 或完整链接")
    });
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
            reduce_motion,
            skipped_import_note: None,
            selected_agents: BTreeSet::new(),
            query: query.clone(),
            repository,
            github: false,
            mcp_tab: McpTab::Registry,
            mcp_source: McpRegistrySource::All,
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
                Capability::Mcp => "添加 MCP 工具",
                Capability::Skills => "添加技能",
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
                view.error = Some("本地服务连接已断开，请稍后重试".into());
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
                source: Some(self.mcp_source.api_value().to_string()),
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
                self.step = Step::McpReview(Box::new(preview));
                self.set_endpoint(0, window, cx);
            }
            Response::McpServerSaved(info) => {
                self.step = Step::Added(format!("已保存 MCP 工具「{}」", info.label));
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
                    .placeholder("粘贴密钥（自动加密保存在本地）")
            }),
            bearer,
        });
        cx.notify();
    }

    fn submit_manual(&mut self, window: &Window, cx: &mut Context<Self>) {
        let label = self.manual_label.read(cx).value().trim().to_string();
        let url = self.manual_url.read(cx).value().trim().to_string();
        if label.is_empty() || url.is_empty() {
            self.error = Some("请填写工具名称和服务地址".into());
            cx.notify();
            return;
        }
        if let Some(existing) =
            find_installed_mcp_server(&self.existing_mcp, None, Some(&url), None, None)
        {
            self.error = Some(format!(
                "已存在相同地址的工具「{}」（{}），可在列表中直接修改",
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
                self.error = Some("请填写请求头名称，或先移除空行".into());
                cx.notify();
                return;
            }
            if secret.is_empty() {
                self.error = Some(format!("请填写「{name}」对应的密钥"));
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
                        "配置里的服务都已添加过（{}），可在列表中直接修改",
                        skipped.join("、")
                    ));
                    cx.notify();
                    return;
                }
                self.skipped_import_note = (!skipped.is_empty()).then(|| {
                    format!(
                        "已跳过 {} 个已存在的服务：{}",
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
            .pt_2()
            .flex()
            .gap_2()
            .items_center()
            .justify_end()
            .child(
                Button::new("hub-back")
                    .label("返回")
                    .ghost()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.back(cx))),
            )
            .children(confirm)
    }

    /// Clean Material 3 interactive pill selector for assigning which AI tools receive this item.
    fn targets(&self, cx: &mut Context<Self>) -> Div {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let active_bg = cx.theme().sidebar_accent;
        let active_fg = cx.theme().sidebar_accent_foreground;
        let subtle_bg = cx.theme().muted;
        let hover_bg = cx.theme().list_hover;

        let mut targets = div().flex().flex_col().gap_2().child(
            div()
                .text_sm()
                .font_medium()
                .text_color(fg)
                .child("适用 AI 工具"),
        );
        if self.selected_agents.is_empty() {
            targets = targets.child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("不选则默认全部 AI 工具可用，添加后也可随时调整。"),
            );
        }
        let mut pills = div().flex().flex_wrap().gap(px(8.));
        for agent in &self.agents {
            let name = agent.clone();
            let is_on = self.selected_agents.contains(agent);
            pills = pills.child(
                div()
                    .id(SharedString::from(format!("hub-agent-{agent}")))
                    .h(px(30.))
                    .px(px(12.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if is_on { active_bg } else { subtle_bg })
                    .hover(move |d| d.bg(if is_on { active_bg } else { hover_bg }))
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .when(is_on, |d| {
                        d.child(
                            Icon::new(IconName::Check)
                                .size(px(12.))
                                .text_color(active_fg),
                        )
                    })
                    .child(
                        div()
                            .text_sm()
                            .font_weight(weight(if is_on { 600 } else { 500 }))
                            .text_color(if is_on { active_fg } else { fg })
                            .child(friendly_tool_label(agent)),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.selected_agents.contains(&name) {
                            this.selected_agents.remove(&name);
                        } else {
                            this.selected_agents.insert(name.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        targets.child(pills)
    }

    fn segmented_tabs(
        &self,
        id_prefix: &'static str,
        items: &[(&'static str, bool)],
        on_click: impl Fn(&mut Self, usize, &mut Window, &mut Context<Self>) + Clone + 'static,
        cx: &mut Context<Self>,
    ) -> Div {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let track_bg = cx.theme().muted;
        let active_bg = cx.theme().sidebar_accent;
        let active_fg = cx.theme().sidebar_accent_foreground;
        let hover_bg = cx.theme().list_hover;

        let mut track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(track_bg);
        for (idx, (label, active)) in items.iter().enumerate() {
            let active = *active;
            let handler = on_click.clone();
            track = track.child(
                div()
                    .id(SharedString::from(format!("{id_prefix}-{idx}")))
                    .h(px(28.))
                    .px(px(13.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if active {
                        active_bg
                    } else {
                        Hsla::transparent_black()
                    })
                    .hover(move |d| d.bg(if active { active_bg } else { hover_bg }))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_sm()
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .text_color(if active {
                                active_fg
                            } else {
                                muted.blend(fg.opacity(0.2))
                            })
                            .child(*label),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        handler(this, idx, window, cx);
                    })),
            );
        }
        div().flex().child(track)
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
            .child(div().text_sm().font_medium().child("工具名称"))
            .child(Input::new(&self.manual_label))
            .child(div().text_sm().font_medium().child("服务地址 (URL)"))
            .child(Input::new(&self.manual_url));

        if let Some(existing) = dup_existing {
            let target_id = existing.id.clone();
            body = body.child(
                div()
                    .p_3()
                    .rounded_lg()
                    .bg(cx.theme().warning.opacity(0.12))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .text_color(cx.theme().warning)
                            .child(format!(
                                "已存在相同地址的工具「{}」（{}），可在列表中直接修改",
                                existing.label, existing.id
                            )),
                    )
                    .child(
                        Button::new("manual-dup-goto-edit")
                            .label("去修改")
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
                        .child("访问密钥 / 请求头（可选）"),
                )
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("manual-add-bearer")
                                .label("+ Bearer 密钥")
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
                    .rounded_lg()
                    .bg(cx.theme().muted)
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
                    .label("添加服务")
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
                    .child("粘贴常见的 mcpServers JSON 配置，会自动识别服务地址和密钥并加密保存在本地。"),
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
                    "识别到 {} 个服务，均已存在（可在列表中直接修改）",
                    items.len()
                )
            } else if dup_count > 0 {
                format!(
                    "识别到 {} 个服务（新增 {} 个，自动跳过 {} 个已存在）：",
                    items.len(),
                    new_import_count,
                    dup_count
                )
            } else {
                format!("识别到 {} 个可导入的服务：", items.len())
            };
            let mut box_div = div()
                .p_3()
                .rounded_lg()
                .bg(cx.theme().muted)
                .flex()
                .flex_col()
                .gap_2()
                .child(div().text_sm().font_medium().child(summary));
            for (item, dup) in rows_preview {
                if let Some(existing) = dup {
                    box_div = box_div.child(div().text_sm().text_color(cx.theme().warning).child(
                        format!(
                            "· {} ({}) [已添加：{}，将跳过]",
                            item.label, item.url, existing.id
                        ),
                    ));
                } else {
                    let hdr_desc = if item.auth_headers.is_empty() {
                        "免密钥".to_string()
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
                            .text_sm()
                            .child(format!("· {} ({}) [{}]", item.label, item.url, hdr_desc)),
                    );
                }
            }
            body = body.child(box_div);
        } else if let Some(Err(msg)) = &preview {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(msg.clone()),
            );
        }

        body.child(self.targets(cx)).child(
            div().pt_2().flex().justify_end().child(
                Button::new("json-mcp-import")
                    .label(if new_import_count > 0 {
                        format!("导入 {new_import_count} 个服务")
                    } else {
                        "解析并导入".to_string()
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
            body = body.child(self.segmented_tabs(
                "hub-mcp-tab",
                &[
                    ("在线搜索", self.mcp_tab == McpTab::Registry),
                    ("手动添加", self.mcp_tab == McpTab::Manual),
                    ("粘贴配置", self.mcp_tab == McpTab::PasteJson),
                ],
                |this, idx, window, cx| {
                    let tab = match idx {
                        1 => McpTab::Manual,
                        2 => McpTab::PasteJson,
                        _ => McpTab::Registry,
                    };
                    this.mcp_tab = tab;
                    this.reset_request();
                    if tab == McpTab::Registry && this.mcp_page.items.is_empty() {
                        this.search(false, None, Duration::ZERO, window, cx);
                    }
                    cx.notify();
                },
                cx,
            ));
            match self.mcp_tab {
                McpTab::Manual => return body.child(self.mcp_manual_tab(cx)),
                McpTab::PasteJson => return body.child(self.mcp_paste_json_tab(cx)),
                McpTab::Registry => {}
            }
        }
        if self.capability == Capability::Skills {
            body = body.child(self.segmented_tabs(
                "hub-skills-tab",
                &[
                    ("skills.sh 搜索", !self.github),
                    ("GitHub 链接", self.github),
                ],
                |this, idx, window, cx| {
                    let github = idx == 1;
                    this.github = github;
                    this.reset_request();
                    if !github {
                        this.search(false, None, Duration::ZERO, window, cx);
                    }
                    cx.notify();
                },
                cx,
            ));
        }
        if self.github {
            return body
                .child(div().text_sm().font_medium().child("GitHub 仓库或技能目录"))
                .child(Input::new(&self.repository))
                .child(
                    div().flex().justify_end().child(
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
                    ),
                );
        }
        let (sync, offline) = match self.capability {
            Capability::Mcp => (self.mcp_page.fetched_at, self.mcp_page.offline),
            Capability::Skills => (
                self.skills_page.as_ref().map(|page| page.fetched_at),
                self.skills_page.as_ref().is_some_and(|page| page.offline),
            ),
        };
        body = body.child(
            div()
                .flex()
                .gap_2()
                .items_center()
                .child(div().flex_1().child(Input::new(&self.query)))
                .child(
                    Button::new("hub-reload")
                        .label("刷新列表")
                        .outline()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search(true, None, Duration::ZERO, window, cx);
                        })),
                ),
        );
        if self.capability == Capability::Mcp {
            body = body.child(self.mcp_source_chips(cx));
        }
        if sync.is_some() || self.capability == Capability::Mcp {
            let sync_desc = if sync.is_some() {
                let label = super::live::format_synced_ago(sync);
                if offline {
                    format!("离线缓存 · {label}")
                } else {
                    label
                }
            } else {
                String::new()
            };
            let source_line = if self.capability == Capability::Mcp {
                let prefix = self.mcp_source.source_line_label();
                if sync_desc.is_empty() {
                    prefix.to_string()
                } else {
                    format!("{prefix} · {sync_desc}")
                }
            } else {
                sync_desc
            };
            body = body.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(source_line),
            );
        }
        let word = self.query.read(cx).value();
        let len = word.chars().filter(|c| !c.is_whitespace()).count();
        if self.capability == Capability::Mcp {
            if self.mcp_page.items.is_empty() && !self.busy {
                body = body.child(
                    div()
                        .py_3()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("没有找到匹配的工具，可切换到「手动添加」或「粘贴配置」。"),
                );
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
                                .text_sm()
                                .text_color(cx.theme().success)
                                .child("已添加"),
                        )
                        .child(
                            Button::new(SharedString::from(format!("hub-mcp-edit-{i}")))
                                .label("去修改")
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
                        source: hit
                            .source
                            .clone()
                            .or_else(|| self.mcp_source.preview_hint()),
                    };
                    Button::new(SharedString::from(format!("hub-mcp-{i}")))
                        .label("查看详情")
                        .outline()
                        .compact()
                        .disabled(self.busy && !self.refreshing)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.send(Request::McpPreview(req.clone()), Duration::ZERO, window, cx)
                        }))
                        .into_any_element()
                };
                let source_badge = mcp_source_badge(hit.source.as_deref());
                let attribution = hit
                    .attribution
                    .as_deref()
                    .and_then(attribution_display_and_url);
                body = body.child(mcp_result_row(
                    i,
                    &hit.title,
                    source_badge,
                    format!(
                        "{} · {} · {}",
                        hit.name,
                        hit.version,
                        if hit.streamable_http {
                            "在线服务"
                        } else {
                            "暂不支持直连"
                        }
                    ),
                    &hit.description,
                    attribution,
                    action_el,
                    cx,
                ));
            }
            if let Some(cursor) = &self.mcp_page.next_cursor {
                let cursor = cursor.clone();
                body = body.child(
                    Button::new("hub-mcp-next")
                        .label("加载更多")
                        .outline()
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.search(false, Some(cursor.clone()), Duration::ZERO, window, cx);
                        })),
                );
            }
        } else if len < 2 {
            body = body.child(
                div()
                    .py_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("输入至少 2 个字符开始搜索 skills.sh 公开技能。"),
            );
        } else if let Some(page) = &self.skills_page {
            if page.data.is_empty() && !self.busy {
                body = body.child(
                    div()
                        .py_3()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child("没有找到匹配的技能。"),
                );
            }
            for (i, hit) in page.data.iter().enumerate() {
                let repository = hit.repository.clone();
                let skill = hit.skill_id.clone();
                body = body.child(result_row(
                    &skills::review_text(&hit.name),
                    hit.repository.clone(),
                    "",
                    Button::new(SharedString::from(format!("hub-skill-{i}")))
                        .label("查看内容")
                        .outline()
                        .compact()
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

    fn mcp_source_chips(&self, cx: &mut Context<Self>) -> Div {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let active_bg = cx.theme().sidebar_accent;
        let active_fg = cx.theme().sidebar_accent_foreground;
        let subtle_bg = cx.theme().muted;
        let hover_bg = cx.theme().list_hover;

        let mut row = div().flex().flex_wrap().items_center().gap(px(6.));
        for source in McpRegistrySource::ALL {
            let active = self.mcp_source == source;
            row = row.child(
                div()
                    .id(SharedString::from(format!(
                        "hub-mcp-source-{}",
                        source.api_value()
                    )))
                    .h(px(26.))
                    .px(px(10.))
                    .rounded_full()
                    .cursor_pointer()
                    .bg(if active { active_bg } else { subtle_bg })
                    .hover(move |d| d.bg(if active { active_bg } else { hover_bg }))
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .text_color(if active {
                                active_fg
                            } else {
                                muted.blend(fg.opacity(0.25))
                            })
                            .child(source.label()),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                        if this.mcp_source == source {
                            return;
                        }
                        this.mcp_source = source;
                        this.mcp_page = mcp::SearchPage::default();
                        this.search(false, None, Duration::ZERO, window, cx);
                    })),
            );
        }
        row
    }

    fn mcp_review(&self, preview: &mcp::Preview, cx: &mut Context<Self>) -> Div {
        let source_badge = mcp_source_badge(preview.listing.source.as_deref());
        let attribution = preview
            .attribution
            .as_deref()
            .or(preview.listing.attribution.as_deref())
            .and_then(attribution_display_and_url);
        let mut title_row = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .child(div().font_semibold().child(preview.listing.title.clone()));
        if let Some(badge) = source_badge {
            title_row = title_row.child(source_badge_pill(badge, cx));
        }
        let mut body = div()
            .flex()
            .flex_col()
            .gap_3()
            .child(title_row)
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!(
                        "{} · {}",
                        preview.listing.name, preview.listing.version
                    )),
            )
            .when_some(attribution, |d, (label, url)| {
                d.child(attribution_tag("hub-mcp-review-attr", label, url, cx))
            })
            .child(div().text_sm().child(preview.listing.description.clone()));
        for (i, endpoint) in preview.endpoints.iter().enumerate() {
            body = body.child(
                Button::new(SharedString::from(format!("hub-remote-{i}")))
                    .label(endpoint.host.clone())
                    .when(i == self.endpoint, |button| button.primary())
                    .when(i != self.endpoint, |button| button.outline())
                    .compact()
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
                    .child(format!("当前版本暂不可用 · {reason}")),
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
        body = body.child(
            div()
                .text_sm()
                .font_family(cx.theme().mono_font_family.clone())
                .child(endpoint.url.clone()),
        );
        if let Some(existing) = dup_existing {
            let target_id = existing.id.clone();
            let goto_btn = Button::new("hub-mcp-review-goto-edit")
                .label("去修改现有工具")
                .primary()
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.jump_to_existing(target_id.clone(), window, cx);
                }));
            return body
                .child(
                    div()
                        .p_3()
                        .rounded_lg()
                        .bg(cx.theme().warning.opacity(0.12))
                        .text_sm()
                        .text_color(cx.theme().warning)
                        .child(format!(
                            "已存在相同工具「{}」（{}），无需重复添加。",
                            existing.label, existing.id
                        )),
                )
                .child(self.buttons(Some(goto_btn), cx));
        }
        body = body.child(
            div()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(format!(
                    "确认后将连接 {} 并自动检测可用工具。",
                    endpoint.host
                )),
        );
        for field in &endpoint.headers {
            if let Some(input) = self.credentials.get(&field.name) {
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_1()
                        .child(div().text_sm().font_medium().child(format!(
                            "{} · {}",
                            field.name,
                            if field.required { "必填" } else { "选填" }
                        )))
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
            source: preview
                .listing
                .source
                .clone()
                .or_else(|| self.mcp_source.preview_hint()),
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
            .child(div().font_semibold().child(repo.repository().to_string()))
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("版本 {}", repo.commit())),
            );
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
                    .label("查看内容")
                    .outline()
                    .compact()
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
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(review.repository().to_owned()),
            )
            .when(!review.subpath().is_empty(), |d| {
                d.child(
                    div()
                        .text_sm()
                        .font_family(cx.theme().mono_font_family.clone())
                        .child(review.subpath().to_owned()),
                )
            })
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!(
                        "版本 {} · 校验摘要 {}",
                        review.commit(),
                        review.sha256()
                    )),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(if review.findings().is_empty() {
                        cx.theme().success
                    } else {
                        cx.theme().warning
                    })
                    .child(if review.findings().is_empty() {
                        "安全检查通过，未发现异常内容".to_string()
                    } else {
                        format!("安全检查发现 {} 条需要注意的内容", review.findings().len())
                    }),
            );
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
        body = body.child(div().text_sm().font_medium().child("包含文件"));
        let mut paths = div().flex().flex_wrap().gap_2();
        for (i, path) in review.paths().enumerate() {
            let file = path.to_owned();
            paths = paths.child(
                Button::new(SharedString::from(format!("hub-file-{i}")))
                    .label(path.to_owned())
                    .when(path == self.file, |button| button.primary())
                    .when(path != self.file, |button| button.outline())
                    .compact()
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
                    .rounded_lg()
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
                                .outline()
                                .compact()
                                .disabled(self.file_page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.file_page = this.file_page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("hub-file-next")
                                .label("下一段")
                                .outline()
                                .compact()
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
                .child(div().text_sm().child(message.clone()))
                .child(
                    div().flex().justify_end().child(
                        Button::new("hub-done")
                            .label("完成")
                            .primary()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    ),
                ),
        };
        let container = div()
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
                            "正在刷新在线目录…"
                        } else {
                            "正在处理…"
                        }),
                )
            })
            .when_some(self.error.clone(), |d, error| {
                d.child(div().text_sm().text_color(cx.theme().danger).child(error))
            })
            .child(body);

        animate_sheet_enter(container, "hub-drawer-sheet-body", self.reduce_motion)
    }
}

fn source_badge_pill(label: &'static str, cx: &App) -> Div {
    div()
        .flex_none()
        .px(px(7.))
        .py(px(1.))
        .rounded_full()
        .bg(cx.theme().muted)
        .text_xs()
        .font_weight(weight(500))
        .text_color(cx.theme().muted_foreground)
        .child(label)
}

fn attribution_tag(
    id: impl Into<SharedString>,
    label: String,
    url: Option<String>,
    cx: &App,
) -> AnyElement {
    let text_color = cx.theme().muted_foreground;
    let hover_bg = cx.theme().list_hover;
    let display = format!("数据来源：{label}");
    if let Some(href) = url {
        div()
            .flex()
            .child(
                div()
                    .id(id.into())
                    .px(px(6.))
                    .py(px(1.))
                    .rounded(px(5.))
                    .cursor_pointer()
                    .hover(move |d| d.bg(hover_bg))
                    .text_xs()
                    .text_color(text_color)
                    .child(format!("{display} ↗"))
                    .on_click(move |_: &ClickEvent, _, cx| {
                        cx.open_url(&href);
                    }),
            )
            .into_any_element()
    } else {
        div()
            .text_xs()
            .text_color(text_color)
            .child(display)
            .into_any_element()
    }
}

#[allow(clippy::too_many_arguments)]
fn mcp_result_row(
    idx: usize,
    title: &str,
    source_badge: Option<&'static str>,
    subtitle: String,
    description: &str,
    attribution: Option<(String, Option<String>)>,
    action: AnyElement,
    cx: &App,
) -> Div {
    let mut header = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(6.))
        .child(div().font_semibold().child(title.to_owned()));
    if let Some(badge) = source_badge {
        header = header.child(source_badge_pill(badge, cx));
    }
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
                .child(header)
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(subtitle),
                )
                .when(!description.is_empty(), |d| {
                    d.child(div().text_sm().child(description.to_owned()))
                })
                .when_some(attribution, |d, (label, url)| {
                    d.child(attribution_tag(
                        format!("hub-mcp-attr-{idx}"),
                        label,
                        url,
                        cx,
                    ))
                }),
        )
        .child(action)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn mcp_registry_source_maps_labels_and_api_values() {
        assert_eq!(McpRegistrySource::ALL.len(), 5);
        assert_eq!(McpRegistrySource::All.label(), "全部");
        assert_eq!(McpRegistrySource::All.api_value(), "all");
        assert_eq!(McpRegistrySource::All.preview_hint(), None);
        assert_eq!(McpRegistrySource::Curated.label(), "精选");
        assert_eq!(McpRegistrySource::Official.label(), "Official");
        assert_eq!(McpRegistrySource::Glama.label(), "Glama");
        assert_eq!(McpRegistrySource::Smithery.label(), "Smithery");
        assert_eq!(
            McpRegistrySource::Glama.preview_hint().as_deref(),
            Some("glama")
        );
    }

    #[core::prelude::v1::test]
    fn mcp_source_badge_formats_known_sources_case_insensitively() {
        assert_eq!(mcp_source_badge(Some("curated")), Some("精选"));
        assert_eq!(mcp_source_badge(Some("Official")), Some("Official"));
        assert_eq!(mcp_source_badge(Some(" GLAMA ")), Some("Glama"));
        assert_eq!(mcp_source_badge(Some("smithery")), Some("Smithery"));
        assert_eq!(mcp_source_badge(Some("")), None);
        assert_eq!(mcp_source_badge(None), None);
    }

    #[core::prelude::v1::test]
    fn attribution_display_and_url_normalizes_domains_and_safe_urls() {
        assert_eq!(
            attribution_display_and_url("glama.ai"),
            Some(("glama.ai".into(), Some("https://glama.ai".into())))
        );
        assert_eq!(
            attribution_display_and_url("https://glama.ai/mcp/servers/demo"),
            Some((
                "glama.ai".into(),
                Some("https://glama.ai/mcp/servers/demo".into())
            ))
        );
        assert_eq!(
            attribution_display_and_url("Glama Directory"),
            Some(("Glama Directory".into(), None))
        );
        assert_eq!(attribution_display_and_url("   "), None);
    }
}
