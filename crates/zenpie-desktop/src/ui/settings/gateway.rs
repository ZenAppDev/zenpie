//! 本地服务与密钥页（`PageId::Gateway`）：
//! 服务状态与监听地址、AI/管理密钥列表、快速接入代码、中间件管线编排、访问范围规则与 4×4 格式兼容详情抽屉。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::ObserverCircuitState;

use super::sheets_keys::{KeysZonesSheetsState, render_keys_zones_sheets};
use super::{gateway_snippet_code, normalize_http_url};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, hairline_h, label, mono_chip, mono_text, padded_page, page_header_bar, scroll_column,
    section_heading, segmented_control, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::protocol::ProtocolSnippetsView;
use crate::ui::state::pipeline_status_to_config;

const GATEWAY_LOCAL_STATE_KEY: &str = "settings-gateway-page-state";
const PROTOCOL_DETAILS_SHEET_KEY: &str = "gw-protocol-details-sheet";

#[derive(Debug, Default)]
struct GatewayPageState {
    snippet_tab: usize,
    sheets: KeysZonesSheetsState,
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

        let mut open_api_key = false;
        let mut open_protocol_sheet = false;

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
                        .small()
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
                self.gateway_snippets_section(ui, &mut state.snippet_tab, &base_url);
                self.gateway_pipeline_section(ui);
                self.settings_zone_profiles_card(ui, &mut state.sheets);
            });
        });

        if open_api_key {
            state.sheets.open_api_key(ui);
        }
        if open_protocol_sheet {
            ui.open_dialog(PROTOCOL_DETAILS_SHEET_KEY);
        }

        // Inline 4×4 protocol matrix & snippets detail sheet
        let mut goto_routing = false;
        let mut close_protocol = false;
        ui.sheet(PROTOCOL_DETAILS_SHEET_KEY)
            .title("接口格式兼容详情（4×4）")
            .size(720.0)
            .children(|ui| {
                ui.scroll().fill().children(|ui| {
                    ui.column().w_fill().gap(14.0).children(|ui| {
                        self.render_protocol_matrix_card(ui);
                        ProtocolSnippetsView::render(ui, &p, &base_url);
                    });
                });
                ui.row()
                    .w_fill()
                    .pt(10.0)
                    .justify_between()
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        if ui.button("前往路由与转发").outline().small().clicked() {
                            goto_routing = true;
                            close_protocol = true;
                        }
                        if ui.button("关闭").ghost().small().clicked() {
                            close_protocol = true;
                        }
                    });
            });
        if close_protocol {
            ui.close_dialog(PROTOCOL_DETAILS_SHEET_KEY);
        }
        if goto_routing {
            self.open_protocol_details();
        }

        render_keys_zones_sheets(
            ui,
            &p,
            &mut state.sheets,
            tx.as_ref(),
            &zone_profiles,
            &agents,
        );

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
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "AI 接口地址");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "同时支持 OpenAI Chat、OpenAI Responses、Anthropic 与 Gemini 4 套格式，不同格式自动转换",
                        );
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        mono_chip(ui, &p, &inf_addr);
                        if ui.button("格式转换详情").ghost().small().clicked() {
                            open_protocol_details = true;
                        }
                        if ui
                            .button("复制")
                            .icon(IconName::Copy)
                            .outline()
                            .small()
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
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "管理接口地址");
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "仅用于桌面应用或受信任脚本管理本机配置",
                        );
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        mono_chip(ui, &p, &admin_addr);
                        if ui
                            .button("复制")
                            .icon(IconName::Copy)
                            .ghost()
                            .small()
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
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "如遇到网络或插件状态异常，可随时重启本地服务",
                    )
                    .w_fill();
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui
                            .button("重启本地服务")
                            .icon(IconName::Refresh)
                            .outline()
                            .small()
                            .clicked()
                        {
                            restart_clicked = true;
                        }
                        if ui.button("停止本地服务").danger().small().clicked() {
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

    fn gateway_snippets_section(
        &mut self,
        ui: &mut Ui<'_>,
        snippet_tab: &mut usize,
        base_url: &str,
    ) {
        let p = self.palette;
        let code = gateway_snippet_code(*snippet_tab, base_url);
        let mut copy_clicked = false;

        tonal_section(ui, &p).p(20.0).gap(12.0).children(|ui| {
            section_heading(ui, &p, IconName::Terminal, "快速接入代码", |ui| {
                if ui
                    .button("复制代码")
                    .icon(IconName::Copy)
                    .outline()
                    .small()
                    .clicked()
                {
                    copy_clicked = true;
                }
            });

            ui.row().children(|ui| {
                if let Some(next) = segmented_control(
                    ui,
                    &p,
                    &[
                        "OpenAI Chat",
                        "Anthropic",
                        "curl 示例",
                        "Responses",
                        "Gemini",
                    ],
                    *snippet_tab,
                ) {
                    *snippet_tab = next;
                }
            });

            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                "以上 4 套接口格式共用同一个 AI 接口地址与 AI 调用密钥：调用方与目标模型供应商格式不同时会自动转换。",
            );

            ui.column()
                .w_fill()
                .p(14.0)
                .rounded(size::CARD_RADIUS)
                .bg(c(p.surface_container_high))
                .children(|ui| {
                    mono_text(ui, p.text_primary, &code).selectable();
                });
        });

        if copy_clicked {
            ui.copy_text(&code);
            if let Some(live) = &mut self.live {
                live.message = Some("已复制接入代码到剪贴板".into());
            }
            self.push_toast("已复制接入代码到剪贴板", false);
        }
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
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().gap(2.0).children(|ui| {
                                ui.row().items_center().gap(8.0).children(|ui| {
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
                                    .small()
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
                                    .small()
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
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().gap(2.0).children(|ui| {
                                ui.row().items_center().gap(8.0).children(|ui| {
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
                                if ui.button("立即刷盘").outline().small().clicked() {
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
