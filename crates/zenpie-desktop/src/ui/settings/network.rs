use gpui_kit::base::Disableable;
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{NetworkConfigDto, NetworkTestResultDto};

use super::{
    DEFAULT_PROXY_TEST_URL, friendly_proxy_source, network_index_to_mode, network_mode_to_index,
};
use crate::session::Command;
use crate::ui::components::{
    c, mono, page_header_bar, scroll_column, section_heading, text, tonal_section, weight,
};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;
use crate::ui::*;

impl ShellView {
    #[inline(never)]
    pub(super) fn live_network_settings_page(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *self.palette();
        let view = {
            let mut slot = self.network_view.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.clone()
            } else {
                let created = cx.new(|_| NetworkSettingsView::new(p, live));
                *slot = Some(created.clone());
                created
            }
        };

        view.update(cx, |v, cx| {
            if v.sync(p, live) {
                cx.notify();
            }
        });

        self.padded()
            .child(scroll_column("live-settings-network-scroll").child(view))
            .into_any_element()
    }
}

pub(super) struct NetworkInputs {
    pub(super) http_proxy: Entity<InputState>,
    pub(super) https_proxy: Entity<InputState>,
    all_proxy: Entity<InputState>,
    no_proxy: Entity<InputState>,
    pub(super) test_url: Entity<InputState>,
    _subs: Vec<Subscription>,
}

pub(in crate::ui) struct NetworkSettingsView {
    palette: Palette,
    tx: UnboundedSender<Command>,
    saved_config: NetworkConfigDto,
    mode_idx: usize,
    saved_test_url: String,
    pub(super) inputs: Option<NetworkInputs>,
    pub(super) dirty: bool,
    seen_config_seq: u64,
    save_requested_at_seq: Option<u64>,
    testing: bool,
    test_result: Option<Result<NetworkTestResultDto, String>>,
}

impl NetworkSettingsView {
    fn new(palette: Palette, live: &LiveMatrix) -> Self {
        Self {
            palette,
            tx: live.tx.clone(),
            mode_idx: network_mode_to_index(&live.network_config.mode),
            saved_config: live.network_config.clone(),
            saved_test_url: DEFAULT_PROXY_TEST_URL.to_string(),
            inputs: None,
            dirty: false,
            seen_config_seq: live.network_config_seq,
            save_requested_at_seq: None,
            testing: live.network_testing,
            test_result: live.network_test_result.clone(),
        }
    }

    fn sync(&mut self, palette: Palette, live: &LiveMatrix) -> bool {
        self.tx = live.tx.clone();
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.testing != live.network_testing {
            self.testing = live.network_testing;
            changed = true;
        }
        if self.test_result != live.network_test_result {
            self.test_result = live.network_test_result.clone();
            changed = true;
        }

        let confirmed_save = self
            .save_requested_at_seq
            .is_some_and(|req_seq| live.network_config_seq > req_seq);
        if confirmed_save {
            self.save_requested_at_seq = None;
            if self.dirty {
                self.dirty = false;
                changed = true;
            }
            if self.saved_config != live.network_config {
                self.saved_config = live.network_config.clone();
                self.mode_idx = network_mode_to_index(&self.saved_config.mode);
                changed = true;
            }
        } else if !self.dirty && self.saved_config != live.network_config {
            self.saved_config = live.network_config.clone();
            self.mode_idx = network_mode_to_index(&self.saved_config.mode);
            // Force refresh of proxy inputs on next render if not dirty (preserving `saved_test_url`).
            self.inputs = None;
            changed = true;
        } else if self.saved_config.effective_source != live.network_config.effective_source
            || self.saved_config.effective_proxy != live.network_config.effective_proxy
        {
            // Always keep read-only effective proxy summary fresh even while editing.
            self.saved_config.effective_source = live.network_config.effective_source.clone();
            self.saved_config.effective_proxy = live.network_config.effective_proxy.clone();
            changed = true;
        }
        self.seen_config_seq = live.network_config_seq;
        changed
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.inputs.is_some() {
            return;
        }
        let cfg = &self.saved_config;
        let http_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.http_proxy.clone().unwrap_or_default())
                .placeholder("http://127.0.0.1:7897")
        });
        let https_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.https_proxy.clone().unwrap_or_default())
                .placeholder("http://127.0.0.1:7897")
        });
        let all_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.all_proxy.clone().unwrap_or_default())
                .placeholder("socks5://127.0.0.1:7890")
        });
        let no_proxy = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(cfg.no_proxy.clone())
                .placeholder("localhost,127.0.0.1,::1,.local")
        });
        let initial_test_url = self.saved_test_url.clone();
        let test_url = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(initial_test_url)
                .placeholder(DEFAULT_PROXY_TEST_URL)
        });
        let mut subs: Vec<Subscription> = [&http_proxy, &https_proxy, &all_proxy, &no_proxy]
            .into_iter()
            .map(|input| {
                cx.subscribe_in(input, window, |this, _, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        this.save_requested_at_seq = None;
                        if !this.dirty {
                            this.dirty = true;
                            cx.notify();
                        }
                    }
                })
            })
            .collect();
        subs.push(cx.subscribe_in(
            &test_url,
            window,
            |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.saved_test_url = state.read(cx).value().to_string();
                }
            },
        ));
        self.inputs = Some(NetworkInputs {
            http_proxy,
            https_proxy,
            all_proxy,
            no_proxy,
            test_url,
            _subs: subs,
        });
    }

    fn current_test_url(&self, cx: &App) -> Option<String> {
        let raw = match &self.inputs {
            Some(inp) => inp.test_url.read(cx).value().trim().to_string(),
            None => self.saved_test_url.trim().to_string(),
        };
        if raw.is_empty() {
            Some(DEFAULT_PROXY_TEST_URL.to_string())
        } else {
            Some(raw)
        }
    }

    fn build_draft_config(&self, cx: &App) -> NetworkConfigDto {
        let opt_val = |ent: &Entity<InputState>| -> Option<String> {
            let s = ent.read(cx).value().trim().to_string();
            (!s.is_empty()).then_some(s)
        };
        let (http_proxy, https_proxy, all_proxy, no_proxy) = match &self.inputs {
            Some(inp) => (
                opt_val(&inp.http_proxy),
                opt_val(&inp.https_proxy),
                opt_val(&inp.all_proxy),
                inp.no_proxy.read(cx).value().trim().to_string(),
            ),
            None => (
                self.saved_config.http_proxy.clone(),
                self.saved_config.https_proxy.clone(),
                self.saved_config.all_proxy.clone(),
                self.saved_config.no_proxy.clone(),
            ),
        };
        NetworkConfigDto {
            mode: network_index_to_mode(self.mode_idx).to_string(),
            http_proxy,
            https_proxy,
            all_proxy,
            no_proxy,
            effective_source: self.saved_config.effective_source.clone(),
            effective_proxy: self.saved_config.effective_proxy.clone(),
        }
    }
}

