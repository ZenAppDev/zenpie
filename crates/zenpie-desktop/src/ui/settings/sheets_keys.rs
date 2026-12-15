//! 创建 AI 调用密钥、创建管理密钥、新增/编辑访问范围规则三个右侧 `520px` 页内浮动抽屉。

use cpui::{Key, Ui};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{NetworkZone, NewKeyRequest, ZoneProfile};

use super::split_csv;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    c, drawer_header_bar, floating_page_drawer, hairline_h, label, mono_text, scroll_column,
};
use crate::ui::motion::motion_for;

#[derive(Debug, Default)]
pub(super) struct ApiKeyFormState {
    pub(super) open: bool,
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
    pub(super) open: bool,
    pub(super) label: String,
    pub(super) error: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct ZoneProfileFormState {
    pub(super) open: bool,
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
    pub(super) fn has_open_sheet(&self) -> bool {
        self.api_key.open || self.admin_key.open || self.zone_profile.open
    }
}

struct KeyScopeFields<'a> {
    allow_local: &'a mut bool,
    allow_intranet: &'a mut bool,
    allow_external: &'a mut bool,
    allowed_envs: &'a mut String,
    env_placeholder: &'a str,
    env_hint: &'a str,
}

fn render_key_scope_fields(ui: &mut Ui<'_>, p: &Palette, fields: KeyScopeFields<'_>) {
    ui.column().w_fill().gap(6.0).children(|ui| {
        label(
            ui,
            type_scale::SUB,
            p.text_primary,
            "允许访问的网络范围（均不勾选表示不限）",
        );
        ui.row()
            .flex_wrap()
            .gap(14.0)
            .items_center()
            .children(|ui| {
                ui.checkbox(fields.allow_local, "本机");
                ui.checkbox(fields.allow_intranet, "局域网");
                ui.checkbox(fields.allow_external, "公网");
            });
    });

    ui.column().w_fill().gap(4.0).children(|ui| {
        label(
            ui,
            type_scale::SUB,
            p.text_primary,
            "允许的环境备注（选填）",
        );
        ui.text_input(fields.allowed_envs)
            .placeholder(fields.env_placeholder)
            .w_fill();
        label(ui, type_scale::CAPTION, p.text_secondary, fields.env_hint);
    });
}

impl KeysZonesSheetsState {
    pub(super) fn close_all(&mut self) {
        self.api_key.open = false;
        self.admin_key.open = false;
        self.zone_profile.open = false;
    }

    pub(super) fn open_api_key(&mut self, _ui: &mut Ui<'_>) {
        self.close_all();
        self.api_key = ApiKeyFormState {
            open: true,
            ..Default::default()
        };
    }

    pub(super) fn open_admin_key(&mut self, _ui: &mut Ui<'_>) {
        self.close_all();
        self.admin_key = AdminKeyFormState {
            open: true,
            ..Default::default()
        };
    }

    pub(super) fn open_zone_profile(&mut self, _ui: &mut Ui<'_>, existing: Option<&ZoneProfile>) {
        self.close_all();
        self.zone_profile = match existing {
            Some(zp) => ZoneProfileFormState {
                open: true,
                editing_id: Some(zp.id.clone()),
                id: zp.id.clone(),
                label: zp.label.clone(),
                allow_local: zp.allowed_zones.contains(&NetworkZone::Local),
                allow_intranet: zp.allowed_zones.contains(&NetworkZone::Intranet),
                allow_external: zp.allowed_zones.contains(&NetworkZone::External),
                allowed_envs: zp.allowed_envs.join(", "),
                error: None,
            },
            None => ZoneProfileFormState {
                open: true,
                ..Default::default()
            },
        };
    }
}

pub(super) struct KeysZonesRenderCtx<'a> {
    pub(super) tx: Option<&'a UnboundedSender<Command>>,
    pub(super) zone_profiles: &'a [ZoneProfile],
    pub(super) agents: &'a [String],
    pub(super) reduce_motion: bool,
    pub(super) allow_escape: bool,
}

pub(super) fn render_keys_zones_sheets(
    ui: &mut Ui<'_>,
    p: &Palette,
    sheets: &mut KeysZonesSheetsState,
    ctx: KeysZonesRenderCtx<'_>,
) {
    render_api_key_sheet(ui, p, &mut sheets.api_key, &ctx);
    render_admin_key_sheet(ui, p, &mut sheets.admin_key, &ctx);
    render_zone_profile_sheet(ui, p, &mut sheets.zone_profile, &ctx);
}

