//! 「连接远程服务器」一键粘贴配对弹窗（`480px`，退场动画卸载，密钥即时提取与脱敏）。

use cpui::{Color, Key, Place, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::NetworkZone;

use crate::federation::{
    derive_endpoints, infer_network_zone, looks_like_pairing_uri, mask_secret_preview,
    parse_connect_input, parse_pairing_uri, zone_label,
};
use crate::pages::Status;
use crate::session::{Command, ConnectRemoteRequest, RemoteProbeReport};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, hairline_h, info_pill, label, mono_text, pointer_on_hover, state_layer_hover,
    status_pill, weight,
};
use crate::ui::motion::{motion_for, mount_gated_shimmer, overlay_shadow};

/// 强持有于 `ShellView` 的远程服务器配对弹窗瞬时状态（退场后自动释放）。
#[derive(Debug)]
pub(super) struct RemotePairingSheetState {
    pub(super) hero_input: String,
    pub(super) name_input: String,
    pub(super) admin_key_input: String,
    pub(super) inference_url_input: String,
    pub(super) extracted_api_key: Option<String>,
    pub(super) extracted_admin_mask: Option<String>,
    pub(super) parse_error: Option<String>,
    pub(super) allow_local_forwarding: bool,
    pub(super) allow_insecure_http: bool,
    pub(super) advanced_open: bool,
}

impl Default for RemotePairingSheetState {
    fn default() -> Self {
        Self {
            hero_input: String::new(),
            name_input: String::new(),
            admin_key_input: String::new(),
            inference_url_input: String::new(),
            extracted_api_key: None,
            extracted_admin_mask: None,
            parse_error: None,
            allow_local_forwarding: true,
            allow_insecure_http: false,
            advanced_open: false,
        }
    }
}

