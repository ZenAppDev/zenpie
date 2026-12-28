use super::ShellView;
use super::components::{
    ContainerDynExt, c, c_alpha, dot, hairline_h, label, leading_slot, mask_account,
    meta_dot_strip, metric_text, mono_text, padded_page, page_header_bar, pointer_on_hover,
    scroll_column, soft_badge, state_layer_hover, status_color, surface_card, weight,
};
use super::usage::{
    ReasoningBadgeTone, format_duration_ms, format_row_reasoning_badge, format_token_count,
    normalized_trace_input_tokens, trace_cache_hit_pct, trace_output_tps,
};
use crate::model::federation::{TraceRow, zone_label};
use crate::model::local_gateway::LocalGatewayAvailability;
use crate::model::pages::Status;
use crate::model::session::{Command, LiveAgentRow};
use crate::model::shell::{PageId, SettingsSection};
use crate::model::tokens::type_scale;
use crate::ui::usage::mismatch::trace_model_mismatch;
use crate::ui::usage::requests::trace_status_kind;
use cpui::{Align, Ui};
use cpui_icons::IconName;
use zenpie_api::PeerHealth;

#[derive(Default)]
struct TodaySummary {
    requests: usize,
    succeeded: usize,
    input_tokens: u64,
    output_tokens: u64,
}

impl TodaySummary {
    fn total_tokens(&self) -> u64 {
        self.input_tokens.saturating_add(self.output_tokens)
    }
}

fn summarize_today_traces(traces: &[TraceRow], now_ms: u64) -> TodaySummary {
    let cutoff = now_ms.saturating_sub(24 * 60 * 60 * 1000);
    let mut out = TodaySummary::default();
    for tr in traces {
        if !super::usage::trace_drawer::is_mcp_noise_trace(tr) && tr.started_at_ms >= cutoff {
            out.requests += 1;
            out.succeeded += usize::from((200..400).contains(&tr.status));
            out.input_tokens = out
                .input_tokens
                .saturating_add(tr.input_tokens.unwrap_or(0));
            out.output_tokens = out
                .output_tokens
                .saturating_add(tr.output_tokens.unwrap_or(0));
        }
    }
    out
}

fn format_trace_ago(started_at_ms: u64, now_ms: u64) -> String {
    let s = now_ms.saturating_sub(started_at_ms) / 1000;
    if s < 60 {
        "刚刚".into()
    } else if s < 3600 {
        format!("{} 分钟前", s / 60)
    } else if s < 86_400 {
        format!("{} 小时前", s / 3600)
    } else {
        format!("{} 天前", s / 86_400)
    }
}

fn friendly_agent_name(raw: &str) -> String {
    let resolved = crate::model::agent_labels::resolve_agent_label(raw);
    if resolved.is_empty() {
        "直接调用".into()
    } else {
        resolved
    }
}

fn count_detected_agents(agent_rows: &[LiveAgentRow]) -> (usize, usize) {
    let detected: Vec<&LiveAgentRow> = agent_rows
        .iter()
        .filter(|r| r.active && r.detected)
        .collect();
    let synced = detected
        .iter()
        .filter(|r| {
            r.last_snapshot.is_some()
                || r.private_state.has_managed_rules
                || !r.private_state.managed_skill_names.is_empty()
        })
        .count();
    (detected.len(), synced)
}

impl ShellView {
    fn render_pure_gui_onboarding(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            return;
        };
        let avail = live.local_gateway.clone();
        let is_installing = avail.is_installing();
        let install_err = match &avail {
            LocalGatewayAvailability::InstallFailed(err) => Some(err.clone()),
            _ => None,
        };
        let pairing_slot = ui.local("pure-gui-onboarding-pairing", || {
            std::sync::Arc::new(std::sync::Mutex::new(String::new()))
        });
        let mut pairing_uri = pairing_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();

