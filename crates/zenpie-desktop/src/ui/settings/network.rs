//! 设置 -> 网络与代理（全局默认策略、命名多代理网关表、按功能/供应商/AI 工具分流、单行测速与 `network_config_seq` 确认保存）。

use std::collections::BTreeMap;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{
    NetworkConfigDto, NetworkScopeRoutesDto, NetworkTestResultDto, ProxyProfileDto, ProxyTargetDto,
};

use super::network_routing::{
    ProxyTableActions, render_proxy_gateways_card, render_proxy_target_pills,
    render_scope_and_entity_routing_card,
};
use super::{
    DEFAULT_PROXY_TEST_URL, friendly_proxy_source, network_index_to_mode, network_mode_to_index,
};
use crate::session::Command;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c_alpha, hairline_h, label, mono_text, padded_page, page_header_bar, scroll_column,
    section_heading, tonal_section,
};
use crate::ui::state::LiveMatrix;

const NETWORK_LOCAL_STATE_KEY: &str = "settings-network-page-state";

struct PendingNetworkTest {
    config: NetworkConfigDto,
    test_url: Option<String>,
    target: Option<ProxyTargetDto>,
    proxy_url: Option<String>,
}

/// 持久化于 CPUI `local_mut` 中的网络代理草稿与确认序列状态。
#[derive(Debug, Default)]
pub(super) struct NetworkPageState {
    pub(super) initialized: bool,
    pub(super) saved_config: NetworkConfigDto,
    pub(super) mode_idx: usize,
    pub(super) default_target: ProxyTargetDto,
    pub(super) proxies: Vec<ProxyProfileDto>,
    pub(super) scopes: NetworkScopeRoutesDto,
    pub(super) provider_routes: BTreeMap<String, ProxyTargetDto>,
    pub(super) agent_routes: BTreeMap<String, ProxyTargetDto>,
    pub(super) http_proxy: String,
    pub(super) https_proxy: String,
    pub(super) all_proxy: String,
    pub(super) no_proxy: String,
    pub(super) new_proxy_name: String,
    pub(super) new_proxy_url: String,
    pub(super) new_proxy_no_proxy: String,
    pub(super) show_legacy_custom: bool,
    pub(super) test_url: String,
    pub(super) dirty: bool,
    pub(super) seen_config_seq: u64,
    pub(super) save_requested_at_seq: Option<u64>,
    pub(super) testing: bool,
    pub(super) test_result: Option<Result<NetworkTestResultDto, String>>,
}

impl NetworkPageState {
    /// 与后台 `LiveMatrix` 同步配置、有效代理摘要、测试状态与保存确认序列号。
    pub(super) fn sync_from_live(&mut self, live: &LiveMatrix) {
        if !self.initialized {
            self.initialized = true;
            self.saved_config = live.network_config.clone();
            self.load_fields_from_saved();
            self.test_url = DEFAULT_PROXY_TEST_URL.to_string();
            self.dirty = false;
            self.seen_config_seq = live.network_config_seq;
            self.save_requested_at_seq = None;
            self.testing = live.network_testing;
            self.test_result = live.network_test_result.clone();
            return;
        }

        self.testing = live.network_testing;
        self.test_result = live.network_test_result.clone();

        let confirmed_save = self
            .save_requested_at_seq
            .is_some_and(|req_seq| live.network_config_seq > req_seq);
        if confirmed_save {
            self.save_requested_at_seq = None;
            self.dirty = false;
            if self.saved_config != live.network_config {
                self.saved_config = live.network_config.clone();
                self.load_fields_from_saved();
            }
        } else if !self.dirty && self.saved_config != live.network_config {
            self.saved_config = live.network_config.clone();
            self.load_fields_from_saved();
        } else if self.saved_config.effective_source != live.network_config.effective_source
            || self.saved_config.effective_proxy != live.network_config.effective_proxy
        {
            self.saved_config.effective_source = live.network_config.effective_source.clone();
            self.saved_config.effective_proxy = live.network_config.effective_proxy.clone();
        }
        self.seen_config_seq = live.network_config_seq;
    }

