//! 创建 AI 调用密钥、创建管理密钥、新增/编辑访问范围规则三个右侧表单抽屉（CPUI Sheet）。

use cpui::{Scrollbar, Ui};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{NetworkZone, NewKeyRequest, ZoneProfile};

use super::split_csv;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{c, label, mono_text};

pub(super) const API_KEY_SHEET_KEY: &str = "settings-api-key-sheet";
pub(super) const ADMIN_KEY_SHEET_KEY: &str = "settings-admin-key-sheet";
pub(super) const ZONE_PROFILE_SHEET_KEY: &str = "settings-zone-profile-sheet";

#[derive(Debug, Default)]
pub(super) struct ApiKeyFormState {
    pub(super) label: String,
    pub(super) agent: String,
    pub(super) models: String,
    pub(super) allowed_envs: String,
    pub(super) selected_profile: Option<String>,
    pub(super) allow_local: bool,
    pub(super) allow_intranet: bool,
    pub(super) allow_external: bool,
    pub(super) error: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct AdminKeyFormState {
    pub(super) label: String,
    pub(super) error: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct ZoneProfileFormState {
    pub(super) editing_id: Option<String>,
    pub(super) id: String,
    pub(super) label: String,
    pub(super) allow_local: bool,
    pub(super) allow_intranet: bool,
    pub(super) allow_external: bool,
    pub(super) allowed_envs: String,
    pub(super) error: Option<String>,
}

/// 聚合于网关页 `local_mut` 中的三张密钥/访问规则表单抽屉状态。
#[derive(Debug, Default)]
pub(super) struct KeysZonesSheetsState {
    pub(super) api_key: ApiKeyFormState,
    pub(super) admin_key: AdminKeyFormState,
    pub(super) zone_profile: ZoneProfileFormState,
}

impl KeysZonesSheetsState {
    pub(super) fn open_api_key(&mut self, ui: &mut Ui<'_>) {
        self.api_key = ApiKeyFormState::default();
        ui.open_dialog(API_KEY_SHEET_KEY);
    }

    pub(super) fn open_admin_key(&mut self, ui: &mut Ui<'_>) {
        self.admin_key = AdminKeyFormState::default();
        ui.open_dialog(ADMIN_KEY_SHEET_KEY);
    }

    pub(super) fn open_zone_profile(&mut self, ui: &mut Ui<'_>, existing: Option<&ZoneProfile>) {
        self.zone_profile = match existing {
            Some(zp) => ZoneProfileFormState {
                editing_id: Some(zp.id.clone()),
                id: zp.id.clone(),
                label: zp.label.clone(),
                allow_local: zp.allowed_zones.contains(&NetworkZone::Local),
                allow_intranet: zp.allowed_zones.contains(&NetworkZone::Intranet),
                allow_external: zp.allowed_zones.contains(&NetworkZone::External),
                allowed_envs: zp.allowed_envs.join(", "),
                error: None,
            },
            None => ZoneProfileFormState::default(),
        };
        ui.open_dialog(ZONE_PROFILE_SHEET_KEY);
    }
}

pub(super) fn render_keys_zones_sheets(
    ui: &mut Ui<'_>,
    p: &Palette,
    sheets: &mut KeysZonesSheetsState,
    tx: Option<&UnboundedSender<Command>>,
    zone_profiles: &[ZoneProfile],
    agents: &[String],
) {
    render_api_key_sheet(ui, p, &mut sheets.api_key, tx, zone_profiles, agents);
    render_admin_key_sheet(ui, p, &mut sheets.admin_key, tx);
    render_zone_profile_sheet(ui, p, &mut sheets.zone_profile, tx);
}

fn render_api_key_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut ApiKeyFormState,
    tx: Option<&UnboundedSender<Command>>,
    zone_profiles: &[ZoneProfile],
    agents: &[String],
) {
    let mut close_now = false;
    let mut submit_req: Option<NewKeyRequest> = None;

    ui.sheet(API_KEY_SHEET_KEY)
        .title("创建 AI 调用密钥")
        .size(500.0)
        .children(|ui| {
            ui.scroll()
                .fill()
                .scrollbar(Scrollbar::Never)
                .children(|ui| {
                    ui.column().w_fill().gap(12.0).p(4.0).children(|ui| {
                        if let Some(err) = &state.error {
                            label(ui, type_scale::SUB, p.error, err);
                        }

                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "密钥备注（必填）");
                            ui.text_input(&mut state.label)
                                .placeholder("备注名称，如 cursor-work 或 my-script")
                                .autofocus()
                                .w_fill();
                        });

                        ui.column().w_fill().gap(6.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "绑定 AI 工具（选填）");
                            ui.text_input(&mut state.agent)
                                .placeholder("选填：绑定 AI 工具名称（如 claude / opencode）")
                                .w_fill();
                            if !agents.is_empty() {
                                ui.flow().w_fill().gap(6.0).children(|ui| {
                                    for ag in agents {
                                        if ui.button(ag).ghost().small().clicked() {
                                            state.agent = ag.clone();
                                        }
                                    }
                                });
                            }
                        });

                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "允许调用的模型（选填）",
                            );
                            ui.text_input(&mut state.models)
                                .placeholder("选填：限制可用模型，逗号分隔（留空为不限）")
                                .w_fill();
                        });

                        if !zone_profiles.is_empty() {
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_primary,
                                    "绑定访问范围规则（选填）",
                                );
                                ui.flow().w_fill().gap(6.0).children(|ui| {
                                    let none_active = state.selected_profile.is_none();
                                    let btn = ui.button("不限制").small();
                                    let clicked = if none_active {
                                        btn.primary().clicked()
                                    } else {
                                        btn.outline().clicked()
                                    };
                                    if clicked {
                                        state.selected_profile = None;
                                    }
                                    for zp in zone_profiles {
                                        let active = state.selected_profile.as_deref()
                                            == Some(zp.id.as_str());
                                        let title = if zp.label.trim().is_empty() {
                                            zp.id.as_str()
                                        } else {
                                            zp.label.as_str()
                                        };
                                        let btn = ui.button(title).small();
                                        let clicked = if active {
                                            btn.primary().clicked()
                                        } else {
                                            btn.outline().clicked()
                                        };
                                        if clicked {
                                            state.selected_profile = Some(zp.id.clone());
                                        }
                                    }
                                });
                            });
                        }

                        ui.column().w_fill().gap(6.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "允许访问的网络范围（均不勾选表示不限）",
                            );
                            ui.row().gap(14.0).items_center().children(|ui| {
                                ui.checkbox(&mut state.allow_local, "本机");
                                ui.checkbox(&mut state.allow_intranet, "局域网");
                                ui.checkbox(&mut state.allow_external, "公网");
                            });
                        });

                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "允许的环境备注（选填）",
                            );
                            ui.text_input(&mut state.allowed_envs)
                                .placeholder("选填：限制允许的环境备注，逗号分隔（如 公司, 家里）")
                                .w_fill();
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "创建后完整密钥仅展示一次，请及时复制保存。",
                            );
                        });
                    });
                });

            ui.row()
                .w_fill()
                .pt(8.0)
                .justify_end()
                .gap(8.0)
                .children(|ui| {
                    if ui.button("取消").ghost().clicked() {
                        close_now = true;
                    }
                    if ui.button("创建密钥").primary().clicked() {
                        let trimmed_label = state.label.trim().to_string();
                        if trimmed_label.is_empty() {
                            state.error = Some("请填写密钥备注名称".into());
                        } else {
                            let agent_raw = state.agent.trim().to_string();
                            let mut allowed_zones = Vec::new();
                            if state.allow_local {
                                allowed_zones.push(NetworkZone::Local);
                            }
                            if state.allow_intranet {
                                allowed_zones.push(NetworkZone::Intranet);
                            }
                            if state.allow_external {
                                allowed_zones.push(NetworkZone::External);
                            }
                            submit_req = Some(NewKeyRequest {
                                label: trimmed_label,
                                agent: (!agent_raw.is_empty()).then_some(agent_raw),
                                models: split_csv(&state.models),
                                allowed_zones,
                                allowed_envs: split_csv(&state.allowed_envs),
                                profile: state.selected_profile.clone(),
                            });
                            close_now = true;
                        }
                    }
                });
        });

    if let Some(req) = submit_req
        && let Some(sender) = tx
    {
        let _ = sender.send(Command::CreateApiKey(req));
    }
    if close_now {
        ui.close_dialog(API_KEY_SHEET_KEY);
    }
    if ui.dialog_dismissed(API_KEY_SHEET_KEY) {
        state.error = None;
    }
}

