//! 插件来源管理与从 GitHub 仓库链接直接安装抽屉（支持后台服务与本机 AI 工具/技能库插件自动识别，CPUI 即时模式）。

use std::time::Duration;

use cpui::{Color, Key, Place, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::SourceInfo;

use super::search::{record_debug_bounds, with_plugins_ui_mut};
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse};
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, hairline_h, hairline_v, label, pointer_on_hover, scroll_column, state_layer_hover,
    weight,
};
use crate::ui::motion::{motion_for, overlay_shadow};

const OFFICIAL_SOURCE_DISPLAY_NAME: &str = "ZenPie Official Plugins @ ZenAppDev";

fn is_official_plugins_source(src: &SourceInfo) -> bool {
    let repo = src
        .repository
        .trim()
        .trim_end_matches('/')
        .trim_end_matches(".git");
    src.id == "official" || repo.eq_ignore_ascii_case("https://github.com/ZenAppDev/zenpie-plugins")
}

fn format_source_display_title(src: &SourceInfo) -> String {
    if is_official_plugins_source(src) {
        return OFFICIAL_SOURCE_DISPLAY_NAME.to_string();
    }
    let name = src.name.trim();
    if name.is_empty() || name == src.id {
        src.id.clone()
    } else {
        format!("{} · {name}", src.id)
    }
}

struct InflightSourcesAction {
    reply_rx: oneshot::Receiver<Result<PluginDrawerResponse, String>>,
    success_notice: Option<String>,
    clear_add_inputs: bool,
}

#[derive(Default)]
pub(super) struct SourcesDrawerState {
    pub(super) open: bool,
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
    /// 打开右侧 `520px`「管理插件源」滑出式抽屉并加载来源列表。
    pub(super) fn open_plugin_sources_drawer(&self, tx: &UnboundedSender<Command>) {
        with_plugins_ui_mut(self, |st| {
            st.sources.open_and_load(tx);
        });
    }

