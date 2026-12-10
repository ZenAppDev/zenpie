use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputState};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{NetworkZone, NewKeyRequest, ZoneProfile};

use super::split_csv;
use crate::session::Command;
use crate::ui::*;

struct ApiKeyCreateSheet {
    tx: UnboundedSender<Command>,
    zone_profiles: Vec<ZoneProfile>,
    agents: Vec<String>,
    label: Entity<InputState>,
    agent: Entity<InputState>,
    models: Entity<InputState>,
    allowed_envs: Entity<InputState>,
    selected_profile: Option<String>,
    allow_local: bool,
    allow_intranet: bool,
    allow_external: bool,
    error: Option<String>,
}

pub(super) fn open_api_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    zone_profiles: Vec<ZoneProfile>,
    agents: Vec<String>,
) {
    let label = cx
        .new(|cx| InputState::new(window, cx).placeholder("备注名称，如 cursor-work 或 my-script"));
    let agent = cx.new(|cx| {
        InputState::new(window, cx).placeholder("选填：绑定 AI 工具名称（如 claude / opencode）")
    });
    let models = cx.new(|cx| {
        InputState::new(window, cx).placeholder("选填：限制可用模型，逗号分隔（留空为不限）")
    });
    let allowed_envs = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("选填：限制允许的环境备注，逗号分隔（如 公司, 家里）")
    });
    let focus_target = label.clone();
    let view = cx.new(|_| ApiKeyCreateSheet {
        tx,
        zone_profiles,
        agents,
        label,
        agent,
        models,
        allowed_envs,
        selected_profile: None,
        allow_local: false,
        allow_intranet: false,
        allow_external: false,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(true)
            .title("创建 AI 调用密钥")
            .child(view.clone())
    });
}

impl Render for ApiKeyCreateSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let profiles = self.zone_profiles.clone();
        let agents = self.agents.clone();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("密钥备注（必填）"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("绑定 AI 工具（选填）"))
                    .child(Input::new(&self.agent))
                    .when(!agents.is_empty(), |d| {
                        d.child(div().flex().flex_wrap().gap(px(6.)).children(
                            agents.into_iter().map(|ag| {
                                let ag_click = ag.clone();
                                Button::new(SharedString::from(format!("apikey-ag-{ag}")))
                                    .label(ag)
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.agent.update(cx, |s, cx| {
                                            s.set_value(ag_click.clone(), window, cx);
                                        });
                                        cx.notify();
                                    }))
                            }),
                        ))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许调用的模型（选填）"),
                    )
                    .child(Input::new(&self.models)),
            )
            .when(!profiles.is_empty(), |d| {
                d.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(
                            div()
                                .text_sm()
                                .text_color(fg)
                                .child("绑定访问范围规则（选填）"),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_wrap()
                                .gap(px(6.))
                                .child(
                                    Button::new("apikey-zp-none")
                                        .label("不限制")
                                        .compact()
                                        .when(self.selected_profile.is_none(), |b| b.primary())
                                        .when(self.selected_profile.is_some(), |b| b.outline())
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.selected_profile = None;
                                            cx.notify();
                                        })),
                                )
                                .children(profiles.into_iter().map(|zp| {
                                    let active =
                                        self.selected_profile.as_deref() == Some(zp.id.as_str());
                                    let id = zp.id.clone();
                                    let title = if zp.label.trim().is_empty() {
                                        zp.id.clone()
                                    } else {
                                        zp.label.clone()
                                    };
                                    Button::new(SharedString::from(format!("apikey-zp-{id}")))
                                        .label(title)
                                        .compact()
                                        .when(active, |b| b.primary())
                                        .when(!active, |b| b.outline())
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.selected_profile = Some(id.clone());
                                            cx.notify();
                                        }))
                                })),
                        ),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的网络范围（均不勾选表示不限）"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(
                                Checkbox::new("apikey-z-local")
                                    .label("本机")
                                    .checked(self.allow_local)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_local = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("apikey-z-intranet")
                                    .label("局域网")
                                    .checked(self.allow_intranet)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_intranet = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("apikey-z-external")
                                    .label("公网")
                                    .checked(self.allow_external)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_external = *v;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许的环境备注（选填）"),
                    )
                    .child(Input::new(&self.allowed_envs))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("创建后完整密钥仅展示一次，请及时复制保存。"),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("apikey-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("apikey-create")
                            .label("创建密钥")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let label = this.label.read(cx).value().trim().to_string();
                                if label.is_empty() {
                                    this.error = Some("请填写密钥备注名称".into());
                                    cx.notify();
                                    return;
                                }
                                let agent_raw = this.agent.read(cx).value().trim().to_string();
                                let mut allowed_zones = Vec::new();
                                if this.allow_local {
                                    allowed_zones.push(NetworkZone::Local);
                                }
                                if this.allow_intranet {
                                    allowed_zones.push(NetworkZone::Intranet);
                                }
                                if this.allow_external {
                                    allowed_zones.push(NetworkZone::External);
                                }
                                let req = NewKeyRequest {
                                    label,
                                    agent: (!agent_raw.is_empty()).then_some(agent_raw),
                                    models: split_csv(&this.models.read(cx).value()),
                                    allowed_zones,
                                    allowed_envs: split_csv(&this.allowed_envs.read(cx).value()),
                                    profile: this.selected_profile.clone(),
                                };
                                let _ = this.tx.send(Command::CreateApiKey(req));
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}

struct AdminKeyCreateSheet {
    tx: UnboundedSender<Command>,
    label: Entity<InputState>,
    error: Option<String>,
}