impl RemotePairingSheetState {
    /// 应用预填文本（支持 `zenpie://connect?...` 配对串、完整 URL 或裸 IP/主机名自动推导）。
    pub(super) fn apply_prefill(&mut self, raw: &str, tx: Option<&UnboundedSender<Command>>) {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return;
        }
        if looks_like_pairing_uri(trimmed) {
            self.ingest_pairing_text(trimmed, tx);
            return;
        }
        if let Ok((adm, inf)) = derive_endpoints(trimmed, None, None) {
            self.hero_input = adm.clone();
            self.inference_url_input = inf;
            self.allow_insecure_http = adm.starts_with("http://");
            self.parse_error = None;
        } else {
            self.hero_input = trimmed.to_string();
        }
    }

    /// 解析 `zenpie://connect?...`（含 `docker logs` 边框包裹文本），立即从明文输入框清除密钥并触发后台探活。
    pub(super) fn ingest_pairing_text(&mut self, raw: &str, tx: Option<&UnboundedSender<Command>>) {
        match parse_pairing_uri(raw) {
            Ok(parsed) => {
                self.hero_input = parsed.admin_url.clone();
                if !parsed.name.is_empty() {
                    self.name_input = parsed.name.clone();
                }
                self.inference_url_input = parsed.inference_url.clone();
                self.extracted_api_key = parsed.api_key;
                self.allow_insecure_http = parsed.allow_insecure_http;

                if let Some(adm_key) = parsed.admin_key {
                    self.admin_key_input = adm_key.clone();
                    self.extracted_admin_mask = Some(mask_secret_preview(&adm_key));
                    self.parse_error = None;
                    if let Some(sender) = tx {
                        let _ = sender.send(Command::ProbeRemoteServer {
                            admin_url: parsed.admin_url,
                            admin_key: adm_key,
                        });
                    }
                } else {
                    self.extracted_admin_mask = None;
                    self.parse_error =
                        Some("配对串未包含管理密钥（key=zp_adm_...），请在下方补充管理密钥".into());
                }
            }
            Err(err) => {
                // 即便配对串格式不完整，也绝不在明文框里保留 `key=` / `api_key=` 参数！
                if raw.contains("key=") {
                    self.hero_input.clear();
                }
                self.parse_error = Some(err.to_string());
            }
        }
    }

    /// 校验当前输入并构造后台探活命令（裸 IP / 主机名自动推导为 `http://<ip>:3626`）。
    pub(super) fn build_probe_command(&mut self) -> Option<Command> {
        let raw_addr = self.hero_input.trim().to_string();
        let admin_key = self.admin_key_input.trim().to_string();
        if raw_addr.is_empty() {
            self.parse_error = Some("请先粘贴配对串或输入远程服务器地址".into());
            return None;
        }
        let admin_url = match parse_connect_input(&raw_addr) {
            Ok(parsed) => parsed.admin_url,
            Err(_) => match derive_endpoints(&raw_addr, None, None) {
                Ok((adm, _)) => adm,
                Err(e) => {
                    self.parse_error = Some(e.to_string());
                    return None;
                }
            },
        };
        if admin_key.is_empty() {
            self.parse_error =
                Some("请填写管理密钥（zp_adm_...），或直接粘贴完整 zenpie://connect 配对串".into());
            return None;
        }
        self.parse_error = None;
        Some(Command::ProbeRemoteServer {
            admin_url,
            admin_key,
        })
    }

    /// 校验当前表单并构造保存并连接远程服务器命令。
    pub(super) fn build_connect_command(&mut self) -> Option<Command> {
        let raw_addr = self.hero_input.trim().to_string();
        let admin_key_input = self.admin_key_input.trim().to_string();
        let name_input = self.name_input.trim().to_string();
        let custom_inf = self.inference_url_input.trim().to_string();

        if raw_addr.is_empty() {
            self.parse_error = Some("请先粘贴配对串或输入远程服务器地址".into());
            return None;
        }
        let parsed = match parse_connect_input(&raw_addr) {
            Ok(p) => p,
            Err(e) => {
                self.parse_error = Some(e.to_string());
                return None;
            }
        };
        let admin_key = if !admin_key_input.is_empty() {
            admin_key_input
        } else if let Some(k) = parsed.admin_key.clone() {
            k
        } else {
            self.parse_error =
                Some("请填写管理密钥（zp_adm_...），或直接粘贴完整 zenpie://connect 配对串".into());
            return None;
        };
        self.parse_error = None;

        let (id, name, inference_url) = if parsed.from_pairing_uri {
            let final_name = if name_input.is_empty() {
                parsed.name.clone()
            } else {
                name_input
            };
            let final_inf = if custom_inf.is_empty() {
                parsed.inference_url.clone()
            } else {
                custom_inf
            };
            (Some(parsed.id), final_name, final_inf)
        } else {
            // 留空 `inference_url` 交由 `connect_remote_server` 优先采用探测到的可达地址（默认 :3625 或反代 URL）
            (None, name_input, custom_inf)
        };
        let admin_url = parsed.admin_url;
        let zone = if parsed.zone != NetworkZone::Local {
            parsed.zone
        } else {
            infer_network_zone(&admin_url)
        };
        let allow_http = self.allow_insecure_http
            || parsed.allow_insecure_http
            || admin_url.starts_with("http://");
        let api_key = self.extracted_api_key.clone().or(parsed.api_key);

        Some(Command::ConnectRemoteServer(ConnectRemoteRequest {
            id,
            name,
            zone,
            inference_url,
            admin_url,
            admin_key,
            api_key,
            allow_local_forwarding: self.allow_local_forwarding,
            allow_insecure_http: allow_http,
            switch_immediately: true,
        }))
    }
}

