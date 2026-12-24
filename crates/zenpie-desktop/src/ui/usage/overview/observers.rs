use super::{UsageOverviewActions, compute_usage_grid_cols};
use crate::pages::Status;
use crate::plugins::resolve_plugin_icon_svg;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    ContainerDynExt, hairline_h, label, section_heading, state_layer_hover, status_pill,
    subtle_pill, surface_card,
};
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::plugin_icon_badge;
use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use zenpie_api::{ObserverCircuitState, ObserverRuntimeStatus};
use zenpie_decl::FieldKind;

const SYNC_TOOLTIP: &str = "立即将尚未保存的统计记录写入该插件（保存到本地或发送到配置的远端地址）";

fn has_hosts(val: Option<&Value>) -> bool {
    val.and_then(Value::as_array).is_some_and(|a| {
        a.iter()
            .filter_map(Value::as_str)
            .any(|s| !s.trim().is_empty())
    })
}

pub(in crate::ui) fn observer_has_network_destination(
    caps: &Value,
    has_allow_hosts_field: bool,
) -> bool {
    has_allow_hosts_field
        || [
            "declared_hosts",
            "granted_hosts",
            "http_allow_hosts",
            "allow_hosts",
        ]
        .into_iter()
        .any(|k| has_hosts(caps.get(k)))
        || has_hosts(caps.get("http").and_then(|h| h.get("allow_hosts")))
        || ["allow_private_network", "allow_local_http"]
            .into_iter()
            .any(|k| caps.get(k).and_then(Value::as_bool) == Some(true))
}

pub(in crate::ui) fn resolve_observer_display_name<'a>(
    live: &'a LiveMatrix,
    plugin_id: &'a str,
) -> &'a str {
    live.local_plugins
        .as_ref()
        .and_then(|lp| lp.installed.iter().find(|p| p.id == plugin_id))
        .map(|p| p.name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(plugin_id)
}

pub(super) fn format_observer_destination_subtitle(
    is_remote: bool,
    obs: &ObserverRuntimeStatus,
) -> String {
    let dropped = obs.dropped_events + obs.circuit_open_drops;
    if is_remote {
        format!(
            "远端统计上报 · 已发送 {} 条 · 待发送 {} · 丢弃 {dropped}",
            obs.delivered_events, obs.queued
        )
    } else {
        format!(
            "本地加密存储 · 已记录 {} 条 · 待写入 {} · 丢弃 {dropped}",
            obs.delivered_events, obs.queued
        )
    }
}

pub(super) fn render_pipeline_observer_section(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    sidebar_pref_collapsed: bool,
    actions: &mut UsageOverviewActions,
) {
    let cols = compute_usage_grid_cols(ui.window_size().0, sidebar_pref_collapsed);
    let hover_bg = state_layer_hover(p, false);
    ui.column().w_fill().gap(12.0).show(|ui| {
        section_heading(
            ui,
            p,
            IconName::Settings,
            format!("用量统计插件（{}）", live.pipeline.observers.len()),
            |_| {},
        );
        ui.grid_cols(cols)
            .w_fill()
            .gap(size::GRID_GAP)
            .items_stretch()
            .show(|ui| {
                for (idx, obs) in live.pipeline.observers.iter().enumerate() {
                    let (st, desc) = match obs.circuit_state {
                        ObserverCircuitState::Open => (Status::Error, "已暂停"),
                        ObserverCircuitState::HalfOpen => (Status::Warn, "恢复中"),
                        _ if !obs.active || !obs.enabled => (Status::Idle, "未开启"),
                        _ if obs.dropped_events > 0 => (Status::Warn, "部分丢弃"),
                        _ => (Status::Ok, "运行正常"),
                    };
                    let has_hosts_field = live
                        .plugin_ui_cache
                        .get(&obs.plugin_id)
                        .and_then(|d| d.config_schema.as_ref())
                        .is_some_and(|s| {
                            s.fields
                                .iter()
                                .any(|f| matches!(f.kind, FieldKind::AllowHosts))
                        });
                    let is_remote = has_hosts_field
                        || live
                            .local_plugins
                            .as_ref()
                            .and_then(|lp| lp.installed.iter().find(|r| r.id == obs.plugin_id))
                            .is_some_and(|r| {
                                observer_has_network_destination(&r.capabilities, false)
                            });
                    let icon_svg = resolve_plugin_icon_svg(
                        &obs.plugin_id,
                        live.local_plugins.as_ref(),
                        live.remote_catalog.as_ref(),
                    );

                    ui.key(("obs-card", idx, &obs.plugin_id), |ui| {
                        surface_card(ui, p)
                            .w_fill()
                            .min_w(0.0)
                            .p(16.0)
                            .gap(12.0)
                            .hover(|s| s.bg(hover_bg))
                            .justify_between()
                            .show(|ui| {
                                ui.column().w_fill().min_w(0.0).gap(10.0).show(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .min_w(0.0)
                                        .items_start()
                                        .justify_between()
                                        .gap(10.0)
                                        .show(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .min_w(0.0)
                                                .items_center()
                                                .gap(10.0)
                                                .show(|ui| {
                                                    plugin_icon_badge(
                                                        ui,
                                                        p,
                                                        &obs.plugin_id,
                                                        icon_svg,
                                                        IconName::Diagram,
                                                        34.0,
                                                        17.0,
                                                    );
                                                    ui.column().w_fill().min_w(0.0).gap(2.0).show(
                                                        |ui| {
                                                            label(
                                                                ui,
                                                                type_scale::GROUP,
                                                                p.text_primary,
                                                                resolve_observer_display_name(
                                                                    live,
                                                                    &obs.plugin_id,
                                                                ),
                                                            )
                                                            .w_fill()
                                                            .truncate();
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                p.text_tertiary,
                                                                &obs.plugin_id,
                                                            )
                                                            .w_fill()
                                                            .truncate();
                                                        },
                                                    );
                                                });
                                            status_pill(ui, p, st, desc);
                                        });
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format_observer_destination_subtitle(is_remote, obs),
                                    )
                                    .tabular_nums(true)
                                    .w_fill();
                                });
                                ui.column().w_fill().min_w(0.0).gap(10.0).show(|ui| {
                                    hairline_h(ui, p);
                                    ui.row()
                                        .w_fill()
                                        .min_w(0.0)
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap(8.0)
                                        .show(|ui| {
                                            subtle_pill(
                                                ui,
                                                p,
                                                if is_remote {
                                                    "远端推送"
                                                } else {
                                                    "本地存储"
                                                },
                                            );
                                            ui.row().flex_wrap().items_center().gap(6.0).show(
                                                |ui| {
                                                    if ui.button("插件详情").ghost().clicked() {
                                                        actions.inspect_observer_id =
                                                            Some(obs.plugin_id.clone());
                                                    }
                                                    if ui
                                                        .button("立即同步")
                                                        .outline()
                                                        .tooltip(SYNC_TOOLTIP)
                                                        .clicked()
                                                    {
                                                        actions.flush_observer_id =
                                                            Some(obs.plugin_id.clone());
                                                    }
                                                    let mut enabled = obs.enabled;
                                                    if ui.switch(&mut enabled, "").changed() {
                                                        actions.toggle_observer =
                                                            Some((idx, enabled));
                                                    }
                                                },
                                            );
                                        });
                                });
                            });
                    });
                }
            });
    });
}