    pub(super) fn load_fields_from_saved(&mut self) {
        self.mode_idx = network_mode_to_index(&self.saved_config.mode);
        self.default_target = match &self.saved_config.default_target {
            ProxyTargetDto::Inherit => match self.mode_idx {
                2 => ProxyTargetDto::Direct,
                _ => ProxyTargetDto::System,
            },
            explicit => explicit.clone(),
        };
        self.proxies = self.saved_config.proxies.clone();
        self.scopes = self.saved_config.scopes.clone();
        self.provider_routes = self.saved_config.provider_routes.clone();
        self.agent_routes = self.saved_config.agent_routes.clone();
        self.http_proxy = self.saved_config.http_proxy.clone().unwrap_or_default();
        self.https_proxy = self.saved_config.https_proxy.clone().unwrap_or_default();
        self.all_proxy = self.saved_config.all_proxy.clone().unwrap_or_default();
        self.no_proxy = self.saved_config.no_proxy.clone();
        self.show_legacy_custom = self.mode_idx == 1 && self.proxies.is_empty();
    }

    pub(super) fn reset_to_saved(&mut self) {
        self.load_fields_from_saved();
        self.new_proxy_name.clear();
        self.new_proxy_url.clear();
        self.new_proxy_no_proxy.clear();
        self.dirty = false;
        self.save_requested_at_seq = None;
    }

    pub(super) fn current_test_url(&self) -> Option<String> {
        let trimmed = self.test_url.trim();
        if trimmed.is_empty() {
            Some(DEFAULT_PROXY_TEST_URL.to_string())
        } else {
            Some(trimmed.to_string())
        }
    }

    pub(super) fn build_draft_config(&self) -> NetworkConfigDto {
        let opt_val = |raw: &str| -> Option<String> {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let default_target = if self.mode_idx == 1 {
            ProxyTargetDto::Inherit
        } else {
            self.default_target.clone()
        };
        NetworkConfigDto {
            mode: network_index_to_mode(self.mode_idx).to_string(),
            http_proxy: opt_val(&self.http_proxy),
            https_proxy: opt_val(&self.https_proxy),
            all_proxy: opt_val(&self.all_proxy),
            no_proxy: self.no_proxy.trim().to_string(),
            effective_source: self.saved_config.effective_source.clone(),
            effective_proxy: self.saved_config.effective_proxy.clone(),
            default_target,
            proxies: self.proxies.clone(),
            scopes: self.scopes.clone(),
            provider_routes: self.provider_routes.clone(),
            agent_routes: self.agent_routes.clone(),
            plugin_routes: self.saved_config.plugin_routes.clone(),
        }
    }
}

impl ShellView {
    /// 渲染「设置 -> 网络与代理」完整页面。
    pub(super) fn live_network_settings_page(&mut self, ui: &mut Ui<'_>) {
        let p = self.palette;
        let Some(live) = self.live.as_ref() else {
            padded_page(ui).gap(16.0).children(|ui| {
                page_header_bar(
                    ui,
                    &p,
                    "网络与代理",
                    Some("统一配置全局默认代理、多代理网关表，以及按功能、供应商与 AI 工具的分流策略"),
                    |_| {},
                );
                scroll_column(ui).gap(16.0).children(|ui| {
                    tonal_section(ui, &p).p(20.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "正在连接本地服务…");
                    });
                });
            });
            return;
        };

        let mut state: NetworkPageState = ui.local_mut(
            NETWORK_LOCAL_STATE_KEY,
            NetworkPageState::default,
            std::mem::take,
        );
        state.sync_from_live(live);

