//! 「设置 -> 远程服务器」页内右侧浮动抽屉：服务器状态概览卡、配置编辑表单与二次确认移除。

use std::collections::BTreeSet;

use cpui::{Key, Ui};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{PeerHealth, PeerInfo};

use super::PeerFormState;
use crate::pages::Status;
use crate::session::{Command, WorkspaceServerSummary, WorkspaceTarget};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, c_alpha, dot, drawer_header_bar, floating_page_drawer, hairline_h, label, mask_account,
    mono_chip, mono_text, scroll_column, subtle_pill, weight,
};
use crate::ui::motion::motion_for;

pub(super) struct PeerDrawerRenderCtx<'a> {
    pub(super) workspace_servers: &'a [WorkspaceServerSummary],
    pub(super) peers: &'a [PeerInfo],
    pub(super) active_workspace: &'a WorkspaceTarget,
    pub(super) probing_servers: &'a BTreeSet<String>,
    pub(super) hide: bool,
    pub(super) tx: Option<&'a UnboundedSender<Command>>,
    pub(super) reduce_motion: bool,
    pub(super) allow_escape: bool,
}

struct ServerInfoSummaryCtx<'a> {
    id: &'a str,
    srv: Option<&'a WorkspaceServerSummary>,
    peer: Option<&'a PeerInfo>,
    active_workspace: &'a WorkspaceTarget,
    is_probing: bool,
    hide: bool,
}

fn render_server_info_summary(
    ui: &mut Ui<'_>,
    p: &Palette,
    ctx: ServerInfoSummaryCtx<'_>,
) -> Option<Command> {
    let ServerInfoSummaryCtx {
        id,
        srv,
        peer,
        active_workspace,
        is_probing,
        hide,
    } = ctx;
    let is_active = *active_workspace == WorkspaceTarget::Remote(id.to_string());
    let manageable = srv.is_some_and(|s| s.manageable);
    let has_peer = peer.is_some();

    let (status_kind, status_text) = if let Some(pr) = peer
        && !pr.enabled
    {
        (Status::Idle, "已停用")
    } else if let Some(s) = srv {
        match s.online {
            Some(true) => (Status::Ok, "在线"),
            Some(false) => (Status::Error, "离线"),
            None => (Status::Idle, "探测中…"),
        }
    } else if let Some(pr) = peer {
        match pr.health {
            PeerHealth::Online => (Status::Ok, "在线"),
            PeerHealth::Degraded => (Status::Warn, "已降级"),
            PeerHealth::Probing => (Status::Idle, "探测中…"),
            PeerHealth::Unreachable => (Status::Error, "离线"),
            _ => (Status::Idle, "探测中…"),
        }
    } else {
        (Status::Idle, "探测中…")
    };

    let mode_desc = match (manageable, peer.map(|pr| pr.enabled)) {
        (true, Some(true)) => "工作区管理 · 已允许本机调用模型",
        (true, _) => "工作区管理（未开启本机调用模型）",
        (false, Some(true)) => "仅本机调用模型",
        (false, Some(false)) => "本机调用模型（已停用）",
        (false, None) => "仅记录连接信息",
    };

    let version = srv
        .and_then(|s| s.version.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let latency_ms = srv
        .and_then(|s| s.latency_ms)
        .or_else(|| peer.and_then(|pr| pr.latency_ms));
    let instance_id = peer
        .and_then(|pr| pr.instance_id.as_deref())
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let last_error = srv
        .and_then(|s| s.last_error.as_deref())
        .or_else(|| peer.and_then(|pr| pr.last_error.as_deref()))
        .map(str::trim)
        .filter(|v| !v.is_empty());
    let current_inf = srv
        .map(|s| s.inference_url.as_str())
        .or_else(|| peer.map(|pr| pr.inference_url.as_str()));

    let mut quick_cmd: Option<Command> = None;

    ui.column()
        .w_fill()
        .p(12.0)
        .gap(8.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.surface_container))
        .border(1.0, c(p.hairline))
        .children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                        dot(ui, p, status_kind);
                        label(ui, type_scale::BODY, p.text_primary, status_text)
                            .font_weight(weight(600));
                        subtle_pill(ui, p, if manageable { "可管理" } else { "仅调用" });
                        if is_active {
                            subtle_pill(ui, p, "当前工作区");
                        }
                    });
                    ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                        if is_active && ui.button("切回本机").outline().clicked() {
                            quick_cmd = Some(Command::SelectWorkspaceScope(WorkspaceTarget::Local));
                        }
                        if ui
                            .button(if is_probing {
                                "测试中…"
                            } else {
                                "测试连接"
                            })
                            .outline()
                            .loading(is_probing)
                            .clicked()
                        {
                            quick_cmd = Some(if has_peer {
                                Command::ProbePeer { id: id.to_string() }
                            } else {
                                Command::ProbeManagedServer { id: id.to_string() }
                            });
                        }
                    });
                });

            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                subtle_pill(ui, p, mode_desc);
                if let Some(ver) = version {
                    mono_chip(ui, p, format!("v{ver}"));
                }
                if let Some(ms) = latency_ms {
                    mono_chip(ui, p, format!("{ms} ms"));
                }
                if let Some(pr) = peer
                    && (pr.model_count > 0 || pr.mcp_tool_count > 0)
                {
                    subtle_pill(
                        ui,
                        p,
                        format!("{} 模型 · {} 工具", pr.model_count, pr.mcp_tool_count),
                    );
                }
            });

            if let Some(inst) = instance_id {
                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "实例标识");
                    mono_chip(ui, p, inst);
                });
            }

            if let Some(url) = current_inf
                && !url.trim().is_empty()
            {
                ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "当前连接地址");
                    mono_text(ui, p.text_secondary, mask_account(url, hide));
                });
            }

            if let Some(err) = last_error {
                ui.row()
                    .w_fill()
                    .px(10.0)
                    .py(7.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(p.error_soft))
                    .border(1.0, c_alpha(p.error, 0.28))
                    .children(|ui| {
                        label(ui, type_scale::CAPTION, p.error, err).w_fill();
                    });
            }
        });

    quick_cmd
}

