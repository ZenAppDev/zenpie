//! 「连接远程服务器」一键粘贴配对弹窗（`480px`，`Presence` 动效退场卸载，密钥即时提取与脱敏）。

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::NetworkZone;

use super::components::{
    c, hairline_h, info_pill, mono, scaled_rem, shadow_overlay, status_pill, text, weight,
};
use super::motion::{mount_gated_shimmer, sample_presence, state_layer_hover};
use super::overlays::with_test_selector;
use super::*;
use crate::federation::{
    derive_endpoints, infer_network_zone, looks_like_pairing_uri, mask_secret_preview,
    parse_connect_input, parse_pairing_uri, zone_label,
};
use crate::pages::Status;
use crate::session::{Command, ConnectRemoteRequest, RemoteProbeReport};
use crate::tokens::{Palette, size, type_scale};

/// 强持有于 `ShellView` 的远程服务器配对子视图。
pub(super) struct RemotePairingSheetView {
    hero_input: Entity<InputState>,
    name_input: Entity<InputState>,
    admin_key_input: Entity<InputState>,
    inference_url_input: Entity<InputState>,
    extracted_api_key: Option<String>,
    extracted_admin_mask: Option<String>,
    parse_error: Option<String>,
    allow_local_forwarding: bool,
    allow_insecure_http: bool,
    advanced_open: bool,
    suppress_hero_change: bool,
    tx: Option<UnboundedSender<Command>>,
    _subs: Vec<Subscription>,
}

