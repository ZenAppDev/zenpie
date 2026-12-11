//! 页面路由分发（`ShellView::content`）与无连接原型演示模板渲染。

use zenpie_decl::{DeclNode, LoadMode};

use super::components::{c, dot, hairline_h, mono, page_header_bar, status_color, text, weight};
use super::motion::{animate_sheet_enter, state_layer_hover};
use super::*;
use crate::pages::{
    Card, Control, DashboardPage, DeclRender, Detail, Drawer, FormSettingsPage, GridCardsPage,
    MasterDetailPage, PageContent, decl_render, demo_page,
};
use crate::session::{Command, WorkspaceTarget};
use crate::shell::{PageId, SettingsSection, template_for, title_for};
use crate::tokens::{grid_columns, sidebar_collapsed, size, type_scale};

impl ShellView {
    fn resolve_capability_plugin_id(&self, slot: &str) -> String {
        self.capabilities
            .iter()
            .find(|c| c.slot == slot)
            .map(|c| c.plugin_id.clone())
            .unwrap_or_default()
    }

    pub(in crate::ui) fn content(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(live) = &self.live {
            return match &self.page {
                PageId::Overview => self.live_overview(live, cx),
                PageId::Agents => {
                    let body = self.live_agents(live, cx);
                    if !live.active_workspace.is_local() {
                        let p = self.palette();
                        div()
                            .size_full()
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .mx(px(size::CONTENT_PAD.1))
                                    .mt(px(12.))
                                    .px(px(12.))
                                    .py(px(8.))
                                    .rounded(px(size::CARD_RADIUS))
                                    .bg(c(p.warn_soft))
                                    .border_1()
                                    .border_color(c(p.warn).opacity(0.28))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(10.))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(px(7.))
                                            .child(
                                                Icon::new(IconName::TriangleAlert)
                                                    .size(px(14.))
                                                    .text_color(c(p.warn)),
                                            )
                                            .child(text(
                                                type_scale::SUB,
                                                p.text_primary,
                                                "当前正在管理远程服务器的全局规则与同步策略；为保护本机 AI 工具配置不被误改，本机一键写入/预览已锁定，如需写入本机工具请先切回本机。",
                                            )),
                                    )
                                    .child(
                                        Button::new("agents-switch-back-local")
                                            .label("切回本机")
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                if let Some(live) = &this.live {
                                                    let _ = live.tx.send(
                                                        Command::SelectWorkspaceScope(
                                                            WorkspaceTarget::Local,
                                                        ),
                                                    );
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(div().flex_1().min_h_0().child(body))
                            .into_any_element()
                    } else {
                        body
                    }
                }
                PageId::Mcp => {
                    let pid = self.resolve_capability_plugin_id("mcp");
                    self.live_matrix(live, &pid, cx)
                }
                PageId::Skills => {
                    let pid = self.resolve_capability_plugin_id("skills");
                    self.live_matrix(live, &pid, cx)
                }
                PageId::Capability(plugin) => self.live_matrix(live, plugin, cx),
                PageId::Providers | PageId::Routing => self.live_models(live, cx),
                PageId::Gateway => self.live_gateway_bridge(live, cx),
                PageId::Usage | PageId::Requests | PageId::Logs => self.live_usage(live, cx),
                PageId::Plugins => self.live_plugins(live, cx),
                PageId::Settings(SettingsSection::Appearance) => self.live_appearance_settings(cx),
                PageId::Settings(section) => self.live_settings_section(live, *section, cx),
            };
        }
        if matches!(self.page, PageId::Settings(SettingsSection::Appearance)) {
            return self.live_appearance_settings(cx);
        }
        let content = demo_page(&self.page, self.drawer);
        debug_assert_eq!(
            content.layout(),
            template_for(&self.page, &self.capabilities),
            "page content must match template_for"
        );
        let title = title_for(&self.page, &self.nav);
        match content {
            PageContent::MasterDetail(md) => self.master_detail(&title, md, cx).into_any_element(),
            PageContent::GridCards(g) => self.grid_cards(&title, g, window, cx).into_any_element(),
            PageContent::FormSettings(f) => self.form_settings(&title, f, cx).into_any_element(),
            PageContent::Dashboard(d) => self.dashboard(&title, d, cx).into_any_element(),
            PageContent::Unsupported => self.unsupported(&title).into_any_element(),
        }
    }

