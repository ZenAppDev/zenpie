//! Shared right-pane header for `模型供应商`:
//! - Provider badge, title, status pill, quiet protocol summary subtitle, and top-right actions
//! - Unified multi-plan / region selector shared across all 3 tabs
//! - Underline-style 3-tab navigation bar (`密钥与接入 | 可用模型 | 连接设置与诊断`)

use cpui::Ui;
use cpui_icons::IconName;

use super::ProviderDetailTab;
use super::catalog::ProviderBrandGroup;
use crate::hub::ProviderStdInstance;
use crate::pages::Status;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, label, pointer_on_hover, state_layer_hover, status_pill, subtle_pill, weight,
};
use crate::ui::key_sheet::format_protocols_line;
use crate::ui::svg_icon::plugin_icon_badge;

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_HEADER_PROTOCOL_PILLS: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub(super) enum HeaderAction {
    SelectTab(ProviderDetailTab),
    SelectPlan {
        group_key: String,
        provider_id: String,
    },
    SetPreferredProtocol {
        plugin_id: String,
        provider_id: String,
        protocol: Option<String>,
    },
    EditCustom {
        plugin_id: String,
        instance: ProviderStdInstance,
        protocols: Vec<String>,
    },
    RequestDeleteCustom(String),
    ConfirmDeleteCustom {
        plugin_id: String,
        instance_id: String,
    },
    CancelDeleteCustom,
}

pub(super) struct ProviderHeaderParams<'a> {
    pub(super) group: &'a ProviderBrandGroup,
    pub(super) icon_svg: Option<&'a str>,
    pub(super) active_provider_id: &'a str,
    pub(super) active_tab: ProviderDetailTab,
    pub(super) pending_delete_std: Option<&'a str>,
}

