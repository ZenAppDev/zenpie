//! Pipeline observer status & buffer-sync card on `PageId::Usage` (`用量与额度`).
//!
//! Resolves each observer plugin's friendly Chinese display name from `live.local_plugins`,
//! clearly distinguishes local encrypted storage vs. remote telemetry push from the plugin's
//! network capabilities, provides a `"立即同步"` buffer-flush button with explanatory tooltip,
//! and deep-links `"插件详情"` straight to the observer's plugin inspector drawer.

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use zenpie_api::{ObserverCircuitState, ObserverRuntimeStatus};
use zenpie_decl::FieldKind;

use super::{UsageOverviewActions, compute_usage_grid_cols};
use crate::pages::Status;
use crate::plugins::resolve_plugin_icon_svg;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, label, section_heading, state_layer_hover, status_pill, subtle_pill,
    tonal_section,
};
use crate::ui::state::LiveMatrix;
use crate::ui::svg_icon::plugin_icon_badge;

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_OBSERVER_ROWS_PROBE: std::cell::RefCell<Vec<(String, String)>> =
        const { std::cell::RefCell::new(Vec::new()) };
}

const SYNC_TOOLTIP: &str =
    "立即将内存缓冲队列中的待处理记录写入该插件（本地落盘或推送至配置的远端地址）";

fn has_non_empty_host_array(val: Option<&Value>) -> bool {
    val.and_then(Value::as_array).is_some_and(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .any(|s| !s.trim().is_empty())
    })
}

