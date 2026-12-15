//! Flattened `路由与转发` (`PageId::Routing`) workspace:
//! - Unified compact top header with segmented tabs:
//!   `路由线路` | `协议兼容` | `思考强度` | conditional `请求处理顺序`
//! - Full-height Master-Detail 2-pane workspaces for `路由线路` and `协议兼容`
//!   (aligned with `模型供应商`), plus padded scrollable workspaces for policy & pipeline.

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{MiddlewareErrorPolicy, PipelineSurface, RouterStatus};

use super::RoutingSection;
use super::catalog::effective_provider_capabilities;
use super::route_catalog::effective_router_config;
use super::route_editor::RouteEditorState;
use crate::pages::Status;
use crate::plugins::{LocalPluginsSnapshot, PluginHost};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, empty_state_card, hairline_h, label, padded_page, pointer_on_hover, scroll_column,
    section_heading, segmented_control, state_layer_hover, status_color, status_pill,
    tonal_section, weight,
};
use crate::ui::protocol::{format_runtime_stats, resolve_engine_state};
use crate::ui::state::pipeline_status_to_config;
use crate::ui::svg_icon::render_plugin_icon;

/// 核心智能路由组件（`Slot::Router`，如 `router-core`）的当前可用状态。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(in crate::ui) enum RouterEngineAvailability {
    /// 已安装且正在运行。
    Active(String),
    /// 首次连接网关中，尚未拿到路由状态与插件清单。
    Loading,
    /// 已安装但未启用或待确认权限。
    Disabled {
        id: String,
        host: PluginHost,
        needs_confirm: bool,
    },
    /// 尚未安装任何 `Slot::Router` 核心组件。
    Uninstalled,
}

impl RouterEngineAvailability {
    /// 已明确检测到核心路由插件未安装或未运行，应禁止配置模型与路线。
    pub(in crate::ui) fn is_blocked(&self) -> bool {
        matches!(self, Self::Disabled { .. } | Self::Uninstalled)
    }
}

