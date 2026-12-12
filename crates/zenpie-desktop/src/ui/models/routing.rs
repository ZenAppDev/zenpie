//! Flattened `路由与转发` (`PageId::Routing`) workspace:
//! - Top segmented tabs:
//!   `自动备用路线` | `上下文与思考深度` | `接口格式兼容 (4×4)` | conditional `请求处理顺序`
//! - Inline route composer, `200px` aligned alias editor, context/thinking policy,
//!   centered `4×4` format compatibility matrix, and middleware ordering panel.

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
    c, dot, hairline_h, label, padded_page, page_header_bar, pointer_on_hover, scroll_column,
    section_heading, segmented_control, state_layer_hover, status_color, status_pill,
    tonal_section, weight,
};
use crate::ui::state::pipeline_status_to_config;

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
    if let Some(rs) = router_status {
        if let Some(active_id) = rs
            .plugin_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let mut stats_parts = Vec::new();
            if !rs.groups.is_empty() {
                stats_parts.push(format!("已加载 {} 组备用路线", rs.groups.len()));
            }
            if rs.affinity.hits > 0 || rs.affinity.entries > 0 {
                stats_parts.push(format!(
                    "同会话复用缓存 {} 条（命中 {} 次）",
                    rs.affinity.entries, rs.affinity.hits
                ));
            }
            let detail = if stats_parts.is_empty() {
                "下方配置的自动备用路线、模型别名与故障转移均由当前路由引擎实时生效。".to_string()
            } else {
                format!(
                    "{}；下方配置的自动备用路线、模型别名与故障转移实时生效。",
                    stats_parts.join(" · ")
                )
            };
            return RouterEngineBanner {
                status: Status::Ok,
                pill: "运行中",
                title: format!("智能路由引擎运行中（{active_id}）"),
                detail,
                primary_action: None,
                secondary_action: Some((
                    "插件设置",
                    RouterBannerAction::InspectPlugin(active_id.to_string()),
                )),
            };
        }
    } else if local_plugins.is_none() {
        return RouterEngineBanner {
            status: Status::Idle,
            pill: "读取中",
            title: "正在读取智能路由引擎状态…".to_string(),
            detail: "正在连接本地网关确认路由核心组件状态。".to_string(),
            primary_action: None,
            secondary_action: None,
        };
    }

    let installed_router = local_plugins.and_then(|snap| {
        snap.installed
            .iter()
            .find(|r| r.id == "router-core")
            .or_else(|| {
                snap.installed
                    .iter()
                    .find(|r| r.slots.iter().any(|s| s == "router"))
            })
    });

    if let Some(row) = installed_router {
        if router_status.is_none() && row.active {
            return RouterEngineBanner {
                status: Status::Ok,
                pill: "运行中",
                title: format!("智能路由引擎运行中（{}）", row.id),
                detail: "下方配置的自动备用路线、模型别名与故障转移均由当前路由引擎实时生效。"
                    .to_string(),
                primary_action: None,
                secondary_action: Some((
                    "插件设置",
                    RouterBannerAction::InspectPlugin(row.id.clone()),
                )),
            };
        }
        let needs_confirm = !row.pending_reasons.is_empty();
        return RouterEngineBanner {
            status: Status::Warn,
            pill: if needs_confirm { "待确认权限" } else { "已停用" },
            title: format!("路由核心组件（{}）当前未运行", row.id),
            detail: "已保存的自动备用路线、模型别名与故障转移暂时不会生效，当前仅支持直连「供应商/模型」调用；启用路由组件后立即恢复。"
                .to_string(),
            primary_action: (!needs_confirm).then(|| {
                (
                    "立即启用",
                    RouterBannerAction::EnablePlugin {
                        id: row.id.clone(),
                        host: row.host,
                    },
                )
            }),
            secondary_action: Some(("插件管理", RouterBannerAction::OpenCorePlugins)),
        };
    }

    RouterEngineBanner {
        status: Status::Warn,
        pill: "未安装",
        title: "未安装智能路由核心组件（router-core）".to_string(),
        detail: "下方已保存的自动备用路线与别名配置已为您保留，但当前暂时不会生效，仅支持直连「供应商/模型」调用；前往插件市场安装「智能路由」组件后即可立即恢复自动故障转移与选路。"
            .to_string(),
        primary_action: Some(("前往插件市场安装", RouterBannerAction::OpenMarketplace)),
        secondary_action: None,
    }
}