fn render_probe_status_strip(
    ui: &mut Ui<'_>,
    p: &Palette,
    testing: bool,
    result: Option<&Result<RemoteProbeReport, String>>,
    connect_err: Option<&str>,
) {
    if testing {
        ui.row()
            .w_fill()
            .px(12.0)
            .py(8.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.surface_container))
            .children(|ui| {
                mount_gated_shimmer(ui, p, "正在连接远程服务器管理接口并核对密钥…", true, true);
            });
        return;
    }

    match result {
        Some(Ok(rep)) => {
            ui.row()
                .w_fill()
                .px(12.0)
                .py(8.0)
                .rounded(size::COMPACT_TRACK_RADIUS)
                .bg(c(p.ok_soft))
                .border(1.0, c_alpha(p.ok, 0.28))
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    status_pill(
                        ui,
                        p,
                        Status::Ok,
                        format!(
                            "连接正常 · v{} · {} · {} ms",
                            rep.version,
                            zone_label(rep.zone),
                            rep.latency_ms
                        ),
                    );
                    mono_text(
                        ui,
                        p.text_secondary,
                        format!("{} 个可用模型", rep.model_count),
                    );
                });
        }
        Some(Err(err)) => {
            ui.row()
                .w_fill()
                .px(12.0)
                .py(8.0)
                .rounded(size::COMPACT_TRACK_RADIUS)
                .bg(c(p.error_soft))
                .border(1.0, c_alpha(p.error, 0.28))
                .children(|ui| {
                    label(ui, type_scale::SUB, p.error, err);
                });
        }
        None => {}
    }

    if let Some(err) = connect_err {
        ui.row()
            .w_fill()
            .px(12.0)
            .py(8.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.error_soft))
            .border(1.0, c_alpha(p.error, 0.28))
            .children(|ui| {
                label(ui, type_scale::SUB, p.error, format!("连接失败：{err}"));
            });
    }
}

impl ShellView {
    /// 打开「连接远程服务器」一键粘贴配对弹窗（支持可选的 `zenpie://connect` 或地址预填）。
    pub(super) fn open_remote_pairing_sheet(&mut self, prefill: Option<String>) {
        self.palette_open = false;
        if let Some(live) = &mut self.live {
            live.remote_probe_result = None;
            live.remote_connect_result = None;
        }
        self.remote_sheet = None;
        self.pending_pairing_prefill = prefill;
        self.remote_sheet_open = true;
    }

    pub(super) fn close_remote_pairing_sheet(&mut self) {
        self.remote_sheet_open = false;
        self.pending_pairing_prefill = None;
    }