        let effective_summary = match (
            state.saved_config.effective_source.as_deref(),
            state
                .saved_config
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

        let mut save_cmd: Option<NetworkConfigDto> = None;
        let mut test_cmd: Option<PendingNetworkTest> = None;
        let mut table_actions = ProxyTableActions::default();

        padded_page(ui).gap(16.0).children(|ui| {
            page_header_bar(
                ui,
                &p,
                "网络与代理",
                Some("统一配置全局默认代理、多代理网关表，以及按功能、供应商与 AI 工具的分流策略"),
                |_| {},
            );

            scroll_column(ui).gap(16.0).children(|ui| {
                // Card 1: Global default outbound strategy + NO_PROXY + save/test bar
                tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
                    section_heading(ui, &p, IconName::Globe, "全局默认策略", |ui| {
                        label(ui, type_scale::SUB, p.text_secondary, &effective_summary);
                    });

                    let displayed_default = if state.mode_idx == 1 {
                        ProxyTargetDto::Inherit
                    } else {
                        state.default_target.clone()
                    };
                    if let Some(next_default) = render_proxy_target_pills(
                        ui,
                        &p,
                        &displayed_default,
                        &state.proxies,
                        false,
                    ) {
                        state.mode_idx = match &next_default {
                            ProxyTargetDto::Direct => 2,
                            _ => 0,
                        };
                        state.default_target = next_default;
                        state.dirty = true;
                        state.save_requested_at_seq = None;
                    }

                    let strategy_hint = match &state.default_target {
                        ProxyTargetDto::Direct if state.mode_idx != 1 => {
                            "忽略系统代理与环境变量，默认所有出站请求直接连接目标服务器。"
                        }
                        ProxyTargetDto::Profile(_) if state.mode_idx != 1 => {
                            "默认所有未单独分流的出站请求都通过选中的命名代理网关转发。"
                        }
                        _ if state.mode_idx == 1 => {
                            "当前处于传统 HTTP/HTTPS/ALL_PROXY 自定义模式；推荐改用下方「代理网关表」管理多台代理。"
                        }
                        _ => {
                            "自动读取系统网络代理或环境变量（HTTP_PROXY / HTTPS_PROXY / ALL_PROXY），开箱即用。"
                        }
                    };
                    label(ui, type_scale::SUB, p.text_secondary, strategy_hint);

                    // Global NO_PROXY & test URL row
                    hairline_h(ui, &p);
                    ui.row().w_fill().gap(12.0).children(|ui| {
                        ui.column().w_fill().gap(5.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "全局不走代理的地址（NO_PROXY，本机回环始终受保护）",
                            );
                            if ui
                                .text_input(&mut state.no_proxy)
                                .placeholder("localhost,127.0.0.1,::1,.local")
                                .mono()
                                .w_fill()
                                .response()
                                .changed()
                            {
                                state.dirty = true;
                                state.save_requested_at_seq = None;
                            }
                        });
                        ui.column().w_fill().gap(5.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "连通性测试地址（支持 http:// 与 https://）",
                            );
                            ui.text_input(&mut state.test_url)
                                .placeholder(DEFAULT_PROXY_TEST_URL)
                                .mono()
                                .w_fill();
                        });
                    });

                    // Optional collapsible legacy custom HTTP/HTTPS/ALL fields
                    if state.show_legacy_custom {
                        hairline_h(ui, &p);
                        ui.row().w_fill().gap(12.0).children(|ui| {
                            ui.column().w_fill().gap(4.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "传统 HTTP 代理");
                                if ui
                                    .text_input(&mut state.http_proxy)
                                    .placeholder("http://127.0.0.1:7897")
                                    .mono()
                                    .w_fill()
                                    .response()
                                    .changed()
                                {
                                    state.mode_idx = 1;
                                    state.dirty = true;
                                    state.save_requested_at_seq = None;
                                }
                            });
                            ui.column().w_fill().gap(4.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "传统 HTTPS 代理");
                                if ui
                                    .text_input(&mut state.https_proxy)
                                    .placeholder("http://127.0.0.1:7897")
                                    .mono()
                                    .w_fill()
                                    .response()
                                    .changed()
                                {
                                    state.mode_idx = 1;
                                    state.dirty = true;
                                    state.save_requested_at_seq = None;
                                }
                            });
                            ui.column().w_fill().gap(4.0).children(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, "传统 ALL_PROXY");
                                if ui
                                    .text_input(&mut state.all_proxy)
                                    .placeholder("socks5://127.0.0.1:7890")
                                    .mono()
                                    .w_fill()
                                    .response()
                                    .changed()
                                {
                                    state.mode_idx = 1;
                                    state.dirty = true;
                                    state.save_requested_at_seq = None;
                                }
                            });
                        });
                    }

                    // Save / Test / Reset bar
                    hairline_h(ui, &p);
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                if ui.button("保存并立即生效").primary().clicked() {
                                    state.save_requested_at_seq = Some(state.seen_config_seq);
                                    save_cmd = Some(state.build_draft_config());
                                }
                                if ui
                                    .button(if state.testing {
                                        "正在测试连通性…"
                                    } else {
                                        "测试默认策略"
                                    })
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .disabled(state.testing)
                                    .clicked()
                                {
                                    state.testing = true;
                                    test_cmd = Some(PendingNetworkTest {
                                        config: state.build_draft_config(),
                                        test_url: state.current_test_url(),
                                        target: None,
                                        proxy_url: None,
                                    });
                                }
                                if state.dirty && ui.button("重置").ghost().clicked() {
                                    state.reset_to_saved();
                                }
                            });

                            if state.dirty {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.warn,
                                    if state.save_requested_at_seq.is_some() {
                                        "正在保存代理更改…"
                                    } else {
                                        "有未保存的代理更改"
                                    },
                                );
                            }
                        });

                    if let Some(res) = &state.test_result {
                        render_network_test_banner(ui, &p, res);
                    }
                });

                // Card 2: Named proxy gateways table (add / edit / delete / single-row test)
                render_proxy_gateways_card(
                    ui,
                    &p,
                    &mut state.proxies,
                    &mut state.default_target,
                    &mut state.scopes,
                    &mut state.provider_routes,
                    &mut state.agent_routes,
                    &mut state.new_proxy_name,
                    &mut state.new_proxy_url,
                    &mut state.new_proxy_no_proxy,
                    state.testing,
                    &mut state.dirty,
                    &mut state.save_requested_at_seq,
                    &mut table_actions,
                );

                // Card 3: System scopes + per-provider + per-agent routing
                render_scope_and_entity_routing_card(
                    ui,
                    &p,
                    live,
                    &state.proxies,
                    &mut state.scopes,
                    &mut state.provider_routes,
                    &mut state.agent_routes,
                    &mut state.dirty,
                    &mut state.save_requested_at_seq,
                );

                ui.row().px(4.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "仅保存在本机 ~/.zenpie/config/network.toml，不会同步到其他电脑；保存后网关客户端池、插件下载、Git 同步与更新检查立即生效。",
                    );
                });
            });
        });

        if let Some(single_url) = table_actions.test_single_url {
            state.testing = true;
            test_cmd = Some(PendingNetworkTest {
                config: state.build_draft_config(),
                test_url: state.current_test_url(),
                target: None,
                proxy_url: Some(single_url),
            });
        }

        if let Some(cfg) = save_cmd
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::SaveNetworkConfig(cfg));
        }
        if let Some(req) = test_cmd
            && let Some(live) = &mut self.live
        {
            live.network_testing = true;
            let _ = live.tx.send(Command::TestNetworkProxy {
                config: Some(req.config),
                test_url: req.test_url,
                target: req.target,
                proxy_url: req.proxy_url,
            });
        }

        ui.local_mut(NETWORK_LOCAL_STATE_KEY, NetworkPageState::default, |slot| {
            *slot = state;
        });
    }
}

