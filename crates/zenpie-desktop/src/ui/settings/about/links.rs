use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, hairline_h, label, mono_chip, pointer_on_hover, state_layer_hover,
    surface_card, weight,
};
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::tokens::{size, type_scale};

use super::{
    ZENPIE_HOMEPAGE_URL, ZENPIE_ISSUES_URL, ZENPIE_PLUGINS_REPO_URL, ZENPIE_RELEASES_URL,
    ZENPIE_REPO_URL, about_card_header, open_external_url,
};

impl ShellView {
    pub(super) fn about_community_card(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let row_bg = c(p.surface_container_low);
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
                "全平台安装包与完整发布记录",
                ZENPIE_RELEASES_URL,
            ),
            (
                IconName::Info,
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
        ];

        surface_card(ui, &p).p(20.0).gap(12.0).show(|ui| {
            about_card_header(ui, &p, IconName::Globe, "项目与社区", |ui| {
                label(ui, type_scale::CAPTION, p.text_tertiary, "开源共建");
            });

            ui.column().w_fill().gap(6.0).show(|ui| {
                for &(icon, title, subtitle, url) in links {
                    let (_, resp) = ui
                        .row()
                        .w_fill()
                        .min_w(0.0)
                        .px(12.0)
                        .py(10.0)
                        .gap(12.0)
                        .rounded(size::TRACK_RADIUS)
                        .bg(row_bg)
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
                                    ui.icon(icon).size(15.0).text_color(c(p.accent_text));
                                    label(ui, type_scale::BODY, p.text_primary, title)
                                        .font_weight(weight(500))
                                        .truncate();
                                });
                            ui.row().items_center().gap(8.0).show(|ui| {
                                label(ui, type_scale::CAPTION, p.text_tertiary, subtitle);
                                ui.icon(IconName::ExternalLink)
                                    .size(12.0)
                                    .text_color(c(p.text_tertiary));
                            });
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
                .gap(8.0)
                .show(|ui| {
                    mono_chip(ui, &p, "MIT");
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        "基于 MIT 许可证开源 · 感谢每一位参与 ZenPie 设计、代码、文档与测试的贡献者",
                    )
                    .w_fill();
                });
        });

        if let Some(url) = open_url {
            open_external_url(url);
        }
    }
}
