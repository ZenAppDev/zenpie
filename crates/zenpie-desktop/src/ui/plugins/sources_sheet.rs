//! 插件来源管理与从 GitHub 仓库链接直接安装抽屉（支持后台服务与本机 AI 工具/技能库插件自动识别，CPUI 即时模式）。

use std::time::Duration;

use cpui::{Side, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::SourceInfo;

use super::search::with_plugins_ui_mut;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse};
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{c, c_alpha, hairline_h, label, scroll_column, weight};

const SOURCES_SHEET_KEY: &str = "plugin-sources-sheet";

struct InflightSourcesAction {
    reply_rx: oneshot::Receiver<Result<PluginDrawerResponse, String>>,
    success_notice: Option<String>,
    clear_add_inputs: bool,
}

#[derive(Default)]
pub(super) struct SourcesDrawerState {
    pub(super) open: bool,
    opened_in_ui: bool,
    sources: Vec<SourceInfo>,
    repo_url: String,
    source_id: String,
    source_repo: String,
    source_index: String,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    inflight: Option<InflightSourcesAction>,
}

impl SourcesDrawerState {
    pub(super) fn open_and_load(&mut self, tx: &UnboundedSender<Command>) {
        self.open = true;
        self.opened_in_ui = false;
        self.error = None;
        self.notice = None;
        self.start_action(tx, PluginDrawerRequest::ListSources, None, false);
    }

    fn start_action(
        &mut self,
        tx: &UnboundedSender<Command>,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
        clear_add_inputs: bool,
    ) {
        self.busy = true;
        self.error = None;
        self.notice = None;
        let (reply_tx, reply_rx) = oneshot::channel();
        if tx
            .send(Command::PluginAction {
                request: Box::new(request),
                reply: reply_tx,
            })
            .is_err()
        {
            self.busy = false;
            self.error = Some("本地服务连接已关闭".into());
            self.inflight = None;
            return;
        }
        self.inflight = Some(InflightSourcesAction {
            reply_rx,
            success_notice,
            clear_add_inputs,
        });
    }

    fn poll_inflight(&mut self, ui: &mut Ui<'_>) -> bool {
        let Some(mut inflight) = self.inflight.take() else {
            return false;
        };
        match inflight.reply_rx.try_recv() {
            Ok(res) => {
                self.busy = false;
                match res {
                    Ok(PluginDrawerResponse::Sources(list)) => {
                        self.sources = list;
                        self.notice = inflight.success_notice;
                        if inflight.clear_add_inputs {
                            self.source_id.clear();
                            self.source_repo.clear();
                            self.source_index.clear();
                        }
                        false
                    }
                    Ok(PluginDrawerResponse::PreviewReady) => {
                        self.open = false;
                        self.opened_in_ui = false;
                        true
                    }
                    Ok(PluginDrawerResponse::Detail(_)) => false,
                    Err(err) => {
                        self.error = Some(err);
                        false
                    }
                }
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                self.inflight = Some(inflight);
                ui.request_repaint_after(Duration::from_millis(50));
                false
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                self.busy = false;
                self.error = Some("操作响应中断".into());
                false
            }
        }
    }
}

impl ShellView {
    /// 打开右侧 `520px`「从链接安装与管理插件来源」抽屉并加载来源列表。
    pub(super) fn open_plugin_sources_drawer(&self, tx: &UnboundedSender<Command>) {
        with_plugins_ui_mut(self, |st| {
            st.sources.open_and_load(tx);
        });
    }