        let mut connect_uri = None;
        let mut open_remote_sheet = false;
        let mut install_local = false;

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui).gap(16.0).show(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "连接服务",
                    Some("当前以独立桌面客户端运行，可连接远程 ZenPie 服务或一键安装本地服务"),
                    |_| {},
                );
                scroll_column(ui).gap(16.0).show(|ui| {
                    ui.grid_cols(2).w_fill().gap(16.0).items_stretch().show(|ui| {
                        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
                            ui.row().items_center().gap(10.0).show(|ui| {
                                ui.icon(IconName::Globe).size(18.0).text_color(c(p.accent_text));
                                label(ui, type_scale::GROUP, p.text_primary, "连接远程服务")
                                    .font_weight(weight(600));
                            });
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "粘贴由 `zenpie pair` 生成的 zenpie:// 配对串，或手动输入远程服务地址与管理密钥。",
                            )
                            .w_fill();
                            let resp = ui
                                .text_input(&mut pairing_uri)
                                .placeholder("zenpie://connect?...")
                                .w_fill()
                                .response();
                            if resp.submitted() && !pairing_uri.trim().is_empty() {
                                connect_uri = Some(pairing_uri.trim().to_string());
                            }
                            ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                                if ui
                                    .button("一键连接")
                                    .icon(IconName::ArrowRight)
                                    .primary()
                                    .disabled(pairing_uri.trim().is_empty())
                                    .clicked()
                                {
                                    connect_uri = Some(pairing_uri.trim().to_string());
                                }
                                if ui
                                    .button("手动填写地址与密钥…")
                                    .outline()
                                    .clicked()
                                {
                                    open_remote_sheet = true;
                                }
                            });
                        });

                        surface_card(ui, &p).p(20.0).gap(14.0).show(|ui| {
                            ui.row().items_center().gap(10.0).show(|ui| {
                                ui.icon(IconName::Server).size(18.0).text_color(c(p.accent_text));
                                label(ui, type_scale::GROUP, p.text_primary, "安装本地服务")
                                    .font_weight(weight(600));
                            });
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "下载官方 zenpie 服务程序到 ~/.zenpie/bin 并自动启动，立即解锁本机 AI 工具接管与本地网关。",
                            )
                            .w_fill();
                            if let Some(err) = &install_err {
                                label(ui, type_scale::CAPTION, p.error, format!("安装失败：{err}"))
                                    .w_fill();
                            }
                            ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                                let btn_lbl = if is_installing {
                                    "正在下载并安装 zenpie…"
                                } else if install_err.is_some() {
                                    "重试安装本地服务"
                                } else {
                                    "一键下载并安装本地服务"
                                };
                                if ui
                                    .button(btn_lbl)
                                    .icon(IconName::Download)
                                    .primary()
                                    .disabled(is_installing)
                                    .clicked()
                                {
                                    install_local = true;
                                }
                            });
                        });
                    });
                });
            });
        });

        *pairing_slot
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = pairing_uri;

        if let Some(uri) = connect_uri
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::ConnectByPairingUri(uri));
        }
        if open_remote_sheet {
            self.open_remote_pairing_sheet(None);
        }
        if install_local && let Some(live) = &self.live {
            let _ = live.tx.send(Command::InstallLocalGateway);
        }
    }

    pub(super) fn live_overview(&mut self, ui: &mut Ui<'_>) {
        if self.live.as_ref().is_some_and(|l| {
            l.active_workspace.is_local()
                && !l.active_connection().is_online()
                && (l.local_connection.is_not_installed()
                    || matches!(
                        l.local_gateway,
                        LocalGatewayAvailability::Installing
                            | LocalGatewayAvailability::InstallFailed(_)
                    ))
        }) {
            self.render_pure_gui_onboarding(ui);
            return;
        }
        let p = self.palette;
        let hide_accounts = self.hide_accounts();
        let reduce_motion = self.reduce_motion();
        let mcp_enabled = self.is_mcp_enabled();
        let ctx = self.workspace_context();
        let gateway_copied = self.gateway_copied;
        let (endpoint_url, gw_status) = self.gateway_endpoint_and_status();
        let active_conn = self.live.as_ref().map_or(
            crate::model::session::InstanceConnectionState::Running,
            |l| l.active_connection(),
        );
        let gw_online = active_conn.is_online();
        let allow_trace_escape =
            !self.palette_open && !self.remote_sheet_open && !self.update_dialog_open;

        let (Some(live), flow_canvas) = (self.live.as_ref(), &mut self.flow_canvas_state) else {
            return;
        };
        let now_ms = crate::model::util::now_unix_ms();
        let today = summarize_today_traces(&live.traces, now_ms);
        let visible_traces: Vec<&TraceRow> = live
            .traces
            .iter()
            .filter(|tr| !super::usage::trace_drawer::is_mcp_noise_trace(tr))
            .collect();

        let req_sub = match (today.succeeded * 100).checked_div(today.requests) {
            Some(rate) => format!("近 24 小时 · 成功率 {rate}%"),
            None if visible_traces.is_empty() => "等待首次请求".into(),
            None => format!("历史共 {} 条记录", visible_traces.len()),
        };
        let tok_sub = if today.total_tokens() == 0 {
            "近 24 小时暂无消耗".into()
        } else {
            format!(
                "输入 {} · 输出 {}",
                format_token_count(today.input_tokens),
                format_token_count(today.output_tokens)
            )
        };
        let (connected_agents, synced_agents) = count_detected_agents(&live.agent_rows);
        let agent_sub = if connected_agents == 0 {
            "点击前往接入 AI 工具".into()
        } else if synced_agents > 0 {
            format!("已同步 {synced_agents} 个配置")
        } else {
            "点击一键同步配置".into()
        };
        let active_model_count = if !live.detailed_models.is_empty() {
            live.detailed_models.len()
        } else {
            live.provider_models
                .providers
                .iter()
                .flat_map(|pr| pr.models.iter())
                .filter(|m| m.enabled)
                .count()
        };
        let configured_providers = live
            .keypools
            .iter()
            .filter(|kp| kp.keys.iter().any(|k| k.health == "healthy"))
            .count();
        let model_sub = match &live.overview {
            Some(ov) if ov.key_count > 0 => format!(
                "{} / {} 个密钥正常 · {} 个模型源",
                ov.healthy_keys, ov.key_count, ov.pool_count
            ),
            Some(ov) if ov.pool_count > 0 => format!("已接入 {} 个模型源", ov.pool_count),
            _ if active_model_count == 0 => "添加模型源即可使用".into(),
            _ if configured_providers > 0 => format!("来自 {configured_providers} 个可用模型源"),
            _ => "已启用可用模型".into(),
        };

        let metric_cells = [
            (
                "ov-metric-requests",
                "今日请求",
                today.requests.to_string(),
                req_sub,
                PageId::Requests,
            ),
            (
                "ov-metric-tokens",
                "今日 Token",
                format_token_count(today.total_tokens()),
                tok_sub,
                PageId::Usage,
            ),
            (
                "ov-metric-agents",
                "已连 AI 工具",
                connected_agents.to_string(),
                agent_sub,
                PageId::Agents,
            ),
            (
                "ov-metric-models",
                "活跃模型",
                active_model_count.to_string(),
                model_sub,
                PageId::Providers,
            ),
        ];

        let hover_bg = state_layer_hover(&p, false);
        let (status_fg, endpoint_fg, copy_bg) = if gateway_copied {
            (
                p.on_primary_container(),
                p.on_primary_container(),
                c(p.primary_container()),
            )
        } else {
            (
                p.text_primary,
                p.text_secondary,
                c(p.surface_container_high()),
            )
        };
        let copy_hover_bg = state_layer_hover(&p, gateway_copied);

        let selected_id = live.selected_trace_id.as_deref();
        let selected_trace =
            selected_id.and_then(|id| visible_traces.iter().copied().find(|t| t.request_id == id));
        let (selected_context_window, selected_supports_reasoning) =
            crate::ui::usage::trace_model_window_and_reasoning(
                selected_trace,
                &live.detailed_models,
            );
        let detail_snapshot = live.usage.detail.as_ref();
        let detail_loading = live.usage.detail_loading;
        let mut card_state = selected_trace
            .is_some()
            .then(|| live.usage.context_card.clone());
        let mut card_state_updated = false;
        let mut fetch_preview = None;
        let mut nav_target = None;
        let mut next_selected = None;
        let mut copy_req_id = None;
        let mut copy_endpoint = false;
        let mut probe_peer_id = None;

        ui.column().fill().overflow_hidden().show(|ui| {
            padded_page(ui).gap(16.0).show(|ui| {
                page_header_bar(ui, &p, "总览", None, |ui| {
                    let (_, resp) = ui
                        .row()
                        .h(34.0)
                        .px(14.0)
                        .rounded_full()
                        .bg(copy_bg)
                        .hover(|s| s.bg(copy_hover_bg))
                        .items_center()
                        .gap(8.0)
                        .show_with_response(|ui| {
                            dot(ui, &p, gw_status);
                            label(ui, type_scale::SUB, status_fg, active_conn.label()).font_weight(weight(500));
                            mono_text(ui, endpoint_fg, &endpoint_url).truncate();
                            ui.icon(if gateway_copied { IconName::Check } else { IconName::Copy }).size(13.0).text_color(c(endpoint_fg));
                        });
                    ui.tooltip(&resp, if gateway_copied { "已复制接入地址" } else { "复制接入地址" });
                    pointer_on_hover(ui, &resp);
                    copy_endpoint = resp.clicked();
                });

                scroll_column(ui).gap(16.0).show(|ui| {
                    surface_card(ui, &p).clip_rounded_fit().show(|ui| {
                        ui.grid_cols(4).w_fill().items_stretch().show(|ui| {
                            for (idx, (key, title, value, sub, target)) in metric_cells.into_iter().enumerate() {
                                ui.row().w_fill().h_fill().items_stretch().show(|ui| {
                                    if idx > 0 {
                                        ui.column().w(1.0).h_fill().my(14.0).bg(c(p.outline_variant()));
                                    }
                                    ui.key(key, |ui| {
                                        let clickable = target.is_available(ctx);
                                        let (_, resp) = ui
                                            .column()
                                            .w_fill()
                                            .px(20.0)
                                            .py(16.0)
                                            .gap(6.0)
                                            .when(clickable, |col| col.hover(|s| s.bg(hover_bg)))
                                            .show_with_response(|ui| {
                                                label(ui, type_scale::SUB, p.text_secondary, title).truncate();
                                                metric_text(ui, p.text_primary, value).truncate();
                                                label(ui, type_scale::SUB, p.text_tertiary(), sub).tabular_nums(true).w_fill().truncate();
                                            });
                                        if clickable {
                                            pointer_on_hover(ui, &resp);
                                            if resp.clicked() {
                                                nav_target = Some(target);
                                            }
                                        }
                                    });
                                });
                            }
                        });
                    });

                    if let Some(ticker_req) = flow_canvas.render(ui, p, reduce_motion, live, gw_online) {
                        next_selected = Some(Some(ticker_req));
                    }

                    surface_card(ui, &p).show(|ui| {
                        ui.row().w_fill().px(20.0).py(16.0).items_center().justify_between().gap(12.0).show(|ui| {
                            label(ui, type_scale::GROUP, p.text_primary, "最近请求速览");
                            if ui.button("查看全部请求记录").ghost().clicked() {
                                nav_target = Some(PageId::Requests);
                            }
                        });

                        if visible_traces.is_empty() {
                            hairline_h(ui, &p);
                            ui.column().w_fill().px(20.0).py(28.0).items_center().show(|ui| {
                                ui.column().w_fill().max_w(460.0).items_center().gap(6.0).show(|ui| {
                                    label(ui, type_scale::BODY, p.text_primary, "还没有请求记录")
                                        .w_fill()
                                        .text_align(Align::Center);
                                    label(ui, type_scale::SUB, p.text_secondary, "通过任意 AI 工具发起对话后，最近的模型请求和耗时都会显示在这里。")
                                        .w_fill()
                                        .text_align(Align::Center);
                                });
                            });
                        } else {
                            ui.column().w_fill().p(10.0).gap(6.0).show(|ui| {
                                for (idx, tr) in visible_traces.iter().copied().take(6).enumerate() {
                                    if render_overview_trace_tile(ui, &p, idx, tr, selected_id == Some(tr.request_id.as_str()), hide_accounts, now_ms) {
                                        next_selected = Some(Some(tr.request_id.clone()));
                                    }
                                }
                            });
                        }
                    });

                    if !live.peers.is_empty() {
                        surface_card(ui, &p).show(|ui| {
                            ui.row().w_fill().px(20.0).py(16.0).items_center().justify_between().gap(12.0).show(|ui| {
                                label(ui, type_scale::GROUP, p.text_primary, format!("多设备连接（{} 台）", live.peers.len()));
                                if ui
                                    .button("管理设备")
                                    .ghost()
                                    .tooltip("前往远程服务器设置")
                                    .clicked()
                                {
                                    nav_target = Some(PageId::Settings(SettingsSection::RemoteServers));
                                }
                            });
                            for peer in &live.peers {
                                let (peer_status, health_str) = match peer.health {
                                    PeerHealth::Online => (Status::Ok, "在线"),
                                    PeerHealth::Degraded => (Status::Warn, "响应较慢"),
                                    PeerHealth::Probing => (Status::Idle, "探测中…"),
                                    PeerHealth::Unreachable | _ => (Status::Error, "离线"),
                                };
                                let lat = peer.latency_ms.map(|ms| format!(" · {ms} ms")).unwrap_or_default();
                                let raw_name = if peer.name.trim().is_empty() { &peer.id } else { &peer.name };
                                let peer_name = mask_account(raw_name, hide_accounts);
                                let mut meta = format!("{health_str} · {}{lat} · {} 个模型", zone_label(peer.zone), peer.model_count);
                                if mcp_enabled && peer.mcp_tool_count > 0 {
                                    meta.push_str(&format!(" · {} 个工具", peer.mcp_tool_count));
                                }
                                hairline_h(ui, &p);
                                ui.key(("ov-peer", &peer.id), |ui| {
                                    ui.row().w_fill().h(52.0).px(20.0).items_center().justify_between().gap(16.0).show(|ui| {
                                        ui.row().w_fill().min_w(0.0).items_center().gap(10.0).show(|ui| {
                                            leading_slot(ui, 12.0, |ui| dot(ui, &p, peer_status));
                                            ui.column().w_fill().min_w(0.0).gap(1.0).show(|ui| {
                                                label(ui, type_scale::BODY, p.text_primary, &peer_name).font_weight(weight(500)).w_fill().truncate();
                                                label(ui, type_scale::SUB, p.text_secondary, &meta).tabular_nums(true).w_fill().truncate();
                                            });
                                        });
                                        if ui.button("检测连接").outline().clicked() {
                                            probe_peer_id = Some(peer.id.clone());
                                        }
                                    });
                                });
                            }
                        });
                    }
                });
            });

            if let (Some(trace), Some(drawer_card_state)) = (selected_trace, card_state.as_mut()) {
                let outcome = crate::ui::usage::render_selected_trace_modal(
                    ui,
                    &p,
                    crate::ui::usage::TraceModalInput {
                        modal_key: "overview-trace-modal",
                        trace,
                        hide_accounts,
                        reduce_motion,
                        allow_escape: allow_trace_escape,
                        detail: detail_snapshot,
                        detail_loading,
                        context_window: selected_context_window,
                        supports_reasoning: selected_supports_reasoning,
                        card_state: drawer_card_state,
                    },
                );
                card_state_updated = true;
                if outcome.close {
                    next_selected = Some(None);
                }
                copy_req_id = outcome.copy_request_id;
                fetch_preview = outcome.fetch_preview;
            }
        });

        if card_state_updated
            && let Some(next) = card_state
            && let Some(live) = &mut self.live
        {
            live.usage.context_card = next;
        }
        if let Some((request_id, kind, item_name)) = fetch_preview
            && let Some(live) = &mut self.live
        {
            live.usage.context_card.preview =
                super::usage::context_card::ContextPreviewState::Loading;
            let _ = live.tx.send(Command::LoadTracePreview {
                request_id,
                kind,
                item_name,
            });
        }
        if copy_endpoint {
            self.copy_gateway_endpoint(ui);
        }
        if let Some(sel) = next_selected {
            self.select_trace(sel);
        }
        if let Some(req_id) = copy_req_id {
            ui.copy_text(&req_id);
            if let Some(live) = &mut self.live {
                live.message = Some("已复制请求编号到剪贴板".into());
            }
            self.push_toast("已复制请求编号到剪贴板", false);
        }
        if let Some(target) = nav_target {
            self.goto(target);
        }
        if let Some(pid) = probe_peer_id
            && let Some(live) = &mut self.live
        {
            live.probing_servers.insert(pid.clone());
            let _ = live.tx.send(Command::ProbePeer { id: pid });
        }
    }
}