impl RemotePairingSheetView {
    pub(super) fn new(
        prefill: Option<String>,
        tx: Option<UnboundedSender<Command>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let hero_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴 zenpie://connect 配对串，或输入 http(s)://服务器IP:3626")
        });
        let name_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("例如 家里 NAS / 香港云服务器（选填）")
        });
        let admin_key_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("zp_adm_...（粘贴配对串时自动填入）")
        });
        let inference_url_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("默认自动按 3625 端口或反向代理推导")
        });

        hero_input.focus_handle(cx).focus(window, cx);

        let hero_sub = cx.subscribe_in(
            &hero_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if !matches!(event, InputEvent::Change) || this.suppress_hero_change {
                    return;
                }
                let raw = state.read(cx).value().to_string();
                if looks_like_pairing_uri(&raw) {
                    this.ingest_pairing_text(&raw, window, cx);
                } else {
                    this.parse_error = None;
                    cx.notify();
                }
            },
        );
        let key_sub = cx.subscribe_in(
            &admin_key_input,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    let val = state.read(cx).value().to_string();
                    if val.trim().is_empty() {
                        this.extracted_admin_mask = None;
                    }
                    cx.notify();
                }
            },
        );

        let mut view = Self {
            hero_input,
            name_input,
            admin_key_input,
            inference_url_input,
            extracted_api_key: None,
            extracted_admin_mask: None,
            parse_error: None,
            allow_local_forwarding: true,
            allow_insecure_http: false,
            advanced_open: false,
            suppress_hero_change: false,
            tx,
            _subs: vec![hero_sub, key_sub],
        };

        if let Some(raw) = prefill
            && !raw.trim().is_empty()
        {
            view.apply_prefill(&raw, window, cx);
        }
        view
    }

    pub(super) fn set_tx(&mut self, tx: Option<UnboundedSender<Command>>) {
        self.tx = tx;
    }

    pub(super) fn apply_prefill(&mut self, raw: &str, window: &mut Window, cx: &mut Context<Self>) {
        if looks_like_pairing_uri(raw) {
            self.ingest_pairing_text(raw, window, cx);
            return;
        }
        if let Ok((adm, inf)) = derive_endpoints(raw, None, None) {
            self.suppress_hero_change = true;
            self.hero_input
                .update(cx, |s, cx| s.set_value(adm.clone(), window, cx));
            self.suppress_hero_change = false;
            self.inference_url_input
                .update(cx, |s, cx| s.set_value(inf, window, cx));
            self.allow_insecure_http = adm.starts_with("http://");
            self.parse_error = None;
            cx.notify();
        } else {
            self.suppress_hero_change = true;
            self.hero_input
                .update(cx, |s, cx| s.set_value(raw.trim().to_string(), window, cx));
            self.suppress_hero_change = false;
            cx.notify();
        }
    }

    /// 解析 `zenpie://connect?...`（含 `docker logs` 边框包裹文本），立即从明文输入框清除密钥并触发后台探活。
    pub(super) fn ingest_pairing_text(
        &mut self,
        raw: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match parse_pairing_uri(raw) {
            Ok(parsed) => {
                self.suppress_hero_change = true;
                self.hero_input.update(cx, |s, cx| {
                    s.set_value(parsed.admin_url.clone(), window, cx)
                });
                self.suppress_hero_change = false;

                if !parsed.name.is_empty() {
                    self.name_input
                        .update(cx, |s, cx| s.set_value(parsed.name.clone(), window, cx));
                }
                self.inference_url_input.update(cx, |s, cx| {
                    s.set_value(parsed.inference_url.clone(), window, cx)
                });
                self.extracted_api_key = parsed.api_key;
                self.allow_insecure_http = parsed.allow_insecure_http;

                if let Some(adm_key) = parsed.admin_key {
                    self.admin_key_input
                        .update(cx, |s, cx| s.set_value(adm_key.clone(), window, cx));
                    self.extracted_admin_mask = Some(mask_secret_preview(&adm_key));
                    self.parse_error = None;
                    if let Some(tx) = &self.tx {
                        let _ = tx.send(Command::ProbeRemoteServer {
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
                    self.suppress_hero_change = true;
                    self.hero_input
                        .update(cx, |s, cx| s.set_value(String::new(), window, cx));
                    self.suppress_hero_change = false;
                }
                self.parse_error = Some(err.to_string());
            }
        }
        cx.notify();
    }

    pub(super) fn trigger_probe(&mut self, cx: &mut Context<Self>) {
        let raw_addr = self.hero_input.read(cx).value().trim().to_string();
        let admin_key = self.admin_key_input.read(cx).value().trim().to_string();
        if raw_addr.is_empty() {
            self.parse_error = Some("请先粘贴配对串或输入远程服务器地址".into());
            cx.notify();
            return;
        }
        let admin_url = match parse_connect_input(&raw_addr) {
            Ok(parsed) => parsed.admin_url,
            Err(_) => match derive_endpoints(&raw_addr, None, None) {
                Ok((adm, _)) => adm,
                Err(e) => {
                    self.parse_error = Some(e.to_string());
                    cx.notify();
                    return;
                }
            },
        };
        if admin_key.is_empty() {
            self.parse_error =
                Some("请填写管理密钥（zp_adm_...），或直接粘贴完整 zenpie://connect 配对串".into());
            cx.notify();
            return;
        }
        self.parse_error = None;
        if let Some(tx) = &self.tx {
            let _ = tx.send(Command::ProbeRemoteServer {
                admin_url,
                admin_key,
            });
        }
        cx.notify();
    }

    pub(super) fn submit_connect(&mut self, cx: &mut Context<Self>) {
        let raw_addr = self.hero_input.read(cx).value().trim().to_string();
        let admin_key_input = self.admin_key_input.read(cx).value().trim().to_string();
        let name_input = self.name_input.read(cx).value().trim().to_string();
        let custom_inf = self.inference_url_input.read(cx).value().trim().to_string();

        if raw_addr.is_empty() {
            self.parse_error = Some("请先粘贴配对串或输入远程服务器地址".into());
            cx.notify();
            return;
        }
        let parsed = match parse_connect_input(&raw_addr) {
            Ok(p) => p,
            Err(e) => {
                self.parse_error = Some(e.to_string());
                cx.notify();
                return;
            }
        };
        let admin_key = if !admin_key_input.is_empty() {
            admin_key_input
        } else if let Some(k) = parsed.admin_key.clone() {
            k
        } else {
            self.parse_error =
                Some("请填写管理密钥（zp_adm_...），或直接粘贴完整 zenpie://connect 配对串".into());
            cx.notify();
            return;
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

        if let Some(tx) = &self.tx {
            let _ = tx.send(Command::ConnectRemoteServer(ConnectRemoteRequest {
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
            }));
        }
        cx.notify();
    }

    #[cfg(test)]
    pub(super) fn hero_value(&self, cx: &App) -> String {
        self.hero_input.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub(super) fn admin_key_value(&self, cx: &App) -> String {
        self.admin_key_input.read(cx).value().to_string()
    }

    #[cfg(test)]
    pub(super) fn extracted_mask(&self) -> Option<&str> {
        self.extracted_admin_mask.as_deref()
    }
}

impl Render for RemotePairingSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let dark = cx.theme().mode.is_dark();
        let p = if dark {
            Palette::for_preset(ThemePreset::GraphiteDark, AccentPreset::Graphite)
        } else {
            Palette::for_preset(ThemePreset::GraphiteLight, AccentPreset::Graphite)
        };
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                text(type_scale::BODY, p.text_primary, "配对串或管理接口地址")
                                    .font_weight(weight(600)),
                            )
                            .when_some(self.extracted_admin_mask.clone(), |d, mask| {
                                d.child(status_pill(
                                    &p,
                                    Status::Ok,
                                    format!("已隐藏配对密钥 {mask}"),
                                ))
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(Input::new(&self.hero_input)))
                            .child(
                                with_test_selector(div(), || "remote-sheet-paste-btn".to_string())
                                    .child(
                                        Button::new("remote-sheet-paste")
                                            .label("粘贴配对串")
                                            .icon(IconName::Copy)
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                if let Some(text) = cx
                                                    .read_from_clipboard()
                                                    .and_then(|item| item.text())
                                                    && !text.trim().is_empty()
                                                {
                                                    this.apply_prefill(&text, window, cx);
                                                } else {
                                                    this.parse_error = Some(
                                                        "剪贴板为空，请先复制配对串或服务器地址"
                                                            .into(),
                                                    );
                                                    cx.notify();
                                                }
                                            })),
                                    ),
                            ),
                    )
                    .child(text(
                        type_scale::CAPTION,
                        p.text_secondary,
                        "可直接粘贴 Docker 容器首次启动输出的 zenpie://connect?... 配对码，密钥将立即从输入框隐去并存入系统安全钥匙串。",
                    )),
            )
            .when_some(self.parse_error.clone(), |d, err| {
                d.child(
                    div()
                        .w_full()
                        .px(px(10.))
                        .py(px(7.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .bg(c(p.error_soft))
                        .border_1()
                        .border_color(c(p.error).opacity(0.30))
                        .child(text(type_scale::SUB, p.error, err)),
                )
            })
            .child(
                div()
                    .w_full()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(text(type_scale::SUB, p.text_secondary, "显示名称（选填）"))
                            .child(Input::new(&self.name_input)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(text(type_scale::SUB, p.text_secondary, "管理密钥（zp_adm_...）"))
                            .child(Input::new(&self.admin_key_input).mask_toggle()),
                    ),
            )
            .child(
                Checkbox::new("remote-sheet-local-forwarding")
                    .label("同时允许本机直接调用这台服务器的 AI 模型")
                    .checked(self.allow_local_forwarding)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.allow_local_forwarding = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("remote-sheet-toggle-advanced")
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .gap(px(4.))
                            .child(
                                Icon::new(if self.advanced_open {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(px(12.))
                                .text_color(c(p.text_secondary)),
                            )
                            .child(text(type_scale::SUB, p.text_secondary, "高级网络选项"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.advanced_open = !this.advanced_open;
                                cx.notify();
                            })),
                    )
                    .when(self.advanced_open, |d| {
                        d.child(
                            div()
                                .p(px(10.))
                                .rounded(px(size::CARD_RADIUS))
                                .bg(c(p.surface_container))
                                .border_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .flex_col()
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(4.))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            "AI 接口地址（默认 :3625）",
                                        ))
                                        .child(Input::new(&self.inference_url_input)),
                                )
                                .child(
                                    Checkbox::new("remote-sheet-allow-http")
                                        .label("确认在受信任的局域网或 VPN 内，允许使用 HTTP 连接")
                                        .checked(self.allow_insecure_http)
                                        .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                            this.allow_insecure_http = *checked;
                                            cx.notify();
                                        })),
                                ),
                        )
                    }),
            )
    }
}

