use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, hairline_h, label, pointer_on_hover, section_heading, state_layer_hover,
    subtle_pill, surface_card, weight,
};
use cpui::Ui;
use cpui_icons::IconName;

use super::{
    CONTRIBUTORS, ZENPIE_CONTRIBUTORS_URL, ZENPIE_DOCS_URL, ZENPIE_HOMEPAGE_URL, ZENPIE_ISSUES_URL,
    ZENPIE_PLUGINS_REPO_URL, ZENPIE_RELEASES_URL, ZENPIE_REPO_URL, open_external_url,
};

impl ShellView {
    pub(super) fn about_project_and_contributors_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let tile_bg = c(p.surface_container_high);
        let mut open_url: Option<&'static str> = None;

        let links: &[(IconName, &str, &str, &str)] = &[
            (
                IconName::GitBranch,
                "GitHub 项目仓库",
                "github.com/ZenAppDev/zenpie",
                ZENPIE_REPO_URL,
            ),
            (
                IconName::Globe,
                "官方网站",
                "zenappdev.com",
                ZENPIE_HOMEPAGE_URL,
            ),
            (
                IconName::History,
                "版本发布（Releases）",
                "下载全平台安装包与完整变更日志",
                ZENPIE_RELEASES_URL,
            ),
            (
                IconName::Warning,
                "问题反馈（Issues）",
                "报告问题或提出新功能建议",
                ZENPIE_ISSUES_URL,
            ),
            (
                IconName::Modules,
                "官方插件仓库",
                "github.com/ZenAppDev/zenpie-plugins",
                ZENPIE_PLUGINS_REPO_URL,
            ),
            (
                IconName::FileText,
                "使用文档与架构",
                "查看快速开始、架构说明与插件开发指南",
                ZENPIE_DOCS_URL,
            ),
        ];

        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
            section_heading(ui, &p, IconName::Globe, "项目地址与贡献者", |_| {});

            let link_cols = if ui.window_size().0 < 840.0 { 1 } else { 2 };
            ui.grid_cols(link_cols)
                .w_fill()
                .gap(10.0)
                .items_stretch()
                .show(|ui| {
                    for &(icon, title, subtitle, url) in links {
                        let (_, resp) = ui
                            .row()
                            .w_fill()
                            .min_w(0.0)
                            .px(14.0)
                            .py(11.0)
                            .gap(10.0)
                            .rounded(size::CARD_RADIUS)
                            .bg(tile_bg)
                            .hover(|s| s.bg(hover_bg))
                            .items_center()
                            .justify_between()
                            .show_with_response(|ui| {
                                ui.row()
                                    .w_fill()
                                    .min_w(0.0)
                                    .items_center()
                                    .gap(10.0)
                                    .show(|ui| {
                                        ui.icon(icon).size(15.0).text_color(c(p.text_secondary));
                                        ui.column().w_fill().min_w(0.0).gap(2.0).show(|ui| {
                                            label(ui, type_scale::BODY, p.text_primary, title)
                                                .font_weight(weight(500))
                                                .truncate();
                                            label(ui, type_scale::CAPTION, p.text_secondary, subtitle)
                                                .truncate();
                                        });
                                    });
                                ui.icon(IconName::ExternalLink)
                                    .size(13.0)
                                    .text_color(c(p.text_tertiary));
                            });
                        pointer_on_hover(ui, &resp);
                        ui.tooltip(&resp, url);
                        if resp.clicked() {
                            open_url = Some(url);
                        }
                    }
                });

            hairline_h(ui, &p);

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .show(|ui| {
                    ui.row().items_center().gap(8.0).show(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "贡献者")
                            .font_weight(weight(600));
                        subtle_pill(ui, &p, format!("{} 位贡献者", CONTRIBUTORS.len()));
                    });
                    if ui
                        .button("在 GitHub 查看全部")
                        .icon(IconName::ExternalLink)
                        .ghost()
                        .clicked()
                    {
                        open_url = Some(ZENPIE_CONTRIBUTORS_URL);
                    }
                });

            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "感谢每一位参与 ZenPie 设计、代码、文档与测试的开源贡献者（点击可打开 GitHub 主页）。",
            )
            .w_fill();

            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .gap(8.0)
                .show(|ui| {
                    for &(handle, profile_url) in CONTRIBUTORS {
                        let initial = handle
                            .chars()
                            .next()
                            .map(|ch| ch.to_ascii_uppercase().to_string())
                            .unwrap_or_else(|| "Z".into());
                        let (_, resp) = ui
                            .row()
                            .px(10.0)
                            .py(6.0)
                            .gap(7.0)
                            .rounded(size::TRACK_RADIUS)
                            .bg(tile_bg)
                            .hover(|s| s.bg(hover_bg))
                            .items_center()
                            .show_with_response(|ui| {
                                ui.row()
                                    .size(20.0, 20.0)
                                    .rounded_full()
                                    .bg(c(p.primary_container))
                                    .center()
                                    .show(|ui| {
                                        ui.text(&initial)
                                            .text_size(11.0)
                                            .font_semibold()
                                            .line_height(14.0)
                                            .text_color(c(p.on_primary_container));
                                    });
                                label(ui, type_scale::SUB, p.text_primary, format!("@{handle}"))
                                    .font_weight(weight(500));
                            });
                        pointer_on_hover(ui, &resp);
                        ui.tooltip(&resp, profile_url);
                        if resp.clicked() {
                            open_url = Some(profile_url);
                        }
                    }
                });
        });

        if let Some(url) = open_url {
            open_external_url(url);
        }
    }
}
