use super::ProviderDetailTab;
use super::catalog::ProviderBrandGroup;
use crate::ui::components::{
    ContainerDynExt, c, empty_state_card, filter_chip, hairline_h, label, pointer_on_hover,
    scroll_column, status_pill, subtle_pill, weight,
};
use crate::ui::key_sheet::format_protocols_line;
use crate::ui::svg_icon::plugin_icon_badge;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::hub::ProviderStdInstance;
use desktop_model::pages::Status;
use desktop_model::plugins::{InstalledPluginRow, PluginHost};
use desktop_model::tokens::{Palette, type_scale};

pub(super) struct ProviderPluginToggle {
    pub(super) plugin_id: String,
    pub(super) host: PluginHost,
    pub(super) enabled: bool,
    pub(super) disabled: bool,
}

pub(super) enum HeaderAction {
    SelectTab(ProviderDetailTab),
    SelectPlan {
        group_key: String,
        provider_id: String,
    },
    SetPluginEnabled {
        id: String,
        host: PluginHost,
        enabled: bool,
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
    Close,
}

pub(super) enum InactiveDetailAction {
    EnablePlugin {
        id: String,
        host: PluginHost,
    },
    ConfirmPlugin {
        id: String,
        host: PluginHost,
        expected_sha256: String,
    },
    Close,
}

pub(super) struct ProviderHeaderParams<'a> {
    pub(super) group: &'a ProviderBrandGroup,
    pub(super) icon_svg: Option<&'a str>,
    pub(super) active_provider_id: &'a str,
    pub(super) active_tab: ProviderDetailTab,
    pub(super) pending_delete_std: Option<&'a str>,
    pub(super) plugin_toggle: Option<ProviderPluginToggle>,
}