fn render_admin_key_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut AdminKeyFormState,
    tx: Option<&UnboundedSender<Command>>,
) {
    let mut close_now = false;
    let mut submit_label: Option<String> = None;

    ui.sheet(ADMIN_KEY_SHEET_KEY)
        .title("创建管理密钥")
        .size(440.0)
        .children(|ui| {
            ui.column().w_fill().gap(12.0).p(4.0).children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "管理密钥拥有完整配置权限，请仅用于受信任的桌面端或自动化脚本。",
                );
                if let Some(err) = &state.error {
                    label(ui, type_scale::SUB, p.error, err);
                }
                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "备注名称（必填）");
                    ui.text_input(&mut state.label)
                        .placeholder("管理密钥备注，如 remote-desktop 或 automation")
                        .autofocus()
                        .w_fill();
                });
            });

            ui.spacer();

            ui.row()
                .w_fill()
                .pt(8.0)
                .justify_end()
                .gap(8.0)
                .children(|ui| {
                    if ui.button("取消").ghost().clicked() {
                        close_now = true;
                    }
                    if ui.button("创建管理密钥").primary().clicked() {
                        let trimmed = state.label.trim().to_string();
                        if trimmed.is_empty() {
                            state.error = Some("请填写管理密钥备注名称".into());
                        } else {
                            submit_label = Some(trimmed);
                            close_now = true;
                        }
                    }
                });
        });

    if let Some(label_val) = submit_label
        && let Some(sender) = tx
    {
        let _ = sender.send(Command::CreateAdminKey { label: label_val });
    }
    if close_now {
        ui.close_dialog(ADMIN_KEY_SHEET_KEY);
    }
    if ui.dialog_dismissed(ADMIN_KEY_SHEET_KEY) {
        state.error = None;
    }
}

