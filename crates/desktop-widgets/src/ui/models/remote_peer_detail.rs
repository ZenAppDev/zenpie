use super::route_catalog::format_efforts_summary;
use crate::federation::zone_label;
use crate::pages::Status;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    dot, hairline_h, label, mono_chip, mono_text, scroll_column, state_layer_hover, status_color,
    status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{format_protocol_name, sheet_error_box};
use cpui::Ui;
use cpui_icons::IconName;
use std::collections::BTreeSet;
use std::time::{Duration, Instant};
use zenpie_api::{InferenceModelItem, PeerHealth, PeerInfo};

#[derive(Debug, Default)]
pub struct RemotePeerDetailState {
    pub last_peer_id: String,
    pub search_query: String,
    pub copied_model_id: Option<(String, Instant)>,
}

impl RemotePeerDetailState {
    pub fn sync_and_poll(&mut self, ui: &mut Ui<'_>, selected_peer_id: Option<&str>) {
        if let Some(pid) = selected_peer_id
            && self.last_peer_id != pid
        {
            self.last_peer_id = pid.to_string();
            self.search_query.clear();
            self.copied_model_id = None;
        }
        if let Some((_, until)) = &self.copied_model_id {
            let now = Instant::now();
            if now >= *until {
                self.copied_model_id = None;
            } else {
                ui.request_repaint_after(until.saturating_duration_since(now));
            }
        }
    }

    pub fn mark_copied(&mut self, ui: &mut Ui<'_>, model_id: String) {
        let dur = Duration::from_millis(1800);
        self.copied_model_id = Some((model_id, Instant::now() + dur));
        ui.request_repaint_after(dur);
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePeerModelRow {
    pub model_id: String,
    pub qualified_id: String,
    pub protocols: Vec<&'static str>,
    pub reasoning_efforts: Vec<String>,
    pub health: String,
    pub upstream_summary: Option<String>,
}

pub fn format_distinct_protocols(protocols: &[String]) -> Vec<&'static str> {
    let mut out = Vec::new();
    for proto in protocols {
        let name = format_protocol_name(proto);
        if !out.contains(&name) {
            out.push(name);
        }
    }
    out
}

pub fn resolve_remote_peer_models(
    peer: &PeerInfo,
    detailed_models: &[InferenceModelItem],
) -> Vec<RemotePeerModelRow> {
    let prefix = format!("{}/", peer.id);
    let expected_owner = format!("peer:{}", peer.id);
    if !peer.models.is_empty() {
        return peer
            .models
            .iter()
            .filter_map(|m| {
                let raw_id = m.id.trim();
                if raw_id.is_empty() {
                    return None;
                }
                let model_id = raw_id.strip_prefix(&prefix).unwrap_or(raw_id).to_string();
                let qualified_id = if raw_id.starts_with(&prefix) {
                    raw_id.to_string()
                } else {
                    format!("{}/{model_id}", peer.id)
                };
                let mut reasoning_efforts = zenpie_api::normalize_effort_list(&m.reasoning_efforts);
                if reasoning_efforts.is_empty()
                    && let Some(item) = detailed_models.iter().find(|item| {
                        (item.owned_by == expected_owner || item.id.starts_with(&prefix))
                            && item
                                .id
                                .trim()
                                .strip_prefix(&prefix)
                                .unwrap_or(item.id.trim())
                                == model_id
                    })
                {
                    reasoning_efforts = zenpie_api::normalize_effort_list(&item.reasoning_efforts);
                }
                Some(RemotePeerModelRow {
                    model_id,
                    qualified_id,
                    protocols: format_distinct_protocols(&m.protocols),
                    reasoning_efforts,
                    health: m.health.clone(),
                    upstream_summary: m
                        .upstream_summary
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string),
                })
            })
            .collect();
    }

    let mut seen = BTreeSet::new();
    let mut rows = Vec::new();
    for item in detailed_models {
        let belongs = item.owned_by == expected_owner || item.id.starts_with(&prefix);
        if !belongs {
            continue;
        }
        let raw_id = item.id.trim();
        let model_id = raw_id.strip_prefix(&prefix).unwrap_or(raw_id).to_string();
        if model_id.is_empty() || !seen.insert(model_id.clone()) {
            continue;
        }
        let qualified_id = if raw_id.starts_with(&prefix) {
            raw_id.to_string()
        } else {
            format!("{}/{model_id}", peer.id)
        };
        rows.push(RemotePeerModelRow {
            model_id,
            qualified_id,
            protocols: format_distinct_protocols(&item.protocols),
            reasoning_efforts: zenpie_api::normalize_effort_list(&item.reasoning_efforts),
            health: "healthy".into(),
            upstream_summary: None,
        });
    }
    rows
}