fn render_overview_trace_tile(
    ui: &mut Ui<'_>,
    p: &crate::model::tokens::Palette,
    idx: usize,
    tr: &TraceRow,
    selected: bool,
    hide_accounts: bool,
    now_ms: u64,
) -> bool {
    let row_status = trace_status_kind(tr);
    let model_display = tr
        .actual_model
        .as_deref()
        .filter(|s| {
            let t = s.trim();
            !t.is_empty() && !(tr.kind == "mcp" && t.starts_with("tool:"))
        })
        .unwrap_or(&tr.target);
    let mut meta_parts = vec![friendly_agent_name(&tr.agent)];
    if !tr.provider.trim().is_empty() && tr.provider.trim() != "—" {
        meta_parts.push(mask_account(&tr.provider, hide_accounts));
    }
    if let Some(proto) = super::usage::trace_drawer::format_trace_protocol(tr)
        && (tr.translated || proto.contains('→'))
    {
        meta_parts.push(proto);
    }
    meta_parts.push(format_trace_ago(tr.started_at_ms, now_ms));

    let reasoning_tok = tr.reasoning_tokens.filter(|&v| v > 0);
    let mut token_parts: Vec<(String, u32)> = Vec::new();
    if tr.input_tokens.is_some() || tr.output_tokens.is_some() {
        token_parts.push((
            format!(
                "输入 {}",
                format_token_count(normalized_trace_input_tokens(tr))
            ),
            p.info,
        ));
        if let Some(read) = tr.cache_read_tokens.filter(|&v| v > 0) {
            let pct = trace_cache_hit_pct(tr)
                .map(|v| format!(" · {v}%"))
                .unwrap_or_default();
            token_parts.push((format!("缓存 {}{pct}", format_token_count(read)), p.ok));
        }
        if let Some(r) = reasoning_tok {
            token_parts.push((format!("思考 {}", format_token_count(r)), p.accent_text()));
        } else if tr.reasoning_observed {
            token_parts.push(("思考 已触发".into(), p.accent_text()));
        }
        token_parts.push((
            format!("输出 {}", format_token_count(tr.output_tokens.unwrap_or(0))),
            p.text_secondary,
        ));
    }

    let mut timing_parts = Vec::new();
    if (reasoning_tok.is_some() || tr.reasoning_observed)
        && let Some(ms) = tr.ttft_ms
    {
        timing_parts.push(format!("思考 {}", format_duration_ms(ms)));
    } else if let Some(ms) = tr.ttft_ms {
        timing_parts.push(format!("首字 {}", format_duration_ms(ms)));
    }
    timing_parts.push(format!("总耗时 {}", format_duration_ms(tr.total_ms)));
    if let Some(speed) = trace_output_tps(tr) {
        timing_parts.push(format!("{speed:.1} tok/s"));
    }

    let (primary_fg, secondary_fg, tile_bg) = if selected {
        (
            p.on_primary_container(),
            p.on_primary_container(),
            c_alpha(p.primary_container(), if p.is_dark() { 0.55 } else { 0.62 }),
        )
    } else {
        (
            p.text_primary,
            p.text_secondary,
            c_alpha(p.surface_container, if p.is_dark() { 0.72 } else { 0.86 }),
        )
    };

    let mut clicked = false;
    ui.key(("ov-trace", idx, &tr.request_id), |ui| {
        let (_, resp) = ui
            .column()
            .w_fill()
            .min_w(0.0)
            .px(14.0)
            .py(10.0)
            .gap(6.0)
            .rounded(10.0)
            .bg(tile_bg)
            .hover(|s| s.bg(state_layer_hover(p, selected)))
            .show_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .show(|ui| {
                        ui.row().min_w(0.0).items_center().gap(8.0).show(|ui| {
                            leading_slot(ui, 12.0, |ui| dot(ui, p, row_status));
                            label(ui, type_scale::BODY, primary_fg, model_display)
                                .font_weight(weight(560))
                                .truncate();
                            if trace_model_mismatch(tr).is_some() {
                                label(ui, type_scale::SUB, p.warn, "（与请求不一致）")
                                    .font_weight(weight(500));
                            }
                            if let Some((badge, tone)) = format_row_reasoning_badge(tr) {
                                let badge_fg = match tone {
                                    ReasoningBadgeTone::Accent => p.accent_text(),
                                    ReasoningBadgeTone::Warn => p.warn,
                                    ReasoningBadgeTone::Muted => p.text_secondary,
                                };
                                soft_badge(ui, p, badge_fg, badge);
                            }
                        });
                        ui.row().items_center().gap(10.0).show(|ui| {
                            if tr.status == 499 {
                                label(ui, type_scale::SUB, status_color(p, row_status), "已取消")
                                    .font_weight(weight(500));
                            } else {
                                label(ui, type_scale::SUB, status_color(p, row_status), tr.status)
                                    .mono()
                                    .font_weight(weight(500))
                                    .tabular_nums(true);
                            }
                            ui.icon(IconName::ChevronRight)
                                .size(14.0)
                                .text_color(c(p.text_tertiary()));
                        });
                    });

                meta_dot_strip(ui, &meta_parts, secondary_fg, p.text_tertiary(), false);

                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_x(14.0)
                    .gap_y(4.0)
                    .show(|ui| {
                        ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                            if token_parts.is_empty() {
                                label(ui, type_scale::CAPTION, p.text_tertiary(), "Token 未上报");
                            } else {
                                for (text, color) in &token_parts {
                                    soft_badge(ui, p, *color, text);
                                }
                            }
                        });
                        meta_dot_strip(ui, &timing_parts, secondary_fg, p.text_tertiary(), true);
                    });
            });
        pointer_on_hover(ui, &resp);
        clicked = resp.clicked();
    });
    clicked
}