pub(super) fn open_admin_key_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
) {
    let label = cx.new(|cx| {
        InputState::new(window, cx).placeholder("管理密钥备注，如 remote-desktop 或 automation")
    });
    let focus_target = label.clone();
    let view = cx.new(|_| AdminKeyCreateSheet {
        tx,
        label,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(440.))
            .overlay_closable(true)
            .title("创建管理密钥")
            .child(view.clone())
    });
}

impl Render for AdminKeyCreateSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("管理密钥拥有完整配置权限，请仅用于受信任的桌面端或自动化脚本。"),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("备注名称（必填）"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("adminkey-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("adminkey-create")
                            .label("创建管理密钥")
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let label = this.label.read(cx).value().trim().to_string();
                                if label.is_empty() {
                                    this.error = Some("请填写管理密钥备注名称".into());
                                    cx.notify();
                                    return;
                                }
                                let _ = this.tx.send(Command::CreateAdminKey { label });
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}

struct ZoneProfileFormSheet {
    tx: UnboundedSender<Command>,
    editing_id: Option<String>,
    id: Entity<InputState>,
    label: Entity<InputState>,
    allow_local: bool,
    allow_intranet: bool,
    allow_external: bool,
    allowed_envs: Entity<InputState>,
    error: Option<String>,
}

pub(super) fn open_zone_profile_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    existing: Option<ZoneProfile>,
) {
    let editing_id = existing.as_ref().map(|p| p.id.clone());
    let id = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.id.clone()))
            .placeholder("规则标识，如 corp-lan-only")
    });
    let label = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.label.clone()))
            .placeholder("显示名称，如 公司项目 · 仅局域网")
    });
    let allowed_envs = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .map_or(String::new(), |p| p.allowed_envs.join(", ")),
            )
            .placeholder("选填：逗号分隔的环境备注，如 公司")
    });
    let allow_local = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::Local));
    let allow_intranet = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::Intranet));
    let allow_external = existing
        .as_ref()
        .is_some_and(|p| p.allowed_zones.contains(&NetworkZone::External));
    let title = if editing_id.is_some() {
        "编辑访问范围规则"
    } else {
        "新增访问范围规则"
    };
    let focus_target = if editing_id.is_some() {
        label.clone()
    } else {
        id.clone()
    };
    let view = cx.new(|_| ZoneProfileFormSheet {
        tx,
        editing_id,
        id,
        label,
        allow_local,
        allow_intranet,
        allow_external,
        allowed_envs,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(460.))
            .overlay_closable(true)
            .title(title)
            .child(view.clone())
    });
}

impl Render for ZoneProfileFormSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let is_edit = self.editing_id.is_some();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("规则标识"))
                    .child(if let Some(eid) = &self.editing_id {
                        div()
                            .px(px(10.))
                            .py(px(7.))
                            .rounded(px(6.))
                            .bg(cx.theme().muted)
                            .text_sm()
                            .text_color(muted)
                            .child(eid.clone())
                            .into_any_element()
                    } else {
                        Input::new(&self.id).into_any_element()
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("显示名称"))
                    .child(Input::new(&self.label)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许访问的网络范围（均不勾选表示不限）"),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(14.))
                            .child(
                                Checkbox::new("zp-local")
                                    .label("本机")
                                    .checked(self.allow_local)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_local = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("zp-intranet")
                                    .label("局域网")
                                    .checked(self.allow_intranet)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_intranet = *v;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("zp-external")
                                    .label("公网")
                                    .checked(self.allow_external)
                                    .on_click(cx.listener(|this, v: &bool, _, cx| {
                                        this.allow_external = *v;
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("允许的环境备注（选填）"),
                    )
                    .child(Input::new(&self.allowed_envs))
                    .child(
                        div()
                            .text_xs()
                            .text_color(muted)
                            .child("保存后，所有绑定该规则的 AI 调用密钥将立即按新范围生效。"),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("zp-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("zp-save")
                            .label(if is_edit {
                                "保存规则"
                            } else {
                                "创建规则"
                            })
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                let id = this
                                    .editing_id
                                    .clone()
                                    .unwrap_or_else(|| this.id.read(cx).value().trim().to_string());
                                if id.is_empty()
                                    || !id.chars().all(|ch| {
                                        ch.is_ascii_lowercase()
                                            || ch.is_ascii_digit()
                                            || ch == '-'
                                            || ch == '_'
                                    })
                                {
                                    this.error =
                                        Some("规则标识必填，且仅限小写字母、数字、- 与 _".into());
                                    cx.notify();
                                    return;
                                }
                                let label = this.label.read(cx).value().trim().to_string();
                                let mut allowed_zones = Vec::new();
                                if this.allow_local {
                                    allowed_zones.push(NetworkZone::Local);
                                }
                                if this.allow_intranet {
                                    allowed_zones.push(NetworkZone::Intranet);
                                }
                                if this.allow_external {
                                    allowed_zones.push(NetworkZone::External);
                                }
                                let profile = ZoneProfile {
                                    id,
                                    label,
                                    allowed_zones,
                                    allowed_envs: split_csv(&this.allowed_envs.read(cx).value()),
                                };
                                if this.editing_id.is_some() {
                                    let _ = this.tx.send(Command::UpdateZoneProfile(profile));
                                } else {
                                    let _ = this.tx.send(Command::AddZoneProfile(profile));
                                }
                                window.close_sheet(cx);
                            })),
                    ),
            )
    }
}
