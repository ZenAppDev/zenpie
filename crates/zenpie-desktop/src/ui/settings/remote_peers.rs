use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::IconName;
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputState};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{AddPeerRequest, NetworkZone, PeerHealth, PeerInfo, UpdatePeerRequest};

use super::network_zone_text;
use crate::session::{Command, WorkspaceServerSummary, WorkspaceTarget};
use crate::ui::components::{
    c, dot, mask_account, mono_chip, section_heading, subtle_pill, text, tonal_section,
};
use crate::ui::state::LiveMatrix;
use crate::ui::*;

impl ShellView {
    #[inline(never)]
    pub(super) fn settings_federation_card(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let (instance_id_val, local_zone_val) = live
            .overview
            .as_ref()
            .map(|o| {
                let iid = if o.status.instance_id.is_empty() {
                    "—".to_string()
                } else {
                    mask_account(&o.status.instance_id, self.hide_accounts())
                };
                (iid, network_zone_text(o.status.zone).to_string())
            })
            .unwrap_or_else(|| ("—".into(), "本机".into()));
        let header_right = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(mono_chip(
                p,
                format!("{instance_id_val} · {local_zone_val}"),
                cx,
            ))
            .child(
                Button::new("settings-peer-paste-connect")
                    .label("粘贴配对串连接")
                    .icon(IconName::Copy)
                    .primary()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        let clip = cx.read_from_clipboard().and_then(|item| item.text());
                        this.open_remote_pairing_sheet(clip, cx);
                    })),
            )
            .child(
                Button::new("settings-peer-add")
                    .label("连接远程服务器")
                    .icon(IconName::Plus)
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.open_remote_pairing_sheet(None, cx);
                    })),
            )
            .into_any_element();

        let mut card = tonal_section(p)
            .p(px(20.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::Globe,
                "远程服务器",
                Some(header_right),
            ));

        if live.workspace_servers.is_empty() && live.peers.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "当前仅使用本机服务。连接部署在云服务器或局域网 Docker 上的 ZenPie 远程服务器后，可直接使用服务器上的模型与工具，也可粘贴服务器启动时输出的一键配对串快速连接。",
            ));
        } else {
            for srv in &live.workspace_servers {
                let matched_peer = live.peers.iter().find(|pr| pr.id == srv.id);
                card = card.child(self.settings_workspace_server_row(
                    srv,
                    matched_peer,
                    live.tx.clone(),
                    cx,
                ));
            }
            for peer in &live.peers {
                if !live.workspace_servers.iter().any(|s| s.id == peer.id) {
                    card = card.child(self.settings_peer_row(peer, live.tx.clone(), cx));
                }
            }
        }
        card.into_any_element()
    }

    #[inline(never)]
    fn settings_workspace_server_row(
        &self,
        srv: &WorkspaceServerSummary,
        matched_peer: Option<&PeerInfo>,
        tx_edit: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let st = match srv.online {
            Some(true) => Status::Ok,
            Some(false) => Status::Error,
            None => Status::Idle,
        };
        let mut meta_parts = vec![mask_account(&srv.inference_url, hide)];
        if let Some(peer) = matched_peer
            && (peer.model_count > 0 || peer.mcp_tool_count > 0)
        {
            meta_parts.push(format!(
                "{} 模型 · {} 工具",
                peer.model_count, peer.mcp_tool_count
            ));
        }
        if let Some(ms) = srv.latency_ms {
            meta_parts.push(format!("{ms} ms"));
        }
        if let Some(ver) = &srv.version
            && !ver.trim().is_empty()
        {
            meta_parts.push(format!("v{ver}"));
        }
        if let Some(err) = &srv.last_error
            && !err.trim().is_empty()
        {
            meta_parts.push(err.clone());
        }

        let sid_switch = srv.id.clone();
        let sid_test = srv.id.clone();
        let sid_rm = srv.id.clone();
        let manageable = srv.manageable;
        let peer_edit = matched_peer.cloned();
        let has_peer = matched_peer.is_some();

        let mut actions = div().flex_none().flex().items_center().gap(px(6.));
        if manageable {
            actions = actions.child(
                Button::new(SharedString::from(format!("set-switch-srv-{}", srv.id)))
                    .label("切换并管理")
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SelectWorkspaceScope(
                                WorkspaceTarget::Remote(sid_switch.clone()),
                            ));
                        }
                        cx.notify();
                    })),
            );
        }
        if let Some(pe) = peer_edit {
            actions = actions.child(
                Button::new(SharedString::from(format!("set-edit-srv-{}", srv.id)))
                    .label("编辑")
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_peer_sheet(window, cx, tx_edit.clone(), Some(pe.clone()));
                    })),
            );
        }
        actions = actions
            .child(
                Button::new(SharedString::from(format!("set-test-srv-{}", srv.id)))
                    .label("测试")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            if has_peer {
                                let _ = live.tx.send(Command::ProbePeer {
                                    id: sid_test.clone(),
                                });
                            } else {
                                let _ = live.tx.send(Command::RefreshWorkspaceServers);
                            }
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("set-rm-srv-{}", srv.id)))
                    .label("移除")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live
                                .tx
                                .send(Command::RemoveRemoteServer { id: sid_rm.clone() });
                        }
                        cx.notify();
                    })),
            );

        div()
            .pt(px(12.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, st))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                format!("{}（{}）", srv.name, network_zone_text(srv.zone)),
                            ))
                            .child(mono_chip(p, srv.id.clone(), cx))
                            .child(subtle_pill(p, if manageable { "可管理" } else { "仅调用" })),
                    )
                    .child(
                        text(type_scale::SUB, p.text_secondary, meta_parts.join(" · "))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            )
            .child(actions)
            .into_any_element()
    }

    #[inline(never)]
    fn settings_peer_row(
        &self,
        peer: &PeerInfo,
        tx_edit: UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hide = self.hide_accounts();
        let peer_edit = peer.clone();
        let pid_probe = peer.id.clone();
        let pid_rm = peer.id.clone();
        let st = if !peer.enabled {
            Status::Idle
        } else {
            match peer.health {
                PeerHealth::Online => Status::Ok,
                PeerHealth::Degraded => Status::Warn,
                PeerHealth::Unreachable | _ => Status::Error,
            }
        };

        let mut meta_parts = vec![mask_account(&peer.inference_url, hide)];
        if let Some(env_tag) = &peer.env
            && !env_tag.trim().is_empty()
        {
            meta_parts.push(env_tag.clone());
        }
        if !peer.enabled {
            meta_parts.push("已停用".into());
        } else if peer.model_count > 0 || peer.mcp_tool_count > 0 {
            meta_parts.push(format!(
                "{} 模型 · {} 工具",
                peer.model_count, peer.mcp_tool_count
            ));
        }
        if let Some(ms) = peer.latency_ms {
            meta_parts.push(format!("{ms} ms"));
        }

        div()
            .pt(px(12.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, st))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                format!("{}（{}）", peer.name, network_zone_text(peer.zone)),
                            ))
                            .child(mono_chip(p, peer.id.clone(), cx)),
                    )
                    .child(
                        text(type_scale::SUB, p.text_secondary, meta_parts.join(" · "))
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new(SharedString::from(format!("set-edit-peer-{}", peer.id)))
                            .label("编辑")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |_, _, window, cx| {
                                open_peer_sheet(
                                    window,
                                    cx,
                                    tx_edit.clone(),
                                    Some(peer_edit.clone()),
                                );
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("set-probe-{}", peer.id)))
                            .label("测试连接")
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::ProbePeer {
                                        id: pid_probe.clone(),
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!("set-rm-peer-{}", peer.id)))
                            .label("移除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ =
                                        live.tx.send(Command::RemovePeer { id: pid_rm.clone() });
                                }
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }
}