    /// 渲染「连接远程服务器」居中模态弹窗（带退场渐隐与安全卸载）。
    pub(super) fn remote_pairing_sheet_overlay(&mut self, ui: &mut Ui<'_>) {
        let shown = ui.animate_with(
            "remote-pairing-presence",
            if self.remote_sheet_open { 1.0 } else { 0.0 },
            motion_for(self.reduce_motion, 0.16),
        );
        if shown <= 0.01 {
            if !self.remote_sheet_open {
                self.remote_sheet = None;
            }
            return;
        }

        if self.remote_sheet_open && ui.take_key(Key::Escape) {
            self.close_remote_pairing_sheet();
            return;
        }

        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let prefill = self.pending_pairing_prefill.take();
        let state = self.remote_sheet.get_or_insert_with(Default::default);
        if let Some(raw) = prefill {
            state.apply_prefill(&raw, tx.as_ref());
        }

        let p = self.palette;
        let probe_testing = self.live.as_ref().is_some_and(|l| l.remote_probe_testing);
        let connect_busy = self.live.as_ref().is_some_and(|l| l.remote_connect_busy);
        let probe_result = self
            .live
            .as_ref()
            .and_then(|l| l.remote_probe_result.clone());
        let connect_err = self
            .live
            .as_ref()
            .and_then(|l| match &l.remote_connect_result {
                Some(Err(err)) => Some(err.clone()),
                _ => None,
            });

        let scrim_alpha = if p.is_dark() { 0.50 } else { 0.24 } * shown;
        let offset_y = 8.0 * (1.0 - shown);
        let (sh_blur, sh_off, sh_col) = overlay_shadow(&p);
        let hover_bg = state_layer_hover(&p, false);

        let mut close_clicked = false;
        let mut paste_clicked = false;
        let mut probe_clicked = false;
        let mut submit_clicked = false;

        let (_, scrim_resp) = ui
            .overlay(Place::Fill)
            .pt(64.0 + offset_y)
            .bg(Color::hex(0x000000).alpha(scrim_alpha))
            .items_center()
            .children_with_response(|ui| {
                // 使用 children_with_response 吞掉卡片内空白区点击，防止冒泡到外层遮罩误关弹窗。
                let _ = ui
                    .column()
                    .w(size::REMOTE_SHEET_W)
                    .p(18.0)
                    .gap(14.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c_alpha(p.elevated, p.elevated_alpha))
                    .border(1.0, c(p.border_strong))
                    .shadow(sh_blur, sh_off, sh_col)
                    .opacity(shown)
                    .children_with_response(|ui| {
                        // Header row
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(10.0)
                            .children(|ui| {
                                ui.row().items_center().gap(8.0).children(|ui| {
                                    info_pill(ui, &p, "Docker / 远程");
                                    label(ui, (16.0, 600, 22.0), p.text_primary, "连接远程服务器");
                                });
                                let (_, x_resp) = ui
                                    .row()
                                    .size(28.0, 28.0)
                                    .rounded_full()
                                    .hover(|s| s.bg(hover_bg))
                                    .center()
                                    .children_with_response(|ui| {
                                        ui.icon(IconName::Close)
                                            .size(14.0)
                                            .text_color(c(p.text_secondary));
                                    });
                                pointer_on_hover(ui, &x_resp);
                                if x_resp.clicked() {
                                    close_clicked = true;
                                }
                            });

                        // Hero pairing URI / admin URL field
                        ui.column().w_fill().gap(5.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::BODY,
                                        p.text_primary,
                                        "配对串或管理接口地址",
                                    )
                                    .font_weight(weight(600));
                                    if let Some(mask) = &state.extracted_admin_mask {
                                        status_pill(
                                            ui,
                                            &p,
                                            Status::Ok,
                                            format!("已隐藏配对密钥 {mask}"),
                                        );
                                    }
                                });

                            ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                let hero_resp = ui
                                    .text_input(&mut state.hero_input)
                                    .placeholder(
                                        "粘贴 zenpie://connect 配对串，或输入 http(s)://服务器IP:3626",
                                    )
                                    .w_fill()
                                    .autofocus()
                                    .response();
                                if hero_resp.changed() {
                                    let raw = state.hero_input.clone();
                                    if looks_like_pairing_uri(&raw) {
                                        state.ingest_pairing_text(&raw, tx.as_ref());
                                    } else {
                                        state.parse_error = None;
                                    }
                                }
                                if hero_resp.submitted() && !probe_testing && !connect_busy {
                                    if state.admin_key_input.trim().is_empty() {
                                        probe_clicked = true;
                                    } else {
                                        submit_clicked = true;
                                    }
                                }
                                if ui
                                    .button("粘贴配对串")
                                    .icon(IconName::Copy)
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    paste_clicked = true;
                                }
                            });

                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "可直接粘贴 Docker 容器首次启动输出的 zenpie://connect?... 配对码，密钥将立即从输入框隐去并保存至 .zenpie/data/desktop-nodes.json（0600 文件）。",
                            );
                        });

                        // Validation / parse error banner
                        if let Some(err) = &state.parse_error {
                            ui.row()
                                .w_fill()
                                .px(10.0)
                                .py(7.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(p.error_soft))
                                .border(1.0, c_alpha(p.error, 0.30))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.error, err);
                                });
                        }

                        // Name + Admin Key two-column row
                        ui.row().w_fill().gap(10.0).children(|ui| {
                            ui.column().w_fill().gap(4.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_secondary, "显示名称（选填）");
                                ui.text_input(&mut state.name_input)
                                    .placeholder("例如 家里 NAS / 香港云服务器（选填）")
                                    .w_fill();
                            });
                            ui.column().w_fill().gap(4.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    "管理密钥（zp_adm_...）",
                                );
                                let key_resp = ui
                                    .text_input(&mut state.admin_key_input)
                                    .password()
                                    .revealable()
                                    .placeholder("zp_adm_...（粘贴配对串时自动填入）")
                                    .w_fill()
                                    .response();
                                if key_resp.changed() && state.admin_key_input.trim().is_empty() {
                                    state.extracted_admin_mask = None;
                                }
                            });
                        });

                        // Local forwarding checkbox
                        ui.checkbox(
                            &mut state.allow_local_forwarding,
                            "同时允许本机直接调用这台服务器的 AI 模型",
                        );

                        // Collapsible advanced network options
                        ui.column().w_fill().gap(8.0).children(|ui| {
                            let (_, adv_resp) = ui
                                .row()
                                .items_center()
                                .gap(4.0)
                                .children_with_response(|ui| {
                                    ui.icon(if state.advanced_open {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(12.0)
                                    .text_color(c(p.text_secondary));
                                    label(ui, type_scale::SUB, p.text_secondary, "高级网络选项");
                                });
                            pointer_on_hover(ui, &adv_resp);
                            if adv_resp.clicked() {
                                state.advanced_open = !state.advanced_open;
                            }

                            if state.advanced_open {
                                ui.column()
                                    .w_fill()
                                    .p(10.0)
                                    .gap(8.0)
                                    .rounded(size::CARD_RADIUS)
                                    .bg(c(p.surface_container))
                                    .border(1.0, c(p.hairline))
                                    .children(|ui| {
                                        ui.column().w_fill().gap(4.0).children(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                "AI 接口地址（默认 :3625）",
                                            );
                                            ui.text_input(&mut state.inference_url_input)
                                                .placeholder("默认自动按 3625 端口或反向代理推导")
                                                .w_fill();
                                        });
                                        ui.checkbox(
                                            &mut state.allow_insecure_http,
                                            "确认在受信任的局域网或 VPN 内，允许使用 HTTP 连接",
                                        );
                                    });
                            }
                        });

                        // Probe / connect status strip
                        render_probe_status_strip(
                            ui,
                            &p,
                            probe_testing,
                            probe_result.as_ref(),
                            connect_err.as_deref(),
                        );

                        hairline_h(ui, &p);

                        // Footer buttons
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                if ui
                                    .button(if probe_testing {
                                        "正在测试…"
                                    } else {
                                        "测试连接"
                                    })
                                    .outline()
                                    .small()
                                    .disabled(probe_testing || connect_busy)
                                    .clicked()
                                {
                                    probe_clicked = true;
                                }

                                ui.row().items_center().gap(8.0).children(|ui| {
                                    if ui.button("取消").ghost().small().clicked() {
                                        close_clicked = true;
                                    }
                                    if ui
                                        .button(if connect_busy {
                                            "正在连接…"
                                        } else {
                                            "保存并连接"
                                        })
                                        .primary()
                                        .small()
                                        .disabled(connect_busy)
                                        .clicked()
                                    {
                                        submit_clicked = true;
                                    }
                                });
                            });
                    });
            });

        if paste_clicked {
            let clip = ui.clipboard_text();
            if let Some(st) = self.remote_sheet.as_mut() {
                if let Some(text) = clip.filter(|s| !s.trim().is_empty()) {
                    st.apply_prefill(&text, tx.as_ref());
                } else {
                    st.parse_error = Some("剪贴板为空，请先复制配对串或服务器地址".into());
                }
            }
        }

        if probe_clicked
            && let Some(st) = self.remote_sheet.as_mut()
            && let Some(cmd) = st.build_probe_command()
            && let Some(sender) = &tx
        {
            let _ = sender.send(cmd);
        }

        if submit_clicked
            && let Some(st) = self.remote_sheet.as_mut()
            && let Some(cmd) = st.build_connect_command()
            && let Some(sender) = &tx
        {
            let _ = sender.send(cmd);
        }

        if close_clicked || scrim_resp.clicked() {
            self.close_remote_pairing_sheet();
        }
    }
}