/// 根据实时 `RouterStatus` 与本地插件快照解析核心路由组件状态（供「路由与转发」「模型供应商」「AI 工具」共用）。
pub(in crate::ui) fn resolve_router_engine_availability(
    router_status: Option<&RouterStatus>,
    local_plugins: Option<&LocalPluginsSnapshot>,
) -> RouterEngineAvailability {
    if let Some(rs) = router_status
        && let Some(active_id) = rs
            .plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
    {
        return RouterEngineAvailability::Active(active_id.to_string());
    }
    if router_status.is_none() && local_plugins.is_none() {
        return RouterEngineAvailability::Loading;
    }
    let installed_router = local_plugins.and_then(|snap| {
        snap.installed
            .iter()
            .find(|r| r.slots.iter().any(|s| s == "router"))
    });
    if let Some(row) = installed_router {
        if router_status.is_none() && row.active {
            return RouterEngineAvailability::Active(row.id.clone());
        }
        return RouterEngineAvailability::Disabled {
            id: row.id.clone(),
            host: row.host,
            needs_confirm: !row.pending_reasons.is_empty(),
        };
    }
    RouterEngineAvailability::Uninstalled
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum RouterBannerAction {
    InspectPlugin(String),
    EnablePlugin { id: String, host: PluginHost },
    OpenMarketplace,
    OpenCorePlugins,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RouterEngineBanner {
    status: Status,
    pill: &'static str,
    title: String,
    detail: String,
    primary_action: Option<(&'static str, RouterBannerAction)>,
    secondary_action: Option<(&'static str, RouterBannerAction)>,
}

fn resolve_router_engine_banner(
    router_status: Option<&RouterStatus>,
    local_plugins: Option<&LocalPluginsSnapshot>,
) -> RouterEngineBanner {
    match resolve_router_engine_availability(router_status, local_plugins) {
        RouterEngineAvailability::Active(active_id) => {
            let mut stats_parts = Vec::new();
            if let Some(rs) = router_status {
                if !rs.groups.is_empty() {
                    stats_parts.push(format!("已加载 {} 组备用路线", rs.groups.len()));
                }
                if rs.affinity.hits > 0 || rs.affinity.entries > 0 {
                    stats_parts.push(format!(
                        "同会话复用缓存 {} 条（命中 {} 次）",
                        rs.affinity.entries, rs.affinity.hits
                    ));
                }
            }
            let detail = if stats_parts.is_empty() {
                "下方配置的自动备用路线、模型别名与故障转移均由当前路由引擎实时生效。".to_string()
            } else {
                format!(
                    "{}；下方配置的自动备用路线、模型别名与故障转移实时生效。",
                    stats_parts.join(" · ")
                )
            };
            RouterEngineBanner {
                status: Status::Ok,
                pill: "运行中",
                title: format!("智能路由引擎运行中（{active_id}）"),
                detail,
                primary_action: None,
                secondary_action: Some(("插件设置", RouterBannerAction::InspectPlugin(active_id))),
            }
        }
        RouterEngineAvailability::Loading => RouterEngineBanner {
            status: Status::Idle,
            pill: "读取中",
            title: "正在读取智能路由引擎状态…".to_string(),
            detail: "正在连接本地网关确认路由核心组件状态。".to_string(),
            primary_action: None,
            secondary_action: None,
        },
        RouterEngineAvailability::Disabled {
            id,
            host,
            needs_confirm,
        } => RouterEngineBanner {
            status: Status::Warn,
            pill: if needs_confirm { "待确认权限" } else { "已停用" },
            title: format!("路由核心组件（{id}）当前未运行"),
            detail: "已保存的自动备用路线、模型别名与故障转移暂时只读锁定且不会生效，当前仅支持直连「供应商/模型」调用；启用路由组件后即可恢复编辑与自动选路。"
                .to_string(),
            primary_action: (!needs_confirm)
                .then_some(("立即启用", RouterBannerAction::EnablePlugin { id, host })),
            secondary_action: Some(("插件管理", RouterBannerAction::OpenCorePlugins)),
        },
        RouterEngineAvailability::Uninstalled => RouterEngineBanner {
            status: Status::Warn,
            pill: "未安装",
            title: "未安装智能路由组件".to_string(),
            detail: "下方已保存的自动备用路线与别名配置已为您只读保留，但当前暂时无法编辑也不会生效；前往插件市场安装「智能路由」组件后即可立即恢复编辑与自动故障转移。"
                .to_string(),
            primary_action: Some(("前往插件市场安装", RouterBannerAction::OpenMarketplace)),
            secondary_action: None,
        },
    }
}

fn resolve_routing_section(selected: RoutingSection, has_middlewares: bool) -> RoutingSection {
    if selected == RoutingSection::Pipeline && !has_middlewares {
        RoutingSection::Routes
    } else {
        selected
    }
}

fn padded_scroll_section(ui: &mut Ui<'_>, body: impl FnOnce(&mut Ui<'_>)) {
    padded_page(ui).gap(14.0).children(|ui| {
        scroll_column(ui).children(|ui| {
            ui.column().w_fill().pb(24.0).gap(16.0).children(body);
        });
    });
}

enum MiddlewareAction {
    MoveUp(usize),
    MoveDown(usize),
    ToggleEnabled(usize, bool),
    SetSurfaces(usize, Vec<PipelineSurface>),
    SetErrorPolicy(usize, MiddlewareErrorPolicy),
    OpenMiddlewarePlugins,
}

impl ShellView {
    pub(super) fn live_routing_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let has_middlewares = !live.pipeline.middlewares.is_empty();
        let active_section =
            resolve_routing_section(self.models_ui.routing_section, has_middlewares);
        self.models_ui.routing_section = active_section;

        let mut sections: Vec<(RoutingSection, String)> = vec![
            (RoutingSection::Routes, "路由线路".to_string()),
            (RoutingSection::Protocol, "协议兼容".to_string()),
            (RoutingSection::ModelPolicy, "思考强度".to_string()),
        ];
        if has_middlewares {
            sections.push((RoutingSection::Pipeline, "请求处理顺序".to_string()));
        }

        let selected_idx = sections
            .iter()
            .position(|(sec, _)| *sec == active_section)
            .unwrap_or(0);
        let labels: Vec<&str> = sections.iter().map(|(_, l)| l.as_str()).collect();

        ui.column()
            .fill()
            .bg(c(p.canvas))
            .overflow_hidden()
            .children(|ui| {
                // Unified compact top header bar: title + segmented tabs + right engine pill
                ui.row()
                    .w_fill()
                    .px(20.0)
                    .py(11.0)
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(12.0)
                    .children(|ui| {
                        ui.row()
                            .items_center()
                            .flex_wrap()
                            .gap(14.0)
                            .children(|ui| {
                                label(ui, type_scale::H1, p.text_primary, "路由与转发");
                                if let Some(idx) = segmented_control(ui, &p, &labels, selected_idx)
                                    && let Some((chosen, _)) = sections.get(idx)
                                {
                                    self.models_ui.routing_section = *chosen;
                                }
                            });
                        self.render_routing_header_status(ui);
                    });
                hairline_h(ui, &p);

                let current_section = self.models_ui.routing_section;
                ui.column()
                    .fill()
                    .overflow_hidden()
                    .children(|ui| match current_section {
                        RoutingSection::Routes => {
                            let availability = self
                                .live
                                .as_ref()
                                .map(|live| {
                                    resolve_router_engine_availability(
                                        live.router_status.as_ref(),
                                        live.local_plugins.as_ref(),
                                    )
                                })
                                .unwrap_or(RouterEngineAvailability::Loading);

                            if availability.is_blocked() {
                                padded_scroll_section(ui, |ui| {
                                    self.render_router_missing_gate(ui, &availability);
                                });
                            } else {
                                if let RouterEngineAvailability::Active(ref plugin_id) =
                                    availability
                                    && let Some(live) = self.live.as_mut()
                                {
                                    live.ensure_plugin_ui_loaded(plugin_id);
                                }
                                if let Some(live) = self.live.as_ref() {
                                    let caps = effective_provider_capabilities(live);
                                    let router_cfg = effective_router_config(
                                        &live.router_config,
                                        &live.router_settings,
                                    );
                                    let snap =
                                        RouteEditorState::build_snapshot(live, &caps, &router_cfg);
                                    let tx = live.tx.clone();
                                    self.models_ui
                                        .route_editor
                                        .render(ui, &p, &tx, &snap, false);
                                }
                            }
                        }
                        RoutingSection::Protocol => self.protocol_translation_section(ui),
                        RoutingSection::ModelPolicy => padded_scroll_section(ui, |ui| {
                            if let Some(live) = self.live.as_ref() {
                                self.models_ui.policy_panel.render(ui, &p, live);
                            }
                        }),
                        RoutingSection::Pipeline => padded_scroll_section(ui, |ui| {
                            self.middleware_order_section(ui);
                        }),
                    });
            });
    }

    fn render_routing_header_status(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        match self.models_ui.routing_section {
            RoutingSection::Routes => {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let banner = resolve_router_engine_banner(
                    live.router_status.as_ref(),
                    live.local_plugins.as_ref(),
                );
                let mut triggered: Option<RouterBannerAction> = None;
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    let short_status = match banner.status {
                        Status::Ok => "路由引擎正常",
                        Status::Warn => banner.pill,
                        Status::Idle => "读取引擎中",
                        Status::Error => "路由异常",
                    };
                    status_pill(ui, &p, banner.status, short_status);
                    if let Some((lbl, act)) = &banner.secondary_action
                        && ui.button(*lbl).ghost().clicked()
                    {
                        triggered = Some(act.clone());
                    }
                    if let Some((lbl, act)) = &banner.primary_action
                        && ui.button(*lbl).primary().clicked()
                    {
                        triggered = Some(act.clone());
                    }
                });
                if let Some(act) = triggered {
                    self.apply_router_banner_action(act);
                }
            }
            RoutingSection::Protocol => {
                let Some(live) = self.live.as_ref() else {
                    return;
                };
                let installed = live
                    .local_plugins
                    .as_ref()
                    .map(|lp| lp.installed.as_slice())
                    .unwrap_or(&[]);
                let connected = live.overview.is_some() || live.snapshot_loaded;
                let state = resolve_engine_state(&live.protocol, installed, connected);
                let stats = format_runtime_stats(&live.protocol, state.is_active());
                let mut open_matrix = false;
                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                    status_pill(ui, &p, state.status(), state.pill_label());
                    if live.protocol.translations_ok > 0 || live.protocol.active_streams > 0 {
                        label(ui, type_scale::CAPTION, p.text_secondary, &stats);
                    }
                    if ui.button("引擎与矩阵").ghost().clicked() {
                        open_matrix = true;
                    }
                });
                if open_matrix {
                    self.models_ui.protocol_ui.matrix_drawer_open = true;
                }
            }
            RoutingSection::ModelPolicy | RoutingSection::Pipeline => {}
        }
    }

    fn apply_router_banner_action(&mut self, act: RouterBannerAction) {
        match act {
            RouterBannerAction::InspectPlugin(plugin_id) => {
                self.open_plugins(PluginSection::Installed, PluginCategory::Core);
                self.open_plugin_inspector(plugin_id);
            }
            RouterBannerAction::EnablePlugin { id, host } => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::SwitchExclusive {
                        id,
                        slot: "router".to_string(),
                        host,
                    });
                }
            }
            RouterBannerAction::OpenMarketplace => {
                self.open_plugins(PluginSection::Marketplace, PluginCategory::Core);
            }
            RouterBannerAction::OpenCorePlugins => {
                self.open_plugins(PluginSection::Installed, PluginCategory::Core);
            }
        }
    }

    fn render_router_missing_gate(
        &mut self,
        ui: &mut Ui<'_>,
        availability: &RouterEngineAvailability,
    ) {
        let p = self.palette;
        let (title, desc, primary, secondary) = match availability {
            RouterEngineAvailability::Disabled {
                id,
                host,
                needs_confirm,
            } => {
                let primary = if *needs_confirm {
                    ("前往插件管理确认权限", RouterBannerAction::OpenCorePlugins)
                } else {
                    (
                        "立即启用路由组件",
                        RouterBannerAction::EnablePlugin {
                            id: id.clone(),
                            host: *host,
                        },
                    )
                };
                let secondary = (!*needs_confirm)
                    .then_some(("前往插件管理", RouterBannerAction::OpenCorePlugins));
                (
                    format!("路由核心组件（{id}）当前未运行"),
                    "核心路由组件未启用时无法配置默认模型、自动备用路线与模型别名。启用后即可立即配置模型路由与故障转移。".to_string(),
                    primary,
                    secondary,
                )
            }
            _ => (
                "未安装智能路由组件".to_string(),
                "在「插件管理 · 插件市场」安装并启用智能路由组件后，即可配置默认模型、自动备用路线与模型别名。".to_string(),
                ("前往插件市场安装", RouterBannerAction::OpenMarketplace),
                None,
            ),
        };
        let mut triggered: Option<RouterBannerAction> = None;
        empty_state_card(ui, &p, IconName::Replace, title, desc, |ui| {
            ui.row().items_center().gap(8.0).children(|ui| {
                if ui.button(primary.0).primary().clicked() {
                    triggered = Some(primary.1.clone());
                }
                if let Some((sec_lbl, sec_act)) = &secondary
                    && ui.button(*sec_lbl).outline().clicked()
                {
                    triggered = Some(sec_act.clone());
                }
            });
        });
        if let Some(act) = triggered {
            self.apply_router_banner_action(act);
        }
    }

    fn middleware_order_section(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let hover_bg = state_layer_hover(&p, false);
        let middlewares = live.pipeline.middlewares.clone();
        let total = middlewares.len();
        let mut actions: Vec<MiddlewareAction> = Vec::new();

        ui.column().w_fill().gap(10.0).children(|ui| {
            section_heading(
                ui,
                &p,
                IconName::Settings,
                format!("请求处理顺序（{total}）"),
                |ui| {
                    if ui
                        .button("在插件管理中查看处理插件")
                        .ghost()
                        .clicked()
                    {
                        actions.push(MiddlewareAction::OpenMiddlewarePlugins);
                    }
                },
            );

            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "请求会按从上到下的顺序依次经过已启用的请求处理插件（例如隐私脱敏、审计记录等）。仅统计真实经过本地网关的请求（插件内模拟试跑不计入）；本机服务重启后计数从 0 开始。",
            );

            tonal_section(ui, &p).children(|ui| {
                for (idx, mw) in middlewares.iter().enumerate() {
                    if idx > 0 {
                        hairline_h(ui, &p);
                    }
                    let st = if !mw.active || !mw.enabled {
                        Status::Idle
                    } else if mw.error_count > 0 {
                        Status::Warn
                    } else {
                        Status::Ok
                    };
                    let has_inf = mw.surfaces.contains(&PipelineSurface::Inference);
                    let has_mcp = mw.surfaces.contains(&PipelineSurface::Mcp);
                    let surface_mode = match (has_inf, has_mcp) {
                        (true, true) => 0usize,
                        (true, false) => 1usize,
                        (false, true) => 2usize,
                        (false, false) => 3usize,
                    };
                    let fail_closed = matches!(mw.on_error, MiddlewareErrorPolicy::FailClosed);
                    let stats_line = if mw.error_count > 0 {
                        format!(
                            "已处理 {} 次 · 出错 {} 次",
                            mw.requests_processed, mw.error_count
                        )
                    } else if mw.requests_processed == 0 {
                        "已处理 0 次（仅统计真实网关请求，插件内试跑不计入）".to_string()
                    } else {
                        format!("已处理 {} 次", mw.requests_processed)
                    };
                    let mut enabled = mw.enabled;

                    ui.key(&mw.plugin_id, |ui| {
                        ui.column()
                            .w_fill()
                            .px(16.0)
                            .py(12.0)
                            .gap(8.0)
                            .hover(|h| h.bg(hover_bg))
                            .children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_tertiary,
                                                format!("{}", idx + 1),
                                            )
                                            .font_weight(weight(600));
                                            render_plugin_icon(
                                                ui,
                                                live.plugin_icon_svg(&mw.plugin_id),
                                                IconName::Settings,
                                                16.0,
                                                p.text_primary,
                                            );
                                            dot(ui, &p, st);
                                            ui.column().w_fill().gap(1.0).children(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::BODY,
                                                    p.text_primary,
                                                    &mw.plugin_id,
                                                )
                                                .font_weight(weight(500));
                                                label(
                                                    ui,
                                                    type_scale::SUB,
                                                    if mw.error_count > 0 {
                                                        status_color(&p, Status::Warn)
                                                    } else {
                                                        p.text_secondary
                                                    },
                                                    &stats_line,
                                                );
                                            });
                                        });

                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            if idx > 0
                                                && ui.button("上移").ghost().clicked()
                                            {
                                                actions.push(MiddlewareAction::MoveUp(idx));
                                            }
                                            if idx + 1 < total
                                                && ui.button("下移").ghost().clicked()
                                            {
                                                actions.push(MiddlewareAction::MoveDown(idx));
                                            }
                                            if ui.switch(&mut enabled, "").changed() {
                                                actions.push(MiddlewareAction::ToggleEnabled(
                                                    idx, enabled,
                                                ));
                                            }
                                        });
                                    });

                                // Policy controls bar
                                ui.row()
                                    .w_fill()
                                    .pl(24.0)
                                    .items_center()
                                    .flex_wrap()
                                    .gap(16.0)
                                    .children(|ui| {
                                        let surface_options: [&str; 3] = ["全部", "仅模型", "仅工具"];
                                        if let Some(chosen) = render_inline_option_pills(
                                            ui,
                                            &p,
                                            hover_bg,
                                            "生效范围：",
                                            &surface_options,
                                            surface_mode,
                                        ) {
                                            let surfs = match chosen {
                                                1 => vec![PipelineSurface::Inference],
                                                2 => vec![PipelineSurface::Mcp],
                                                _ => vec![
                                                    PipelineSurface::Inference,
                                                    PipelineSurface::Mcp,
                                                ],
                                            };
                                            actions.push(MiddlewareAction::SetSurfaces(idx, surfs));
                                        }

                                        let err_opts: [&str; 2] = ["继续放行", "拦截报错"];
                                        if let Some(chosen) = render_inline_option_pills(
                                            ui,
                                            &p,
                                            hover_bg,
                                            "出错时：",
                                            &err_opts,
                                            usize::from(fail_closed),
                                        ) {
                                            let pol = if chosen == 1 {
                                                MiddlewareErrorPolicy::FailClosed
                                            } else {
                                                MiddlewareErrorPolicy::FailOpen
                                            };
                                            actions
                                                .push(MiddlewareAction::SetErrorPolicy(idx, pol));
                                        }
                                    });
                            });
                    });
                }
            });
        });

        for action in actions {
            match action {
                MiddlewareAction::MoveUp(idx) => {
                    if let Some(live) = &self.live {
                        let mut cfg = pipeline_status_to_config(&live.pipeline);
                        if idx > 0 && idx < cfg.middlewares.len() {
                            cfg.middlewares.swap(idx - 1, idx);
                            let _ = live.tx.send(Command::SavePipeline(cfg));
                        }
                    }
                }
                MiddlewareAction::MoveDown(idx) => {
                    if let Some(live) = &self.live {
                        let mut cfg = pipeline_status_to_config(&live.pipeline);
                        if idx + 1 < cfg.middlewares.len() {
                            cfg.middlewares.swap(idx, idx + 1);
                            let _ = live.tx.send(Command::SavePipeline(cfg));
                        }
                    }
                }
                MiddlewareAction::ToggleEnabled(idx, val) => {
                    if let Some(live) = &self.live {
                        let mut cfg = pipeline_status_to_config(&live.pipeline);
                        if let Some(item) = cfg.middlewares.get_mut(idx) {
                            item.enabled = val;
                            let _ = live.tx.send(Command::SavePipeline(cfg));
                        }
                    }
                }
                MiddlewareAction::SetSurfaces(idx, surfs) => {
                    if let Some(live) = &self.live {
                        let mut cfg = pipeline_status_to_config(&live.pipeline);
                        if let Some(item) = cfg.middlewares.get_mut(idx) {
                            item.surfaces = surfs;
                            let _ = live.tx.send(Command::SavePipeline(cfg));
                        }
                    }
                }
                MiddlewareAction::SetErrorPolicy(idx, pol) => {
                    if let Some(live) = &self.live {
                        let mut cfg = pipeline_status_to_config(&live.pipeline);
                        if let Some(item) = cfg.middlewares.get_mut(idx) {
                            item.on_error = pol;
                            let _ = live.tx.send(Command::SavePipeline(cfg));
                        }
                    }
                }
                MiddlewareAction::OpenMiddlewarePlugins => {
                    self.open_plugins(PluginSection::Installed, PluginCategory::Middleware);
                }
            }
        }
    }
}