    /// 渲染插件来源管理抽屉（仅在打开时挂载）。
    pub(super) fn render_plugin_sources_drawer(
        &self,
        ui: &mut Ui<'_>,
        tx: &UnboundedSender<Command>,
    ) {
        let mut drawer = with_plugins_ui_mut(self, |st| std::mem::take(&mut st.sources));
        if !drawer.open {
            with_plugins_ui_mut(self, |st| st.sources = drawer);
            return;
        }

        let close_for_preview = drawer.poll_inflight(ui);
        if close_for_preview {
            ui.close_dialog(SOURCES_SHEET_KEY);
            with_plugins_ui_mut(self, |st| st.sources = drawer);
            return;
        }

        if !drawer.opened_in_ui {
            ui.open_dialog(SOURCES_SHEET_KEY);
            drawer.opened_in_ui = true;
        }

        let p = *self.palette();
        let mut pending_request: Option<(PluginDrawerRequest, Option<String>, bool)> = None;
        let mut validation_error: Option<String> = None;

        ui.sheet(SOURCES_SHEET_KEY)
            .side(Side::Right)
            .size(520.0)
            .title("从链接安装与管理插件来源")
            .children(|ui| {
                scroll_column(ui).pb(16.0).pr(6.0).gap(16.0).children(|ui| {
                    if let Some(err) = &drawer.error {
                        ui.column()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c_alpha(p.error, 0.10))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.error, err);
                            });
                    }
                    if let Some(msg) = &drawer.notice {
                        ui.column()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c(p.surface_container_high))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, msg);
                            });
                    }

                    // Section 1: Install directly from GitHub repository URL
                    ui.column().w_fill().gap(8.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "从 GitHub 仓库链接直接安装")
                            .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "粘贴发布插件包的 GitHub 仓库地址（支持后台服务插件与本机 AI 工具/技能库插件），安装前会先展示权限确认框。",
                        );
                        ui.text_input(&mut drawer.repo_url)
                            .placeholder("https://github.com/owner/zenpie-plugin-demo")
                            .autofocus()
                            .w_fill();
                        ui.row().w_fill().justify_end().children(|ui| {
                            if ui
                                .button(if drawer.busy {
                                    "正在解析…"
                                } else {
                                    "查看所需权限并安装"
                                })
                                .icon(IconName::Link)
                                .primary()
                                .small()
                                .disabled(drawer.busy)
                                .clicked()
                            {
                                let repo = drawer.repo_url.trim().to_string();
                                if repo.is_empty() {
                                    validation_error = Some("请先输入插件 GitHub 仓库地址".into());
                                } else {
                                    pending_request = Some((
                                        PluginDrawerRequest::PreviewInstallRepo { repository: repo },
                                        None,
                                        false,
                                    ));
                                }
                            }
                        });
                    });

                    hairline_h(ui, &p);

                    // Section 2: Subscribed sources list
                    ui.column().w_fill().gap(8.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "已添加的插件来源")
                            .font_weight(weight(600));
                        if drawer.sources.is_empty() && !drawer.busy {
                            label(ui, type_scale::SUB, p.text_secondary, "暂无已添加的插件来源。");
                        }
                        for src in &drawer.sources {
                            ui.key(format!("src-row-{}", src.id), |ui| {
                                ui.row()
                                    .w_fill()
                                    .p(12.0)
                                    .rounded(10.0)
                                    .bg(c(p.surface_container))
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.column().w_fill().gap(3.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_primary,
                                                format!("{} · {}", src.id, src.name),
                                            )
                                            .font_weight(weight(600));
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_secondary,
                                                &src.repository,
                                            )
                                            .truncate();
                                        });
                                        if ui
                                            .button("移除")
                                            .danger()
                                            .ghost()
                                            .small()
                                            .disabled(drawer.busy)
                                            .clicked()
                                        {
                                            let id = src.id.clone();
                                            pending_request = Some((
                                                PluginDrawerRequest::RemoveSource {
                                                    id: id.clone(),
                                                },
                                                Some(format!("已移除插件来源 {id}")),
                                                false,
                                            ));
                                        }
                                    });
                            });
                        }
                    });

                    hairline_h(ui, &p);

                    // Section 3: Add custom community/team source
                    ui.column().w_fill().gap(8.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "添加社区或团队插件来源")
                            .font_weight(weight(600));
                        label(ui, type_scale::CAPTION, p.text_secondary, "来源标识");
                        ui.text_input(&mut drawer.source_id)
                            .placeholder("community-plugins（小写字母、数字或连字符）")
                            .w_fill();
                        label(ui, type_scale::CAPTION, p.text_secondary, "仓库地址（HTTPS）");
                        ui.text_input(&mut drawer.source_repo)
                            .placeholder("https://github.com/org/zenpie-plugins")
                            .w_fill();
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "自定义索引地址（选填）",
                        );
                        ui.text_input(&mut drawer.source_index)
                            .placeholder("留空将自动读取仓库默认 registry.json")
                            .w_fill();
                        ui.row().w_fill().justify_end().children(|ui| {
                            if ui
                                .button("添加来源")
                                .outline()
                                .small()
                                .disabled(drawer.busy)
                                .clicked()
                            {
                                let id = drawer.source_id.trim().to_string();
                                let repository = drawer.source_repo.trim().to_string();
                                let idx = drawer.source_index.trim().to_string();
                                if id.is_empty() || repository.is_empty() {
                                    validation_error =
                                        Some("请填写来源标识与 HTTPS 仓库地址".into());
                                } else {
                                    let index_url = (!idx.is_empty()).then_some(idx);
                                    let notice = format!("已添加插件来源 {id}");
                                    pending_request = Some((
                                        PluginDrawerRequest::AddSource {
                                            id,
                                            repository,
                                            index_url,
                                        },
                                        Some(notice),
                                        true,
                                    ));
                                }
                            }
                        });
                    });
                });
            });

        if ui.dialog_dismissed(SOURCES_SHEET_KEY) {
            drawer.open = false;
            drawer.opened_in_ui = false;
        }
        if let Some(err) = validation_error {
            drawer.error = Some(err);
        }
        if let Some((req, notice, clear)) = pending_request {
            drawer.start_action(tx, req, notice, clear);
        }

        with_plugins_ui_mut(self, |st| st.sources = drawer);
    }
}