pub(in crate::ui) fn observer_has_network_destination(
    caps: &Value,
    has_allow_hosts_field: bool,
) -> bool {
    if has_allow_hosts_field {
        return true;
    }
    has_non_empty_host_array(caps.get("declared_hosts"))
        || has_non_empty_host_array(caps.get("granted_hosts"))
        || has_non_empty_host_array(caps.get("http_allow_hosts"))
        || has_non_empty_host_array(caps.get("allow_hosts"))
        || has_non_empty_host_array(caps.get("http").and_then(|h| h.get("allow_hosts")))
        || caps.get("allow_private_network").and_then(Value::as_bool) == Some(true)
        || caps.get("allow_local_http").and_then(Value::as_bool) == Some(true)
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
            "远端遥测推送 · 已上报 {} 条 · 队列待发送 {} · 丢弃 {}",
            obs.delivered_events, obs.queued, dropped
        )
    } else {
        format!(
            "本地加密存储 · 已记录 {} 条 · 队列待写入 {} · 丢弃 {}",
            obs.delivered_events, obs.queued, dropped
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
    #[cfg(test)]
    let mut probed_rows: Vec<(String, String)> = Vec::new();

    let cols = compute_usage_grid_cols(ui.window_size().0, sidebar_pref_collapsed);
    let hover_bg = state_layer_hover(p, false);

    ui.column().w_fill().gap(12.0).children(|ui| {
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
            .children(|ui| {
                for (idx, obs) in live.pipeline.observers.iter().enumerate() {
                    let (st, status_desc) = match obs.circuit_state {
                        ObserverCircuitState::Open => (Status::Error, "已暂停"),
                        ObserverCircuitState::HalfOpen => (Status::Warn, "恢复中"),
                        _ => {
                            if !obs.active || !obs.enabled {
                                (Status::Idle, "未开启")
                            } else if obs.dropped_events > 0 {
                                (Status::Warn, "部分丢弃")
                            } else {
                                (Status::Ok, "运行正常")
                            }
                        }
                    };

                    let display_name = resolve_observer_display_name(live, &obs.plugin_id);
                    let installed_caps = live
                        .local_plugins
                        .as_ref()
                        .and_then(|lp| lp.installed.iter().find(|r| r.id == obs.plugin_id))
                        .map(|r| &r.capabilities);
                    let has_allow_hosts_field = live
                        .plugin_ui_cache
                        .get(&obs.plugin_id)
                        .and_then(|d| d.config_schema.as_ref())
                        .is_some_and(|s| {
                            s.fields
                                .iter()
                                .any(|f| matches!(f.kind, FieldKind::AllowHosts))
                        });
                    let is_remote = installed_caps.is_some_and(|caps| {
                        observer_has_network_destination(caps, has_allow_hosts_field)
                    }) || has_allow_hosts_field;
                    let subtitle = format_observer_destination_subtitle(is_remote, obs);
                    let icon_svg = resolve_plugin_icon_svg(
                        &obs.plugin_id,
                        live.local_plugins.as_ref(),
                        live.remote_catalog.as_ref(),
                    );

                    #[cfg(test)]
                    probed_rows.push((display_name.to_string(), subtitle.clone()));

                    ui.key(("obs-card", idx, &obs.plugin_id), |ui| {
                        tonal_section(ui, p)
                            .w_fill()
                            .min_w(0.0)
                            .p(16.0)
                            .gap(12.0)
                            .border(1.0, c(p.hairline))
                            .hover(|s| s.bg(hover_bg))
                            .justify_between()
                            .children(|ui| {
                                ui.column().w_fill().min_w(0.0).gap(10.0).children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .min_w(0.0)
                                        .items_start()
                                        .justify_between()
                                        .gap(10.0)
                                        .children(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .min_w(0.0)
                                                .items_center()
                                                .gap(10.0)
                                                .children(|ui| {
                                                    plugin_icon_badge(
                                                        ui,
                                                        p,
                                                        icon_svg,
                                                        IconName::Diagram,
                                                        34.0,
                                                        17.0,
                                                    );
                                                    ui.column()
                                                        .w_fill()
                                                        .min_w(0.0)
                                                        .gap(2.0)
                                                        .children(|ui| {
                                                            label(
                                                                ui,
                                                                type_scale::GROUP,
                                                                p.text_primary,
                                                                display_name,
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
                                                        });
                                                });
                                            status_pill(ui, p, st, status_desc);
                                        });

                                    label(ui, type_scale::SUB, p.text_secondary, &subtitle)
                                        .tabular_nums(true)
                                        .w_fill();
                                });

                                ui.column().w_fill().min_w(0.0).gap(10.0).children(|ui| {
                                    hairline_h(ui, p);
                                    ui.row()
                                        .w_fill()
                                        .min_w(0.0)
                                        .flex_wrap()
                                        .items_center()
                                        .justify_between()
                                        .gap(8.0)
                                        .children(|ui| {
                                            subtle_pill(
                                                ui,
                                                p,
                                                if is_remote {
                                                    "远端推送"
                                                } else {
                                                    "本地存储"
                                                },
                                            );
                                            ui.row().flex_wrap().items_center().gap(6.0).children(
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

    #[cfg(test)]
    LAST_OBSERVER_ROWS_PROBE.with(|slot| *slot.borrow_mut() = probed_rows);
}

#[cfg(test)]
mod tests {
    use cpui::{Context, Offscreen, Theme};
    use serde_json::json;
    use zenpie_api::{ObserverRuntimeStatus, UsageStatusDto};

    use super::LAST_OBSERVER_ROWS_PROBE;
    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
    use crate::session::Command;
    use crate::shell::{PageId, PluginCategory, PluginSection};
    use crate::tokens::ThemeMode;
    use crate::ui::ShellView;
    use crate::ui::state::LiveMatrix;

    fn sample_installed_observer(
        id: &str,
        name: &str,
        capabilities: serde_json::Value,
    ) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: name.into(),
            version: "0.0.2".into(),
            kind: "wasm".into(),
            slots: vec!["observer".into()],
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "已激活".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities,
        }
    }

    #[core::prelude::v1::test]
    fn observer_section_shows_chinese_names_destination_subtitles_sync_and_plugin_detail() {
        let (mut live, mut rx) = LiveMatrix::new_for_test();
        live.usage.status = Some(UsageStatusDto {
            available: true,
            ..UsageStatusDto::default()
        });
        live.local_plugins = Some(LocalPluginsSnapshot {
            installed: vec![
                sample_installed_observer(
                    "obs-local",
                    "用量记录与上下文分析",
                    json!({ "storage": true, "http_allow_hosts": [] }),
                ),
                sample_installed_observer(
                    "obs-remote",
                    "远端遥测上报",
                    json!({ "declared_hosts": ["otel.example.com"] }),
                ),
            ],
            ..LocalPluginsSnapshot::default()
        });
        live.pipeline.observers = vec![
            ObserverRuntimeStatus {
                plugin_id: "obs-local".into(),
                enabled: true,
                active: true,
                queued: 3,
                delivered_events: 42,
                dropped_events: 0,
                ..ObserverRuntimeStatus::default()
            },
            ObserverRuntimeStatus {
                plugin_id: "obs-remote".into(),
                enabled: true,
                active: true,
                queued: 1,
                delivered_events: 18,
                dropped_events: 2,
                ..ObserverRuntimeStatus::default()
            },
        ];

        let mut shell = ShellView::new(PageId::Usage, ThemeMode::Light, false);
        shell.live = Some(live);
        let mut target = Offscreen::new(1240.0, 900.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        ctx.frame(&mut target, &mut shell);
        ctx.frame(&mut target, &mut shell);

        let probed = LAST_OBSERVER_ROWS_PROBE.with(|s| s.borrow().clone());
        assert_eq!(
            probed,
            vec![
                (
                    "用量记录与上下文分析".to_string(),
                    "本地加密存储 · 已记录 42 条 · 队列待写入 3 · 丢弃 0".to_string(),
                ),
                (
                    "远端遥测上报".to_string(),
                    "远端遥测推送 · 已上报 18 条 · 队列待发送 1 · 丢弃 2".to_string(),
                ),
            ]
        );

        let labels: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().map(str::to_string))
            .collect();
        assert!(!labels.iter().any(|l| l == "立即导出"));
        assert_eq!(
            labels.iter().filter(|l| l.as_str() == "立即同步").count(),
            2
        );
        assert_eq!(
            labels.iter().filter(|l| l.as_str() == "插件详情").count(),
            2
        );

        // Clicking the first `立即同步` dispatches `Command::FlushObserver`.
        let sync_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("立即同步"))
            .and_then(|(_, n)| n.bounds())
            .expect("sync button bounds");
        let sx = ((sync_bounds.x0 + sync_bounds.x1) * 0.5) as f32;
        let sy = ((sync_bounds.y0 + sync_bounds.y1) * 0.5) as f32;
        ctx.input.pointer = Some((sx, sy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut shell);
        ctx.input.pointer = Some((sx, sy));
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut shell);

        let mut flushed_id = None;
        while let Ok(cmd) = rx.try_recv() {
            if let Command::FlushObserver { id } = cmd {
                flushed_id = Some(id);
            }
        }
        assert_eq!(flushed_id.as_deref(), Some("obs-local"));

        // Clicking the first `插件详情` jumps to `插件管理 -> 已安装（观察者）` and opens its inspector.
        let detail_bounds = ctx
            .accessibility()
            .nodes
            .iter()
            .find(|(_, n)| n.label() == Some("插件详情"))
            .and_then(|(_, n)| n.bounds())
            .expect("plugin detail button bounds");
        let dx = ((detail_bounds.x0 + detail_bounds.x1) * 0.5) as f32;
        let dy = ((detail_bounds.y0 + detail_bounds.y1) * 0.5) as f32;
        ctx.input.pointer = Some((dx, dy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(&mut target, &mut shell);
        ctx.input.pointer = Some((dx, dy));
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(&mut target, &mut shell);

        assert_eq!(shell.page, PageId::Plugins);
        assert_eq!(shell.plugin_section(), PluginSection::Installed);
        assert_eq!(shell.installed_plugin_category(), PluginCategory::Observer);
        assert_eq!(shell.inspected_plugin_id.as_deref(), Some("obs-local"));
    }
}