pub fn peer_model_matches_query(row: &RemotePeerModelRow, q_lower: &str) -> bool {
    if q_lower.is_empty() {
        return true;
    }
    row.model_id.to_ascii_lowercase().contains(q_lower)
        || row.qualified_id.to_ascii_lowercase().contains(q_lower)
        || row
            .protocols
            .iter()
            .any(|proto| proto.to_ascii_lowercase().contains(q_lower))
        || (!row.reasoning_efforts.is_empty()
            && ("深度思考".contains(q_lower)
                || "reasoning".contains(q_lower)
                || row
                    .reasoning_efforts
                    .iter()
                    .any(|e| e.to_ascii_lowercase().contains(q_lower))))
        || row
            .upstream_summary
            .as_deref()
            .is_some_and(|s| s.to_ascii_lowercase().contains(q_lower))
}

pub enum RemotePeerDetailAction {
    Probe(String),
    CopyModelId(String),
    Close,
}

pub fn render_remote_peer_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    peer: &PeerInfo,
    detailed_models: &[InferenceModelItem],
    is_probing: bool,
    state: &mut RemotePeerDetailState,
) -> Option<RemotePeerDetailAction> {
    let copied_model_id = state.copied_model_id.as_ref().map(|(id, _)| id.clone());
    let search_query = &mut state.search_query;
    let st = match peer.health {
        PeerHealth::Online => Status::Ok,
        PeerHealth::Degraded => Status::Warn,
        PeerHealth::Probing => Status::Idle,
        PeerHealth::Unreachable | _ => Status::Error,
    };
    let health_label = match peer.health {
        PeerHealth::Online => "在线可用",
        PeerHealth::Degraded => "响应缓慢",
        PeerHealth::Probing => "探测中…",
        PeerHealth::Unreachable | _ => "无法连接",
    };
    let status_fg = status_color(p, st);
    let hover_bg = state_layer_hover(p, false);
    let models = resolve_remote_peer_models(peer, detailed_models);
    let display_model_count = peer.model_count.max(models.len());
    let q_lower = search_query.trim().to_ascii_lowercase();
    let filtered: Vec<&RemotePeerModelRow> = models
        .iter()
        .filter(|row| peer_model_matches_query(row, &q_lower))
        .collect();
    let mut action: Option<RemotePeerDetailAction> = None;

    scroll_column(ui).p(24.0).gap(16.0).show(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(12.0)
            .show(|ui| {
                ui.row().items_center().gap(10.0).show(|ui| {
                    dot(ui, p, st);
                    label(ui, type_scale::H1, p.text_primary, &peer.name);
                    status_pill(ui, p, st, health_label);
                    label(ui, type_scale::SUB, status_fg, &peer.id);
                });
                ui.row().items_center().gap(8.0).show(|ui| {
                    if ui
                        .button(if is_probing { "测试中…" } else { "测试连接" })
                        .icon(IconName::Refresh)
                        .outline()
                        .loading(is_probing)
                        .clicked()
                    {
                        action = Some(RemotePeerDetailAction::Probe(peer.id.clone()));
                    }
                    if ui
                        .button("关闭")
                        .icon(IconName::Close)
                        .icon_only()
                        .ghost()
                        .tooltip("关闭")
                        .clicked()
                    {
                        action = Some(RemotePeerDetailAction::Close);
                    }
                });
            });

        tonal_section(ui, p).p(16.0).gap(10.0).show(|ui| {
            ui.row().w_fill().justify_between().show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "远程服务器地址");
                mono_text(ui, p.text_primary, &peer.inference_url);
            });
            ui.row().w_fill().justify_between().show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "网络位置");
                label(ui, type_scale::BODY, p.text_primary, zone_label(peer.zone))
                    .font_weight(weight(500));
            });
            ui.row().w_fill().justify_between().show(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "远程可用模型数");
                label(
                    ui,
                    type_scale::BODY,
                    p.text_primary,
                    format!("{display_model_count} 个模型"),
                )
                .font_weight(weight(500));
            });
            if let Some(ms) = peer.latency_ms {
                ui.row().w_fill().justify_between().show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, "最近探测延迟");
                    mono_text(ui, p.text_primary, format!("{ms} ms"));
                });
            }
        });

        if let Some(err) = peer
            .last_error
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            sheet_error_box(ui, p, err);
        }


        ui.column().w_fill().gap(10.0).show(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(10.0)
                .show(|ui| {
                    let heading = if !q_lower.is_empty() && !models.is_empty() {
                        format!("可用模型 ({}/{})", filtered.len(), models.len())
                    } else {
                        format!("可用模型 ({})", models.len())
                    };
                    label(ui, type_scale::GROUP, p.text_primary, heading);

                    if !models.is_empty() {
                        ui.row().w_fill().max_w(280.0).show(|ui| {
                            ui.text_input(search_query)
                                .placeholder("搜索模型 ID 或协议…")
                                .icon(IconName::Search)
                                .clearable()
                                .w_fill();
                        });
                    }
                });

            if models.is_empty() {
                let empty_msg = if peer.health == PeerHealth::Probing {
                    "正在连接该远程服务器并拉取可用模型目录，请稍候…".to_string()
                } else if peer.health == PeerHealth::Unreachable {
                    "当前无法连接该远程服务器，请检查网络或点击右上角「测试连接」重试。".to_string()
                } else if peer.model_count > 0 {
                    format!(
                        "该远程服务器报告了 {} 个可用模型，但当前未获取到模型明细，可点击右上角「测试连接」刷新。",
                        peer.model_count
                    )
                } else {
                    "该远程服务器暂未提供可用模型，请确认对端已配置并启用模型供应商后点击「测试连接」刷新。"
                        .to_string()
                };
                tonal_section(ui, p).p(20.0).show(|ui| {
                    label(ui, type_scale::SUB, p.text_secondary, empty_msg).w_fill();
                });
            } else if filtered.is_empty() {
                tonal_section(ui, p).p(20.0).show(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "没有符合当前搜索条件的模型。",
                    )
                    .w_fill();
                });
            } else {
                tonal_section(ui, p).show(|ui| {
                    for (idx, row) in filtered.iter().enumerate() {
                        if idx > 0 {
                            hairline_h(ui, p);
                        }
                        let is_copied =
                            copied_model_id.as_deref() == Some(row.qualified_id.as_str());
                        ui.key(&row.qualified_id, |ui| {
                            ui.row()
                                .w_fill()
                                .min_h(52.0)
                                .px(16.0)
                                .py(10.0)
                                .hover(|h| h.bg(hover_bg))
                                .items_center()
                                .justify_between()
                                .gap(12.0)
                                .show(|ui| {
                                    ui.column().w_fill().min_w(140.0).gap(2.0).show(|ui| {
                                        label(
                                            ui,
                                            type_scale::BODY,
                                            p.text_primary,
                                            &row.model_id,
                                        )
                                        .font_weight(weight(600))
                                        .truncate();
                                        ui.row().items_center().gap(6.0).show(|ui| {
                                            let sub_text = match &row.upstream_summary {
                                                Some(summary) => {
                                                    format!("{} · {summary}", row.qualified_id)
                                                }
                                                None => row.qualified_id.clone(),
                                            };
                                            mono_text(ui, p.text_tertiary, sub_text).truncate();
                                            let copy_resp = ui
                                                .button("复制模型 ID")
                                                .icon(if is_copied {
                                                    IconName::Check
                                                } else {
                                                    IconName::Copy
                                                })
                                                .ghost()
                                                .icon_only()
                                                .tooltip(if is_copied {
                                                    "已复制模型 ID".to_string()
                                                } else {
                                                    format!("复制模型 ID：{}", row.qualified_id)
                                                })
                                                .response();
                                            if copy_resp.clicked() {
                                                action = Some(RemotePeerDetailAction::CopyModelId(
                                                    row.qualified_id.clone(),
                                                ));
                                            }
                                        });
                                    });

                                    ui.row()
                                        .items_center()
                                        .flex_wrap()
                                        .justify_end()
                                        .gap(6.0)
                                        .show(|ui| {
                                            if !row.reasoning_efforts.is_empty() {
                                                subtle_pill(ui, p, "深度思考");
                                                mono_chip(
                                                    ui,
                                                    p,
                                                    format_efforts_summary(&row.reasoning_efforts),
                                                );
                                            }
                                            for proto in &row.protocols {
                                                subtle_pill(ui, p, *proto);
                                            }
                                            match row.health.as_str() {
                                                "degraded" => {
                                                    status_pill(ui, p, Status::Warn, "降级");
                                                }
                                                "unavailable" => {
                                                    status_pill(ui, p, Status::Error, "不可用");
                                                }
                                                _ => {}
                                            }
                                        });
                                });
                        });
                    }
                });
            }
        });
    });

    action
}