impl Render for NetworkSettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_inputs(window, cx);
        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let mode_labels = ["跟随系统代理", "自定义代理", "直连网络"];

        let mut mode_track = div()
            .flex()
            .p(px(3.))
            .gap(px(2.))
            .rounded_full()
            .bg(c(p.segment_track()));
        for (i, label) in mode_labels.into_iter().enumerate() {
            let active = self.mode_idx == i;
            let fg = if active {
                p.on_primary_container()
            } else {
                p.text_secondary
            };
            mode_track = mode_track.child(
                div()
                    .debug_selector(move || format!("net-mode-{i}"))
                    .id(SharedString::from(format!("net-mode-{i}")))
                    .h(px(30.))
                    .px(px(14.))
                    .rounded_full()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .when(active, |d| d.bg(c(p.primary_container())))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .child(
                        text(type_scale::SUB, fg, label)
                            .font_weight(weight(if active { 600 } else { 500 }))
                            .whitespace_nowrap(),
                    )
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        if this.mode_idx != i {
                            this.mode_idx = i;
                            this.dirty = true;
                            this.save_requested_at_seq = None;
                            cx.notify();
                        }
                    })),
            );
        }

        let effective_summary = match (
            self.saved_config.effective_source.as_deref(),
            self.saved_config
                .effective_proxy
                .as_deref()
                .filter(|s| !s.trim().is_empty()),
        ) {
            (Some(src), Some(proxy)) => {
                format!("当前生效：{} · {proxy}", friendly_proxy_source(src))
            }
            (Some(src), None) => format!("当前生效：{}", friendly_proxy_source(src)),
            (None, Some(proxy)) => format!("当前生效：{proxy}"),
            (None, None) => "当前生效：自动检测系统代理".into(),
        };

        let mut proxy_card = tonal_section(&p)
            .p(px(20.))
            .gap(px(16.))
            .child(section_heading(
                &p,
                IconName::Globe,
                "代理连接模式",
                Some(text(type_scale::SUB, p.text_secondary, effective_summary).into_any_element()),
            ))
            .child(div().flex().child(mode_track));

        if self.mode_idx == 1
            && let Some(inp) = &self.inputs
        {
            proxy_card = proxy_card.child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(
                                div()
                                    .debug_selector(|| "net-http-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(type_scale::SUB, p.text_primary, "HTTP 代理"))
                                    .child(Input::new(&inp.http_proxy)),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "net-https-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(type_scale::SUB, p.text_primary, "HTTPS 代理"))
                                    .child(Input::new(&inp.https_proxy)),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .gap(px(12.))
                            .child(
                                div()
                                    .debug_selector(|| "net-all-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        "SOCKS / 全部代理（ALL_PROXY）",
                                    ))
                                    .child(Input::new(&inp.all_proxy)),
                            )
                            .child(
                                div()
                                    .debug_selector(|| "net-no-proxy-input".to_string())
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_col()
                                    .gap(px(5.))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_primary,
                                        "不走代理的地址（NO_PROXY）",
                                    ))
                                    .child(Input::new(&inp.no_proxy)),
                            ),
                    ),
            );
        } else if self.mode_idx == 0 {
            proxy_card = proxy_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "自动读取系统网络代理或环境变量（HTTP_PROXY / HTTPS_PROXY / ALL_PROXY），适合日常开箱即用。",
            ));
        } else {
            proxy_card = proxy_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "忽略系统代理与环境变量，所有出站请求直接连接目标服务器。",
            ));
        }

        if let Some(inp) = &self.inputs {
            proxy_card = proxy_card.child(
                div()
                    .pt(px(12.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(text(
                        type_scale::SUB,
                        p.text_primary,
                        "连通性测试地址（支持 http:// 与 https://）",
                    ))
                    .child(
                        div()
                            .debug_selector(|| "net-test-url-input".to_string())
                            .w_full()
                            .child(Input::new(&inp.test_url)),
                    ),
            );
        }

        proxy_card = proxy_card.child(
            div()
                .pt(px(12.))
                .border_t_1()
                .border_color(c(p.outline_variant()))
                .flex()
                .items_center()
                .justify_between()
                .gap(px(12.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            div().debug_selector(|| "net-save-apply".to_string()).child(
                                Button::new("net-save-apply")
                                    .label("保存并立即生效")
                                    .primary()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cfg = this.build_draft_config(cx);
                                        this.save_requested_at_seq = Some(this.seen_config_seq);
                                        let _ = this.tx.send(Command::SaveNetworkConfig(cfg));
                                        cx.notify();
                                    })),
                            ),
                        )
                        .child(
                            div().debug_selector(|| "net-test-proxy".to_string()).child(
                                Button::new("net-test-proxy")
                                    .label(if self.testing {
                                        "正在测试连通性…"
                                    } else {
                                        "测试代理连通性"
                                    })
                                    .icon(IconName::RefreshCw)
                                    .outline()
                                    .compact()
                                    .disabled(self.testing)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        let cfg = this.build_draft_config(cx);
                                        let test_url = this.current_test_url(cx);
                                        this.testing = true;
                                        let _ = this.tx.send(Command::TestNetworkProxy {
                                            config: Some(cfg),
                                            test_url,
                                        });
                                        cx.notify();
                                    })),
                            ),
                        ),
                )
                .when(self.dirty, |d| {
                    d.child(
                        div()
                            .debug_selector(|| "net-dirty-hint".to_string())
                            .child(text(
                                type_scale::SUB,
                                p.warn,
                                if self.save_requested_at_seq.is_some() {
                                    "正在保存代理更改…"
                                } else {
                                    "有未保存的代理更改"
                                },
                            )),
                    )
                }),
        );

        if let Some(res) = &self.test_result {
            let banner = match res {
                Ok(ok) => {
                    let proxy_note = ok
                        .effective_proxy
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .map(|pr| format!(" · 经由 {pr}"))
                        .unwrap_or_default();
                    div()
                        .debug_selector(|| "net-test-result-ok".to_string())
                        .p(px(12.))
                        .rounded(px(10.))
                        .bg(c(p.ok).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    Icon::new(IconName::CircleCheck)
                                        .size(px(15.))
                                        .text_color(c(p.ok)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    p.ok,
                                    format!(
                                        "代理连通正常 · HTTP {} · {} ms · {}{proxy_note}",
                                        ok.status,
                                        ok.latency_ms,
                                        friendly_proxy_source(&ok.source)
                                    ),
                                )),
                        )
                        .child(mono(p.text_secondary, ok.test_url.clone(), cx))
                }
                Err(err) => div()
                    .debug_selector(|| "net-test-result-err".to_string())
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(c(p.error).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(15.))
                            .text_color(c(p.error)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.error,
                        format!("连通测试失败：{err}"),
                    )),
            };
            proxy_card = proxy_card.child(banner);
        }

        let helper_note = div().px(px(4.)).child(text(
            type_scale::SUB,
            p.text_secondary,
            "仅保存在本机 ~/.zenpie/config/network.toml，不会同步到其他电脑；保存后本地服务、更新检查与插件下载立即生效。",
        ));

        div()
            .w_full()
            .max_w(px(840.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap(px(18.))
            .child(page_header_bar(
                &p,
                "网络与代理",
                Some("统一配置本地服务、模型供应商请求、插件下载与软件更新的网络代理".into()),
                None,
            ))
            .child(proxy_card)
            .child(helper_note)
    }
}
