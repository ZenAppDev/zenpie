//! Tab 3「请求处理与统计」工作区：
//! 顶部单行请求流程条、请求处理插件排序/高级策略/启停卡片，以及带待保存进度条的用量统计插件卡片。

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::Value;
use zenpie_api::{MiddlewareErrorPolicy, ObserverCircuitState, PipelineStatus, PipelineSurface};
use zenpie_decl::FieldKind;

use super::keys_zones::outlined_card;
use crate::pages::Status;
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, dot, hairline_h, label, mono_chip, segmented_control, status_pill, subtle_pill,
    weight,
};
use crate::ui::state::{LiveMatrix, pipeline_status_to_config};

use crate::ui::usage::{
    observer_has_network_destination, resolve_observer_display_name as resolve_plugin_display_name,
};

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
    let caps = live
        .local_plugins
        .as_ref()
        .and_then(|lp| lp.installed.iter().find(|r| r.id == plugin_id))
        .map_or(&Value::Null, |row| &row.capabilities);
    observer_has_network_destination(caps, has_allow_hosts_field)
}

impl ShellView {
    /// 渲染 Tab 3「请求处理与统计」完整工作区。
    pub(super) fn gateway_pipeline_tab(
        &mut self,
        ui: &mut Ui<'_>,
        expanded_middlewares: &mut BTreeSet<String>,
    ) {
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

        // 1. 顶部请求流程概览条
        render_pipeline_topology_strip(ui, &p, &pipeline, &mw_names);

        // 2. 主卡 1：请求处理插件（排序、开关、适用请求与出错处理策略的唯一入口）
        let mw_len = pipeline.middlewares.len();
        outlined_card(ui, &p).p(18.0).gap(12.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(220.0).gap(4.0).children(|ui| {
                        label(
                            ui,
                            type_scale::GROUP,
                            p.text_primary,
                            format!("请求处理插件（{mw_len}）"),
                        )
                        .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "请求会按从上到下的顺序依次经过已启用的处理插件（如隐私脱敏、审计记录等）。仅统计真实经过本地网关的请求（插件内测试不计入）。",
                        )
                        .w_fill();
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
                                "当前未安装请求处理插件；可在插件市场安装隐私脱敏、限流等请求处理插件。",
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
                    let has_inf = mw.surfaces.contains(&PipelineSurface::Inference);
                    let has_mcp = mw.surfaces.contains(&PipelineSurface::Mcp);
                    let surface_mode = match (has_inf, has_mcp) {
                        (true, true) => 0usize,
                        (true, false) => 1usize,
                        (false, true) => 2usize,
                        (false, false) => 3usize,
                    };
                    let fail_closed = matches!(mw.on_error, MiddlewareErrorPolicy::FailClosed);
                    let is_expanded = expanded_middlewares.contains(&mw.plugin_id);

                    ui.key(&mw.plugin_id, |ui| {
                        ui.column().w_fill().py(4.0).gap(10.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.row()
                                        .w_fill()
                                        .min_w(220.0)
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
                                                        if surface_mode == 1 {
                                                            subtle_pill(ui, &p, "仅 AI 对话");
                                                        } else if surface_mode == 2 {
                                                            subtle_pill(ui, &p, "仅 MCP 工具");
                                                        }
                                                        if fail_closed {
                                                            subtle_pill(ui, &p, "出错时阻止请求");
                                                        }
                                                    });
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    p.text_secondary,
                                                    format!(
                                                        "已处理 {} 次 · 已拦截 {} 次 · 出错 {} 次 · 超时 {} ms",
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
                                            .tooltip("提高执行顺序（上移）")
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
                                            .tooltip("降低执行顺序（下移）")
                                            .disabled(idx + 1 >= mw_len)
                                            .clicked()
                                        {
                                            let mut cfg = pipeline_status_to_config(&pipeline);
                                            if idx + 1 < cfg.middlewares.len() {
                                                cfg.middlewares.swap(idx, idx + 1);
                                                next_cfg = Some(cfg);
                                            }
                                        }
                                        let adv_label = if is_expanded { "收起高级" } else { "高级设置" };
                                        if ui.button(adv_label).outline().clicked() {
                                            if is_expanded {
                                                expanded_middlewares.remove(&mw.plugin_id);
                                            } else {
                                                expanded_middlewares.insert(mw.plugin_id.clone());
                                            }
                                        }
                                        if ui.button("详情").outline().clicked() {
                                            inspect_plugin = Some((
                                                PluginCategory::Middleware,
                                                mw.plugin_id.clone(),
                                            ));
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

                            if is_expanded {
                                ui.column()
                                    .w_fill()
                                    .p(12.0)
                                    .gap(10.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(p.surface_container_low))
                                    .border(1.0, c(p.hairline))
                                    .children(|ui| {
                                        let surface_options: [&str; 3] =
                                            ["全部请求", "仅 AI 对话", "仅 MCP 工具"];
                                        ui.column().w_fill().gap(4.0).children(|ui| {
                                            if let Some(chosen) = render_policy_option_pills(
                                                ui,
                                                &p,
                                                "适用请求：",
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
                                                let mut cfg = pipeline_status_to_config(&pipeline);
                                                if let Some(binding) = cfg.middlewares.get_mut(idx) {
                                                    binding.surfaces = surfs;
                                                    next_cfg = Some(cfg);
                                                }
                                            }
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                "选择作用于 AI 对话接口还是 MCP 工具调用，默认全部生效。",
                                            )
                                            .w_fill();
                                        });

                                        hairline_h(ui, &p);

                                        let err_opts: [&str; 2] =
                                            ["忽略错误继续转发", "阻止本次请求"];
                                        ui.column().w_fill().gap(4.0).children(|ui| {
                                            if let Some(chosen) = render_policy_option_pills(
                                                ui,
                                                &p,
                                                "出错时处理：",
                                                &err_opts,
                                                usize::from(fail_closed),
                                            ) {
                                                let pol = if chosen == 1 {
                                                    MiddlewareErrorPolicy::FailClosed
                                                } else {
                                                    MiddlewareErrorPolicy::FailOpen
                                                };
                                                let mut cfg = pipeline_status_to_config(&pipeline);
                                                if let Some(binding) = cfg.middlewares.get_mut(idx) {
                                                    binding.on_error = pol;
                                                    next_cfg = Some(cfg);
                                                }
                                            }
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                "插件处理超时或异常时的行为：默认忽略错误继续转发，高敏场景可改为阻止本次请求。",
                                            )
                                            .w_fill();
                                        });
                                    });
                            }
                        });
                    });
                }
            }
        });

        // 3. 主卡 2：用量统计插件
        let obs_len = pipeline.observers.len();
        outlined_card(ui, &p).p(18.0).gap(12.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(220.0).gap(4.0).children(|ui| {
                        label(
                            ui,
                            type_scale::GROUP,
                            p.text_primary,
                            format!("用量统计插件（{obs_len}）"),
                        )
                        .font_weight(weight(600));
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            "后台异步记录用量，不拖慢正常对话",
                        )
                        .w_fill();
                    });

                    if !pipeline.observers.is_empty()
                        && ui.button("全部立即保存").outline().clicked()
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
                                "当前未安装用量统计插件；可在插件市场安装用量统计插件。",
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
                        "远程异步上报"
                    } else {
                        "本地加密存储"
                    };

                    ui.row()
                        .w_fill()
                        .py(4.0)
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(220.0).gap(6.0).children(|ui| {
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
                                                "待保存 {}/{} · 已写入 {} · 丢弃 {} · 出错 {}",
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
                                if ui.button("立即保存").outline().clicked() {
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
            // 主流程：AI 工具请求 -> 请求处理插件 -> 模型服务商
            ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                topology_endpoint_pill(ui, p, "AI 工具请求");
                if active_mws.is_empty() {
                    topology_arrow(ui, p);
                    label(ui, type_scale::CAPTION, p.text_tertiary, "直接转发");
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
                topology_endpoint_pill(ui, p, "模型服务商");
            });

            // 后台统计标识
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
                            format!("后台统计 · {active_obs_count} 个统计插件"),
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

fn render_policy_option_pills(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    options: &[&str],
    active_idx: usize,
) -> Option<usize> {
    let mut clicked = None;
    ui.row()
        .w_fill()
        .flex_wrap()
        .items_center()
        .gap(8.0)
        .children(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, title).font_weight(weight(500));
            clicked = segmented_control(ui, p, options, active_idx);
        });
    clicked
}