fn render_zone_profile_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut ZoneProfileFormState,
    tx: Option<&UnboundedSender<Command>>,
) {
    let is_edit = state.editing_id.is_some();
    let title = if is_edit {
        "编辑访问范围规则"
    } else {
        "新增访问范围规则"
    };
    let mut close_now = false;
    let mut submit_profile: Option<(bool, ZoneProfile)> = None;

    ui.sheet(ZONE_PROFILE_SHEET_KEY)
        .title(title)
        .size(460.0)
        .children(|ui| {
            ui.scroll()
                .fill()
                .scrollbar(Scrollbar::Never)
                .children(|ui| {
                    ui.column().w_fill().gap(12.0).p(4.0).children(|ui| {
                        if let Some(err) = &state.error {
                            label(ui, type_scale::SUB, p.error, err);
                        }

                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "规则标识");
                            if let Some(eid) = &state.editing_id {
                                ui.row()
                                    .w_fill()
                                    .px(10.0)
                                    .py(7.0)
                                    .rounded(6.0)
                                    .bg(c(p.surface_container_high))
                                    .children(|ui| {
                                        mono_text(ui, p.text_secondary, eid);
                                    });
                            } else {
                                ui.text_input(&mut state.id)
                                    .placeholder("规则标识，如 corp-lan-only")
                                    .autofocus()
                                    .w_fill();
                            }
                        });

                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "显示名称");
                            let mut input = ui
                                .text_input(&mut state.label)
                                .placeholder("显示名称，如 公司项目 · 仅局域网")
                                .w_fill();
                            if is_edit {
                                input = input.autofocus();
                            }
                            drop(input);
                        });

                        ui.column().w_fill().gap(6.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "允许访问的网络范围（均不勾选表示不限）",
                            );
                            ui.row().gap(14.0).items_center().children(|ui| {
                                ui.checkbox(&mut state.allow_local, "本机");
                                ui.checkbox(&mut state.allow_intranet, "局域网");
                                ui.checkbox(&mut state.allow_external, "公网");
                            });
                        });

                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "允许的环境备注（选填）",
                            );
                            ui.text_input(&mut state.allowed_envs)
                                .placeholder("选填：逗号分隔的环境备注，如 公司")
                                .w_fill();
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "保存后，所有绑定该规则的 AI 调用密钥将立即按新范围生效。",
                            );
                        });
                    });
                });

            ui.row()
                .w_fill()
                .pt(8.0)
                .justify_end()
                .gap(8.0)
                .children(|ui| {
                    if ui.button("取消").ghost().clicked() {
                        close_now = true;
                    }
                    if ui
                        .button(if is_edit {
                            "保存规则"
                        } else {
                            "创建规则"
                        })
                        .primary()
                        .clicked()
                    {
                        let id = state
                            .editing_id
                            .clone()
                            .unwrap_or_else(|| state.id.trim().to_string());
                        let valid_id = !id.is_empty()
                            && id.chars().all(|ch| {
                                ch.is_ascii_lowercase()
                                    || ch.is_ascii_digit()
                                    || ch == '-'
                                    || ch == '_'
                            });
                        if !valid_id {
                            state.error = Some("规则标识必填，且仅限小写字母、数字、- 与 _".into());
                        } else {
                            let mut allowed_zones = Vec::new();
                            if state.allow_local {
                                allowed_zones.push(NetworkZone::Local);
                            }
                            if state.allow_intranet {
                                allowed_zones.push(NetworkZone::Intranet);
                            }
                            if state.allow_external {
                                allowed_zones.push(NetworkZone::External);
                            }
                            let profile = ZoneProfile {
                                id,
                                label: state.label.trim().to_string(),
                                allowed_zones,
                                allowed_envs: split_csv(&state.allowed_envs),
                            };
                            submit_profile = Some((is_edit, profile));
                            close_now = true;
                        }
                    }
                });
        });

    if let Some((editing, profile)) = submit_profile
        && let Some(sender) = tx
    {
        let cmd = if editing {
            Command::UpdateZoneProfile(profile)
        } else {
            Command::AddZoneProfile(profile)
        };
        let _ = sender.send(cmd);
    }
    if close_now {
        ui.close_dialog(ZONE_PROFILE_SHEET_KEY);
    }
    if ui.dialog_dismissed(ZONE_PROFILE_SHEET_KEY) {
        state.error = None;
    }
}