    // ------------------------------------------------------------------ Demo Templates

    fn master_detail(
        &self,
        title: &str,
        md: MasterDetailPage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let filters = self.segmented(
            "md-filter",
            &md.filters,
            self.filter,
            |this, i, _, _| this.filter = i,
            cx,
        );
        let mut list = div()
            .w(px(size::MASTER_LIST_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.surface_container))
            .border_r_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .p(px(12.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(text(type_scale::GROUP, p.text_primary, title.to_string()))
                            .child(text(type_scale::BODY, p.accent_text(), "+")),
                    )
                    .child(
                        div()
                            .h(px(32.))
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .rounded(px(size::COMPACT_TRACK_RADIUS))
                            .bg(c(p.surface_container_high))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                md.search_placeholder.clone(),
                            )),
                    )
                    .child(filters),
            )
            .child(hairline_h(p));
        for (i, row) in md.rows.iter().enumerate() {
            let selected = i == md.selected;
            list = list.child(
                div()
                    .h(px(size::MASTER_ROW_H))
                    .flex()
                    .when(selected, |d| d.bg(c(p.primary_container).opacity(0.65)))
                    .child(
                        div()
                            .w(px(size::SELECTED_BAR_W))
                            .h_full()
                            .when(selected, |d| d.bg(c(p.accent))),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .px(px(12.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .child(
                                        text(type_scale::BODY, p.text_primary, row.title.clone())
                                            .font_weight(weight(500))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    )
                                    .child(
                                        text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            row.summary.clone(),
                                        )
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                    ),
                            )
                            .child(dot(p, row.status)),
                    ),
            );
        }
        div()
            .size_full()
            .flex()
            .child(list)
            .child(self.detail(md.detail, cx))
    }

    fn detail(&self, d: Detail, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let header = div()
            .px(px(size::CONTENT_PAD.1))
            .pt(px(size::CONTENT_PAD.0))
            .pb(px(12.))
            .flex()
            .justify_between()
            .items_start()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(type_scale::H1, p.text_primary, d.title.clone()))
                    .child(mono(p.text_secondary, d.source.clone(), cx)),
            )
            .child(
                Switch::new("detail-enabled")
                    .checked(d.enabled)
                    .label("启用"),
            );
        let tabs = div()
            .px(px(size::CONTENT_PAD.1))
            .flex()
            .gap(px(24.))
            .border_b_1()
            .border_color(c(p.hairline))
            .children(d.tabs.iter().enumerate().map(|(i, t)| {
                div()
                    .pb(px(8.))
                    .when(i == 1, |x| x.border_b_2().border_color(c(p.accent)))
                    .child(text(
                        type_scale::BODY,
                        if i == 1 {
                            p.text_primary
                        } else {
                            p.text_secondary
                        },
                        t.clone(),
                    ))
            }));

        let scope = self.segmented(
            "agent-scope",
            &["全局默认".to_string(), "指定工具".to_string()],
            usize::from(self.targets_specific),
            |this, i, _, _| this.targets_specific = i == 1,
            cx,
        );
        let mut grid = div().flex().flex_wrap().gap(px(12.)).w(px(420.));
        for (i, (name, checked)) in self.agents.iter().enumerate() {
            grid = grid.child(
                div().w(px(120.)).child(
                    Checkbox::new(SharedString::from(format!("agent-{i}")))
                        .label(name.clone())
                        .checked(*checked)
                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                            if let Some(a) = this.agents.get_mut(i) {
                                a.1 = *v;
                            }
                            cx.notify();
                        })),
                ),
            );
        }
        let mode = self.segmented(
            "load-mode",
            &["常驻加载".to_string(), "按需加载".to_string()],
            usize::from(self.load_mode == LoadMode::Dynamic),
            |this, i, _, _| {
                this.load_mode = if i == 1 {
                    LoadMode::Dynamic
                } else {
                    LoadMode::Static
                };
            },
            cx,
        );

        let mut body = div()
            .id("detail-body")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(size::CONTENT_PAD.1))
            .py(px(size::SECTION_GAP))
            .flex()
            .flex_col()
            .gap(px(12.))
            .max_w(px(760.))
            .child(text(
                type_scale::GROUP,
                p.text_primary,
                "分配给哪些 AI 工具",
            ))
            .child(scope)
            .when(self.targets_specific, |b| b.child(grid))
            .child(div().py(px(12.)).child(hairline_h(p)))
            .child(text(type_scale::GROUP, p.text_primary, "加载方式"))
            .child(mode)
            .child(text(type_scale::SUB, p.text_secondary, d.load_hint.clone()));
        if !d.decl.is_empty() {
            body = body
                .child(div().py(px(12.)).child(hairline_h(p)))
                .child(text(type_scale::GROUP, p.text_primary, "扩展信息"))
                .children(d.decl.iter().map(|n| self.decl_node(n)));
        }
        let footer = div()
            .px(px(size::CONTENT_PAD.1))
            .py(px(12.))
            .flex()
            .justify_end()
            .gap(px(8.))
            .border_t_1()
            .border_color(c(p.hairline))
            .child(Button::new("cancel").label("取消").ghost())
            .child(Button::new("save").label("保存变更").primary());
        div()
            .flex_1()
            .min_w_0()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.canvas))
            .child(header)
            .child(tabs)
            .child(body)
            .child(footer)
    }

    fn decl_node(&self, node: &DeclNode) -> AnyElement {
        let p = self.palette();
        match decl_render(node) {
            DeclRender::KeyValue(label, value) => div()
                .w_full()
                .min_w_0()
                .flex()
                .items_start()
                .gap(px(12.))
                .child(div().w(px(size::FORM_LABEL_W)).flex_none().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    label,
                )))
                .child(div().flex_1().min_w_0().child(text(
                    type_scale::BODY,
                    p.text_primary,
                    value,
                )))
                .into_any_element(),
            DeclRender::Table(columns, rows) => self.table(&columns, &rows).into_any_element(),
            DeclRender::Unsupported => div()
                .h(px(36.))
                .px(px(12.))
                .flex()
                .items_center()
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .border_1()
                .border_dashed()
                .border_color(c(p.hairline))
                .bg(c(p.surface_container))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "此区域需更新桌面端后显示",
                ))
                .into_any_element(),
            DeclRender::Other(label) => {
                text(type_scale::BODY, p.text_primary, label).into_any_element()
            }
        }
    }

    fn table(&self, columns: &[String], rows: &[Vec<String>]) -> impl IntoElement {
        let p = self.palette();
        let row = |cells: &[String], head: bool| {
            div()
                .h(px(size::TABLE_ROW_H))
                .flex()
                .items_center()
                .gap(px(12.))
                .border_b_1()
                .border_color(c(p.hairline))
                .children(cells.iter().map(move |cell| {
                    div().flex_1().min_w_0().overflow_hidden().child(
                        if head {
                            text(type_scale::SUB, p.text_secondary, cell.clone())
                        } else {
                            text(type_scale::BODY, p.text_primary, cell.clone())
                        }
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                }))
        };
        div()
            .flex()
            .flex_col()
            .child(row(columns, true))
            .children(rows.iter().map(move |r| row(r, false)))
    }

    fn grid_cards(
        &self,
        title: &str,
        g: GridCardsPage,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let width = f32::from(window.viewport_size().width);
        let mut cols = grid_columns(width);
        let mut grid = div().flex().flex_wrap().gap(px(size::GRID_GAP));
        let sidebar = if self.sidebar_collapsed || sidebar_collapsed(width) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let drawer = if g.drawer.is_some() {
            size::DRAWER_W
        } else {
            0.
        };
        let avail = (width - sidebar - drawer - 2. * size::CONTENT_PAD.1 - 12.).max(320.);
        let card_w = |cols: usize| {
            ((avail - size::GRID_GAP * (cols as f32 - 1.)) / cols as f32).floor() - 1.
        };
        while cols > 1 && card_w(cols) < size::MIN_CARD_W {
            cols -= 1;
        }
        let card_w = card_w(cols);
        for (i, card) in g.cards.iter().enumerate() {
            grid = grid.child(self.card(i, card, card_w, cx));
        }
        let main = self
            .padded()
            .flex_1()
            .gap(px(14.))
            .child(page_header_bar(
                p,
                title.to_string(),
                None,
                Some(
                    Button::new("detect-all")
                        .label("全部检测")
                        .outline()
                        .compact()
                        .into_any_element(),
                ),
            ))
            .child(
                div()
                    .id("grid-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pb(px(28.))
                    .child(grid),
            );
        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(g.drawer, |d, drawer| d.child(self.drawer(drawer, cx)))
    }

    fn card(&self, i: usize, card: &Card, width: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let dims = ["模型", "MCP", "技能", "指令"];
        let hover_bg = state_layer_hover(p, false);
        div()
            .id(SharedString::from(format!("card-{i}")))
            .w(px(width))
            .px(px(18.))
            .py(px(16.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.surface_container))
            .border_1()
            .border_color(c(p.hairline))
            .hover(move |d| d.bg(hover_bg))
            .cursor_pointer()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                if this.page == PageId::Agents {
                    this.drawer = true;
                    cx.notify();
                }
            }))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, card.name.clone()))
                    .child(text(
                        type_scale::SUB,
                        status_color(p, card.status),
                        card.status_text.clone(),
                    )),
            )
            .child(
                mono(p.text_secondary, card.path.clone(), cx)
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            )
            .when(self.page == PageId::Agents, |d| {
                d.child(div().flex().flex_wrap().gap(px(12.)).children(
                    dims.iter().enumerate().map(|(k, dim)| {
                        Checkbox::new(SharedString::from(format!("card-{i}-{k}")))
                            .label(*dim)
                            .checked(card.toggles[k])
                    }),
                ))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().truncate().child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        card.summary.clone(),
                    )))
                    .child(text(type_scale::SUB, p.accent_text(), card.action.clone()).flex_none()),
            )
    }

    fn drawer(&self, d: Drawer, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let panel = div()
            .w(px(size::DRAWER_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .justify_between()
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(text(type_scale::GROUP, p.text_primary, d.title.clone()))
                            .child(mono(p.text_secondary, d.subtitle.clone(), cx)),
                    )
                    .child(
                        div()
                            .id("close-drawer")
                            .cursor_pointer()
                            .child(text(type_scale::SUB, p.text_secondary, "关闭"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.drawer = false;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(text(type_scale::GROUP, p.text_primary, "同步开关与来源"))
                    .children(d.switches.iter().enumerate().map(|(i, (name, on, src))| {
                        div()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                Checkbox::new(SharedString::from(format!("sync-{i}"))).checked(*on),
                            )
                            .child(div().w(px(96.)).child(text(
                                type_scale::BODY,
                                p.text_primary,
                                name.clone(),
                            )))
                            .child(text(type_scale::SUB, p.text_secondary, src.clone()))
                    })),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex_1()
                    .p(px(20.))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "变更预览（即将修改 2 个文件，并自动备份还原点）",
                    ))
                    .children(d.diff.iter().map(|(sign, line)| {
                        let (fg, bg) = match sign {
                            '+' => (p.ok, Some(c(p.ok_soft))),
                            '-' => (p.error, Some(c(p.error_soft))),
                            _ => (p.text_secondary, None),
                        };
                        div().px(px(6.)).when_some(bg, |d, bg| d.bg(bg)).child(mono(
                            fg,
                            format!("{sign} {line}"),
                            cx,
                        ))
                    })),
            )
            .child(
                div()
                    .p(px(16.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "历史备份（随时还原）",
                    ))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(Button::new("drawer-cancel").label("取消").ghost())
                            .child(
                                Button::new("drawer-apply")
                                    .label("保存并写入配置")
                                    .primary(),
                            ),
                    ),
            );
        animate_sheet_enter(panel, "demo-agent-drawer", self.reduce_motion)
    }

    fn form_settings(
        &self,
        title: &str,
        f: FormSettingsPage,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let mut form = div()
            .w_full()
            .max_w(px(size::FORM_MAX_W))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(size::SECTION_GAP))
            .child(self.page_header(title));
        for (gi, (group, rows)) in f.groups.iter().enumerate() {
            let mut g = div().flex().flex_col().child(
                div()
                    .pb(px(8.))
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(text(type_scale::GROUP, p.text_primary, group.clone())),
            );
            for (ri, row) in rows.iter().enumerate() {
                let id = format!("form-{gi}-{ri}");
                let control: AnyElement = match &row.control {
                    Control::Switch(on) => Switch::new(SharedString::from(id))
                        .checked(*on)
                        .into_any_element(),
                    Control::Segmented(opts, sel) => self
                        .segmented(&id, opts, *sel, |_, _, _, _| {}, cx)
                        .into_any_element(),
                    Control::Text(v) => mono(p.text_primary, v.clone(), cx).into_any_element(),
                };
                g = g.child(
                    div()
                        .py(px(12.))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .child(div().w(px(size::FORM_LABEL_W)).child(text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    row.label.clone(),
                                )))
                                .child(control),
                        )
                        .child(div().pl(px(size::FORM_LABEL_W)).child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            row.help.clone(),
                        ))),
                );
            }
            form = form.child(g);
        }
        let sticky = (f.dirty > 0).then(|| {
            div()
                .h(px(size::STICKY_BAR_H))
                .w_full()
                .px(px(size::CONTENT_PAD.1))
                .flex()
                .items_center()
                .justify_between()
                .bg(c(p.elevated))
                .border_t_1()
                .border_color(c(p.hairline))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!("有 {} 项未保存修改", f.dirty),
                ))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(Button::new("form-reset").label("重置").ghost())
                        .child(Button::new("form-save").label("保存").primary()),
                )
        });
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                div()
                    .id("form-scroll")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .pt(px(size::CONTENT_PAD.0))
                    .pb(px(28.))
                    .px(px(size::CONTENT_PAD.1))
                    .child(form),
            )
            .children(sticky)
    }

    fn dashboard(&self, title: &str, d: DashboardPage, _cx: &App) -> impl IntoElement {
        let p = self.palette();
        let mut metrics = div()
            .flex()
            .py(px(8.))
            .border_b_1()
            .border_color(c(p.hairline));
        for (i, m) in d.metrics.iter().enumerate() {
            metrics = metrics.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .px(px(16.))
                    .when(i > 0, |x| x.border_l_1().border_color(c(p.hairline)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::SUB, p.text_secondary, m.label.clone()))
                    .child(text(type_scale::METRIC, p.text_primary, m.value.clone()))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(p, m.status))
                            .child(text(type_scale::SUB, p.text_secondary, m.note.clone())),
                    ),
            );
        }
        let max = d.series.iter().copied().fold(f64::MIN, f64::max).max(1.0);
        let chart_h = 140.;
        let bars = div()
            .h(px(chart_h))
            .flex()
            .items_end()
            .gap(px(6.))
            .border_b_1()
            .border_color(c(p.hairline))
            .children(d.series.iter().map(|v| {
                div()
                    .flex_1()
                    .h(px((v / max * f64::from(chart_h - 8.)) as f32))
                    .rounded_t(px(4.))
                    .bg(c(p.accent))
            }));
        self.padded()
            .id("dashboard-scroll")
            .overflow_y_scroll()
            .pb(px(28.))
            .gap(px(size::SECTION_GAP))
            .child(self.page_header(title))
            .child(metrics)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        d.chart_title.clone(),
                    ))
                    .child(bars),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(type_scale::GROUP, p.text_primary, "最近请求"))
                    .child(self.table(&d.columns, &d.rows)),
            )
    }

    fn unsupported(&self, title: &str) -> impl IntoElement {
        let p = self.palette();
        self.padded()
            .gap(px(12.))
            .child(self.page_header(title))
            .child(text(
                type_scale::BODY,
                p.text_secondary,
                "此页面需要更新 ZenPie 客户端后查看。",
            ))
    }
}
