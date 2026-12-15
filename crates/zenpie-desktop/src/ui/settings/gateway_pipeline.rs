//! Tab 3「中间件与观察器」工作区：
//! 顶部单行请求链路拓扑条、网关中间件排序/启停卡片，以及带队列进度条的运行观察器卡片。

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use zenpie_api::{ObserverCircuitState, PipelineStatus};
use zenpie_decl::FieldKind;

use super::keys_zones::outlined_card;
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, dot, hairline_h, label, mono_chip, status_pill, subtle_pill, weight,
};
use crate::ui::state::{LiveMatrix, pipeline_status_to_config};

fn resolve_plugin_display_name<'a>(live: &'a LiveMatrix, plugin_id: &'a str) -> &'a str {
    live.local_plugins
        .as_ref()
        .and_then(|lp| lp.installed.iter().find(|p| p.id == plugin_id))
        .map(|p| p.name.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or(plugin_id)
}

fn has_non_empty_host_array(val: Option<&Value>) -> bool {
    val.and_then(Value::as_array).is_some_and(|arr| {
        arr.iter()
            .filter_map(Value::as_str)
            .any(|s| !s.trim().is_empty())
    })
}

fn observer_is_remote_destination(live: &LiveMatrix, plugin_id: &str) -> bool {
    let has_allow_hosts_field = live
        .plugin_ui_cache
        .get(plugin_id)
        .and_then(|d| d.config_schema.as_ref())
        .is_some_and(|s| {
            s.fields
                .iter()
                .any(|f| matches!(f.kind, FieldKind::AllowHosts))
        });
    if has_allow_hosts_field {
        return true;
    }
    live.local_plugins
        .as_ref()
        .and_then(|lp| lp.installed.iter().find(|r| r.id == plugin_id))
        .is_some_and(|row| {
            let caps = &row.capabilities;
            has_non_empty_host_array(caps.get("declared_hosts"))
                || has_non_empty_host_array(caps.get("granted_hosts"))
                || has_non_empty_host_array(caps.get("http_allow_hosts"))
                || has_non_empty_host_array(caps.get("allow_hosts"))
                || has_non_empty_host_array(caps.get("http").and_then(|h| h.get("allow_hosts")))
                || caps.get("allow_private_network").and_then(Value::as_bool) == Some(true)
                || caps.get("allow_local_http").and_then(Value::as_bool) == Some(true)
        })
}

impl ShellView {
    /// 渲染 Tab 3「中间件与观察器」完整工作区。
    pub(super) fn gateway_pipeline_tab(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let pipeline = live.pipeline.clone();
        let mw_names: Vec<String> = pipeline
            .middlewares
            .iter()
            .map(|mw| resolve_plugin_display_name(live, &mw.plugin_id).to_string())
            .collect();
        let obs_meta: Vec<(String, bool)> = pipeline
            .observers
            .iter()
            .map(|obs| {
                (
                    resolve_plugin_display_name(live, &obs.plugin_id).to_string(),
                    observer_is_remote_destination(live, &obs.plugin_id),
                )
            })
            .collect();

        let mut next_cfg = None;
        let mut flush_obs_ids: Vec<String> = Vec::new();
        let mut open_plugins_cat: Option<(PluginSection, PluginCategory)> = None;
        let mut inspect_plugin: Option<(PluginCategory, String)> = None;

        // 1. 顶部请求链路拓扑条
        render_pipeline_topology_strip(ui, &p, &pipeline, &mw_names);

        // 2. 主卡 1：网关中间件
        let mw_len = pipeline.middlewares.len();
        outlined_card(ui, &p).p(18.0).gap(12.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    ui.row().flex_wrap().items_center().gap(10.0).children(|ui| {
                        label(
                            ui,
                            type_scale::GROUP,
                            p.text_primary,
                            format!("网关中间件（{mw_len}）"),
                        )
                        .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            "按自上而下顺序依次包裹请求与响应",
                        );
                    });

                    if ui.button("管理插件 ↗").outline().clicked() {
                        open_plugins_cat =
                            Some((PluginSection::Installed, PluginCategory::Middleware));
                    }
                });

            if pipeline.middlewares.is_empty() {
                hairline_h(ui, &p);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(0.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "当前未绑定网关中间件插件；可在插件市场安装脱敏、限流等请求处理组件。",
                            )
                            .w_fill();
                        });
                        if ui.button("前往插件市场").outline().clicked() {
                            open_plugins_cat =
                                Some((PluginSection::Marketplace, PluginCategory::Middleware));
                        }
                    });
            } else {
                for (idx, mw) in pipeline.middlewares.iter().enumerate() {
                    hairline_h(ui, &p);
                    let display_name = &mw_names[idx];
                    let (st, st_label) = if !mw.enabled {
                        (Status::Idle, "已停用")
                    } else if mw.error_count > 0 {
                        (Status::Warn, "有异常")
                    } else if mw.active {
                        (Status::Ok, "运行中")
                    } else {
                        (Status::Idle, "未激活")
                    };
                    let mut enabled = mw.enabled;

                    ui.row()
                        .w_fill()
                        .py(4.0)
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row()
                                .w_fill()
                                .min_w(0.0)
                                .items_center()
                                .gap(12.0)
                                .children(|ui| {
                                    // 序号方块
                                    ui.row()
                                        .size(28.0, 28.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(p.surface_container_low))
                                        .border(1.0, c(p.hairline))
                                        .center()
                                        .children(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_secondary,
                                                format!("#{}", idx + 1),
                                            )
                                            .font_weight(weight(600));
                                        });

                                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                        ui.row()
                                            .flex_wrap()
                                            .items_center()
                                            .gap(8.0)
                                            .children(|ui| {
                                                dot(ui, &p, st);
                                                label(
                                                    ui,
                                                    type_scale::BODY,
                                                    p.text_primary,
                                                    display_name,
                                                )
                                                .font_weight(weight(600));
                                                if display_name != &mw.plugin_id {
                                                    mono_chip(ui, &p, &mw.plugin_id);
                                                }
                                                status_pill(ui, &p, st, st_label);
                                            });
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            format!(
                                                "已处理 {} 次 · 短路 {} 次 · 异常 {} 次 · 超时 {} ms",
                                                mw.requests_processed,
                                                mw.short_circuited,
                                                mw.error_count,
                                                mw.timeout_ms
                                            ),
                                        )
                                        .w_fill()
                                        .tabular_nums(true);
                                    });
                                });

                            ui.row().items_center().gap(6.0).children(|ui| {
                                if ui
                                    .button("上移")
                                    .icon(IconName::ArrowUp)
                                    .outline()
                                    .icon_only()
                                    .tooltip("提高执行优先级（上移）")
                                    .disabled(idx == 0)
                                    .clicked()
                                {
                                    let mut cfg = pipeline_status_to_config(&pipeline);
                                    if idx > 0 && idx < cfg.middlewares.len() {
                                        cfg.middlewares.swap(idx - 1, idx);
                                        next_cfg = Some(cfg);
                                    }
                                }
                                if ui
                                    .button("下移")
                                    .icon(IconName::ArrowDown)
                                    .outline()
                                    .icon_only()
                                    .tooltip("降低执行优先级（下移）")
                                    .disabled(idx + 1 >= mw_len)
                                    .clicked()
                                {
                                    let mut cfg = pipeline_status_to_config(&pipeline);
                                    if idx + 1 < cfg.middlewares.len() {
                                        cfg.middlewares.swap(idx, idx + 1);
                                        next_cfg = Some(cfg);
                                    }
                                }
                                if ui.button("详情").outline().clicked() {
                                    inspect_plugin =
                                        Some((PluginCategory::Middleware, mw.plugin_id.clone()));
                                }
                                if ui.switch(&mut enabled, "").changed() {
                                    let mut cfg = pipeline_status_to_config(&pipeline);
                                    if let Some(binding) = cfg.middlewares.get_mut(idx) {
                                        binding.enabled = enabled;
                                        next_cfg = Some(cfg);
                                    }
                                }
                            });
                        });
                }
            }
        });

        // 3. 主卡 2：运行观察器
        let obs_len = pipeline.observers.len();
        outlined_card(ui, &p).p(18.0).gap(12.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(10.0)
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::GROUP,
                                p.text_primary,
                                format!("运行观察器（{obs_len}）"),
                            )
                            .font_weight(weight(600));
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                "异步记录用量、上下文与远端遥测，不阻塞主链路响应",
                            );
                        });

                    if !pipeline.observers.is_empty()
                        && ui.button("全部立即刷盘").outline().clicked()
                    {
                        for obs in &pipeline.observers {
                            if obs.enabled {
                                flush_obs_ids.push(obs.plugin_id.clone());
                            }
                        }
                    }
                });

            if pipeline.observers.is_empty() {
                hairline_h(ui, &p);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(0.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "当前未绑定运行观察器插件；可在插件市场安装用量统计或遥测上报组件。",
                            )
                            .w_fill();
                        });
                        if ui.button("前往插件市场").outline().clicked() {
                            open_plugins_cat =
                                Some((PluginSection::Marketplace, PluginCategory::Observer));
                        }
                    });
            } else {
                for (idx, obs) in pipeline.observers.iter().enumerate() {
                    hairline_h(ui, &p);
                    let (display_name, is_remote) = &obs_meta[idx];
                    let (st, st_label) = match obs.circuit_state {
                        ObserverCircuitState::Open => (Status::Error, "已暂停"),
                        ObserverCircuitState::HalfOpen => (Status::Warn, "恢复中"),
                        _ => {
                            if !obs.enabled || !obs.active {
                                (Status::Idle, "未开启")
                            } else if obs.dropped_events > 0 || obs.error_count > 0 {
                                (Status::Warn, "部分丢弃")
                            } else {
                                (Status::Ok, "运行正常")
                            }
                        }
                    };
                    let mut enabled = obs.enabled;
                    let dest_tag = if *is_remote {
                        "远端遥测推送"
                    } else {
                        "本地加密存储"
                    };

                    ui.row()
                        .w_fill()
                        .py(4.0)
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(0.0).gap(6.0).children(|ui| {
                                ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                                    dot(ui, &p, st);
                                    label(ui, type_scale::BODY, p.text_primary, display_name)
                                        .font_weight(weight(600));
                                    if display_name != &obs.plugin_id {
                                        mono_chip(ui, &p, &obs.plugin_id);
                                    }
                                    subtle_pill(ui, &p, dest_tag);
                                    status_pill(ui, &p, st, st_label);
                                });

                                ui.row()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(10.0)
                                    .children(|ui| {
                                        render_queue_progress_bar(
                                            ui,
                                            &p,
                                            obs.queued,
                                            obs.queue_capacity,
                                            st,
                                        );
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            format!(
                                                "队列 {}/{} · 已送达 {} · 丢弃 {} · 异常 {}",
                                                obs.queued,
                                                obs.queue_capacity,
                                                obs.delivered_events,
                                                obs.dropped_events,
                                                obs.error_count
                                            ),
                                        )
                                        .tabular_nums(true);
                                    });
                            });

                            ui.row().items_center().gap(6.0).children(|ui| {
                                if ui.button("插件详情").outline().clicked() {
                                    inspect_plugin =
                                        Some((PluginCategory::Observer, obs.plugin_id.clone()));
                                }
                                if ui.button("立即刷盘").outline().clicked() {
                                    flush_obs_ids.push(obs.plugin_id.clone());
                                }
                                if ui.switch(&mut enabled, "").changed() {
                                    let mut cfg = pipeline_status_to_config(&pipeline);
                                    if let Some(binding) = cfg.observers.get_mut(idx) {
                                        binding.enabled = enabled;
                                        next_cfg = Some(cfg);
                                    }
                                }
                            });
                        });
                }
            }
        });

        if let Some(cfg) = next_cfg
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::SavePipeline(cfg));
        }
        if let Some(live) = &self.live {
            for id in flush_obs_ids {
                let _ = live.tx.send(Command::FlushObserver { id });
            }
        }
        if let Some((section, cat)) = open_plugins_cat {
            self.open_plugins(section, cat);
        }
        if let Some((cat, plugin_id)) = inspect_plugin {
            self.open_plugins(PluginSection::Installed, cat);
            self.open_plugin_inspector(plugin_id);
        }
    }
}