fn render_network_test_banner(
    ui: &mut Ui<'_>,
    p: &crate::tokens::Palette,
    res: &Result<NetworkTestResultDto, String>,
) {
    match res {
        Ok(ok) => {
            let proxy_note = ok
                .effective_proxy
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|pr| format!(" · 经由 {pr}"))
                .unwrap_or_default();
            ui.row()
                .w_fill()
                .p(12.0)
                .rounded(size::CARD_RADIUS)
                .bg(c_alpha(p.ok, if p.is_dark() { 0.14 } else { 0.08 }))
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row().items_center().gap(8.0).children(|ui| {
                        ui.icon(IconName::Success)
                            .size(15.0)
                            .text_color(c_alpha(p.ok, 1.0));
                        label(
                            ui,
                            type_scale::SUB,
                            p.ok,
                            format!(
                                "代理连通正常 · HTTP {} · {} ms · {}{proxy_note}",
                                ok.status,
                                ok.latency_ms,
                                friendly_proxy_source(&ok.source)
                            ),
                        );
                    });
                    mono_text(ui, p.text_secondary, &ok.test_url).truncate();
                });
        }
        Err(err) => {
            ui.row()
                .w_fill()
                .p(12.0)
                .rounded(size::CARD_RADIUS)
                .bg(c_alpha(p.error, if p.is_dark() { 0.14 } else { 0.08 }))
                .items_center()
                .gap(8.0)
                .children(|ui| {
                    ui.icon(IconName::Warning)
                        .size(15.0)
                        .text_color(c_alpha(p.error, 1.0));
                    label(ui, type_scale::SUB, p.error, format!("连通测试失败：{err}")).w_fill();
                });
        }
    }
}