fn resolve_routing_section(selected: RoutingSection, has_middlewares: bool) -> RoutingSection {
    if selected == RoutingSection::Pipeline && !has_middlewares {
        RoutingSection::Routes
    } else {
        selected
    }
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

        let mut sections: Vec<(RoutingSection, &'static str)> = vec![
            (RoutingSection::Routes, "自动备用路线"),
            (RoutingSection::ModelPolicy, "上下文与思考深度"),
            (RoutingSection::Protocol, "接口格式兼容 (4×4)"),
        ];
        if has_middlewares {
            sections.push((RoutingSection::Pipeline, "请求处理顺序"));
        }

        let selected_idx = sections
            .iter()
            .position(|(sec, _)| *sec == active_section)
            .unwrap_or(0);
        let labels: Vec<&'static str> = sections.iter().map(|(_, l)| *l).collect();

        padded_page(ui).gap(14.0).children(|ui| {
            page_header_bar(
                ui,
                &p,
                "路由与转发",
                Some(
                    "设置主模型限流或故障时的自动备用路线、各 AI 工具上下文上限与思考深度，以及 4×4 接口格式互转",
                ),
                |_| {},
            );

            ui.row().items_center().children(|ui| {
                if let Some(idx) = segmented_control(ui, &p, &labels, selected_idx)
                    && let Some(&(chosen, _)) = sections.get(idx)
                {
                    self.models_ui.routing_section = chosen;
                }
            });

            let current_section = self.models_ui.routing_section;
            scroll_column(ui).children(|ui| {
                ui.column().w_fill().pb(24.0).gap(16.0).children(|ui| {
                    match current_section {
                        RoutingSection::Routes => {
                            self.router_engine_status_banner(ui);
                            if let Some(live) = self.live.as_ref() {
                                let caps = effective_provider_capabilities(live);
                                let router_cfg = effective_router_config(
                                    &live.router_config,
                                    &live.router_settings,
                                );
                                let snap = RouteEditorState::build_snapshot(live, &caps, &router_cfg);
                                let tx = live.tx.clone();
                                self.models_ui.route_editor.render(ui, &p, &tx, &snap);
                            }
                        }
                        RoutingSection::ModelPolicy => {
                            if let Some(live) = self.live.as_ref() {
                                self.models_ui.policy_panel.render(ui, &p, live);
                            }
                        }
                        RoutingSection::Protocol => {
                            self.protocol_translation_section(ui);
                        }
                        RoutingSection::Pipeline => {
                            self.middleware_order_section(ui);
                        }
                    }
                });
            });
        });
    }

    fn router_engine_status_banner(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let banner =
            resolve_router_engine_banner(live.router_status.as_ref(), live.local_plugins.as_ref());
        let mut triggered: Option<RouterBannerAction> = None;

        tonal_section(ui, &p)
            .p(14.0)
            .flex_row()
            .items_center()
            .justify_between()
            .gap(14.0)
            .children(|ui| {
                ui.column().w_fill().gap(4.0).children(|ui| {
                    ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                        dot(ui, &p, banner.status);
                        label(ui, type_scale::BODY, p.text_primary, &banner.title)
                            .font_weight(weight(600));
                        status_pill(ui, &p, banner.status, banner.pill);
                    });
                    label(ui, type_scale::SUB, p.text_secondary, &banner.detail).w_fill();
                });

                if banner.primary_action.is_some() || banner.secondary_action.is_some() {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if let Some((lbl, act)) = &banner.secondary_action
                            && ui.button(*lbl).outline().small().clicked()
                        {
                            triggered = Some(act.clone());
                        }
                        if let Some((lbl, act)) = &banner.primary_action
                            && ui.button(*lbl).primary().small().clicked()
                        {
                            triggered = Some(act.clone());
                        }
                    });
                }
            });

        if let Some(act) = triggered {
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
                        .small()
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
                                                && ui.button("上移").ghost().small().clicked()
                                            {
                                                actions.push(MiddlewareAction::MoveUp(idx));
                                            }
                                            if idx + 1 < total
                                                && ui.button("下移").ghost().small().clicked()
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
                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "生效范围：",
                                            );
                                            let surface_options: [(
                                                usize,
                                                &str,
                                                &[PipelineSurface],
                                            ); 3] = [
                                                (
                                                    0,
                                                    "全部",
                                                    &[
                                                        PipelineSurface::Inference,
                                                        PipelineSurface::Mcp,
                                                    ],
                                                ),
                                                (1, "仅模型", &[PipelineSurface::Inference]),
                                                (2, "仅工具", &[PipelineSurface::Mcp]),
                                            ];
                                            ui.row()
                                                .p(2.0)
                                                .gap(2.0)
                                                .rounded(size::COMPACT_TRACK_RADIUS)
                                                .bg(c(p.surface_container_high))
                                                .items_center()
                                                .children(|ui| {
                                                    for (opt_idx, lbl, surfs) in surface_options {
                                                        let active = surface_mode == opt_idx;
                                                        let (_, resp) = ui
                                                            .row()
                                                            .h(24.0)
                                                            .px(9.0)
                                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                                            .items_center()
                                                            .when(active, |d| {
                                                                d.bg(c(p.primary_container))
                                                            })
                                                            .when(!active, |d| {
                                                                d.hover(|h| h.bg(hover_bg))
                                                            })
                                                            .children_with_response(|ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    if active {
                                                                        p.on_primary_container
                                                                    } else {
                                                                        p.text_secondary
                                                                    },
                                                                    lbl,
                                                                )
                                                                .font_weight(weight(
                                                                    if active { 600 } else { 500 },
                                                                ));
                                                            });
                                                        pointer_on_hover(ui, &resp);
                                                        if resp.clicked() {
                                                            actions.push(
                                                                MiddlewareAction::SetSurfaces(
                                                                    idx,
                                                                    surfs.to_vec(),
                                                                ),
                                                            );
                                                        }
                                                    }
                                                });
                                        });

                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "出错时：",
                                            );
                                            let err_opts = [
                                                (false, "继续放行", MiddlewareErrorPolicy::FailOpen),
                                                (
                                                    true,
                                                    "拦截报错",
                                                    MiddlewareErrorPolicy::FailClosed,
                                                ),
                                            ];
                                            ui.row()
                                                .p(2.0)
                                                .gap(2.0)
                                                .rounded(size::COMPACT_TRACK_RADIUS)
                                                .bg(c(p.surface_container_high))
                                                .items_center()
                                                .children(|ui| {
                                                    for (is_closed, lbl, pol) in err_opts {
                                                        let active = fail_closed == is_closed;
                                                        let (_, resp) = ui
                                                            .row()
                                                            .h(24.0)
                                                            .px(9.0)
                                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                                            .items_center()
                                                            .when(active, |d| {
                                                                d.bg(c(p.primary_container))
                                                            })
                                                            .when(!active, |d| {
                                                                d.hover(|h| h.bg(hover_bg))
                                                            })
                                                            .children_with_response(|ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::SUB,
                                                                    if active {
                                                                        p.on_primary_container
                                                                    } else {
                                                                        p.text_secondary
                                                                    },
                                                                    lbl,
                                                                )
                                                                .font_weight(weight(
                                                                    if active { 600 } else { 500 },
                                                                ));
                                                            });
                                                        pointer_on_hover(ui, &resp);
                                                        if resp.clicked() {
                                                            actions.push(
                                                                MiddlewareAction::SetErrorPolicy(
                                                                    idx, pol,
                                                                ),
                                                            );
                                                        }
                                                    }
                                                });
                                        });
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

#[cfg(test)]
mod tests {
    use zenpie_api::{AffinityStats, RouterGroupStatus, RouterStatus};

    use super::{RouterBannerAction, resolve_router_engine_banner};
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
        assert!(uninstalled.detail.contains("已为您保留"));
        assert_eq!(
            uninstalled.primary_action,
            Some(("前往插件市场安装", RouterBannerAction::OpenMarketplace))
        );
    }
}
