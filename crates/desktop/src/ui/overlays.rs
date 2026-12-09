//! 顶栏浮层：命令面板（⌘K / Ctrl+K）、远端节点作用域提示条、多节点分组作用域下拉。

use gpui_kit::component::{Icon, IconName};
use zenpie_api::{NetworkZone, PeerHealth, PeerInfo};

use super::components::{c, dot, hairline_h, mono, mono_chip, text, weight};
use super::state::{PaletteAction, PaletteItem, filter_palette_items};
use super::*;
use crate::session::Command;

impl ShellView {
    /// 构造命令面板（⌘K / Ctrl+K）全部候选项。
    pub(super) fn command_palette_items(&self) -> Vec<PaletteItem> {
        let mut items = vec![
            PaletteItem {
                title: "总览".into(),
                subtitle: "查看网关运行状态与健康摘要".into(),
                keywords: "overview dashboard home status".into(),
                action: PaletteAction::Goto(PageId::Overview),
            },
            PaletteItem {
                title: "模型与路由".into(),
                subtitle: "管理供应商凭据池、账号登录与负载均衡策略".into(),
                keywords: "models providers keypool keys strategy".into(),
                action: PaletteAction::Goto(PageId::Models),
            },
            PaletteItem {
                title: "Agent 接入".into(),
                subtitle: "预览 Diff、原子同步与一键回滚本机 Agent".into(),
                keywords: "agents sync diff claude codex opencode zed".into(),
                action: PaletteAction::Goto(PageId::Agents),
            },
            PaletteItem {
                title: "插件中心".into(),
                subtitle: "独占槽位、已安装插件与官方/社区仓库".into(),
                keywords: "plugins registry install update rollback uninstall".into(),
                action: PaletteAction::Goto(PageId::Plugins),
            },
            PaletteItem {
                title: "用量与日志".into(),
                subtitle: "实时查看配额、跨节点追踪与网关脱敏日志".into(),
                keywords: "usage logs metrics quota".into(),
                action: PaletteAction::Goto(PageId::Usage),
            },
            PaletteItem {
                title: "通用设置".into(),
                subtitle: "主题、开机自启、跨设备同步与纯 Rust OTA 更新".into(),
                keywords: "settings theme autostart ota update sync".into(),
                action: PaletteAction::Goto(PageId::Settings),
            },
        ];
        for cap in &self.capabilities {
            items.push(PaletteItem {
                title: format!("能力中心 · {}", cap.label),
                subtitle: format!("{}（{} 槽位）", cap.plugin_id, cap.slot),
                keywords: format!("capability {} {}", cap.plugin_id, cap.slot),
                action: PaletteAction::Goto(PageId::Capability(cap.plugin_id.clone())),
            });
        }
        items.push(PaletteItem {
            title: "切换深色 / 浅色主题".into(),
            subtitle: "立即切换 Alabaster 浅色 / Graphite 深色皮肤".into(),
            keywords: "theme dark light".into(),
            action: PaletteAction::ToggleTheme,
        });
        if self.live.is_some() {
            items.push(PaletteItem {
                title: "刷新插件索引".into(),
                subtitle: "拉取官方与已订阅社区仓库的 registry.json".into(),
                keywords: "refresh plugins index discover".into(),
                action: PaletteAction::RefreshPlugins,
            });
            items.push(PaletteItem {
                title: "检查客户端更新".into(),
                subtitle: "只读 HTTPS 查询官方最新稳定版".into(),
                keywords: "check ota update version".into(),
                action: PaletteAction::CheckUpdates,
            });
        }
        items
    }