pub(super) fn render_peer_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut PeerFormState,
    ctx: PeerDrawerRenderCtx<'_>,
) -> Option<String> {
    let PeerDrawerRenderCtx {
        workspace_servers,
        peers,
        active_workspace,
        probing_servers,
        hide,
        tx,
        reduce_motion,
        allow_escape,
    } = ctx;
    let progress = ui.animate_with(
        "settings-peer-form-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return None;
    }

    let is_edit = state.editing_id.is_some();
    let title = if is_edit {
        "编辑远程服务器"
    } else {
        "添加远程节点"
    };
    let live_srv = state
        .editing_id
        .as_deref()
        .and_then(|id| workspace_servers.iter().find(|s| s.id == id));
    let live_peer = state
        .editing_id
        .as_deref()
        .and_then(|id| peers.iter().find(|pr| pr.id == id));
    let subtitle_buf = state.editing_id.as_ref().map(|id| {
        let display_name = state.name.trim();
        if display_name.is_empty() || display_name == id {
            id.clone()
        } else {
            format!("{display_name} · {id}")
        }
    });
    let zone_opts: &[(usize, &str)] = if is_edit {
        &[(1, "本机"), (2, "局域网"), (3, "公网")]
    } else {
        &[(0, "自动识别"), (1, "本机"), (2, "局域网"), (3, "公网")]
    };
    let manageable_now = live_srv.map_or(state.manageable, |s| s.manageable);
    let has_peer_now = live_peer.is_some() || state.has_peer;

    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut submit_cmd: Option<Command> = None;
    let mut started_probe_id: Option<String> = None;

    let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, title, subtitle_buf.as_deref()).clicked() {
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

                if let Some(eid) = state.editing_id.as_deref() {
                    let is_probing = probing_servers.contains(eid);
                    if let Some(cmd) = render_server_info_summary(
                        ui,
                        p,
                        ServerInfoSummaryCtx {
                            id: eid,
                            srv: live_srv,
                            peer: live_peer,
                            active_workspace,
                            is_probing,
                            hide,
                        },
                    ) {
                        if matches!(
                            &cmd,
                            Command::ProbePeer { .. } | Command::ProbeManagedServer { .. }
                        ) {
                            started_probe_id = Some(eid.to_string());
                        }
                        submit_cmd = Some(cmd);
                    }
                    hairline_h(ui, p);
                } else {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "连接配对串");
                        let pairing_resp = ui
                            .textarea(&mut state.pairing_input)
                            .multiline(3)
                            .mono()
                            .autofocus()
                            .placeholder(
                                "粘贴 zenpie://connect?url=...&key=... 配对串或服务器地址，将自动识别并填入下方字段",
                            )
                            .w_fill()
                            .response();
                        if pairing_resp.changed() {
                            state.apply_pairing_input();
                        }
                        if let Some(hint) = &state.pairing_hint {
                            label(ui, type_scale::CAPTION, p.ok, hint).w_fill();
                        }
                    });
                    hairline_h(ui, p);
                }

                ui.row().w_fill().gap(10.0).children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "服务器标识");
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
                                .placeholder("小写字母、数字或连字符，如 office-gpu")
                                .w_fill();
                        }
                    });
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "显示名称");
                        let mut input = ui
                            .text_input(&mut state.name)
                            .placeholder("显示名称，如 公司服务器")
                            .w_fill();
                        if is_edit {
                            input = input.autofocus();
                        }
                        drop(input);
                    });
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "AI 接口地址");
                    ui.text_input(&mut state.inference_url)
                        .placeholder("https://zp.example.com 或 http://10.0.0.5:3625")
                        .mono()
                        .w_fill();
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "AI 调用密钥");
                    ui.text_input(&mut state.api_key)
                        .password()
                        .revealable()
                        .placeholder(if is_edit {
                            if has_peer_now {
                                "留空保持原 AI 调用密钥不变"
                            } else if state.enabled
                                && (manageable_now || !state.admin_key.trim().is_empty())
                            {
                                "选填：留空时将通过管理接口自动签发本机调用密钥"
                            } else if state.enabled {
                                "必填：请填写该远程服务器的 AI 调用密钥以启用本机调用"
                            } else {
                                "选填：勾选下方「允许本机直接调用」后生效，可留空自动签发"
                            }
                        } else if !state.admin_key.trim().is_empty() {
                            "选填：已填写管理密钥，留空时将自动签发调用密钥"
                        } else {
                            "必填：该远程服务器的 AI 调用密钥（自动加密保存）"
                        })
                        .w_fill();
                });

                ui.column().w_fill().gap(6.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "所属网络范围");
                    ui.row().flex_wrap().gap(6.0).items_center().children(|ui| {
                        for &(idx, lbl) in zone_opts {
                            let active = state.zone_idx == idx;
                            let btn = ui.button(lbl);
                            let clicked = if active {
                                btn.primary().clicked()
                            } else {
                                btn.outline().clicked()
                            };
                            if clicked {
                                state.zone_idx = idx;
                            }
                        }
                    });
                });

                ui.row().w_fill().gap(10.0).children(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "环境备注（选填）");
                        ui.text_input(&mut state.env)
                            .placeholder("选填：环境备注，如 公司 / 家里 / 云服务器")
                            .w_fill();
                    });
                    ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "独立代理（选填）");
                        ui.text_input(&mut state.proxy)
                            .placeholder("留空跟随全局代理，或填写 direct / http://127.0.0.1:7897")
                            .mono()
                            .w_fill();
                    });
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "管理接口地址（选填）");
                    ui.text_input(&mut state.admin_url)
                        .placeholder("选填：远程服务器管理接口地址，如 http://10.0.0.5:3626")
                        .mono()
                        .w_fill();
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.text_primary, "管理密钥（选填）");
                    ui.text_input(&mut state.admin_key)
                        .password()
                        .revealable()
                        .placeholder(if is_edit && manageable_now {
                            "留空保持原管理密钥不变（输入新密钥将覆盖更新）"
                        } else {
                            "选填：zpa_... 管理密钥，填写后可切换管理该远程服务器"
                        })
                        .w_fill();
                });

                ui.flow().w_fill().gap(16.0).children(|ui| {
                    ui.checkbox(&mut state.enabled, "允许本机直接调用这台服务器的 AI 模型");
                    ui.checkbox(&mut state.allow_insecure_http, "允许局域网 HTTP 连接");
                });
            });

        hairline_h(ui, p);
        if is_edit {
            ui.row()
                .w_fill()
                .px(20.0)
                .py(12.0)
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().items_center().gap(6.0).children(|ui| {
                        if state.confirm_remove {
                            if ui.button("确认移除").danger().clicked() {
                                submit_cmd = state.build_remove_command();
                                close_now = true;
                            }
                            if ui.button("取消移除").ghost().clicked() {
                                state.confirm_remove = false;
                            }
                        } else if ui.button("移除").danger().ghost().clicked() {
                            state.confirm_remove = true;
                        }
                    });
                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("取消").ghost().clicked() {
                            close_now = true;
                        }
                        if ui.button("保存修改").primary().clicked() {
                            match state.build_command() {
                                Ok(cmd) => {
                                    submit_cmd = Some(cmd);
                                    close_now = true;
                                }
                                Err(err) => {
                                    state.error = Some(err);
                                }
                            }
                        }
                    });
                });
        } else {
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
                    if ui.button("保存并连接").primary().clicked() {
                        match state.build_command() {
                            Ok(cmd) => {
                                submit_cmd = Some(cmd);
                                close_now = true;
                            }
                            Err(err) => {
                                state.error = Some(err);
                            }
                        }
                    }
                });
        }
    });

    if drawer.outside_clicked || (allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }
    if let Some(cmd) = submit_cmd
        && let Some(sender) = tx
    {
        let _ = sender.send(cmd);
    }
    if close_now {
        state.open = false;
        state.error = None;
        state.confirm_remove = false;
    }
    started_probe_id
}
