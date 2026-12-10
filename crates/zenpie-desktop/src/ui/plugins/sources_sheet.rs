//! 插件来源管理与从 GitHub 仓库链接直接安装抽屉（支持后台服务与本机 AI 工具/技能库插件自动识别）。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::{ActiveTheme, IconName, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::SourceInfo;

use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse};
use crate::session::Command;

pub(super) struct SourcesDrawerView {
    tx: UnboundedSender<Command>,
    sources: Vec<SourceInfo>,
    repo_url: Entity<InputState>,
    source_id: Entity<InputState>,
    source_repo: Entity<InputState>,
    source_index: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    _task: Option<Task<()>>,
}

pub(super) fn open_sources_drawer(window: &mut Window, cx: &mut App, tx: UnboundedSender<Command>) {
    let repo_url = cx.new(|cx| {
        InputState::new(window, cx).placeholder("https://github.com/owner/zenpie-plugin-demo")
    });
    let source_id = cx.new(|cx| {
        InputState::new(window, cx).placeholder("community-plugins（小写字母、数字或连字符）")
    });
    let source_repo = cx
        .new(|cx| InputState::new(window, cx).placeholder("https://github.com/org/zenpie-plugins"));
    let source_index = cx
        .new(|cx| InputState::new(window, cx).placeholder("留空将自动读取仓库默认 registry.json"));
    let view = cx.new(|cx: &mut Context<SourcesDrawerView>| {
        let mut this = SourcesDrawerView {
            tx,
            sources: Vec::new(),
            repo_url: repo_url.clone(),
            source_id,
            source_repo,
            source_index,
            busy: false,
            error: None,
            notice: None,
            _task: None,
        };
        this.run_action(PluginDrawerRequest::ListSources, None, false, window, cx);
        this
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            repo_url.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title("从链接安装与管理插件来源")
            .child(view.clone())
    });
}

impl SourcesDrawerView {
    fn run_action(
        &mut self,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
        clear_add_inputs: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        self.notice = None;
        let tx = self.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(Command::PluginAction {
                    request: Box::new(request),
                    reply: reply_tx,
                })
                .is_err()
            {
                let _ = this.update_in(cx, |view, _, cx| {
                    view.busy = false;
                    view.error = Some("本地服务连接已关闭".into());
                    cx.notify();
                });
                return;
            }
            let res = reply_rx
                .await
                .unwrap_or_else(|_| Err("操作响应中断".into()));
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match res {
                    Ok(PluginDrawerResponse::Sources(list)) => {
                        view.sources = list;
                        view.notice = success_notice;
                        if clear_add_inputs {
                            view.source_id
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            view.source_repo
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            view.source_index
                                .update(cx, |s, cx| s.set_value("", window, cx));
                        }
                    }
                    Ok(PluginDrawerResponse::PreviewReady) => {
                        window.close_sheet(cx);
                    }
                    Ok(PluginDrawerResponse::Detail(_)) => {}
                    Err(err) => {
                        view.error = Some(err);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for SourcesDrawerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut source_list = div().flex_shrink_0().flex().flex_col().gap(px(8.));
        if self.sources.is_empty() && !self.busy {
            source_list = source_list.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("暂无已添加的插件来源。"),
            );
        }
        for src in &self.sources {
            let rm_id = src.id.clone();
            source_list = source_list.child(
                div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(cx.theme().muted)
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font_semibold()
                                    .text_sm()
                                    .child(format!("{} · {}", src.id, src.name)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(src.repository.clone()),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("rm-src-{}", src.id)))
                            .label("移除")
                            .danger()
                            .ghost()
                            .compact()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let label = rm_id.clone();
                                this.run_action(
                                    PluginDrawerRequest::RemoveSource { id: rm_id.clone() },
                                    Some(format!("已移除插件来源 {label}")),
                                    false,
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );
        }

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .pb(px(16.))
            .pr(px(6.))
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(cx.theme().danger.opacity(0.10))
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(err),
                )
            })
            .when_some(self.notice.clone(), |d, msg| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(cx.theme().muted)
                        .text_sm()
                        .child(msg),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("从 GitHub 仓库链接直接安装"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("粘贴发布插件包的 GitHub 仓库地址（支持后台服务插件与本机 AI 工具/技能库插件），安装前会先展示权限确认框。"),
                    )
                    .child(Input::new(&self.repo_url))
                    .child(
                        div().flex().justify_end().child(
                            Button::new("preview-repo-install")
                                .label(if self.busy {
                                    "正在解析…"
                                } else {
                                    "查看所需权限并安装"
                                })
                                .icon(IconName::Github)
                                .primary()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let repo =
                                        this.repo_url.read(cx).value().trim().to_string();
                                    if repo.is_empty() {
                                        this.error = Some("请先输入插件 GitHub 仓库地址".into());
                                        cx.notify();
                                        return;
                                    }
                                    this.run_action(
                                        PluginDrawerRequest::PreviewInstallRepo {
                                            repository: repo,
                                        },
                                        None,
                                        false,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
            .child(div().h(px(1.)).w_full().bg(cx.theme().border))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("已添加的插件来源"))
                    .child(source_list),
            )
            .child(div().h(px(1.)).w_full().bg(cx.theme().border))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("添加社区或团队插件来源"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("来源标识"),
                    )
                    .child(Input::new(&self.source_id))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("仓库地址（HTTPS）"),
                    )
                    .child(Input::new(&self.source_repo))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("自定义索引地址（选填）"),
                    )
                    .child(Input::new(&self.source_index))
                    .child(
                        div().flex().justify_end().child(
                            Button::new("add-plugin-source")
                                .label("添加来源")
                                .outline()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let id =
                                        this.source_id.read(cx).value().trim().to_string();
                                    let repository =
                                        this.source_repo.read(cx).value().trim().to_string();
                                    let idx =
                                        this.source_index.read(cx).value().trim().to_string();
                                    if id.is_empty() || repository.is_empty() {
                                        this.error =
                                            Some("请填写来源标识与 HTTPS 仓库地址".into());
                                        cx.notify();
                                        return;
                                    }
                                    let index_url = (!idx.is_empty()).then_some(idx);
                                    let notice = format!("已添加插件来源 {id}");
                                    this.run_action(
                                        PluginDrawerRequest::AddSource {
                                            id,
                                            repository,
                                            index_url,
                                        },
                                        Some(notice),
                                        true,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
    }
}