    pub(super) fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_selected = 0;
        match action {
            PaletteAction::Goto(page) => {
                self.goto(page);
                self.drawer = false;
            }
            PaletteAction::ToggleTheme => {
                let next = match self.mode {
                    ThemeMode::Light => ThemeMode::Dark,
                    ThemeMode::Dark => ThemeMode::Light,
                };
                self.set_theme(next, window, cx);
                return;
            }
            PaletteAction::RefreshPlugins => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SyncPlugins {
                        force: true,
                        mark_seen: false,
                    });
                    live.message = Some("正在同步插件索引…".into());
                }
            }
            PaletteAction::CheckUpdates => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::OtaCheck);
                    live.message = Some("正在检查客户端更新…".into());
                }
            }
        }
        cx.notify();
    }

    /// ⌘K / Ctrl+K 命令面板模态层。
    pub(super) fn command_palette_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let all = self.command_palette_items();
        let filtered = filter_palette_items(&self.palette_query, &all);
        let selected = self.palette_selected.min(filtered.len().saturating_sub(1));

        let query_display = if self.palette_query.is_empty() {
            "输入页面、插件或动作关键词（↑↓ 移动，Enter 执行）…".to_string()
        } else {
            self.palette_query.clone()
        };
        let query_color = if self.palette_query.is_empty() {
            p.text_secondary
        } else {
            p.text_primary
        };

        let mut list = div()
            .id("palette-list")
            .max_h(px(340.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(3.));

        if filtered.is_empty() {
            list = list.child(div().p(px(16.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "未找到匹配条目",
            )));
        } else {
            for (idx, item) in filtered.into_iter().enumerate() {
                let is_sel = idx == selected;
                let act = item.action.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("palette-item-{idx}")))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(7.))
                        .cursor_pointer()
                        .when(is_sel, |d| {
                            d.bg(c(p.accent).opacity(if p.is_dark() { 0.16 } else { 0.10 }))
                        })
                        .hover(|d| d.bg(c(p.hover)))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            text(
                                type_scale::BODY,
                                if is_sel {
                                    p.accent_text()
                                } else {
                                    p.text_primary
                                },
                                item.title,
                            )
                            .when(is_sel, |d| d.font_weight(weight(600))),
                        )
                        .child(text(type_scale::SUB, p.text_secondary, item.subtitle))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.execute_palette_action(act.clone(), window, cx);
                        })),
                );
            }
        }

        let card = div()
            .occlude()
            .w(px(540.))
            .p(px(14.))
            .rounded(px(12.))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.border_strong()))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.surface_subtle()))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(IconName::Search)
                                    .size(px(15.))
                                    .text_color(c(p.text_secondary)),
                            )
                            .child(
                                text(type_scale::BODY, query_color, query_display)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    )
                    .child(
                        div()
                            .id("palette-close")
                            .cursor_pointer()
                            .child(mono_chip(p, "Esc", cx))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.palette_open = false;
                                this.palette_query.clear();
                                cx.notify();
                            })),
                    ),
            )
            .child(list);

        div()
            .id("palette-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .pt(px(88.))
            .bg(Hsla::black().opacity(if p.is_dark() { 0.52 } else { 0.30 }))
            .flex()
            .items_start()
            .justify_center()
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.palette_open = false;
                this.palette_query.clear();
                cx.notify();
            }))
            .child(card)
    }

    /// 聚焦到非本机远端节点时在内容区顶部展示高辨识度提醒条（02-layout.md §4.5）。
    pub(super) fn remote_scope_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let InstanceScope::Node(id) = &self.scope else {
            return None;
        };
        if id == "local" {
            return None;
        }
        let p = self.palette();
        let label = self
            .live
            .as_ref()
            .and_then(|l| l.peers.iter().find(|pr| &pr.id == id))
            .map(|pr| format!("{}（{}）", pr.name, zone_label(pr.zone)))
            .unwrap_or_else(|| id.clone());
        Some(
            div()
                .w_full()
                .h(px(size::BANNER_H))
                .px(px(16.))
                .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.10 }))
                .border_b_1()
                .border_color(c(p.warn).opacity(0.30))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Icon::new(IconName::Globe)
                                .size(px(14.))
                                .text_color(c(p.warn)),
                        )
                        .child(
                            text(
                                type_scale::SUB,
                                p.warn,
                                format!("当前视图已聚焦远端节点：{label} —— 操作将作用于该节点"),
                            )
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                        ),
                )
                .child(
                    Button::new("scope-return-all")
                        .label("返回联邦视图")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.scope = InstanceScope::FederationAll;
                            cx.notify();
                        })),
                ),
        )
    }

    /// 顶栏多节点分组作用域下拉浮层（本机 / 内网 / 远端，02-layout.md §4.5）。
    pub(super) fn scope_dropdown_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let peers = self
            .live
            .as_ref()
            .map(|l| l.peers.clone())
            .unwrap_or_default();
        let mut menu = div()
            .occlude()
            .w(px(310.))
            .p(px(8.))
            .rounded(px(10.))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.border_strong()))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .id("scope-opt-all")
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(self.scope == InstanceScope::FederationAll, |d| {
                        d.bg(c(p.hover))
                    })
                    .hover(|d| d.bg(c(p.hover)))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "全部节点（联邦汇总）",
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.scope = InstanceScope::FederationAll;
                        this.scope_menu_open = false;
                        cx.notify();
                    })),
            )
            .child(hairline_h(p))
            .child(div().px(px(10.)).pt(px(4.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "本机",
            )))
            .child(
                div()
                    .id("scope-opt-local")
                    .px(px(10.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(self.scope == InstanceScope::Node("local".into()), |d| {
                        d.bg(c(p.hover))
                    })
                    .hover(|d| d.bg(c(p.hover)))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, Status::Ok))
                    .child(text(type_scale::BODY, p.text_primary, "本机网关 (local)"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.scope = InstanceScope::Node("local".into());
                        this.scope_menu_open = false;
                        cx.notify();
                    })),
            );

        for (zone, heading) in [
            (NetworkZone::Intranet, "内网"),
            (NetworkZone::External, "远端"),
        ] {
            let group: Vec<&PeerInfo> = peers.iter().filter(|pr| pr.zone == zone).collect();
            if group.is_empty() {
                continue;
            }
            menu = menu
                .child(hairline_h(p))
                .child(div().px(px(10.)).pt(px(4.)).child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    heading,
                )));
            for pr in group {
                let pid = pr.id.clone();
                let is_sel = matches!(&self.scope, InstanceScope::Node(cur) if cur == &pr.id);
                let st = match pr.health {
                    PeerHealth::Online => Status::Ok,
                    PeerHealth::Degraded => Status::Warn,
                    PeerHealth::Unreachable | _ => Status::Error,
                };
                menu = menu.child(
                    div()
                        .id(SharedString::from(format!("scope-opt-{}", pr.id)))
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(is_sel, |d| d.bg(c(p.hover)))
                        .hover(|d| d.bg(c(p.hover)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(p, st))
                                .child(
                                    text(type_scale::BODY, p.text_primary, pr.name.clone())
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                ),
                        )
                        .child(mono(p.text_secondary, pr.id.clone(), cx).flex_none())
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.scope = InstanceScope::Node(pid.clone());
                            this.scope_menu_open = false;
                            cx.notify();
                        })),
                );
            }
        }

        div()
            .id("scope-overlay-backdrop")
            .occlude()
            .absolute()
            .inset_0()
            .pt(px(size::TOPBAR_H + 6.))
            .pl(px(if cfg!(target_os = "macos") {
                size::MACOS_TRAFFIC_LIGHTS + 8.
            } else {
                16.
            }))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.scope_menu_open = false;
                cx.notify();
            }))
            .child(menu)
    }
}