    /// 渲染右侧 `520px` 滑出式插件来源管理抽屉（与插件配置抽屉保持完全一致的容器、动效与交互规范）。
    pub(super) fn render_plugin_sources_drawer(
        &self,
        ui: &mut Ui<'_>,
        tx: &UnboundedSender<Command>,
    ) {
        let mut drawer = with_plugins_ui_mut(self, |st| std::mem::take(&mut st.sources));
        if drawer.open && drawer.poll_inflight(ui) {
            with_plugins_ui_mut(self, |st| st.sources = drawer);
            return;
        }

        let is_open = drawer.open;
        let progress = ui.animate_with(
            "plugin-sources-slide-over",
            if is_open { 1.0 } else { 0.0 },
            motion_for(self.reduce_motion(), 0.18),
        );
        if progress <= 0.0 {
            with_plugins_ui_mut(self, |st| st.sources = drawer);
            return;
        }

        let p = *self.palette();
        let scrim_base = if p.is_dark() { 0.44 } else { 0.24 };
        let slide_offset = 24.0 * (1.0 - progress);
        let (blur, oy, shadow_col) = overlay_shadow(&p);
        let hover_bg = state_layer_hover(&p, false);
        let mut close_requested = false;
        let mut pending_request: Option<(PluginDrawerRequest, Option<String>, bool)> = None;
        let mut validation_error: Option<String> = None;

        ui.overlay(Place::Fill)
            .flex_row()
            .bg(Color::hex(0x000000).alpha(scrim_base * progress))
            .children(|ui| {
                let (_, scrim_resp) = ui.column().fill().children_with_response(|_| {});
                record_debug_bounds(self, "sources-drawer-backdrop", scrim_resp.rect());
                if scrim_resp.clicked() {
                    close_requested = true;
                }

                let (_, panel_resp) = ui
                    .row()
                    .w(size::DRAWER_W)
                    .h_fill()
                    .overflow_hidden()
                    .offset(slide_offset, 0.0)
                    .opacity(progress)
                    .bg(c_alpha(p.elevated, p.elevated_alpha))
                    .shadow(blur, oy, shadow_col)
                    .children_with_response(|ui| {
                        hairline_v(ui, &p);
                        ui.column().fill().overflow_hidden().children(|ui| {
                            // 顶部标准抽屉标题栏
                            ui.row()
                                .w_fill()
                                .px(20.0)
                                .py(16.0)
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.column().w_fill().gap(2.0).children(|ui| {
                                        label(ui, type_scale::GROUP, p.text_primary, "管理插件源")
                                            .font_weight(weight(600));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            "从 GitHub 仓库直装插件，或维护已订阅的插件目录来源",
                                        );
                                    });
                                    let (_, close_resp) = ui
                                        .row()
                                        .size(28.0, 28.0)
                                        .rounded_full()
                                        .hover(|s| s.bg(hover_bg))
                                        .center()
                                        .children_with_response(|ui| {
                                            ui.icon(IconName::Close)
                                                .size(15.0)
                                                .text_color(c(p.text_secondary));
                                        });
                                    pointer_on_hover(ui, &close_resp);
                                    record_debug_bounds(
                                        self,
                                        "sources-drawer-close",
                                        close_resp.rect(),
                                    );
                                    if close_resp.clicked() {
                                        close_requested = true;
                                    }
                                });
                            hairline_h(ui, &p);

                            scroll_column(ui)
                                .px(20.0)
                                .py(16.0)
                                .gap(16.0)
                                .children(|ui| {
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
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            "从 GitHub 仓库链接直接安装",
                                        )
                                        .font_weight(weight(600));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            "粘贴发布插件包的 GitHub 仓库地址（支持后台服务插件与本机 AI 工具/技能库插件），安装前会先展示权限确认框。",
                                        );
                                        ui.text_input(&mut drawer.repo_url)
                                            .placeholder(
                                                "https://github.com/owner/zenpie-plugin-demo",
                                            )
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
                                                    validation_error =
                                                        Some("请先输入插件 GitHub 仓库地址".into());
                                                } else {
                                                    pending_request = Some((
                                                        PluginDrawerRequest::PreviewInstallRepo {
                                                            repository: repo,
                                                        },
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
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            "已添加的插件来源",
                                        )
                                        .font_weight(weight(600));
                                        if drawer.sources.is_empty() && !drawer.busy {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "暂无已添加的插件来源。",
                                            );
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
                                                        ui.column().w_fill().gap(3.0).children(
                                                            |ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    p.text_primary,
                                                                    format_source_display_title(
                                                                        src,
                                                                    ),
                                                                )
                                                                .font_weight(weight(600));
                                                                label(
                                                                    ui,
                                                                    type_scale::CAPTION,
                                                                    p.text_secondary,
                                                                    &src.repository,
                                                                )
                                                                .truncate();
                                                            },
                                                        );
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
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            "添加社区或团队插件来源",
                                        )
                                        .font_weight(weight(600));
                                        label(ui, type_scale::CAPTION, p.text_secondary, "来源标识");
                                        ui.text_input(&mut drawer.source_id)
                                            .placeholder("community-plugins（小写字母、数字或连字符）")
                                            .w_fill();
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            "仓库地址（HTTPS）",
                                        );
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
                                                let repository =
                                                    drawer.source_repo.trim().to_string();
                                                let idx = drawer.source_index.trim().to_string();
                                                if id.is_empty() || repository.is_empty() {
                                                    validation_error = Some(
                                                        "请填写来源标识与 HTTPS 仓库地址".into(),
                                                    );
                                                } else {
                                                    let index_url =
                                                        (!idx.is_empty()).then_some(idx);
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
                    });
                record_debug_bounds(self, "sources-drawer-panel", panel_resp.rect());
            });

        if is_open && ui.take_key(Key::Escape) {
            close_requested = true;
        }
        if close_requested {
            drawer.open = false;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_official_and_custom_source_display_titles() {
        let official_default = SourceInfo {
            id: "official".into(),
            name: "ZenPie Official Plugins".into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
            index_url: String::new(),
            enabled: true,
        };
        assert_eq!(
            format_source_display_title(&official_default),
            "ZenPie Official Plugins @ ZenAppDev"
        );

        let official_by_repo = SourceInfo {
            id: "zenpie-plugins".into(),
            name: "zenpie-plugins".into(),
            repository: "https://github.com/ZenAppDev/zenpie-plugins.git".into(),
            index_url: String::new(),
            enabled: true,
        };
        assert_eq!(
            format_source_display_title(&official_by_repo),
            "ZenPie Official Plugins @ ZenAppDev"
        );

        let custom_same_name = SourceInfo {
            id: "community".into(),
            name: "community".into(),
            repository: "https://github.com/acme/plugins".into(),
            index_url: String::new(),
            enabled: true,
        };
        assert_eq!(format_source_display_title(&custom_same_name), "community");

        let custom_named = SourceInfo {
            id: "acme".into(),
            name: "Acme Plugins".into(),
            repository: "https://github.com/acme/plugins".into(),
            index_url: String::new(),
            enabled: true,
        };
        assert_eq!(
            format_source_display_title(&custom_named),
            "acme · Acme Plugins"
        );
    }
}
