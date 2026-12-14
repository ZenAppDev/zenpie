//! 本地服务与密钥页（`PageId::Gateway`）：
//! 服务状态与监听地址、AI/管理密钥列表、快速接入代码、中间件管线编排、访问范围规则与协议兼容详情抽屉。

use cpui::{Key, Ui};
use cpui_icons::IconName;
use zenpie_api::ObserverCircuitState;

use super::normalize_http_url;
use super::sheets_keys::{KeysZonesRenderCtx, KeysZonesSheetsState, render_keys_zones_sheets};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::{
    dot, drawer_header_bar, floating_page_drawer_sized, hairline_h, label, mono_chip, padded_page,
    page_header_bar, scroll_column, section_heading, status_pill, subtle_pill, tonal_section,
    weight,
};
use crate::ui::motion::motion_for;
use crate::ui::protocol::ProtocolSnippetsView;
use crate::ui::state::pipeline_status_to_config;

const GATEWAY_LOCAL_STATE_KEY: &str = "settings-gateway-page-state";

#[derive(Debug, Default)]
struct GatewayPageState {
    sheets: KeysZonesSheetsState,
    protocol_sheet_open: bool,
}

impl ShellView {
    /// Dedicated local service & keys page (`PageId::Gateway`).
    pub(in crate::ui) fn live_gateway_bridge(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        if self.live.is_none() {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "本地服务与密钥",
                    Some("查看本地服务运行状态与接口地址，创建 AI 调用密钥并复制快速接入代码"),
                    |_| {},
                );
                scroll_column(ui).gap(16.0).children(|ui| {
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            });
            return;
        }

        let mut state: GatewayPageState = ui.local_mut(
            GATEWAY_LOCAL_STATE_KEY,
            GatewayPageState::default,
            std::mem::take,
        );

        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let zone_profiles = self
            .live
            .as_ref()
            .map(|l| l.zone_profiles.clone())
            .unwrap_or_default();
        let agents = self
            .live
            .as_ref()
            .map(|l| l.agents.clone())
            .unwrap_or_default();
        let base_url = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map(|ov| normalize_http_url(&ov.status.inference_addr))
            .unwrap_or_else(|| {
                self.live
                    .as_ref()
                    .map(|l| normalize_http_url(&l.local_inference_url))
                    .unwrap_or_else(|| "http://127.0.0.1:3625".into())
            });

        let protocol_snippets = self.live.as_ref().and_then(|l| l.protocol_snippets.clone());
        if let Some(live) = self.live.as_ref() {
            live.ensure_protocol_meta_loaded(&base_url);
        }

        let mut open_api_key = false;
        let mut open_protocol_sheet = false;
        let mut copy_notice: Option<&'static str> = None;
        let mut goto_routing = false;
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open
            && !self.remote_sheet_open
            && !self.models_ui.key_sheets.has_open_sheet();