pub(super) fn render_provider_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    params: ProviderHeaderParams<'_>,
) -> Option<HeaderAction> {
    let group = params.group;
    let hover_bg = state_layer_hover(p, false);
    let mut action: Option<HeaderAction> = None;

    let status_label = match group.status {
        Status::Ok => "运行正常",
        Status::Warn => "限流恢复中",
        Status::Error => "密钥异常",
        Status::Idle => "尚未添加密钥",
    };

    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == params.active_provider_id)
        .or_else(|| group.variants.first());
    let protocols_line = active_var
        .map(|v| format_protocols_line(&v.cap.protocols))
        .unwrap_or_else(|| "OpenAI Chat".to_string());

    ui.column()
        .w_fill()
        .px(24.0)
        .pt(18.0)
        .gap(12.0)
        .children(|ui| {
            // Row 1: Brand identity + quiet protocol subtitle on left; unified actions on right
            ui.row()
                .w_fill()
                .items_start()
                .justify_between()
                .flex_wrap()
                .gap(12.0)
                .children(|ui| {
                    ui.row().min_w(0.0).items_center().gap(12.0).children(|ui| {
                        plugin_icon_badge(ui, p, params.icon_svg, IconName::Cpu, 38.0, 22.0);
                        ui.column().min_w(0.0).gap(3.0).children(|ui| {
                            ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                                label(ui, type_scale::H1, p.text_primary, &group.title);
                                status_pill(ui, p, group.status, status_label);
                                if group.is_custom_endpoint {
                                    subtle_pill(ui, p, "自定义供应商");
                                }
                            });
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                format!("支持协议：{protocols_line}"),
                            );
                        });
                    });

                    if let Some(inst) = &group.custom_instance {
                        let confirming = params.pending_delete_std == Some(inst.id.as_str());
                        ui.row().items_center().gap(6.0).children(|ui| {
                            if ui.button("编辑").outline().clicked() {
                                action = Some(HeaderAction::EditCustom {
                                    plugin_id: group.plugin_id.clone(),
                                    instance: inst.clone(),
                                    protocols: active_var
                                        .map(|v| v.cap.protocols.clone())
                                        .unwrap_or_default(),
                                });
                            }
                            if confirming {
                                if ui.button("确认删除").danger().clicked() {
                                    action = Some(HeaderAction::ConfirmDeleteCustom {
                                        plugin_id: group.plugin_id.clone(),
                                        instance_id: inst.id.clone(),
                                    });
                                }
                                if ui.button("取消").ghost().clicked() {
                                    action = Some(HeaderAction::CancelDeleteCustom);
                                }
                            } else if ui.button("删除").danger().ghost().clicked() {
                                action = Some(HeaderAction::RequestDeleteCustom(inst.id.clone()));
                            }
                        });
                    }
                });

            // Row 1b (multi-protocol variants only): Explicit upstream wire protocol override
            #[cfg(test)]
            let mut rendered_proto_pills: Vec<String> = Vec::new();
            if let Some(var) = active_var {
                let choices = selectable_provider_protocols(&var.cap.protocols);
                if choices.len() >= 2 {
                    let current_proto = var
                        .cap
                        .preferred_protocol
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("auto"))
                        .map(normalize_selectable_protocol);
                    #[cfg(test)]
                    {
                        rendered_proto_pills.push("自动匹配".into());
                        for (_, title) in &choices {
                            rendered_proto_pills.push((*title).into());
                        }
                    }
                    ui.row()
                        .w_fill()
                        .items_center()
                        .flex_wrap()
                        .gap(6.0)
                        .children(|ui| {
                            label(ui, type_scale::CAPTION, p.text_secondary, "使用协议：");
                            let mut render_proto_pill =
                                |ui: &mut Ui<'_>,
                                 title: &str,
                                 value: Option<&str>,
                                 active: bool| {
                                    let (_, resp) = ui
                                        .row()
                                        .h(24.0)
                                        .px(9.0)
                                        .rounded(size::COMPACT_CONTROL_RADIUS)
                                        .bg(c(if active {
                                            p.primary_container
                                        } else {
                                            p.surface_container
                                        }))
                                        .border(1.0, c(if active { p.accent } else { p.hairline }))
                                        .when(!active, |r| r.hover(|h| h.bg(hover_bg)))
                                        .items_center()
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                if active {
                                                    p.accent_text
                                                } else {
                                                    p.text_primary
                                                },
                                                title,
                                            )
                                            .font_weight(weight(if active { 600 } else { 500 }));
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() && !active {
                                        action = Some(HeaderAction::SetPreferredProtocol {
                                            plugin_id: var.cap.plugin_id.clone(),
                                            provider_id: var.cap.provider_id.clone(),
                                            protocol: value.map(str::to_string),
                                        });
                                    }
                                };
                            render_proto_pill(ui, "自动匹配", None, current_proto.is_none());
                            for (wire, title) in &choices {
                                let active = current_proto == Some(*wire);
                                render_proto_pill(ui, title, Some(wire), active);
                            }
                        });
                }
            }

            // Row 2 (multi-variant brands only): Unified plan/region selector shared by all 3 tabs
            #[cfg(test)]
            LAST_HEADER_PROTOCOL_PILLS.with(|slot| *slot.borrow_mut() = rendered_proto_pills);
            if group.variants.len() > 1 {
                ui.flow().w_fill().gap(6.0).children(|ui| {
                    for v in &group.variants {
                        let active = v.cap.provider_id == params.active_provider_id;
                        let pill_title = match &v.region_badge {
                            Some(reg) => format!("{} · {reg}", v.plan_title),
                            None => v.plan_title.clone(),
                        };
                        ui.key(&v.cap.provider_id, |ui| {
                            let (_, resp) = ui
                                .row()
                                .h(28.0)
                                .px(11.0)
                                .gap(6.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(if active {
                                    p.primary_container
                                } else {
                                    p.surface_container
                                }))
                                .border(1.0, c(if active { p.accent } else { p.hairline }))
                                .when(!active, |r| r.hover(|h| h.bg(hover_bg)))
                                .items_center()
                                .children_with_response(|ui| {
                                    if v.key_count > 0 {
                                        dot(ui, p, v.status);
                                    }
                                    label(
                                        ui,
                                        type_scale::CAPTION,
                                        if active {
                                            p.accent_text
                                        } else {
                                            p.text_primary
                                        },
                                        &pill_title,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 }));
                                });
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() && !active {
                                action = Some(HeaderAction::SelectPlan {
                                    group_key: group.key.clone(),
                                    provider_id: v.cap.provider_id.clone(),
                                });
                            }
                        });
                    }
                });
            }

            // Row 3: Underline-style 3-tab navigation bar
            let models_tab_label = if group.total_models > 0 {
                format!("可用模型 ({}/{})", group.enabled_models, group.total_models)
            } else {
                "可用模型".to_string()
            };
            let tabs = [
                (ProviderDetailTab::Keys, "密钥与接入".to_string()),
                (ProviderDetailTab::Models, models_tab_label),
                (
                    ProviderDetailTab::PluginConfig,
                    "连接设置与诊断".to_string(),
                ),
            ];
            ui.row().w_fill().items_end().gap(20.0).children(|ui| {
                for (tab, title) in tabs {
                    let active = params.active_tab == tab;
                    let (_, resp) = ui
                        .column()
                        .pt(2.0)
                        .gap(8.0)
                        .items_center()
                        .children_with_response(|ui| {
                            label(
                                ui,
                                type_scale::BODY,
                                if active {
                                    p.accent_text
                                } else {
                                    p.text_secondary
                                },
                                &title,
                            )
                            .font_weight(weight(if active {
                                600
                            } else {
                                500
                            }));
                            ui.row()
                                .w_fill()
                                .h(2.0)
                                .rounded(1.0)
                                .when(active, |r| r.bg(c(p.accent)));
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() && !active {
                        action = Some(HeaderAction::SelectTab(tab));
                    }
                }
            });
        });

    action
}

pub(super) fn normalize_selectable_protocol(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "openai_responses" | "openai-responses" | "responses" => "openai_responses",
        "anthropic" | "anthropic_messages" | "anthropic-messages" | "messages" => "anthropic",
        "gemini" | "google" | "google_gemini" | "google-gemini" => "gemini",
        _ => "openai",
    }
}

pub(super) fn selectable_provider_protocols(
    protocols: &[String],
) -> Vec<(&'static str, &'static str)> {
    let mut out: Vec<(&'static str, &'static str)> = Vec::new();
    for raw in protocols {
        let item = match raw.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai_chat" | "openai-chat" | "chat" | "chat_completions"
            | "chat.completions" => ("openai", "OpenAI Chat"),
            "openai_responses" | "openai-responses" | "responses" => {
                ("openai_responses", "OpenAI Responses")
            }
            "anthropic" | "anthropic_messages" | "anthropic-messages" | "messages" => {
                ("anthropic", "Anthropic Messages")
            }
            "gemini" | "google" | "google_gemini" | "google-gemini" => ("gemini", "Google Gemini"),
            _ => continue,
        };
        if !out.iter().any(|(k, _)| *k == item.0) {
            out.push(item);
        }
    }
    out
}