/// Single clickable segmented option pill shared by `routing.rs` and `policy_tab.rs`.
pub(super) fn inline_option_pill(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    hover_bg: cpui::Color,
    label_text: &str,
    active: bool,
    dims: (f32, f32),
) -> bool {
    let (h, px) = dims;
    let (_, resp) = ui
        .row()
        .h(h)
        .px(px)
        .rounded(size::COMPACT_CONTROL_RADIUS)
        .items_center()
        .when(active, |d| d.bg(c(p.primary_container)))
        .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
        .children_with_response(|ui| {
            label(
                ui,
                type_scale::SUB,
                if active {
                    p.on_primary_container
                } else {
                    p.text_secondary
                },
                label_text,
            )
            .font_weight(weight(if active { 600 } else { 500 }));
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

fn render_inline_option_pills(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    hover_bg: cpui::Color,
    title: &str,
    options: &[&str],
    active_idx: usize,
) -> Option<usize> {
    let mut clicked = None;
    ui.row().items_center().gap(6.0).children(|ui| {
        label(ui, type_scale::SUB, p.text_secondary, title);
        ui.row()
            .p(size::TRACK_PADDING)
            .gap(2.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.surface_container_high))
            .items_center()
            .children(|ui| {
                for (opt_idx, lbl) in options.iter().enumerate() {
                    if inline_option_pill(ui, p, hover_bg, lbl, active_idx == opt_idx, (26.0, 11.0))
                    {
                        clicked = Some(opt_idx);
                    }
                }
            });
    });
    clicked
}

#[cfg(test)]
mod tests {
    use zenpie_api::{AffinityStats, RouterGroupStatus, RouterStatus};

    use super::{
        RouterBannerAction, RouterEngineAvailability, resolve_router_engine_availability,
        resolve_router_engine_banner,
    };
    use crate::pages::Status;
    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};

    fn router_row(id: &str, enabled: bool, active: bool) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: "智能路由".into(),
            version: "0.2.0".into(),
            kind: "wasm".into(),
            host: PluginHost::Gateway,
            slots: vec!["router".into()],
            source: "official".into(),
            enabled,
            active,
            state_label: if active { "已激活" } else { "已停用" }.into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: serde_json::Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn router_banner_reflects_active_disabled_and_uninstalled_states() {
        let active = resolve_router_engine_banner(
            Some(&RouterStatus {
                plugin_id: Some("router-core".into()),
                groups: vec![RouterGroupStatus {
                    name: "coding".into(),
                    ..RouterGroupStatus::default()
                }],
                affinity: AffinityStats {
                    entries: 4,
                    hits: 12,
                    ..AffinityStats::default()
                },
            }),
            None,
        );
        assert_eq!(active.status, Status::Ok);
        assert_eq!(active.pill, "运行中");
        assert!(active.title.contains("router-core"));
        assert!(active.detail.contains("1 组备用路线"));
        assert!(active.detail.contains("命中 12 次"));
        assert_eq!(
            active.secondary_action,
            Some((
                "插件设置",
                RouterBannerAction::InspectPlugin("router-core".into())
            ))
        );

        let disabled = resolve_router_engine_banner(
            Some(&RouterStatus::default()),
            Some(&LocalPluginsSnapshot {
                installed: vec![router_row("router-core", false, false)],
                ..LocalPluginsSnapshot::default()
            }),
        );
        assert_eq!(disabled.status, Status::Warn);
        assert_eq!(disabled.pill, "已停用");
        assert!(disabled.detail.contains("仅支持直连"));
        assert_eq!(
            disabled.primary_action,
            Some((
                "立即启用",
                RouterBannerAction::EnablePlugin {
                    id: "router-core".into(),
                    host: PluginHost::Gateway,
                }
            ))
        );

        let uninstalled = resolve_router_engine_banner(
            Some(&RouterStatus::default()),
            Some(&LocalPluginsSnapshot::default()),
        );
        assert_eq!(uninstalled.status, Status::Warn);
        assert_eq!(uninstalled.pill, "未安装");
        assert!(uninstalled.detail.contains("只读保留"));
        assert_eq!(
            uninstalled.primary_action,
            Some(("前往插件市场安装", RouterBannerAction::OpenMarketplace))
        );

        assert_eq!(
            resolve_router_engine_availability(None, None),
            RouterEngineAvailability::Loading
        );
        assert!(!resolve_router_engine_availability(None, None).is_blocked());
        assert!(
            resolve_router_engine_availability(
                Some(&RouterStatus::default()),
                Some(&LocalPluginsSnapshot::default()),
            )
            .is_blocked()
        );
        assert!(
            resolve_router_engine_availability(
                Some(&RouterStatus::default()),
                Some(&LocalPluginsSnapshot {
                    installed: vec![router_row("router-core", false, false)],
                    ..LocalPluginsSnapshot::default()
                }),
            )
            .is_blocked()
        );
        assert!(
            !resolve_router_engine_availability(
                Some(&RouterStatus {
                    plugin_id: Some("router-core".into()),
                    ..RouterStatus::default()
                }),
                None,
            )
            .is_blocked()
        );
    }
}
