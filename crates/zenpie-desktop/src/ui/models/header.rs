//! Shared right-pane header for `模型供应商`:
//! - Provider badge, title, status pill, quiet protocol summary subtitle, and top-right actions
//! - Unified multi-plan / region selector shared across all 3 tabs
//! - Underline-style 3-tab navigation bar (`密钥与接入 | 可用模型 | 连接设置与诊断`)

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{PeerHealth, PeerInfo};

use super::ProviderDetailTab;
use super::catalog::ProviderBrandGroup;
use super::plugin_tab::SETTINGS_CONTENT_MAX_W;
use crate::federation::zone_label;
use crate::hub::ProviderStdInstance;
use crate::pages::Status;
use crate::plugins::{InstalledPluginRow, PluginHost};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, empty_state_card, hairline_h, label, mono_text, pointer_on_hover, scroll_column,
    state_layer_hover, status_color, status_pill, subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::format_protocols_line;
use crate::ui::svg_icon::plugin_icon_badge;

#[cfg(test)]
std::thread_local! {
    pub(super) static LAST_PROVIDER_TOGGLE_RECT: std::cell::RefCell<Option<cpui::Rect>> = const { std::cell::RefCell::new(None) };
}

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
}

pub(super) struct ProviderHeaderParams<'a> {
    pub(super) group: &'a ProviderBrandGroup,
    pub(super) icon_svg: Option<&'a str>,
    pub(super) active_provider_id: &'a str,
    pub(super) active_tab: ProviderDetailTab,
    pub(super) pending_delete_std: Option<&'a str>,
    pub(super) plugin_toggle: Option<ProviderPluginToggle>,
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
                .items_center()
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
                    } else if let Some(toggle) = &params.plugin_toggle {
                        ui.row().items_center().gap(8.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                if toggle.enabled {
                                    p.text_secondary
                                } else {
                                    p.text_tertiary
                                },
                                if toggle.enabled {
                                    "已启用"
                                } else {
                                    "已停用"
                                },
                            );
                            let mut enabled = toggle.enabled;
                            ui.key(
                                ("provider-enabled-switch", toggle.plugin_id.as_str()),
                                |ui| {
                                    let resp = ui
                                        .switch(&mut enabled, "")
                                        .disabled(toggle.disabled)
                                        .response();
                                    #[cfg(test)]
                                    LAST_PROVIDER_TOGGLE_RECT
                                        .with(|slot| *slot.borrow_mut() = Some(resp.rect()));
                                    if resp.changed() {
                                        action = Some(HeaderAction::SetPluginEnabled {
                                            id: toggle.plugin_id.clone(),
                                            host: toggle.host,
                                            enabled,
                                        });
                                    }
                                },
                            );
                        });
                    }
                });

            // Row 2 (multi-variant brands only): Unified plan/region selector shared by all 3 tabs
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
    let mut action: Option<InactiveDetailAction> = None;

    ui.column().fill().children(|ui| {
        ui.column()
            .w_fill()
            .px(24.0)
            .py(18.0)
            .gap(12.0)
            .children(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(12.0)
                    .children(|ui| {
                        ui.row().min_w(0.0).items_center().gap(12.0).children(|ui| {
                            plugin_icon_badge(ui, p, icon_svg, IconName::Cpu, 38.0, 22.0);
                            ui.column().min_w(0.0).gap(3.0).children(|ui| {
                                ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                                    label(ui, type_scale::H1, p.text_primary, title);
                                    status_pill(
                                        ui,
                                        p,
                                        if needs_confirm {
                                            Status::Warn
                                        } else {
                                            Status::Idle
                                        },
                                        if needs_confirm {
                                            "待确认权限"
                                        } else {
                                            "已停用"
                                        },
                                    );
                                });
                                label(ui, type_scale::CAPTION, p.text_secondary, &subtitle).mono();
                            });
                        });

                        ui.row().items_center().gap(8.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_tertiary,
                                if needs_confirm {
                                    "待确认"
                                } else {
                                    "已停用"
                                },
                            );
                            let mut enabled = false;
                            ui.key(("provider-enabled-switch", plugin.id.as_str()), |ui| {
                                let resp = ui
                                    .switch(&mut enabled, "")
                                    .disabled(needs_confirm)
                                    .response();
                                #[cfg(test)]
                                LAST_PROVIDER_TOGGLE_RECT
                                    .with(|slot| *slot.borrow_mut() = Some(resp.rect()));
                                if resp.changed() && enabled {
                                    action = Some(InactiveDetailAction::EnablePlugin {
                                        id: plugin.id.clone(),
                                        host: plugin.host,
                                    });
                                }
                            });
                        });
                    });
            });

        hairline_h(ui, p);

        scroll_column(ui).px(24.0).py(20.0).children(|ui| {
            ui.column()
                .w_fill()
                .max_w(SETTINGS_CONTENT_MAX_W)
                .children(|ui| {
                    empty_state_card(
                        ui,
                        p,
                        IconName::Cpu,
                        if needs_confirm {
                            "该供应商等待权限确认"
                        } else {
                            "该供应商已停用"
                        },
                        if needs_confirm {
                            "确认组件权限后即可启用此模型供应商，并继续配置密钥与可用模型。"
                        } else {
                            "已保存的 API 密钥与连接设置均已保留；开启右上角开关或点击下方按钮即可重新启用。"
                        },
                        |ui| {
                            if needs_confirm
                                && let Some(expected_sha256) = plugin.sha256.clone()
                            {
                                if ui.button("确认权限").primary().clicked() {
                                    action = Some(InactiveDetailAction::ConfirmPlugin {
                                        id: plugin.id.clone(),
                                        host: plugin.host,
                                        expected_sha256,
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
    });

    action
}

pub(super) fn render_remote_peer_detail(ui: &mut Ui<'_>, p: &Palette, peer: &PeerInfo) -> bool {
    let st = match peer.health {
        PeerHealth::Online => Status::Ok,
        PeerHealth::Degraded => Status::Warn,
        PeerHealth::Unreachable | _ => Status::Error,
    };
    let health_label = match peer.health {
        PeerHealth::Online => "在线可用",
        PeerHealth::Degraded => "响应缓慢",
        PeerHealth::Unreachable | _ => "无法连接",
    };
    let status_fg = status_color(p, st);
    let mut probe_clicked = false;

    scroll_column(ui).p(24.0).gap(16.0).children(|ui| {
        ui.row()
            .w_fill()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children(|ui| {
                ui.row().items_center().gap(10.0).children(|ui| {
                    dot(ui, p, st);
                    label(ui, type_scale::H1, p.text_primary, &peer.name);
                    status_pill(ui, p, st, health_label);
                    label(ui, type_scale::SUB, status_fg, &peer.id);
                });
                if ui
                    .button("测试连接")
                    .icon(IconName::Refresh)
                    .outline()
                    .clicked()
                {
                    probe_clicked = true;
                }
            });

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            ui.row().w_fill().justify_between().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "远程服务器地址");
                mono_text(ui, p.text_primary, &peer.inference_url);
            });
            ui.row().w_fill().justify_between().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "网络位置");
                label(ui, type_scale::BODY, p.text_primary, zone_label(peer.zone))
                    .font_weight(weight(500));
            });
            ui.row().w_fill().justify_between().children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "远程可用模型数");
                label(
                    ui,
                    type_scale::BODY,
                    p.text_primary,
                    format!("{} 个模型", peer.model_count),
                )
                .font_weight(weight(500));
            });
        });
    });

    probe_clicked
}