fn render_api_key_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut ApiKeyFormState,
    ctx: &KeysZonesRenderCtx<'_>,
) {
    let progress = ui.animate_with(
        "settings-api-key-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(ctx.reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return;
    }

    let zone_profiles = ctx.zone_profiles;
    let agents = ctx.agents;
    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut submit_req: Option<NewKeyRequest> = None;

    let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, "创建 AI 调用密钥", None).clicked() {
            close_now = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(12.0)
            .children(|ui| {
                if let Some(err) = &state.error {
                    label(ui, type_scale::SUB, p.error, err).w_fill();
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
                                if ui.button(ag).ghost().clicked() {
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
                            let btn = ui.button("不限制");
                            let clicked = if none_active {
                                btn.primary().clicked()
                            } else {
                                btn.outline().clicked()
                            };
                            if clicked {
                                state.selected_profile = None;
                            }
                            for zp in zone_profiles {
                                let active =
                                    state.selected_profile.as_deref() == Some(zp.id.as_str());
                                let title = if zp.label.trim().is_empty() {
                                    zp.id.as_str()
                                } else {
                                    zp.label.as_str()
                                };
                                let btn = ui.button(title);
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

                render_key_scope_fields(
                    ui,
                    p,
                    KeyScopeFields {
                        allow_local: &mut state.allow_local,
                        allow_intranet: &mut state.allow_intranet,
                        allow_external: &mut state.allow_external,
                        allowed_envs: &mut state.allowed_envs,
                        env_placeholder: "选填：限制允许的环境备注，逗号分隔（如 公司, 家里）",
                        env_hint: "创建后完整密钥仅展示一次，请及时复制保存。",
                    },
                );
            });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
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

    if drawer.outside_clicked || (ctx.allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }
    if let Some(req) = submit_req
        && let Some(sender) = ctx.tx
    {
        let _ = sender.send(Command::CreateApiKey(req));
    }
    if close_now {
        state.open = false;
        state.error = None;
    }
}

fn render_admin_key_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut AdminKeyFormState,
    ctx: &KeysZonesRenderCtx<'_>,
) {
    let progress = ui.animate_with(
        "settings-admin-key-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(ctx.reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return;
    }

    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut submit_label: Option<String> = None;

    let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, "创建管理密钥", None).clicked() {
            close_now = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(12.0)
            .children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "管理密钥拥有完整配置权限，请仅用于受信任的桌面端或自动化脚本。",
                );
                if let Some(err) = &state.error {
                    label(ui, type_scale::SUB, p.error, err).w_fill();
                }
                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "备注名称（必填）");
                    ui.text_input(&mut state.label)
                        .placeholder("管理密钥备注，如 remote-desktop 或 automation")
                        .autofocus()
                        .w_fill();
                });
            });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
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

    if drawer.outside_clicked || (ctx.allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }
    if let Some(label_val) = submit_label
        && let Some(sender) = ctx.tx
    {
        let _ = sender.send(Command::CreateAdminKey { label: label_val });
    }
    if close_now {
        state.open = false;
        state.error = None;
    }
}

fn render_zone_profile_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut ZoneProfileFormState,
    ctx: &KeysZonesRenderCtx<'_>,
) {
    let progress = ui.animate_with(
        "settings-zone-profile-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(ctx.reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return;
    }

    let is_edit = state.editing_id.is_some();
    let title = if is_edit {
        "编辑访问范围规则"
    } else {
        "新增访问范围规则"
    };
    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut submit_profile: Option<(bool, ZoneProfile)> = None;

    let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, title, None).clicked() {
            close_now = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(12.0)
            .children(|ui| {
                if let Some(err) = &state.error {
                    label(ui, type_scale::SUB, p.error, err).w_fill();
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

                render_key_scope_fields(
                    ui,
                    p,
                    KeyScopeFields {
                        allow_local: &mut state.allow_local,
                        allow_intranet: &mut state.allow_intranet,
                        allow_external: &mut state.allow_external,
                        allowed_envs: &mut state.allowed_envs,
                        env_placeholder: "选填：逗号分隔的环境备注，如 公司",
                        env_hint: "保存后，所有绑定该规则的 AI 调用密钥将立即按新范围生效。",
                    },
                );
            });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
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
                            ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_'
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

    if drawer.outside_clicked || (ctx.allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }
    if let Some((editing, profile)) = submit_profile
        && let Some(sender) = ctx.tx
    {
        let cmd = if editing {
            Command::UpdateZoneProfile(profile)
        } else {
            Command::AddZoneProfile(profile)
        };
        let _ = sender.send(cmd);
    }
    if close_now {
        state.open = false;
        state.error = None;
    }
}