fn render_pipeline_topology_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    pipeline: &PipelineStatus,
    mw_names: &[String],
) {
    let active_mws: Vec<(usize, &str, Status)> = pipeline
        .middlewares
        .iter()
        .enumerate()
        .filter(|(_, mw)| mw.enabled)
        .map(|(i, mw)| {
            let st = if mw.error_count > 0 {
                Status::Warn
            } else if mw.active {
                Status::Ok
            } else {
                Status::Idle
            };
            (i + 1, mw_names[i].as_str(), st)
        })
        .collect();
    let active_obs_count = pipeline.observers.iter().filter(|o| o.enabled).count();

    ui.row()
        .w_fill()
        .px(16.0)
        .py(11.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.surface_container_low))
        .border(1.0, c(p.hairline))
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(12.0)
        .children(|ui| {
            // 主链路：AI 工具请求 -> 中间件节点 -> 上游模型
            ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                topology_endpoint_pill(ui, p, "AI 工具请求");
                if active_mws.is_empty() {
                    topology_arrow(ui, p);
                    label(ui, type_scale::CAPTION, p.text_tertiary, "直通转发");
                } else {
                    for (order, name, st) in &active_mws {
                        topology_arrow(ui, p);
                        ui.row()
                            .px(10.0)
                            .py(4.0)
                            .gap(6.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(p.canvas))
                            .border(1.0, c(p.hairline))
                            .items_center()
                            .children(|ui| {
                                dot(ui, p, *st);
                                label(
                                    ui,
                                    type_scale::CAPTION,
                                    p.text_primary,
                                    format!("#{order} {name}"),
                                )
                                .font_weight(weight(500));
                            });
                    }
                }
                topology_arrow(ui, p);
                topology_endpoint_pill(ui, p, "上游模型");
            });

            // 旁路异步观察器标识
            ui.row().items_center().gap(10.0).children(|ui| {
                ui.row().w(1.0).h(18.0).bg(c(p.hairline));
                ui.row()
                    .px(10.0)
                    .py(4.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c_alpha(p.surface_container, 0.7))
                    .border(1.0, c(p.hairline))
                    .items_center()
                    .children(|ui| {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            format!("异步旁路 · {active_obs_count} 观察器"),
                        );
                    });
            });
        });
}