#[cfg(test)]
mod tests {
    use cpui::{Context, Offscreen, Theme};
    use serde_json::json;
    use zenpie_api::ProviderCapabilityInfo;

    use super::LAST_PROVIDER_TOGGLE_RECT;
    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
    use crate::session::Command;
    use crate::shell::PageId;
    use crate::tokens::ThemeMode;
    use crate::ui::ShellView;
    use crate::ui::state::LiveMatrix;

    fn click_rect(ctx: &mut Context, off: &mut Offscreen, shell: &mut ShellView, r: cpui::Rect) {
        let (cx, cy) = (r.x + r.w * 0.5, r.y + r.h * 0.5);
        ctx.input.pointer = Some((cx, cy));
        ctx.input.pressed = true;
        ctx.input.down = true;
        ctx.frame(off, shell);
        ctx.input.pressed = false;
        ctx.input.down = false;
        ctx.input.released = true;
        ctx.frame(off, shell);
        ctx.input.released = false;
    }

    #[core::prelude::v1::test]
    fn provider_detail_header_switch_disables_and_reenables_provider_plugin() {
        let (mut live, mut rx) = LiveMatrix::new_for_test();
        live.provider_capabilities = vec![ProviderCapabilityInfo {
            plugin_id: "provider-openai".into(),
            plugin_name: "OpenAI".into(),
            provider_id: "openai-main".into(),
            name: "OpenAI Official".into(),
            auth: vec!["api_key".into()],
            protocols: vec!["openai_chat".into()],
            ..ProviderCapabilityInfo::default()
        }];
        live.local_plugins = Some(LocalPluginsSnapshot {
            installed: vec![InstalledPluginRow {
                id: "provider-openai".into(),
                name: "OpenAI".into(),
                version: "1.0.0".into(),
                kind: "wasm".into(),
                slots: vec!["provider".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: None,
                update: None,
                can_rollback: false,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: json!({}),
            }],
            ..LocalPluginsSnapshot::default()
        });

        let mut shell = ShellView::new(PageId::Providers, ThemeMode::Light, true);
        shell.live = Some(live);
        shell.models_ui.selected_group = Some("provider-openai".into());

        let mut off = Offscreen::new(1280.0, 820.0, 1.0).expect("offscreen");
        let mut ctx = Context::new(Theme::light());
        LAST_PROVIDER_TOGGLE_RECT.with(|slot| *slot.borrow_mut() = None);
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);

        // 1. Toggle active provider OFF via header switch
        let rect = LAST_PROVIDER_TOGGLE_RECT
            .with(|slot| *slot.borrow())
            .expect("provider enable/disable switch rect in detail header");
        click_rect(&mut ctx, &mut off, &mut shell, rect);

        let disabled_cmd = std::iter::from_fn(|| rx.try_recv().ok()).any(|c| {
            matches!(
                c,
                Command::SetPluginEnabled {
                    ref id,
                    host: PluginHost::Gateway,
                    enabled: false,
                } if id == "provider-openai"
            )
        });
        assert!(
            disabled_cmd,
            "clicking provider header switch must emit SetPluginEnabled(enabled: false)"
        );
        assert_eq!(
            shell.models_ui.selected_group.as_deref(),
            Some("inactive::provider-openai")
        );
        assert!(shell.models_ui.inactive_folded_open);

        // 2. Simulate backend refresh after disabling: detail stays on disabled OpenAI view
        if let Some(live) = shell.live.as_mut() {
            live.provider_capabilities.clear();
            if let Some(lp) = live.local_plugins.as_mut() {
                lp.installed[0].enabled = false;
                lp.installed[0].active = false;
                lp.installed[0].state_label = "已停用".into();
            }
        }
        LAST_PROVIDER_TOGGLE_RECT.with(|slot| *slot.borrow_mut() = None);
        ctx.frame(&mut off, &mut shell);
        ctx.frame(&mut off, &mut shell);
        assert!(
            ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("启用供应商")),
            "inactive provider detail must render 启用供应商 CTA"
        );
        assert!(
            !ctx.accessibility()
                .nodes
                .iter()
                .any(|(_, n)| n.label() == Some("启用")),
            "inactive provider list in left rail must not render redundant 启用 button"
        );

        // 3. Toggle disabled provider back ON via header switch (must stay pixel-aligned)
        let off_rect = LAST_PROVIDER_TOGGLE_RECT
            .with(|slot| *slot.borrow())
            .expect("disabled provider switch rect in detail header");
        assert!(
            (rect.y - off_rect.y).abs() <= 0.5 && (rect.x - off_rect.x).abs() <= 0.5,
            "enabled and disabled provider header switches must stay aligned: on={rect:?}, off={off_rect:?}"
        );
        click_rect(&mut ctx, &mut off, &mut shell, off_rect);

        let enabled_cmd = std::iter::from_fn(|| rx.try_recv().ok()).any(|c| {
            matches!(
                c,
                Command::SetPluginEnabled {
                    ref id,
                    host: PluginHost::Gateway,
                    enabled: true,
                } if id == "provider-openai"
            )
        });
        assert!(
            enabled_cmd,
            "toggling disabled provider switch must emit SetPluginEnabled(enabled: true)"
        );
        assert_eq!(
            shell.models_ui.selected_group.as_deref(),
            Some("provider-openai")
        );
    }
}
