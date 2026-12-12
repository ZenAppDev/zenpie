//! 页面路由分发（`ShellView::content`）与无连接原型演示模板渲染（CPUI 即时模式）。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_decl::{DeclNode, LoadMode};

use super::ShellView;
use super::components::{
    c, c_alpha, dot, hairline_h, hairline_v, label, mono_text, padded_page, page_header_bar,
    pointer_on_hover, scroll_column, segmented_control, state_layer_hover, status_color, weight,
};
use crate::pages::{
    Card, Control, DashboardPage, DeclRender, Detail, Drawer, FormSettingsPage, GridCardsPage,
    MasterDetailPage, PageContent, decl_render, demo_page,
};
use crate::session::{Command, WorkspaceTarget};
use crate::shell::{PageId, SettingsSection, template_for, title_for};
use crate::tokens::{grid_columns, size, type_scale};

impl ShellView {
    fn resolve_capability_plugin_id(&self, slot: &str) -> String {
        self.capabilities
            .iter()
            .find(|c| c.slot == slot)
            .map(|c| c.plugin_id.clone())
            .unwrap_or_default()
    }

    pub(in crate::ui) fn content(&mut self, ui: &mut Ui<'_>) {
        if self.live.is_some() {
            let page = self.page.clone();
            match page {
                PageId::Overview => self.live_overview(ui),
                PageId::Agents => {
                    let is_remote = self
                        .live
                        .as_ref()
                        .is_some_and(|l| !l.active_workspace.is_local());
                    if is_remote {
                        let p = *self.palette();
                        let mut switch_local = false;
                        ui.column().fill().children(|ui| {
                            ui.row()
                                .w_fill()
                                .mx(size::CONTENT_PAD.1)
                                .mt(12.0)
                                .px(12.0)
                                .py(8.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(c(p.warn_soft))
                                .border(1.0, c_alpha(p.warn, 0.28))
                                .items_center()
                                .justify_between()
                                .gap(10.0)
                                .children(|ui| {
                                    ui.row().w_fill().items_center().gap(7.0).children(|ui| {
                                        ui.icon(IconName::Warning)
                                            .size(14.0)
                                            .text_color(c(p.warn));
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            "当前正在管理远程服务器的同步策略；为保护本机 AI 工具配置不被误改，本机一键写入/预览已锁定，如需写入本机工具请先切回本机。",
                                        );
                                    });
                                    if ui.button("切回本机").outline().small().clicked() {
                                        switch_local = true;
                                    }
                                });
                            ui.column().fill().children(|ui| {
                                self.live_agents(ui);
                            });
                        });
                        if switch_local && let Some(live) = &self.live {
                            let _ = live
                                .tx
                                .send(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                        }
                    } else {
                        self.live_agents(ui);
                    }
                }
                PageId::Mcp => {
                    let pid = self.resolve_capability_plugin_id("mcp");
                    self.live_matrix(ui, &pid);
                }
                PageId::Skills => {
                    let pid = self.resolve_capability_plugin_id("skills");
                    self.live_matrix(ui, &pid);
                }
                PageId::GlobalRules => self.live_global_rules(ui),
                PageId::Capability(plugin) => self.live_matrix(ui, &plugin),
                PageId::Providers | PageId::Routing => self.live_models(ui),
                PageId::Gateway => self.live_gateway_bridge(ui),
                PageId::Usage | PageId::Requests | PageId::Logs => self.live_usage(ui),
                PageId::Plugins => self.live_plugins(ui),
                PageId::Settings(SettingsSection::Appearance) => self.live_appearance_settings(ui),
                PageId::Settings(section) => self.live_settings_section(ui, section),
            }
            return;
        }

        if matches!(self.page, PageId::Settings(SettingsSection::Appearance)) {
            self.live_appearance_settings(ui);
            return;
        }

        let content = demo_page(&self.page, self.drawer);
        debug_assert_eq!(
            content.layout(),
            template_for(&self.page, &self.capabilities),
            "page content must match template_for"
        );
        let title = title_for(&self.page, &self.nav);
        match content {
            PageContent::MasterDetail(md) => self.demo_master_detail(ui, &title, md),
            PageContent::GridCards(g) => self.demo_grid_cards(ui, &title, g),
            PageContent::FormSettings(f) => self.demo_form_settings(ui, &title, f),
            PageContent::Dashboard(d) => self.demo_dashboard(ui, &title, d),
            PageContent::Unsupported => self.demo_unsupported(ui, &title),
        }
    }

    // ------------------------------------------------------------------ Demo Templates

    fn demo_master_detail(&mut self, ui: &mut Ui<'_>, title: &str, md: MasterDetailPage) {
        let p = *self.palette();
        ui.row().fill().children(|ui| {
            // Left master list
            ui.column()
                .w(size::MASTER_LIST_W)
                .h_fill()
                .bg(c(p.surface_container))
                .children(|ui| {
                    ui.column().w_fill().p(12.0).gap(10.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, title);
                                label(ui, type_scale::BODY, p.accent_text(), "+");
                            });
                        ui.row()
                            .w_fill()
                            .h(32.0)
                            .px(12.0)
                            .items_center()
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.surface_container_high))
                            .children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    &md.search_placeholder,
                                );
                            });
                        if let Some(next) = segmented_control(ui, &p, &md.filters, self.filter) {
                            self.filter = next;
                        }
                    });
                    hairline_h(ui, &p);

                    scroll_column(ui).children(|ui| {
                        for (i, row) in md.rows.iter().enumerate() {
                            let selected = i == md.selected;
                            ui.row()
                                .w_fill()
                                .h(size::MASTER_ROW_H)
                                .when(selected, |r| r.bg(c_alpha(p.primary_container, 0.65)))
                                .children(|ui| {
                                    ui.column()
                                        .w(size::SELECTED_BAR_W)
                                        .h_fill()
                                        .when(selected, |b| b.bg(c(p.accent)));
                                    ui.row()
                                        .w_fill()
                                        .px(12.0)
                                        .gap(8.0)
                                        .items_center()
                                        .justify_between()
                                        .children(|ui| {
                                            ui.column().w_fill().children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::BODY,
                                                    p.text_primary,
                                                    &row.title,
                                                )
                                                .font_medium()
                                                .truncate();
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    &row.summary,
                                                )
                                                .truncate();
                                            });
                                            dot(ui, &p, row.status);
                                        });
                                });
                        }
                    });
                });

            hairline_v(ui, &p);
            self.demo_detail(ui, md.detail);
        });
    }

    fn demo_detail(&mut self, ui: &mut Ui<'_>, d: Detail) {
        let p = *self.palette();
        let mut enabled = d.enabled;
        ui.column().fill().bg(c(p.canvas)).children(|ui| {
            // Header
            ui.row()
                .w_fill()
                .px(size::CONTENT_PAD.1)
                .pt(size::CONTENT_PAD.0)
                .pb(12.0)
                .items_start()
                .justify_between()
                .children(|ui| {
                    ui.column().gap(4.0).children(|ui| {
                        label(ui, type_scale::H1, p.text_primary, &d.title);
                        mono_text(ui, p.text_secondary, &d.source);
                    });
                    ui.switch(&mut enabled, "启用");
                });

            // Tabs strip
            ui.row()
                .w_fill()
                .px(size::CONTENT_PAD.1)
                .gap(24.0)
                .children(|ui| {
                    for (i, tab) in d.tabs.iter().enumerate() {
                        ui.column().gap(6.0).children(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                if i == 1 {
                                    p.text_primary
                                } else {
                                    p.text_secondary
                                },
                                tab,
                            );
                            ui.row().w_fill().h(2.0).when(i == 1, |r| r.bg(c(p.accent)));
                        });
                    }
                });
            hairline_h(ui, &p);

            // Body
            scroll_column(ui)
                .px(size::CONTENT_PAD.1)
                .py(size::SECTION_GAP)
                .children(|ui| {
                    ui.column().w_fill().max_w(760.0).gap(12.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "分配给哪些 AI 工具");
                        if let Some(idx) = segmented_control(
                            ui,
                            &p,
                            &["全局默认", "指定工具"],
                            usize::from(self.targets_specific),
                        ) {
                            self.targets_specific = idx == 1;
                        }
                        if self.targets_specific {
                            ui.flow().w(420.0).gap(12.0).children(|ui| {
                                for (name, checked) in &mut self.agents {
                                    ui.row().w(120.0).children(|ui| {
                                        ui.checkbox(checked, name.as_str());
                                    });
                                }
                            });
                        }

                        ui.row().py(8.0).w_fill().children(|ui| hairline_h(ui, &p));
                        label(ui, type_scale::GROUP, p.text_primary, "加载方式");
                        if let Some(idx) = segmented_control(
                            ui,
                            &p,
                            &["常驻加载", "按需加载"],
                            usize::from(self.load_mode == LoadMode::Dynamic),
                        ) {
                            self.load_mode = if idx == 1 {
                                LoadMode::Dynamic
                            } else {
                                LoadMode::Static
                            };
                        }
                        label(ui, type_scale::SUB, p.text_secondary, &d.load_hint);

                        if !d.decl.is_empty() {
                            ui.row().py(8.0).w_fill().children(|ui| hairline_h(ui, &p));
                            label(ui, type_scale::GROUP, p.text_primary, "扩展信息");
                            for node in &d.decl {
                                self.demo_decl_node(ui, node);
                            }
                        }
                    });
                });

            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .px(size::CONTENT_PAD.1)
                .py(12.0)
                .justify_end()
                .gap(8.0)
                .children(|ui| {
                    ui.button("取消").ghost();
                    ui.button("保存变更").primary();
                });
        });
    }

    fn demo_decl_node(&self, ui: &mut Ui<'_>, node: &DeclNode) {
        let p = *self.palette();
        match decl_render(node) {
            DeclRender::KeyValue(k, v) => {
                ui.row().w_fill().items_start().gap(12.0).children(|ui| {
                    ui.row().w(size::FORM_LABEL_W).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, &k);
                    });
                    label(ui, type_scale::BODY, p.text_primary, &v).w_fill();
                });
            }
            DeclRender::Table(columns, rows) => self.demo_table(ui, &columns, &rows),
            DeclRender::Unsupported => {
                ui.row()
                    .w_fill()
                    .h(36.0)
                    .px(12.0)
                    .items_center()
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .border(1.0, c(p.hairline))
                    .border_dashed()
                    .bg(c(p.surface_container))
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "此区域需更新桌面端后显示",
                        );
                    });
            }
            DeclRender::Other(text) => {
                label(ui, type_scale::BODY, p.text_primary, &text);
            }
        }
    }

    fn demo_table(&self, ui: &mut Ui<'_>, columns: &[String], rows: &[Vec<String>]) {
        let p = *self.palette();
        ui.column().w_fill().children(|ui| {
            ui.row()
                .w_fill()
                .h(size::TABLE_ROW_H)
                .items_center()
                .gap(12.0)
                .children(|ui| {
                    for cell in columns {
                        label(ui, type_scale::SUB, p.text_secondary, cell)
                            .w_fill()
                            .truncate();
                    }
                });
            hairline_h(ui, &p);
            for r in rows {
                ui.row()
                    .w_fill()
                    .h(size::TABLE_ROW_H)
                    .items_center()
                    .gap(12.0)
                    .children(|ui| {
                        for cell in r {
                            label(ui, type_scale::BODY, p.text_primary, cell)
                                .w_fill()
                                .truncate();
                        }
                    });
                hairline_h(ui, &p);
            }
        });
    }

    fn demo_grid_cards(&mut self, ui: &mut Ui<'_>, title: &str, g: GridCardsPage) {
        let p = *self.palette();
        let cols = grid_columns(ui.window_size().0) as u32;
        let mut open_drawer = false;
        let mut close_drawer = false;

        ui.row().fill().children(|ui| {
            padded_page(ui).gap(14.0).children(|ui| {
                page_header_bar(ui, &p, title, None, |ui| {
                    ui.button("全部检测").outline().small();
                });
                scroll_column(ui).pb(28.0).children(|ui| {
                    ui.grid_cols(cols.max(1))
                        .w_fill()
                        .gap(size::GRID_GAP)
                        .items_stretch()
                        .children(|ui| {
                            for card in &g.cards {
                                if self.demo_card(ui, card) && self.page == PageId::Agents {
                                    open_drawer = true;
                                }
                            }
                        });
                });
            });

            if let Some(drawer) = g.drawer {
                hairline_v(ui, &p);
                if self.demo_drawer(ui, drawer) {
                    close_drawer = true;
                }
            }
        });

        if open_drawer {
            self.drawer = true;
        }
        if close_drawer {
            self.drawer = false;
        }
    }

    fn demo_card(&self, ui: &mut Ui<'_>, card: &Card) -> bool {
        let p = *self.palette();
        let hover_bg = state_layer_hover(&p, false);
        let dims = ["模型", "MCP", "技能", "指令"];
        let (_, resp) = ui
            .column()
            .w_fill()
            .px(18.0)
            .py(16.0)
            .justify_between()
            .gap(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container))
            .border(1.0, c(p.hairline))
            .hover(|s| s.bg(hover_bg))
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, &card.name);
                        label(
                            ui,
                            type_scale::SUB,
                            status_color(&p, card.status),
                            &card.status_text,
                        );
                    });
                mono_text(ui, p.text_secondary, &card.path).truncate();
                if self.page == PageId::Agents {
                    ui.flow().w_fill().gap(10.0).children(|ui| {
                        for (k, dim) in dims.iter().enumerate() {
                            let mut checked = card.toggles[k];
                            ui.checkbox(&mut checked, *dim);
                        }
                    });
                }
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, &card.summary)
                            .w_fill()
                            .truncate();
                        label(ui, type_scale::SUB, p.accent_text(), &card.action);
                    });
            });
        pointer_on_hover(ui, &resp);
        resp.clicked()
    }

    fn demo_drawer(&self, ui: &mut Ui<'_>, d: Drawer) -> bool {
        let p = *self.palette();
        let mut closed = false;
        ui.column()
            .w(size::DRAWER_W)
            .h_fill()
            .bg(c_alpha(p.elevated, p.elevated_alpha))
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .p(20.0)
                    .justify_between()
                    .items_start()
                    .children(|ui| {
                        ui.column().gap(4.0).children(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, &d.title);
                            mono_text(ui, p.text_secondary, &d.subtitle);
                        });
                        if ui.button("关闭").ghost().small().clicked() {
                            closed = true;
                        }
                    });
                hairline_h(ui, &p);

                ui.column().w_fill().p(20.0).gap(10.0).children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "同步开关与来源");
                    for (name, on, src) in &d.switches {
                        let mut val = *on;
                        ui.row().w_fill().items_center().gap(12.0).children(|ui| {
                            ui.checkbox(&mut val, "");
                            ui.row().w(96.0).children(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, name);
                            });
                            label(ui, type_scale::SUB, p.text_secondary, src);
                        });
                    }
                });
                hairline_h(ui, &p);

                scroll_column(ui).p(20.0).gap(4.0).children(|ui| {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        "变更预览（即将修改 2 个文件，并自动备份还原点）",
                    );
                    for (sign, line) in &d.diff {
                        let (fg, bg) = match sign {
                            '+' => (p.ok, Some(c(p.ok_soft))),
                            '-' => (p.error, Some(c(p.error_soft))),
                            _ => (p.text_secondary, None),
                        };
                        ui.row()
                            .w_fill()
                            .px(6.0)
                            .py(2.0)
                            .when_some(bg, |r, col| r.bg(col))
                            .children(|ui| {
                                mono_text(ui, fg, format_args!("{sign} {line}"));
                            });
                    }
                });

                hairline_h(ui, &p);
                ui.row()
                    .w_fill()
                    .p(16.0)
                    .items_center()
                    .justify_between()
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "历史备份（随时还原）",
                        );
                        ui.row().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().clicked() {
                                closed = true;
                            }
                            ui.button("保存并写入配置").primary();
                        });
                    });
            });
        closed
    }

    fn demo_form_settings(&self, ui: &mut Ui<'_>, title: &str, f: FormSettingsPage) {
        let p = *self.palette();
        ui.column().fill().children(|ui| {
            scroll_column(ui)
                .pt(size::CONTENT_PAD.0)
                .pb(28.0)
                .px(size::CONTENT_PAD.1)
                .children(|ui| {
                    ui.column()
                        .w_fill()
                        .max_w(size::FORM_MAX_W)
                        .gap(size::SECTION_GAP)
                        .children(|ui| {
                            label(ui, type_scale::H1, p.text_primary, title);
                            for (group, rows) in &f.groups {
                                ui.column().w_fill().gap(8.0).children(|ui| {
                                    label(ui, type_scale::GROUP, p.text_primary, group);
                                    hairline_h(ui, &p);
                                    for row in rows {
                                        ui.column().w_fill().py(8.0).gap(4.0).children(|ui| {
                                            ui.row().w_fill().items_center().children(|ui| {
                                                ui.row().w(size::FORM_LABEL_W).children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::BODY,
                                                        p.text_primary,
                                                        &row.label,
                                                    );
                                                });
                                                match &row.control {
                                                    Control::Switch(on) => {
                                                        let mut val = *on;
                                                        ui.switch(&mut val, "");
                                                    }
                                                    Control::Segmented(opts, sel) => {
                                                        let _ =
                                                            segmented_control(ui, &p, opts, *sel);
                                                    }
                                                    Control::Text(v) => {
                                                        mono_text(ui, p.text_primary, v);
                                                    }
                                                }
                                            });
                                            ui.row().pl(size::FORM_LABEL_W).children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    p.text_secondary,
                                                    &row.help,
                                                );
                                            });
                                        });
                                    }
                                });
                            }
                        });
                });

            if f.dirty > 0 {
                hairline_h(ui, &p);
                ui.row()
                    .w_fill()
                    .h(size::STICKY_BAR_H)
                    .px(size::CONTENT_PAD.1)
                    .items_center()
                    .justify_between()
                    .bg(c(p.elevated))
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            format_args!("有 {} 项未保存修改", f.dirty),
                        );
                        ui.row().gap(8.0).children(|ui| {
                            ui.button("重置").ghost();
                            ui.button("保存").primary();
                        });
                    });
            }
        });
    }

    fn demo_dashboard(&self, ui: &mut Ui<'_>, title: &str, d: DashboardPage) {
        let p = *self.palette();
        let max = d.series.iter().copied().fold(f64::MIN, f64::max).max(1.0);
        let chart_h = 140.0_f32;
        padded_page(ui).children(|ui| {
            scroll_column(ui)
                .pb(28.0)
                .gap(size::SECTION_GAP)
                .children(|ui| {
                    label(ui, type_scale::H1, p.text_primary, title);

                    ui.row().w_fill().py(8.0).children(|ui| {
                        for (i, m) in d.metrics.iter().enumerate() {
                            if i > 0 {
                                hairline_v(ui, &p);
                            }
                            ui.column().w_fill().px(16.0).gap(2.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, &m.label);
                                label(ui, type_scale::METRIC, p.text_primary, &m.value)
                                    .font_weight(weight(600));
                                ui.row().items_center().gap(6.0).children(|ui| {
                                    dot(ui, &p, m.status);
                                    label(ui, type_scale::SUB, p.text_secondary, &m.note);
                                });
                            });
                        }
                    });
                    hairline_h(ui, &p);

                    ui.column().w_fill().gap(8.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, &d.chart_title);
                        ui.row()
                            .w_fill()
                            .h(chart_h)
                            .items_end()
                            .gap(6.0)
                            .children(|ui| {
                                for v in &d.series {
                                    let bar_h = ((v / max) * f64::from(chart_h - 8.0)) as f32;
                                    ui.column()
                                        .w_fill()
                                        .h(bar_h.max(2.0))
                                        .rounded_t(4.0)
                                        .bg(c(p.accent));
                                }
                            });
                        hairline_h(ui, &p);
                    });

                    ui.column().w_fill().gap(8.0).children(|ui| {
                        label(ui, type_scale::GROUP, p.text_primary, "最近请求");
                        self.demo_table(ui, &d.columns, &d.rows);
                    });
                });
        });
    }

    fn demo_unsupported(&self, ui: &mut Ui<'_>, title: &str) {
        let p = *self.palette();
        padded_page(ui).gap(12.0).children(|ui| {
            label(ui, type_scale::H1, p.text_primary, title);
            label(
                ui,
                type_scale::BODY,
                p.text_secondary,
                "此页面需要更新 ZenPie 客户端后查看。",
            );
        });
    }
}