struct PeerFormSheet {
    tx: UnboundedSender<Command>,
    editing_id: Option<String>,
    id: Entity<InputState>,
    name: Entity<InputState>,
    zone_idx: usize,
    env: Entity<InputState>,
    inference_url: Entity<InputState>,
    admin_url: Entity<InputState>,
    api_key: Entity<InputState>,
    proxy: Entity<InputState>,
    enabled: bool,
    allow_insecure_http: bool,
    error: Option<String>,
}

fn open_peer_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    existing: Option<PeerInfo>,
) {
    let editing_id = existing.as_ref().map(|p| p.id.clone());
    let zone_idx = match existing.as_ref().map(|p| p.zone) {
        None => 0,
        Some(NetworkZone::Local) => 1,
        Some(NetworkZone::Intranet) => 2,
        Some(NetworkZone::External) | Some(_) => 3,
    };
    let id = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.id.clone()))
            .placeholder("小写字母、数字或连字符，如 office-gpu")
    });
    let name = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(existing.as_ref().map_or(String::new(), |p| p.name.clone()))
            .placeholder("显示名称，如 公司服务器")
    });
    let env = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.env.clone())
                    .unwrap_or_default(),
            )
            .placeholder("选填：环境备注，如 公司 / 家里 / 云服务器")
    });
    let inference_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .map_or(String::new(), |p| p.inference_url.clone()),
            )
            .placeholder("https://zp.example.com 或 http://10.0.0.5:3625")
    });
    let admin_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.admin_url.clone())
                    .unwrap_or_default(),
            )
            .placeholder("选填：远程服务器管理接口地址，如 http://10.0.0.5:3626")
    });
    let api_key = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder(if existing.is_some() {
                "留空保持原 AI 调用密钥不变"
            } else {
                "必填：该远程服务器的 AI 调用密钥（自动加密保存）"
            })
    });
    let proxy = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(
                existing
                    .as_ref()
                    .and_then(|p| p.proxy.clone())
                    .unwrap_or_default(),
            )
            .placeholder("留空跟随全局代理，或填写 direct / http://127.0.0.1:7897")
    });
    let enabled = existing.as_ref().is_none_or(|p| p.enabled);
    let allow_insecure_http = existing.as_ref().is_some_and(|p| p.allow_insecure_http);
    let title = if editing_id.is_some() {
        "编辑远程服务器"
    } else {
        "连接远程服务器"
    };
    let focus_target = if editing_id.is_some() {
        name.clone()
    } else {
        id.clone()
    };
    let view = cx.new(|_| PeerFormSheet {
        tx,
        editing_id,
        id,
        name,
        zone_idx,
        env,
        inference_url,
        admin_url,
        api_key,
        proxy,
        enabled,
        allow_insecure_http,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title(title)
            .child(view.clone())
    });
}

