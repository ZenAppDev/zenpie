//! MCPs 页面右侧 `520px`「管理市场源」滑出式抽屉（`ui/matrix/mcp_sources_sheet.rs`）。
//!
//! 统一收拢 MCP 市场来源切换、同步刷新与第三方目录可选搜索密钥管理，
//! 容器规格、动效与交互与插件管理页「管理插件源」抽屉保持一致。

use cpui::{Color, Key, Place, Ui};
use cpui_icons::IconName;
use zenpie_api::mcp_registry as mcp;

use super::{MatrixPageTab, MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::Capability;
use crate::matrix::catalog::{McpSourceMeta, attribution_display_and_url};
use crate::pages::Status;
use crate::tokens::{size, type_scale};
use crate::ui::components::{
    c, c_alpha, hairline_h, hairline_v, label, pointer_on_hover, scroll_column, state_layer_hover,
    status_pill, subtle_pill, weight,
};
use crate::ui::hub_drawer::{format_synced_ago, open_external_url};
use crate::ui::motion::{motion_for, overlay_shadow};

fn source_summary_text(src: &McpSourceMeta) -> &'static str {
    if src.id.eq_ignore_ascii_case("all") {
        "聚合全部可用市场源并自动去重"
    } else if src
        .preview_hint
        .as_deref()
        .is_some_and(|hint| hint.eq_ignore_ascii_case("curated"))
    {
        "官方维护的精选 MCP 目录"
    } else {
        "在线 MCP 目录源"
    }
}

impl MatrixWorkbenchState {
    /// 渲染 MCPs 页右侧 `520px`「管理市场源」滑出式抽屉。
    pub(super) fn render_mcp_sources_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        if props.capability != Capability::Mcp {
            self.mcp_sources_open = false;
            return;
        }

        if self.mcp_sources_open && self.active_tab(Capability::Mcp) != MatrixPageTab::Directory {
            self.mcp_directory.poll_async(ui, props);
        }

        let is_open = self.mcp_sources_open;
        let progress = ui.animate_with(
            "mcp-sources-slide-over",
            if is_open { 1.0 } else { 0.0 },
            motion_for(props.reduce_motion, 0.18),
        );
        if progress <= 0.0 {
            return;
        }

        let p = props.palette;
        let meta = &props.mcp_curated_meta;
        if self.mcp_directory.source_id.is_empty() {
            self.mcp_directory.source_id = "all".into();
        }
        let active_source = meta.find_source(&self.mcp_directory.source_id);
        let active_source_id = active_source.id.clone();
        let active_source_label = active_source.label.clone();
        let sources: Vec<McpSourceMeta> = meta.sources_or_default().to_vec();

        #[cfg(test)]
        if is_open {
            self.test_probes.mcp_sources_drawer_rendered = true;
            self.test_probes.mcp_sources_count_rendered = sources.len();
        }

        let sync_note = self.mcp_directory.page.fetched_at.map(|_| {
            let ago = format_synced_ago(self.mcp_directory.page.fetched_at);
            if self.mcp_directory.page.offline {
                format!("离线缓存 · {ago}")
            } else {
                ago
            }
        });

        let scrim_base = if p.is_dark() { 0.44 } else { 0.24 };
        let slide_offset = 24.0 * (1.0 - progress);
        let (blur, oy, shadow_col) = overlay_shadow(&p);
        let mut close_requested = false;
        let mut switch_source: Option<String> = None;
        let mut trigger_refresh = false;