        ui.column().fill().overflow_hidden().children(|ui| {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "本地服务与密钥",
                    Some("查看本地服务运行状态与接口地址，创建 AI 调用密钥并复制快速接入代码"),
                    |ui| {
                        if ui
                            .button("创建 AI 调用密钥")
                            .icon(IconName::Plus)
                            .primary()
                            .clicked()
                        {
                            open_api_key = true;
                        }
                    },
                );

                scroll_column(ui).gap(16.0).children(|ui| {
                    if self.gateway_status_section(ui) {
                        open_protocol_sheet = true;
                    }
                    self.settings_access_keys_card(ui, &mut state.sheets);
                    if let Some(notice) = ProtocolSnippetsView::render_with_copy_notice(
                        ui,
                        &p,
                        &base_url,
                        protocol_snippets.as_ref(),
                    ) {
                        copy_notice = Some(notice);
                    }
                    self.gateway_pipeline_section(ui);
                    self.settings_zone_profiles_card(ui, &mut state.sheets);
                });
            });

            if open_api_key {
                state.protocol_sheet_open = false;
                state.sheets.open_api_key(ui);
            } else if open_protocol_sheet {
                state.sheets.close_all();
                state.protocol_sheet_open = true;
            } else if state.sheets.any_open() {
                state.protocol_sheet_open = false;
            }

            // In-page floating protocol matrix & snippets detail drawer
            let protocol_progress = ui.animate_with(
                "gw-protocol-details-drawer",
                if state.protocol_sheet_open { 1.0 } else { 0.0 },
                motion_for(reduce_motion, 0.18),
            );
            if state.protocol_sheet_open && protocol_progress > 0.0 {
                let slide_offset = 24.0 * (1.0 - protocol_progress);
                let mut close_protocol = false;
                let drawer = floating_page_drawer_sized(
                    ui,
                    &p,
                    720.0,
                    slide_offset,
                    protocol_progress,
                    |ui| {
                        if drawer_header_bar(ui, &p, "接口协议兼容详情", None).clicked() {
                            close_protocol = true;
                        }
                        scroll_column(ui)
                            .px(20.0)
                            .py(16.0)
                            .gap(14.0)
                            .children(|ui| {
                                self.render_protocol_matrix_card(ui);
                                ProtocolSnippetsView::render(
                                    ui,
                                    &p,
                                    &base_url,
                                    protocol_snippets.as_ref(),
                                );
                            });
                        hairline_h(ui, &p);
                        ui.row()
                            .w_fill()
                            .px(20.0)
                            .py(12.0)
                            .justify_between()
                            .items_center()
                            .gap(8.0)
                            .children(|ui| {
                                if ui.button("前往路由与转发").outline().clicked() {
                                    goto_routing = true;
                                    close_protocol = true;
                                }
                                if ui.button("关闭").ghost().clicked() {
                                    close_protocol = true;
                                }
                            });
                    },
                );
                if drawer.outside_clicked || (allow_escape && ui.take_key(Key::Escape)) {
                    close_protocol = true;
                }
                if close_protocol {
                    state.protocol_sheet_open = false;
                }
            }

            render_keys_zones_sheets(
                ui,
                &p,
                &mut state.sheets,
                KeysZonesRenderCtx {
                    tx: tx.as_ref(),
                    zone_profiles: &zone_profiles,
                    agents: &agents,
                    reduce_motion,
                    allow_escape,
                },
            );
        });

        if let Some(notice) = copy_notice {
            if let Some(live) = &mut self.live {
                live.message = Some(notice.into());
            }
            self.push_toast(notice, false);
        }
        if goto_routing {
            self.open_protocol_details();
        }

        ui.local_mut(GATEWAY_LOCAL_STATE_KEY, GatewayPageState::default, |slot| {
            *slot = state;
        });
    }

    fn gateway_status_section(&mut self, ui: &mut Ui<'_>) -> bool {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return false;
        };
        let (inf_addr, admin_addr, safe_mode) = match &live.overview {
            Some(ov) => (
                normalize_http_url(&ov.status.inference_addr),
                normalize_http_url(&ov.status.admin_addr),
                ov.status.safe_mode,
            ),
            None => (
                "http://127.0.0.1:3625".to_string(),
                "http://127.0.0.1:3626".to_string(),
                false,
            ),
        };
        let status = live.status;
        let status_label = match status {
            Status::Ok => "运行中",
            Status::Warn => "运行受限",
            Status::Error => "未连接",
            Status::Idle => "连接中",
        };

        let mut open_protocol_details = false;
        let mut copy_action: Option<(String, &'static str)> = None;
        let mut restart_clicked = false;
        let mut stop_clicked = false;

        tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
            section_heading(ui, &p, IconName::Globe, "本地服务状态", |ui| {
                status_pill(ui, &p, status, status_label);
            });

            if safe_mode {
                self.settings_safe_mode_banner(ui);
            }

            // AI inference address row
            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(220.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "AI 接口地址");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "同时支持 OpenAI Chat、OpenAI Responses、Anthropic Messages 与 Google Gemini 4 套协议，不同协议自动转换",
                        );
                    });
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        mono_chip(ui, &p, &inf_addr);
                        if ui.button("协议转换详情").ghost().clicked() {
                            open_protocol_details = true;
                        }
                        if ui
                            .button("复制")
                            .icon(IconName::Copy)
                            .outline()
                            .clicked()
                        {
                            copy_action = Some((inf_addr.clone(), "已复制 AI 接口地址"));
                        }
                    });
                });

            // Admin address row
            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(220.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "管理接口地址");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "仅用于桌面应用或受信任脚本管理本机配置",
                        );
                    });
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        mono_chip(ui, &p, &admin_addr);
                        if ui
                            .button("复制")
                            .icon(IconName::Copy)
                            .ghost()
                            .clicked()
                        {
                            copy_action = Some((admin_addr.clone(), "已复制管理接口地址"));
                        }
                    });
                });

            // Local service control row
            hairline_h(ui, &p);
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.column().w_fill().min_w(200.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "如遇到网络或插件状态异常，可随时重启本地服务",
                        )
                        .w_fill();
                    });
                    ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                        if ui
                            .button("重启本地服务")
                            .icon(IconName::Refresh)
                            .outline()
                            .clicked()
                        {
                            restart_clicked = true;
                        }
                        if ui.button("停止本地服务").danger().clicked() {
                            stop_clicked = true;
                        }
                    });
                });
        });

        if let Some((text, toast)) = copy_action {
            ui.copy_text(&text);
            if let Some(live) = &mut self.live {
                live.message = Some(toast.into());
            }
            self.push_toast(toast, false);
        }
        if restart_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::RestartDaemon);
        }
        if stop_clicked && let Some(live) = &self.live {
            let _ = live.tx.send(Command::ShutdownDaemon);
        }

        open_protocol_details
    }

    /// 中间件管线顺序与启停开关、观察器刷盘控制（有已绑定管线项时展示）。
    fn gateway_pipeline_section(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        if live.pipeline.middlewares.is_empty() && live.pipeline.observers.is_empty() {
            return;
        }
        let pipeline = live.pipeline.clone();
        let mw_len = pipeline.middlewares.len();
        let obs_len = pipeline.observers.len();

        let mut next_cfg = None;
        let mut flush_obs_id: Option<String> = None;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(
                ui,
                &p,
                IconName::Layers,
                "网关中间件与观察器",
                |ui| {
                    subtle_pill(ui, &p, format!("{mw_len} 中间件 · {obs_len} 观察器"));
                },
            );

            if !pipeline.middlewares.is_empty() {
                hairline_h(ui, &p);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "中间件执行顺序（自上而下依次包裹请求与响应）",
                );
                for (idx, mw) in pipeline.middlewares.iter().enumerate() {
                    let st = if !mw.enabled {
                        Status::Idle
                    } else if mw.error_count > 0 {
                        Status::Warn
                    } else if mw.active {
                        Status::Ok
                    } else {
                        Status::Idle
                    };
                    let mut enabled = mw.enabled;

                    ui.row()
                        .w_fill()
                        .py(6.0)
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
                                ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                                    dot(ui, &p, st);
                                    subtle_pill(ui, &p, format!("#{}", idx + 1));
                                    label(ui, type_scale::BODY, p.text_primary, &mw.plugin_id)
                                        .font_weight(weight(500));
                                });
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "已处理 {} 次 · 短路 {} 次 · 异常 {} 次 · 超时 {} ms",
                                        mw.requests_processed,
                                        mw.short_circuited,
                                        mw.error_count,
                                        mw.timeout_ms
                                    ),
                                );
                            });

                            ui.row().items_center().gap(6.0).children(|ui| {
                                if ui
                                    .button("上移")
                                    .icon(IconName::ArrowUp)
                                    .ghost()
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
                                    .ghost()
                                    .disabled(idx + 1 >= mw_len)
                                    .clicked()
                                {
                                    let mut cfg = pipeline_status_to_config(&pipeline);
                                    if idx + 1 < cfg.middlewares.len() {
                                        cfg.middlewares.swap(idx, idx + 1);
                                        next_cfg = Some(cfg);
                                    }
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

            if !pipeline.observers.is_empty() {
                hairline_h(ui, &p);
                label(ui, type_scale::SUB, p.text_secondary, "运行观察器");
                for (idx, obs) in pipeline.observers.iter().enumerate() {
                    let st = if !obs.enabled {
                        Status::Idle
                    } else if matches!(obs.circuit_state, ObserverCircuitState::Open) {
                        Status::Error
                    } else if matches!(obs.circuit_state, ObserverCircuitState::HalfOpen)
                        || obs.error_count > 0
                    {
                        Status::Warn
                    } else {
                        Status::Ok
                    };
                    let mut enabled = obs.enabled;

                    ui.row()
                        .w_fill()
                        .py(6.0)
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().min_w(200.0).gap(2.0).children(|ui| {
                                ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                                    dot(ui, &p, st);
                                    label(ui, type_scale::BODY, p.text_primary, &obs.plugin_id)
                                        .font_weight(weight(500));
                                });
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "队列 {}/{} · 已送达 {} · 丢弃 {} · 异常 {}",
                                        obs.queued,
                                        obs.queue_capacity,
                                        obs.delivered_events,
                                        obs.dropped_events,
                                        obs.error_count
                                    ),
                                );
                            });

                            ui.row().items_center().gap(6.0).children(|ui| {
                                if ui.button("立即刷盘").outline().clicked() {
                                    flush_obs_id = Some(obs.plugin_id.clone());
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
        if let Some(id) = flush_obs_id
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::FlushObserver { id });
        }
    }
}