impl PeerFormSheet {
    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        let inference_url = self.inference_url.read(cx).value().trim().to_string();
        if inference_url.is_empty() {
            self.error = Some("请填写远程服务器的 AI 接口地址".into());
            cx.notify();
            return;
        }
        let env_str = self.env.read(cx).value().trim().to_string();
        let env = (!env_str.is_empty()).then_some(env_str);
        let admin_str = self.admin_url.read(cx).value().trim().to_string();
        let admin_url = (!admin_str.is_empty()).then_some(admin_str);
        let proxy_str = self.proxy.read(cx).value().trim().to_string();
        let proxy = (!proxy_str.is_empty()).then_some(proxy_str);
        let api_key_str = self.api_key.read(cx).value().trim().to_string();
        let zone = match self.zone_idx {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };

        if let Some(existing_id) = &self.editing_id {
            let req = UpdatePeerRequest {
                name: (!name.is_empty()).then_some(name),
                zone,
                env,
                inference_url: Some(inference_url),
                admin_url,
                api_key: (!api_key_str.is_empty()).then_some(api_key_str),
                proxy,
                enabled: Some(self.enabled),
                allow_insecure_http: Some(self.allow_insecure_http),
            };
            let _ = self.tx.send(Command::UpdatePeer {
                id: existing_id.clone(),
                req,
            });
            window.close_sheet(cx);
            return;
        }

        let id = self.id.read(cx).value().trim().to_string();
        if id.is_empty()
            || !id
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-' || ch == '_')
        {
            self.error = Some("服务器标识必填，且仅限小写字母、数字、- 与 _".into());
            cx.notify();
            return;
        }
        if api_key_str.is_empty() {
            self.error = Some("请填写该远程服务器的 AI 调用密钥".into());
            cx.notify();
            return;
        }
        let req = AddPeerRequest {
            id: id.clone(),
            name: if name.is_empty() { id } else { name },
            zone,
            env,
            inference_url,
            admin_url,
            api_key: api_key_str,
            proxy,
            extra_roots: Vec::new(),
            allow_insecure_http: self.allow_insecure_http,
            enabled: self.enabled,
        };
        let _ = self.tx.send(Command::AddPeer(req));
        window.close_sheet(cx);
    }
}

impl Render for PeerFormSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let is_edit = self.editing_id.is_some();
        let zone_opts: &[(usize, &str)] = if is_edit {
            &[(1, "本机"), (2, "局域网"), (3, "公网")]
        } else {
            &[(0, "自动识别"), (1, "本机"), (2, "局域网"), (3, "公网")]
        };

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
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("服务器标识"))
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
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("显示名称"))
                            .child(Input::new(&self.name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("AI 接口地址"))
                    .child(Input::new(&self.inference_url)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("AI 调用密钥"))
                    .child(Input::new(&self.api_key)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("所属网络范围"))
                    .child(div().flex().gap(px(6.)).children(zone_opts.iter().map(
                        |(idx, label)| {
                            let idx = *idx;
                            let active = self.zone_idx == idx;
                            Button::new(SharedString::from(format!("peer-zone-{idx}")))
                                .label(*label)
                                .compact()
                                .when(active, |b| b.primary())
                                .when(!active, |b| b.outline())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.zone_idx = idx;
                                    cx.notify();
                                }))
                        },
                    ))),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("环境备注（选填）"))
                            .child(Input::new(&self.env)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("独立代理（选填）"))
                            .child(Input::new(&self.proxy)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("管理接口地址（选填）"))
                    .child(Input::new(&self.admin_url)),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.))
                    .child(
                        Checkbox::new("peer-form-enabled")
                            .label("启用该远程服务器")
                            .checked(self.enabled)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.enabled = *checked;
                                cx.notify();
                            })),
                    )
                    .child(
                        Checkbox::new("peer-form-insecure-http")
                            .label("允许局域网 HTTP 连接")
                            .checked(self.allow_insecure_http)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                this.allow_insecure_http = *checked;
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("peer-form-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(|_, window, cx| {
                                window.close_sheet(cx);
                            }),
                    )
                    .child(
                        Button::new("peer-form-save")
                            .label(if is_edit {
                                "保存修改"
                            } else {
                                "保存并连接"
                            })
                            .primary()
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.submit(window, cx);
                            })),
                    ),
            )
    }
}