        ui.overlay(Place::Fill)
            .flex_row()
            .bg(Color::hex(0x000000).alpha(scrim_base * progress))
            .children(|ui| {
                let (_, scrim_resp) = ui.column().fill().children_with_response(|_| {});
                if scrim_resp.clicked() {
                    close_requested = true;
                }

                ui.row()
                    .w(size::DRAWER_W)
                    .h_fill()
                    .overflow_hidden()
                    .offset(slide_offset, 0.0)
                    .opacity(progress)
                    .bg(c_alpha(p.elevated, p.elevated_alpha))
                    .shadow(blur, oy, shadow_col)
                    .children(|ui| {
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
                                        label(ui, type_scale::GROUP, p.text_primary, "管理市场源")
                                            .font_weight(weight(600));
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            "切换 MCP 市场检索来源，并按需配置第三方目录搜索密钥",
                                        );
                                    });
                                    let close_resp = ui
                                        .button("关闭")
                                        .icon(IconName::Close)
                                        .ghost()
                                        .icon_only()
                                        .tooltip("关闭")
                                        .response();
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
                                    // 当前同步状态概览卡片
                                    ui.row()
                                        .w_fill()
                                        .p(12.0)
                                        .rounded(10.0)
                                        .bg(c(p.surface_container))
                                        .items_center()
                                        .justify_between()
                                        .gap(12.0)
                                        .children(|ui| {
                                            ui.column().w_fill().gap(2.0).children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_primary,
                                                    format!("当前检索源：{active_source_label}"),
                                                )
                                                .font_weight(weight(600));
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    p.text_secondary,
                                                    sync_note.as_deref().unwrap_or("尚未同步目录"),
                                                );
                                            });
                                            if ui
                                                .button(if self.mcp_directory.loading {
                                                    "刷新中…"
                                                } else {
                                                    "刷新目录"
                                                })
                                                .icon(IconName::Refresh)
                                                .outline()
                                                .disabled(self.mcp_directory.loading)
                                                .clicked()
                                            {
                                                trigger_refresh = true;
                                            }
                                        });

                                    hairline_h(ui, &p);

                                    // 可用市场源列表
                                    ui.column().w_fill().gap(10.0).children(|ui| {
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            "可用市场源",
                                        )
                                        .font_weight(weight(600));

                                        for src in &sources {
                                            let active = active_source_id
                                                .eq_ignore_ascii_case(&src.id);
                                            let hover_bg = state_layer_hover(&p, false);
                                            let attribution = src
                                                .attribution
                                                .as_deref()
                                                .and_then(attribution_display_and_url);
                                            let key_pool = src
                                                .optional_key_pool
                                                .as_deref()
                                                .map(str::trim)
                                                .filter(|s| !s.is_empty());
                                            let existing_key = key_pool.and_then(|pool| {
                                                props
                                                    .keypools
                                                    .iter()
                                                    .find(|kp| {
                                                        kp.plugin == props.plugin_id
                                                            && kp.pool == pool
                                                    })
                                                    .and_then(|kp| kp.keys.first())
                                                    .cloned()
                                            });

                                            ui.key(format!("mcp-src-card-{}", src.id), |ui| {
                                                ui.column()
                                                    .w_fill()
                                                    .p(12.0)
                                                    .rounded(10.0)
                                                    .bg(c(p.surface_container))
                                                    .border(
                                                        1.0,
                                                        c(if active {
                                                            p.accent
                                                        } else {
                                                            p.hairline
                                                        }),
                                                    )
                                                    .when(!active, |col| {
                                                        col.hover(|s| s.bg(hover_bg))
                                                    })
                                                    .gap(8.0)
                                                    .children(|ui| {
                                                        ui.row()
                                                            .w_fill()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(10.0)
                                                            .children(|ui| {
                                                                ui.column()
                                                                    .w_fill()
                                                                    .gap(3.0)
                                                                    .children(|ui| {
                                                                        ui.row()
                                                                            .items_center()
                                                                            .flex_wrap()
                                                                            .gap(8.0)
                                                                            .children(|ui| {
                                                                                label(
                                                                                    ui,
                                                                                    type_scale::SUB,
                                                                                    p.text_primary,
                                                                                    &src.label,
                                                                                )
                                                                                .font_weight(
                                                                                    weight(600),
                                                                                );
                                                                                if active {
                                                                                    status_pill(
                                                                                        ui,
                                                                                        &p,
                                                                                        Status::Ok,
                                                                                        "当前使用",
                                                                                    );
                                                                                }
                                                                            });
                                                                        if let Some((lbl, url_opt)) =
                                                                            attribution
                                                                        {
                                                                            if let Some(href) =
                                                                                url_opt
                                                                            {
                                                                                let (_, lk_resp) =
                                                                                    ui.row()
                                                                                        .children_with_response(|ui| {
                                                                                            label(
                                                                                                ui,
                                                                                                type_scale::CAPTION,
                                                                                                p.text_secondary,
                                                                                                format!("{lbl} ↗"),
                                                                                            );
                                                                                        });
                                                                                pointer_on_hover(
                                                                                    ui, &lk_resp,
                                                                                );
                                                                                if lk_resp.clicked()
                                                                                {
                                                                                    open_external_url(
                                                                                        &href,
                                                                                    );
                                                                                }
                                                                            } else {
                                                                                label(
                                                                                    ui,
                                                                                    type_scale::CAPTION,
                                                                                    p.text_secondary,
                                                                                    lbl,
                                                                                );
                                                                            }
                                                                        } else {
                                                                            label(
                                                                                ui,
                                                                                type_scale::CAPTION,
                                                                                p.text_secondary,
                                                                                source_summary_text(
                                                                                    src,
                                                                                ),
                                                                            );
                                                                        }
                                                                    });

                                                                if !active
                                                                    && ui
                                                                        .button("使用此源")
                                                                        .outline()
                                                                        .clicked()
                                                                {
                                                                    switch_source =
                                                                        Some(src.id.clone());
                                                                }
                                                            });

                                                        if let Some(pool) = key_pool {
                                                            let title = src
                                                                .optional_key_label
                                                                .as_deref()
                                                                .map(str::trim)
                                                                .filter(|s| !s.is_empty())
                                                                .unwrap_or("目录搜索密钥");
                                                            hairline_h(ui, &p);
                                                            ui.row()
                                                                .w_fill()
                                                                .items_center()
                                                                .justify_between()
                                                                .gap(8.0)
                                                                .children(|ui| {
                                                                    ui.row()
                                                                        .items_center()
                                                                        .flex_wrap()
                                                                        .gap(6.0)
                                                                        .children(|ui| {
                                                                            if existing_key
                                                                                .is_some()
                                                                            {
                                                                                status_pill(
                                                                                    ui,
                                                                                    &p,
                                                                                    Status::Ok,
                                                                                    "已配置搜索密钥",
                                                                                );
                                                                            } else {
                                                                                subtle_pill(
                                                                                    ui,
                                                                                    &p,
                                                                                    "可选搜索密钥",
                                                                                );
                                                                            }
                                                                        });
                                                                    if let Some(key) = existing_key
                                                                    {
                                                                        if ui
                                                                            .button("管理密钥")
                                                                            .outline()
                                                                            .clicked()
                                                                        {
                                                                            effects.push(
                                                                                MatrixSideEffect::OpenEditKey {
                                                                                    plugin: props
                                                                                        .plugin_id
                                                                                        .clone(),
                                                                                    pool: pool
                                                                                        .to_string(),
                                                                                    key,
                                                                                },
                                                                            );
                                                                        }
                                                                    } else if ui
                                                                        .button("配置密钥")
                                                                        .outline()
                                                                        .clicked()
                                                                    {
                                                                        effects.push(
                                                                            MatrixSideEffect::OpenAddKey {
                                                                                plugin: props
                                                                                    .plugin_id
                                                                                    .clone(),
                                                                                pool: pool
                                                                                    .to_string(),
                                                                                title: title
                                                                                    .to_string(),
                                                                            },
                                                                        );
                                                                    }
                                                                });
                                                        }
                                                    });
                                            });
                                        }
                                    });
                                });
                        });
                    });
            });

        if is_open
            && !props.key_sheet_open
            && self.paste_sheet.is_none()
            && self.mcp_directory.guided.is_none()
            && ui.take_key(Key::Escape)
        {
            close_requested = true;
        }
        if close_requested {
            self.close_mcp_sources_drawer();
        }

        if let Some(src_id) = switch_source {
            self.mcp_directory.source_id = src_id;
            self.mcp_directory.page = mcp::SearchPage::default();
            self.mcp_directory.initialized = true;
            self.mcp_directory.start_search(ui, props, false, None);
        } else if trigger_refresh {
            self.mcp_directory.initialized = true;
            self.mcp_directory.start_search(ui, props, true, None);
        }
    }
}