fn render_probe_status_strip(
    p: &Palette,
    testing: bool,
    result: Option<&Result<RemoteProbeReport, String>>,
    cx: &App,
) -> Option<AnyElement> {
    if let Some(shimmer) = mount_gated_shimmer(
        p,
        "remote-probe-shimmer",
        "正在连接远程服务器管理接口并核对密钥…",
        testing,
        true,
    ) {
        return Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.surface_container))
                .child(shimmer)
                .into_any_element(),
        );
    }
    match result {
        Some(Ok(rep)) => Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.ok_soft))
                .border_1()
                .border_color(c(p.ok).opacity(0.28))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(status_pill(
                    p,
                    Status::Ok,
                    format!(
                        "连接正常 · v{} · {} · {} ms",
                        rep.version,
                        zone_label(rep.zone),
                        rep.latency_ms
                    ),
                ))
                .child(mono(
                    p.text_secondary,
                    format!("{} 个可用模型", rep.model_count),
                    cx,
                ))
                .into_any_element(),
        ),
        Some(Err(err)) => Some(
            div()
                .w_full()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(size::COMPACT_TRACK_RADIUS))
                .bg(c(p.error_soft))
                .border_1()
                .border_color(c(p.error).opacity(0.28))
                .child(text(type_scale::SUB, p.error, err.clone()))
                .into_any_element(),
        ),
        None => None,
    }
}

impl ShellView {
    /// 打开「连接远程服务器」一键粘贴配对弹窗（支持可选的 `zenpie://connect` 或地址预填）。
    pub(super) fn open_remote_pairing_sheet(
        &mut self,
        prefill: Option<String>,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        self.appearance_menu_open = false;
        self.federation_menu_open = false;
        if let Some(live) = &mut self.live {
            live.remote_probe_result = None;
            live.remote_connect_result = None;
        }
        *self.remote_sheet.borrow_mut() = None;
        self.pending_pairing_prefill = prefill;
        self.remote_sheet_open = true;
        self.overlay_epoch = self.overlay_epoch.wrapping_add(1);
        cx.notify();
    }

