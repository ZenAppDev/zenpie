//! 原生黄页抽屉，保留已缓存的列表，直到后台刷新完成。

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_agent::skills_discovery as skills;
use zenpie_api::mcp_registry as mcp;

use super::*;
use crate::hub::{Request, Response};
use crate::matrix::Capability;
use crate::session::Command;

#[derive(Default)]
enum Step {
    #[default]
    Catalog,
    McpReview(mcp::Preview),
    SkillsCandidates(Arc<skills::RepositorySkills>),
    SkillReview(Arc<skills::Review>),
    Added(String),
}

struct DrawerView {
    capability: Capability,
    plugin: String,
    tx: UnboundedSender<Command>,
    agents: Vec<String>,
    selected_agents: BTreeSet<String>,
    query: Entity<InputState>,
    repository: Entity<InputState>,
    github: bool,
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

pub(super) fn open(
    window: &mut Window,
    cx: &mut App,
    capability: Capability,
    plugin: String,
    tx: UnboundedSender<Command>,
    agents: Vec<String>,
) {
    let query = cx.new(|cx| InputState::new(window, cx));
    let repository = cx.new(|cx| InputState::new(window, cx));
    let view = cx.new(|cx: &mut Context<DrawerView>| {
        let subscription =
            cx.subscribe_in(&query, window, |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change)
                    && matches!(this.step, Step::Catalog)
                    && !this.github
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
            selected_agents: BTreeSet::new(),
            query: query.clone(),
            repository,
            github: false,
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
            .size(px(520.))
            .overlay_closable(false)
            .title(match capability {
                Capability::Mcp => "从 Official MCP Registry 添加",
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
                self.step = Step::Added(message);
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
                    .child("未选中 Agent，添加后可在分配矩阵调整。"),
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

    fn catalog(&self, cx: &mut Context<Self>) -> Div {
        let mut body = div().flex().flex_col().gap_3();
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
                        .label("刷新")
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.search(true, None, Duration::ZERO, window, cx);
                        })),
                ),
        );
        if sync.is_some() {
            let label = super::live::format_synced_ago(sync);
            body = body.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if offline {
                        format!("离线缓存 · {label}")
                    } else {
                        label
                    }),
            );
        }
        let word = self.query.read(cx).value();
        let len = word.chars().filter(|c| !c.is_whitespace()).count();
        if self.capability == Capability::Mcp {
            if len > 0 && len < 3 {
                body = body.child("输入至少 3 个字符可搜索官方目录，当前显示本地匹配。");
            }
            if self.mcp_page.items.is_empty() && !self.busy {
                body = body.child("没有匹配的服务");
            }
            for (i, hit) in self.mcp_page.items.iter().enumerate() {
                let req = mcp::PreviewRequest {
                    name: hit.name.clone(),
                    version: hit.version.clone(),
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
                    Button::new(SharedString::from(format!("hub-mcp-{i}")))
                        .label("查看详情")
                        .disabled(self.busy && !self.refreshing)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.send(Request::McpPreview(req.clone()), Duration::ZERO, window, cx)
                        })),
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
                        })),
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
        body = body
            .child(div().text_sm().child(endpoint.url.clone()))
            .child(format!(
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
                        .child(Input::new(input)),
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
                    })),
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
                    .font_family("monospace")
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
                            "正在刷新目录…"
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

fn result_row(title: &str, subtitle: String, description: &str, button: Button, cx: &App) -> Div {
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
        .child(button)
}