#[inline(never)]
fn header_top_bar(
    ui: &mut Ui<'_>,
    p: &Palette,
    icon_svg: Option<&str>,
    heading: (&str, Status, &str, Option<&str>),
    sub: (&str, bool),
    right: &mut dyn FnMut(&mut Ui<'_>),
) -> bool {
    let (title, status, status_lbl, extra_pill) = heading;
    let (subtitle, mono_sub) = sub;
    let mut closed = false;
    ui.row()
        .w_fill()
        .items_center()
        .justify_between()
        .flex_wrap()
        .gap(12.0)
        .show(|ui| {
            ui.row().min_w(0.0).items_center().gap(12.0).show(|ui| {
                plugin_icon_badge(ui, p, icon_svg, IconName::Cpu, 28.0);
                ui.column().min_w(0.0).gap(3.0).show(|ui| {
                    ui.row().items_center().flex_wrap().gap(8.0).show(|ui| {
                        label(ui, type_scale::H1, p.text_primary, title);
                        status_pill(ui, p, status, status_lbl);
                        if let Some(pill) = extra_pill {
                            subtle_pill(ui, p, pill);
                        }
                    });
                    let sub = label(ui, type_scale::CAPTION, p.text_secondary, subtitle);
                    if mono_sub {
                        sub.mono();
                    }
                });
            });
            ui.row().items_center().gap(8.0).show(|ui| {
                right(ui);
                closed = ui
                    .button("关闭")
                    .icon(IconName::Close)
                    .icon_only()
                    .ghost()
                    .tooltip("关闭")
                    .clicked();
            });
        });
    closed
}

fn switch_with_label(
    ui: &mut Ui<'_>,
    p: &Palette,
    plugin_id: &str,
    text: &str,
    enabled: bool,
    disabled: bool,
) -> Option<bool> {
    label(
        ui,
        type_scale::SUB,
        if enabled {
            p.text_secondary
        } else {
            p.text_tertiary
        },
        text,
    );
    let mut val = enabled;
    let mut changed = None;
    ui.key(("provider-enabled-switch", plugin_id), |ui| {
        if ui
            .switch(&mut val, "")
            .disabled(disabled)
            .response()
            .changed()
        {
            changed = Some(val);
        }
    });
    changed
}

pub(super) fn render_provider_header(
    ui: &mut Ui<'_>,
    p: &Palette,
    params: ProviderHeaderParams<'_>,
) -> Option<HeaderAction> {
    let group = params.group;
    let mut action = None;
    let status_lbl = match group.status {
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
    let proto_line = active_var
        .map(|v| format_protocols_line(&v.cap.protocols))
        .unwrap_or_else(|| "OpenAI Chat".into());
    let subtitle = format!("支持协议：{proto_line}");

    ui.column().w_fill().px(24.0).pt(18.0).gap(12.0).show(|ui| {
        let closed = header_top_bar(
            ui,
            p,
            params.icon_svg,
            (
                &group.title,
                group.status,
                status_lbl,
                group.is_custom_endpoint.then_some("自定义供应商"),
            ),
            (&subtitle, false),
            &mut |ui| {
                if let Some(inst) = &group.custom_instance {
                    let confirming = params.pending_delete_std == Some(inst.id.as_str());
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
                } else if let Some(toggle) = &params.plugin_toggle {
                    let txt = if toggle.enabled {
                        "已启用"
                    } else {
                        "已停用"
                    };
                    if let Some(next) = switch_with_label(
                        ui,
                        p,
                        &toggle.plugin_id,
                        txt,
                        toggle.enabled,
                        toggle.disabled,
                    ) {
                        action = Some(HeaderAction::SetPluginEnabled {
                            id: toggle.plugin_id.clone(),
                            host: toggle.host,
                            enabled: next,
                        });
                    }
                }
            },
        );
        if closed {
            action = Some(HeaderAction::Close);
        }

        if group.variants.len() > 1 {
            ui.flow().w_fill().gap(6.0).show(|ui| {
                for v in &group.variants {
                    let active = v.cap.provider_id == params.active_provider_id;
                    let pill = match &v.region_badge {
                        Some(reg) => format!("{} · {reg}", v.plan_title),
                        None => v.plan_title.clone(),
                    };
                    ui.key(&v.cap.provider_id, |ui| {
                        if filter_chip(ui, p, &pill, active).clicked() && !active {
                            action = Some(HeaderAction::SelectPlan {
                                group_key: group.key.clone(),
                                provider_id: v.cap.provider_id.clone(),
                            });
                        }
                    });
                }
            });
        }

        let models_lbl = if group.total_models > 0 {
            format!("可用模型 ({}/{})", group.enabled_models, group.total_models)
        } else {
            "可用模型".into()
        };
        let tabs = [
            (ProviderDetailTab::Keys, "密钥与接入"),
            (ProviderDetailTab::Models, models_lbl.as_str()),
            (ProviderDetailTab::PluginConfig, "连接设置与诊断"),
        ];
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_end()
            .gap(24.0)
            .show(|ui| {
                for (tab, title) in tabs {
                    let active = params.active_tab == tab;
                    let (_, resp) =
                        ui.column()
                            .gap(9.0)
                            .items_center()
                            .show_with_response(|ui| {
                                ui.row().px(4.0).items_center().show(|ui| {
                                    label(
                                        ui,
                                        type_scale::BODY,
                                        if active {
                                            p.accent_text
                                        } else {
                                            p.text_secondary
                                        },
                                        title,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 }));
                                });
                                ui.row()
                                    .w_fill()
                                    .h(2.5)
                                    .rounded_full()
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

pub(super) fn render_inactive_provider_detail(
    ui: &mut Ui<'_>,
    p: &Palette,
    plugin: &InstalledPluginRow,
    icon_svg: Option<&str>,
) -> Option<InactiveDetailAction> {
    let needs_confirm = !plugin.pending_reasons.is_empty();
    let title = if plugin.name.trim().is_empty() {
        plugin.id.as_str()
    } else {
        plugin.name.as_str()
    };
    let subtitle = if plugin.version.trim().is_empty() {
        plugin.id.clone()
    } else {
        format!("{} · v{}", plugin.id, plugin.version)
    };
    let mut action = None;

    ui.column().fill().show(|ui| {
        ui.column().w_fill().px(24.0).py(18.0).gap(12.0).show(|ui| {
            let closed = header_top_bar(
                ui,
                p,
                icon_svg,
                (
                    title,
                    if needs_confirm { Status::Warn } else { Status::Idle },
                    if needs_confirm { "待确认权限" } else { "已停用" },
                    None,
                ),
                (&subtitle, true),
                &mut |ui| {
                    let txt = if needs_confirm { "待确认" } else { "已停用" };
                    if switch_with_label(ui, p, &plugin.id, txt, false, needs_confirm) == Some(true) {
                        action = Some(InactiveDetailAction::EnablePlugin {
                            id: plugin.id.clone(),
                            host: plugin.host,
                        });
                    }
                },
            );
            if closed {
                action = Some(InactiveDetailAction::Close);
            }
        });
        hairline_h(ui, p);
        scroll_column(ui).px(24.0).py(20.0).show(|ui| {
            empty_state_card(
                ui,
                p,
                IconName::Cpu,
                if needs_confirm { "该供应商等待权限确认" } else { "该供应商已停用" },
                if needs_confirm {
                    "确认组件权限后即可启用此模型供应商，并继续配置密钥与可用模型。"
                } else {
                    "已保存的 API 密钥与连接设置均已保留；开启右上角开关或点击下方按钮即可重新启用。"
                },
                |ui| {
                    if needs_confirm && let Some(sha) = plugin.sha256.clone() {
                        if ui.button("确认权限").primary().clicked() {
                            action = Some(InactiveDetailAction::ConfirmPlugin {
                                id: plugin.id.clone(),
                                host: plugin.host,
                                expected_sha256: sha,
                            });
                        }
                    } else if ui.button("启用供应商").primary().clicked() {
                        action = Some(InactiveDetailAction::EnablePlugin {
                            id: plugin.id.clone(),
                            host: plugin.host,
                        });
                    }
                },
            );
        });
    });
    action
}