    pub(super) fn close_remote_pairing_sheet(&mut self, cx: &mut Context<Self>) {
        self.remote_sheet_open = false;
        self.pending_pairing_prefill = None;
        cx.notify();
    }

    pub(super) fn remote_pairing_sheet_overlay(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let sample = sample_presence(
            "remote-pairing-presence",
            self.remote_sheet_open,
            window,
            cx,
        );
        if !sample.should_render() {
            // Presence 完全退场后释放子视图与全部订阅，保证 0% 空闲内存/GPU 开销
            *self.remote_sheet.borrow_mut() = None;
            return None;
        }
        let opacity = sample.progress;
        let offset_y = 8.0 * (1.0 - sample.progress);

        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let prefill = self.pending_pairing_prefill.take();
        let sheet_entity = {
            let mut slot = self.remote_sheet.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.update(cx, |v, cx| {
                    v.set_tx(tx);
                    if let Some(raw) = prefill {
                        v.apply_prefill(&raw, window, cx);
                    }
                });
                existing.clone()
            } else {
                let created = cx.new(|cx| RemotePairingSheetView::new(prefill, tx, window, cx));
                *slot = Some(created.clone());
                created
            }
        };

        let p = *self.palette();
        let probe_testing = self.live.as_ref().is_some_and(|l| l.remote_probe_testing);
        let connect_busy = self.live.as_ref().is_some_and(|l| l.remote_connect_busy);
        let probe_strip = render_probe_status_strip(
            &p,
            probe_testing,
            self.live
                .as_ref()
                .and_then(|l| l.remote_probe_result.as_ref()),
            cx,
        );

        let sheet_for_probe = sheet_entity.clone();
        let sheet_for_submit = sheet_entity.clone();

        let card = with_test_selector(div(), || "remote-pairing-sheet-card".to_string())
            .occlude()
            .w(px(size::REMOTE_SHEET_W))
            .mt(px(offset_y))
            .p(px(18.))
            .rounded(px(size::SHEET_RADIUS))
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_1()
            .border_color(c(p.border_strong))
            .shadow(shadow_overlay(&p))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(info_pill(&p, "Docker / 远程"))
                            .child(
                                div()
                                    .text_size(scaled_rem(16.))
                                    .font_weight(weight(600))
                                    .text_color(c(p.text_primary))
                                    .child("连接远程服务器"),
                            ),
                    )
                    .child(
                        div()
                            .id("remote-sheet-close-x")
                            .size(px(28.))
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|d| d.bg(state_layer_hover(&p, false)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Close)
                                    .size(px(14.))
                                    .text_color(c(p.text_secondary)),
                            )
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.close_remote_pairing_sheet(cx);
                            })),
                    ),
            )
            .child(sheet_entity)
            .when_some(probe_strip, |d, strip| d.child(strip))
            .child(hairline_h(&p))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        with_test_selector(div(), || "remote-sheet-probe-btn".to_string()).child(
                            Button::new("remote-sheet-probe")
                                .label(if probe_testing {
                                    "正在测试…"
                                } else {
                                    "测试连接"
                                })
                                .outline()
                                .compact()
                                .disabled(probe_testing || connect_busy)
                                .on_click(cx.listener(move |_, _, _, cx| {
                                    sheet_for_probe.update(cx, |v, cx| v.trigger_probe(cx));
                                })),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("remote-sheet-cancel")
                                    .label("取消")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.close_remote_pairing_sheet(cx);
                                    })),
                            )
                            .child(
                                with_test_selector(div(), || "remote-sheet-submit-btn".to_string())
                                    .child(
                                        Button::new("remote-sheet-submit")
                                            .label(if connect_busy {
                                                "正在连接…"
                                            } else {
                                                "保存并连接"
                                            })
                                            .primary()
                                            .compact()
                                            .disabled(connect_busy)
                                            .on_click(cx.listener(move |_, _, _, cx| {
                                                sheet_for_submit
                                                    .update(cx, |v, cx| v.submit_connect(cx));
                                            })),
                                    ),
                            ),
                    ),
            );

        Some(
            div()
                .id("remote-pairing-backdrop")
                .occlude()
                .absolute()
                .inset_0()
                .pt(px(64.))
                .opacity(opacity)
                .bg(Hsla::black().opacity(if p.is_dark() { 0.50 } else { 0.24 }))
                .flex()
                .items_start()
                .justify_center()
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.close_remote_pairing_sheet(cx);
                }))
                .child(card)
                .into_any_element(),
        )
    }
}