fn topology_endpoint_pill(ui: &mut Ui<'_>, p: &Palette, text: &str) {
    ui.row()
        .px(10.0)
        .py(4.0)
        .rounded(size::COMPACT_TRACK_RADIUS)
        .bg(c(p.surface_container_high))
        .items_center()
        .children(|ui| {
            label(ui, type_scale::CAPTION, p.text_primary, text).font_weight(weight(500));
        });
}

fn topology_arrow(ui: &mut Ui<'_>, p: &Palette) {
    label(ui, type_scale::CAPTION, p.text_tertiary, "→");
}

fn render_queue_progress_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    queued: usize,
    capacity: usize,
    status: Status,
) {
    let track_w = 88.0_f32;
    let ratio = if capacity == 0 {
        0.0
    } else {
        (queued as f32 / capacity as f32).clamp(0.0, 1.0)
    };
    let fill_w = if queued > 0 {
        (track_w * ratio).max(6.0)
    } else {
        0.0
    };
    let fill_color = match status {
        Status::Error => p.error,
        Status::Warn => p.warn,
        Status::Ok => p.ok,
        Status::Idle => p.text_tertiary,
    };

    ui.row()
        .w(track_w)
        .h(5.0)
        .rounded_full()
        .bg(c(p.surface_container_high))
        .overflow_hidden()
        .items_center()
        .children(|ui| {
            if fill_w > 0.0 {
                ui.row().w(fill_w).h(5.0).rounded_full().bg(c(fill_color));
            }
        });
}
