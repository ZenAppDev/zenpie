use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::session::SessionClient;
use zenpie_api::NetworkZone;

use crate::ui::ShellView;
use crate::ui::components::{
    c, c_alpha, label, modal_footer_bar, modal_header_bar, modal_window_sized, mono_text,
    pointer_on_hover, scroll_column, status_pill, weight,
};
use crate::ui::key_sheet::{sheet_cancel_save, sheet_error_box};
use crate::ui::motion::{modal_progress, mount_gated_shimmer};
use desktop_model::federation::{
    derive_endpoints, infer_network_zone, looks_like_pairing_uri, mask_secret_preview,
    parse_connect_input, parse_pairing_uri, zone_label,
};
use desktop_model::pages::Status;
use desktop_model::session::{Command, ConnectRemoteRequest, RemoteProbeReport};
use desktop_model::tokens::{Palette, size, type_scale};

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
    pub(super) fn apply_prefill(&mut self, raw: &str, tx: Option<&SessionClient>) {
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

    pub(super) fn ingest_pairing_text(&mut self, raw: &str, tx: Option<&SessionClient>) {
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
                        Some("配对串未包含管理密钥（key=zpa_...），请在下方补充管理密钥".into());
                }
            }
            Err(err) => {
                if raw.contains("key=") {
                    self.hero_input.clear();
                }
                self.parse_error = Some(err.to_string());
            }
        }
    }

    pub(super) fn build_probe_command(&mut self) -> Option<Command> {
        let raw_addr = self.hero_input.trim().to_string();
        let admin_key = self.admin_key_input.trim().to_string();
        if raw_addr.is_empty() {
            self.parse_error = Some("请先粘贴配对串或输入远程服务器地址".into());
            return None;
        }
        let admin_url = parse_connect_input(&raw_addr)
            .map(|p| p.admin_url)
            .or_else(|_| derive_endpoints(&raw_addr, None, None).map(|(adm, _)| adm))
            .map_err(|e| self.parse_error = Some(e.to_string()))
            .ok()?;
        if admin_key.is_empty() {
            self.parse_error =
                Some("请填写管理密钥（zpa_...），或直接粘贴完整 zenpie://connect 配对串".into());
            return None;
        }
        self.parse_error = None;
        Some(Command::ProbeRemoteServer {
            admin_url,
            admin_key,
        })
    }

    pub(super) fn build_connect_command(&mut self) -> Option<Command> {
        let raw_addr = self.hero_input.trim().to_string();
        if raw_addr.is_empty() {
            self.parse_error = Some("请先粘贴配对串或输入远程服务器地址".into());
            return None;
        }
        let parsed = parse_connect_input(&raw_addr)
            .map_err(|e| self.parse_error = Some(e.to_string()))
            .ok()?;
        let key_in = self.admin_key_input.trim();
        let admin_key = if !key_in.is_empty() {
            key_in.to_string()
        } else if let Some(k) = parsed.admin_key.clone() {
            k
        } else {
            self.parse_error =
                Some("请填写管理密钥（zpa_...），或直接粘贴完整 zenpie://connect 配对串".into());
            return None;
        };
        self.parse_error = None;
        let name_in = self.name_input.trim();
        let inf_in = self.inference_url_input.trim();
        let (id, name, inference_url) = if parsed.from_pairing_uri {
            (
                Some(parsed.id),
                if name_in.is_empty() {
                    parsed.name.clone()
                } else {
                    name_in.to_string()
                },
                if inf_in.is_empty() {
                    parsed.inference_url.clone()
                } else {
                    inf_in.to_string()
                },
            )
        } else {
            (None, name_in.to_string(), inf_in.to_string())
        };
        let admin_url = parsed.admin_url;
        let zone = if parsed.zone != NetworkZone::Local {
            parsed.zone
        } else {
            infer_network_zone(&admin_url)
        };
        let allow_insecure_http = self.allow_insecure_http
            || parsed.allow_insecure_http
            || admin_url.starts_with("http://")
            || inference_url.starts_with("http://");
        Some(Command::ConnectRemoteServer(ConnectRemoteRequest {
            id,
            name,
            zone,
            inference_url,
            admin_url,
            admin_key,
            api_key: self.extracted_api_key.clone().or(parsed.api_key),
            allow_local_forwarding: self.allow_local_forwarding,
            allow_insecure_http,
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
            .show(|ui| {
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
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .show(|ui| {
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
        Some(Err(err)) => sheet_error_box(ui, p, err),
        None => {}
    }
    if let Some(err) = connect_err {
        sheet_error_box(ui, p, &format!("连接失败：{err}"));
    }
}

impl ShellView {
    pub(super) fn open_remote_pairing_sheet(&mut self, prefill: Option<String>) {
        if self.is_remote_workspace() {
            return;
        }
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

    pub(super) fn remote_pairing_sheet_overlay(&mut self, ui: &mut Ui<'_>) {
        let shown = modal_progress(
            ui,
            "remote-pairing-presence",
            self.remote_sheet_open,
            self.reduce_motion,
        );
        if shown <= 0.01 {
            if !self.remote_sheet_open {
                self.remote_sheet = None;
            }
            return;
        }
        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let state = self.remote_sheet.get_or_insert_with(Default::default);
        if let Some(raw) = self.pending_pairing_prefill.take() {
            state.apply_prefill(&raw, tx.as_ref());
        }
        let p = self.palette;
        let (probe_testing, connect_busy, probe_result, connect_err) =
            self.live.as_ref().map_or((false, false, None, None), |l| {
                let err = match &l.remote_connect_result {
                    Some(Err(e)) => Some(e.clone()),
                    _ => None,
                };
                (
                    l.remote_probe_testing,
                    l.remote_connect_busy,
                    l.remote_probe_result.clone(),
                    err,
                )
            });
        let (mut close_clicked, mut paste_clicked, mut probe_clicked, mut submit_clicked) =
            (false, false, false, false);

        let modal = modal_window_sized(
            ui,
            &p,
            size::REMOTE_SHEET_W,
            560.0,
            shown,
            !connect_busy,
            |ui| {
                close_clicked |= modal_header_bar(
                    ui,
                    &p,
                    "连接远程服务器",
                    Some("Docker / 云服务器 · 粘贴配对串或填写管理地址"),
                )
                .clicked();
                scroll_column(ui).px(20.0).py(16.0).gap(14.0).show(|ui| {
                ui.column().w_fill().gap(5.0).show(|ui| {
                    ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, "配对串或管理接口地址").font_weight(weight(600));
                        if let Some(mask) = &state.extracted_admin_mask {
                            status_pill(ui, &p, Status::Ok, format!("已隐藏配对密钥 {mask}"));
                        }
                    });
                    ui.row().w_fill().items_center().gap(8.0).show(|ui| {
                        let hero_resp = ui.text_input(&mut state.hero_input)
                            .placeholder("粘贴 zenpie://connect 配对串，或输入 http(s)://服务器IP:3626")
                            .w_fill().autofocus().response();
                        if hero_resp.changed() {
                            let raw = state.hero_input.clone();
                            if looks_like_pairing_uri(&raw) {
                                state.ingest_pairing_text(&raw, tx.as_ref());
                            } else {
                                state.parse_error = None;
                            }
                        }
                        if hero_resp.submitted() && !probe_testing && !connect_busy {
                            if state.admin_key_input.trim().is_empty() { probe_clicked = true; } else { submit_clicked = true; }
                        }
                        paste_clicked |= ui.button("粘贴配对串").icon(IconName::Copy).outline().clicked();
                    });
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        "可直接粘贴 Docker 容器首次启动输出的 zenpie://connect?... 配对码，密钥将立即从输入框隐去并保存至 .zenpie/data/desktop-nodes.json（0600 文件）。",
                    );
                });

                if let Some(err) = &state.parse_error {
                    sheet_error_box(ui, &p, err);
                }

                ui.row().w_fill().gap(10.0).show(|ui| {
                    ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "显示名称（选填）");
                        ui.text_input(&mut state.name_input).placeholder("例如 家里 NAS / 香港云服务器（选填）").w_fill();
                    });
                    ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "管理密钥（zpa_...）");
                        let key_resp = ui.text_input(&mut state.admin_key_input).password().revealable()
                            .placeholder("zpa_...（粘贴配对串时自动填入）").w_fill().response();
                        if key_resp.changed() && state.admin_key_input.trim().is_empty() {
                            state.extracted_admin_mask = None;
                        }
                    });
                });

                ui.checkbox(&mut state.allow_local_forwarding, "同时允许本机直接调用这台服务器的 AI 模型");

                ui.column().w_fill().gap(8.0).show(|ui| {
                    let (_, adv_resp) = ui.row().items_center().gap(4.0).show_with_response(|ui| {
                        ui.icon(if state.advanced_open { IconName::ChevronDown } else { IconName::ChevronRight })
                            .size(12.0).text_color(c(p.text_secondary));
                        label(ui, type_scale::SUB, p.text_secondary, "高级网络选项");
                    });
                    pointer_on_hover(ui, &adv_resp);
                    if adv_resp.clicked() {
                        state.advanced_open = !state.advanced_open;
                    }
                    if state.advanced_open {
                        ui.column().w_fill().p(10.0).gap(8.0).rounded(size::CARD_RADIUS)
                            .bg(c(p.surface_container)).border(1.0, c(p.hairline)).show(|ui| {
                                ui.column().w_fill().gap(4.0).show(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, "AI 接口地址（默认 :3625）");
                                    ui.text_input(&mut state.inference_url_input).placeholder("默认自动按 3625 端口或反向代理推导").w_fill();
                                });
                                ui.checkbox(&mut state.allow_insecure_http, "允许使用 HTTP 连接（内网、局域网或自建服务无需 HTTPS）");
                            });
                    }
                });

                render_probe_status_strip(ui, &p, probe_testing, probe_result.as_ref(), connect_err.as_deref());
            });

                modal_footer_bar(ui, &p, |ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .show(|ui| {
                            probe_clicked |= ui
                                .button(if probe_testing {
                                    "正在测试…"
                                } else {
                                    "测试连接"
                                })
                                .outline()
                                .disabled(probe_testing || connect_busy)
                                .clicked();
                            let (c, s) = sheet_cancel_save(
                                ui,
                                connect_busy,
                                if connect_busy {
                                    "正在连接…"
                                } else {
                                    "保存并连接"
                                },
                            );
                            close_clicked |= c;
                            submit_clicked |= s;
                        });
                });
            },
        );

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
        if close_clicked || (modal.should_close() && !connect_busy) {
            self.close_remote_pairing_sheet();
        }
    }
}
