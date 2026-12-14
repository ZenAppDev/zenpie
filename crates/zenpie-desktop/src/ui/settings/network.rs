//! 设置 -> 网络与代理（全局默认策略、命名多代理网关表、按功能/供应商/AI 工具分流、单行测速与 `network_config_seq` 确认保存）。

use std::collections::BTreeMap;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{
    NetworkConfigDto, NetworkScopeRoutesDto, NetworkTestResultDto, ProxyProfileDto, ProxyTargetDto,
};

use super::network_routing::{
    NetworkRoutingTab, render_proxy_target_pills, render_scope_and_entity_routing_card,
};
use super::{DEFAULT_PROXY_TEST_URL, friendly_proxy_source};
use crate::agent_labels::{
    canonical_agent_key, resolve_agent_label, resolve_agent_label_with_fallback,
};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c_alpha, hairline_h, label, mono_chip, mono_text, padded_page, page_header_bar, scroll_column,
    section_heading, tonal_section, weight,
};
use crate::ui::state::LiveMatrix;

const NETWORK_LOCAL_STATE_KEY: &str = "settings-network-page-state";

#[derive(Default)]
struct ProxyTableActions {
    test_single_url: Option<String>,
}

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
    pub(super) default_target: ProxyTargetDto,
    pub(super) proxies: Vec<ProxyProfileDto>,
    pub(super) scopes: NetworkScopeRoutesDto,
    pub(super) provider_routes: BTreeMap<String, ProxyTargetDto>,
    pub(super) agent_routes: BTreeMap<String, ProxyTargetDto>,
    pub(super) no_proxy: String,
    pub(super) new_proxy_name: String,
    pub(super) new_proxy_url: String,
    pub(super) new_proxy_no_proxy: String,
    pub(super) routing_tab: NetworkRoutingTab,
    pub(super) provider_search: String,
    pub(super) provider_only_custom: bool,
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
        self.default_target = match &self.saved_config.default_target {
            ProxyTargetDto::Inherit => ProxyTargetDto::System,
            explicit => explicit.clone(),
        };
        self.proxies = self.saved_config.proxies.clone();
        self.scopes = self.saved_config.scopes.clone();
        self.provider_routes = self.saved_config.provider_routes.clone();
        self.agent_routes = self.saved_config.agent_routes.clone();
        self.no_proxy = self.saved_config.no_proxy.clone();
        if self
            .provider_routes
            .values()
            .all(ProxyTargetDto::is_inherit)
        {
            self.provider_only_custom = false;
        }
    }

    pub(super) fn reset_to_saved(&mut self) {
        self.load_fields_from_saved();
        self.new_proxy_name.clear();
        self.new_proxy_url.clear();
        self.new_proxy_no_proxy.clear();
        if self
            .provider_routes
            .values()
            .all(ProxyTargetDto::is_inherit)
        {
            self.provider_only_custom = false;
        }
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
        let default_target = match &self.default_target {
            ProxyTargetDto::Inherit => ProxyTargetDto::System,
            explicit => explicit.clone(),
        };
        NetworkConfigDto {
            default_target,
            proxies: self.proxies.clone(),
            no_proxy: self.no_proxy.trim().to_string(),
            scopes: self.scopes.clone(),
            provider_routes: self.provider_routes.clone(),
            agent_routes: self.agent_routes.clone(),
            plugin_routes: self.saved_config.plugin_routes.clone(),
            effective_source: self.saved_config.effective_source.clone(),
            effective_proxy: self.saved_config.effective_proxy.clone(),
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

                    if let Some(next_default) = render_proxy_target_pills(
                        ui,
                        &p,
                        &state.default_target,
                        &state.proxies,
                        false,
                    ) {
                        state.default_target = next_default;
                        state.dirty = true;
                        state.save_requested_at_seq = None;
                    }

                    let strategy_hint = match &state.default_target {
                        ProxyTargetDto::Direct => {
                            "忽略系统代理与环境变量，默认所有出站请求直接连接目标服务器。"
                        }
                        ProxyTargetDto::Profile(_) => {
                            "默认所有未单独分流的出站请求都通过选中的命名代理网关转发。"
                        }
                        ProxyTargetDto::System | ProxyTargetDto::Inherit => {
                            "自动读取系统网络代理或环境变量（HTTP_PROXY / HTTPS_PROXY / ALL_PROXY），开箱即用。"
                        }
                    };
                    label(ui, type_scale::SUB, p.text_secondary, strategy_hint);

                    // Global NO_PROXY & test URL row
                    hairline_h(ui, &p);
                    ui.row().w_fill().flex_wrap().gap(12.0).children(|ui| {
                        ui.column().w_fill().min_w(240.0).gap(5.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "全局不走代理的地址（NO_PROXY，本机回环始终受保护）",
                            )
                            .w_fill();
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
                        ui.column().w_fill().min_w(240.0).gap(5.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "连通性测试地址（支持 http:// 与 https://）",
                            )
                            .w_fill();
                            ui.text_input(&mut state.test_url)
                                .placeholder(DEFAULT_PROXY_TEST_URL)
                                .mono()
                                .w_fill();
                        });
                    });

                    // Save / Test / Reset bar
                    hairline_h(ui, &p);
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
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

                // Card 3: System scopes + per-provider + per-agent 3-tab routing card
                render_scope_and_entity_routing_card(
                    ui,
                    &p,
                    live,
                    &state.proxies,
                    &mut state.routing_tab,
                    &mut state.provider_search,
                    &mut state.provider_only_custom,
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
    p: &Palette,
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
                .flex_wrap()
                .p(12.0)
                .rounded(size::CARD_RADIUS)
                .bg(c_alpha(p.ok, if p.is_dark() { 0.14 } else { 0.08 }))
                .items_center()
                .justify_between()
                .gap(12.0)
                .children(|ui| {
                    ui.row().min_w(0.0).items_center().gap(8.0).children(|ui| {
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
                    mono_text(ui, p.text_secondary, &ok.test_url).selectable();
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

/// Render the named proxy gateways management card (`proxies`) with inline add/edit/delete/test.
#[expect(
    clippy::too_many_arguments,
    reason = "proxy table renderer mutates draft fields and reports single-row test action"
)]
fn render_proxy_gateways_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    proxies: &mut Vec<ProxyProfileDto>,
    default_target: &mut ProxyTargetDto,
    scopes: &mut NetworkScopeRoutesDto,
    provider_routes: &mut BTreeMap<String, ProxyTargetDto>,
    agent_routes: &mut BTreeMap<String, ProxyTargetDto>,
    new_name: &mut String,
    new_url: &mut String,
    new_no_proxy: &mut String,
    testing: bool,
    dirty: &mut bool,
    save_requested_at_seq: &mut Option<u64>,
    actions: &mut ProxyTableActions,
) {
    let mut delete_idx: Option<usize> = None;
    let mut set_default_id: Option<String> = None;

    tonal_section(ui, p).p(20.0).gap(14.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Server,
            "代理网关表（支持多个不同地址与端口）",
            |ui| {
                let count_note = if proxies.is_empty() {
                    "尚未添加命名网关".to_string()
                } else {
                    format!("已配置 {} 个网关", proxies.len())
                };
                label(ui, type_scale::SUB, p.text_secondary, count_note);
            },
        );

        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "可同时登记公司内网网关、本地代理软件（http:// / https:// / socks5:// / socks5h://）或海外节点，并在下方按功能、供应商或 AI 工具独立分流。",
        );

        for (idx, prof) in proxies.iter_mut().enumerate() {
            let is_default =
                matches!(default_target, ProxyTargetDto::Profile(id) if id == &prof.id);
            hairline_h(ui, p);
            ui.key(("proxy-profile-row", &prof.id, idx), |ui| {
                ui.column().w_fill().gap(8.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .children(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                mono_chip(ui, p, &prof.id);
                                if is_default {
                                    label(ui, type_scale::CAPTION, p.accent_text, "全局默认")
                                        .font_weight(weight(600));
                                }
                            });
                            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                let test_disabled = testing || prof.url.trim().is_empty();
                                if ui.button("测试连通").outline().disabled(test_disabled).clicked()
                                {
                                    actions.test_single_url = Some(prof.url.trim().to_string());
                                }
                                if !is_default && ui.button("设为默认").ghost().clicked() {
                                    set_default_id = Some(prof.id.clone());
                                }
                                if ui.button("删除").danger().ghost().clicked() {
                                    delete_idx = Some(idx);
                                }
                            });
                        });

                    ui.row().w_fill().flex_wrap().gap(10.0).children(|ui| {
                        ui.column().w(180.0).gap(4.0).children(|ui| {
                            label(ui, type_scale::CAPTION, p.text_secondary, "网关名称");
                            let resp = ui
                                .text_input(&mut prof.name)
                                .placeholder("例如：海外代理")
                                .w_fill()
                                .response();
                            if resp.changed() {
                                *dirty = true;
                                *save_requested_at_seq = None;
                            }
                        });
                        ui.column().w_fill().min_w(220.0).gap(4.0).children(|ui| {
                            label(ui, type_scale::CAPTION, p.text_secondary, "代理地址");
                            let resp = ui
                                .text_input(&mut prof.url)
                                .placeholder("http://127.0.0.1:7897 或 socks5h://10.0.0.2:1080")
                                .mono()
                                .w_fill()
                                .response();
                            if resp.changed() {
                                *dirty = true;
                                *save_requested_at_seq = None;
                            }
                        });
                    });
                });
            });
        }

        hairline_h(ui, p);
        ui.column().w_fill().gap(8.0).children(|ui| {
            label(ui, type_scale::SUB, p.text_primary, "添加新代理网关").font_weight(weight(600));
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_end()
                .gap(10.0)
                .children(|ui| {
                    ui.column().w(160.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, "名称");
                        ui.text_input(new_name)
                            .placeholder("如：公司网关 / 海外代理")
                            .w_fill();
                    });
                    ui.column().w_fill().min_w(220.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, "代理地址");
                        ui.text_input(new_url)
                            .placeholder("http://127.0.0.1:7897 / socks5h://10.0.0.2:1080")
                            .mono()
                            .w_fill();
                    });
                    ui.column().w(180.0).gap(4.0).children(|ui| {
                        label(ui, type_scale::CAPTION, p.text_secondary, "专属绕过（可选）");
                        ui.text_input(new_no_proxy)
                            .placeholder(".corp.local")
                            .mono()
                            .w_fill();
                    });
                if ui
                    .button("添加网关")
                    .primary()
                    .disabled(new_url.trim().is_empty())
                    .clicked()
                {
                    let clean_url = new_url.trim().to_string();
                    let clean_name = if new_name.trim().is_empty() {
                        format!("代理网关 {}", proxies.len() + 1)
                    } else {
                        new_name.trim().to_string()
                    };
                    let id = next_proxy_profile_id(&clean_name, proxies);
                    let np = new_no_proxy.trim();
                    proxies.push(ProxyProfileDto {
                        id,
                        name: clean_name,
                        url: clean_url,
                        no_proxy: (!np.is_empty()).then(|| np.to_string()),
                    });
                    new_name.clear();
                    new_url.clear();
                    new_no_proxy.clear();
                    *dirty = true;
                    *save_requested_at_seq = None;
                }
            });
        });
    });

    if let Some(id) = set_default_id {
        *default_target = ProxyTargetDto::Profile(id);
        *dirty = true;
        *save_requested_at_seq = None;
    }
    if let Some(idx) = delete_idx
        && idx < proxies.len()
    {
        let removed = proxies.remove(idx);
        prune_deleted_profile(
            &removed.id,
            default_target,
            scopes,
            provider_routes,
            agent_routes,
        );
        *dirty = true;
        *save_requested_at_seq = None;
    }
}

/// Human-friendly AI tool routing row (internal plugin IDs like `agent-xxx` are never displayed).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct AgentRouteRow {
    pub(super) route_key: String,
    pub(super) canonical_key: String,
    pub(super) title: String,
    pub(super) target: ProxyTargetDto,
}

/// Generate a unique stable slug ID for a newly added proxy gateway profile.
pub(super) fn next_proxy_profile_id(name: &str, existing: &[ProxyProfileDto]) -> String {
    let mut base = String::new();
    let mut prev_dash = false;
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() {
            base.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !base.is_empty() {
            base.push('-');
            prev_dash = true;
        }
    }
    let trimmed = base.trim_matches('-');
    let stem = if trimmed.is_empty() {
        "gateway"
    } else {
        trimmed
    };
    if !existing.iter().any(|p| p.id.eq_ignore_ascii_case(stem)) {
        return stem.to_string();
    }
    for n in 2..=999 {
        let cand = format!("{stem}-{n}");
        if !existing.iter().any(|p| p.id.eq_ignore_ascii_case(&cand)) {
            return cand;
        }
    }
    format!("{stem}-{}", existing.len() + 1)
}

/// Prune any references to a deleted proxy profile ID from global default, scopes, and overrides.
pub(super) fn prune_deleted_profile(
    deleted_id: &str,
    default_target: &mut ProxyTargetDto,
    scopes: &mut NetworkScopeRoutesDto,
    provider_routes: &mut BTreeMap<String, ProxyTargetDto>,
    agent_routes: &mut BTreeMap<String, ProxyTargetDto>,
) {
    let is_deleted =
        |t: &ProxyTargetDto| matches!(t, ProxyTargetDto::Profile(id) if id == deleted_id);
    if is_deleted(default_target) {
        *default_target = ProxyTargetDto::System;
    }
    for slot in [
        &mut scopes.ota_update,
        &mut scopes.git_sync,
        &mut scopes.plugin_registry,
        &mut scopes.mcp_and_tools,
    ] {
        if is_deleted(slot) {
            *slot = ProxyTargetDto::Inherit;
        }
    }
    provider_routes.retain(|_, t| !is_deleted(t));
    agent_routes.retain(|_, t| !is_deleted(t));
}

/// Build human-friendly, deduplicated, custom-first sorted AI tool rows without raw `agent-xxx` IDs.
pub(super) fn build_agent_route_rows(
    live: &LiveMatrix,
    agent_routes: &BTreeMap<String, ProxyTargetDto>,
) -> Vec<AgentRouteRow> {
    let mut by_canonical: BTreeMap<String, AgentRouteRow> = BTreeMap::new();

    for row in live.agent_rows.iter().filter(|a| a.detected || a.active) {
        let canonical = canonical_agent_key(&row.plugin_id);
        if !canonical.is_empty() {
            let target = agent_routes
                .get(&canonical)
                .cloned()
                .unwrap_or(ProxyTargetDto::Inherit);
            let title = resolve_agent_label_with_fallback(&row.plugin_id, &row.name);
            by_canonical
                .entry(canonical.clone())
                .or_insert(AgentRouteRow {
                    route_key: canonical.clone(),
                    canonical_key: canonical,
                    title,
                    target,
                });
        }
    }

    let seen_traffic = live
        .agents
        .iter()
        .map(String::as_str)
        .chain(live.api_keys.iter().filter_map(|k| k.agent.as_deref()));
    for raw_agent in seen_traffic {
        let canonical = canonical_agent_key(raw_agent);
        if !canonical.is_empty() && !by_canonical.contains_key(&canonical) {
            let target = agent_routes
                .get(&canonical)
                .cloned()
                .unwrap_or(ProxyTargetDto::Inherit);
            by_canonical.insert(
                canonical.clone(),
                AgentRouteRow {
                    route_key: canonical.clone(),
                    canonical_key: canonical,
                    title: resolve_agent_label(raw_agent),
                    target,
                },
            );
        }
    }

    let mut extra_rows: Vec<AgentRouteRow> = Vec::new();
    for (existing_key, target) in agent_routes {
        if let Some(row) = by_canonical.get_mut(existing_key) {
            row.route_key = existing_key.clone();
            row.target = target.clone();
            continue;
        }
        let canonical = canonical_agent_key(existing_key);
        if !canonical.is_empty()
            && let Some(row) = by_canonical.get_mut(&canonical)
            && row.target.is_inherit()
        {
            row.route_key = existing_key.clone();
            row.target = target.clone();
            continue;
        }
        if !target.is_inherit() {
            let resolved = resolve_agent_label(existing_key);
            let title = if resolved.is_empty() {
                humanize_provider_slug(existing_key)
            } else {
                resolved
            };
            extra_rows.push(AgentRouteRow {
                route_key: existing_key.clone(),
                canonical_key: canonical,
                title,
                target: target.clone(),
            });
        }
    }

    let mut out: Vec<AgentRouteRow> = by_canonical.into_values().chain(extra_rows).collect();
    out.sort_by(|a, b| {
        a.target
            .is_inherit()
            .cmp(&b.target.is_inherit())
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
            .then_with(|| a.route_key.cmp(&b.route_key))
    });
    out
}

pub(super) fn split_trailing_paren(name: &str) -> (&str, Option<&str>) {
    let trimmed = name.trim();
    for (open, close) in [('(', ')'), ('（', '）')] {
        if let Some(rest) = trimmed.strip_suffix(close)
            && let Some((head, inner)) = rest.rsplit_once(open)
        {
            let (h, i) = (head.trim(), inner.trim());
            if !h.is_empty() && !i.is_empty() {
                return (h, Some(i));
            }
        }
    }
    (trimmed, None)
}

pub(super) fn is_raw_ascii_slug(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
}

pub(super) fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    let n = prefix.len();
    (s.len() >= n && s.is_char_boundary(n) && s[..n].eq_ignore_ascii_case(prefix)).then(|| &s[n..])
}

pub(super) fn strip_suffix_ci<'a>(s: &'a str, suffix: &str) -> Option<&'a str> {
    let n = suffix.len();
    (s.len() >= n
        && s.is_char_boundary(s.len() - n)
        && s[s.len() - n..].eq_ignore_ascii_case(suffix))
    .then(|| &s[..s.len() - n])
}

pub(super) fn clean_brand_text(plugin_id: &str, raw: &str) -> Option<String> {
    let mut s = raw.trim();
    if s.is_empty()
        || s.eq_ignore_ascii_case(plugin_id)
        || strip_prefix_ci(s, "provider-").is_some()
        || strip_prefix_ci(s, "provider_").is_some()
        || s.contains('/')
    {
        return None;
    }
    if let Some(rest) = strip_prefix_ci(s, "ZenPie ") {
        s = rest.trim();
    }
    for suffix in [" Provider", " Plugin", " 供应商", " 插件"] {
        if let Some(rest) = strip_suffix_ci(s, suffix) {
            s = rest.trim();
        }
    }
    (!s.is_empty() && !s.eq_ignore_ascii_case(plugin_id) && !is_raw_ascii_slug(s))
        .then(|| s.to_string())
}

pub(super) fn humanize_provider_slug(raw: &str) -> String {
    let mut stem = raw.trim().split('/').next().unwrap_or("").trim();
    for prefix in ["provider-", "provider_", "agent-", "agent_"] {
        if let Some(rest) = strip_prefix_ci(stem, prefix) {
            stem = rest.trim();
            break;
        }
    }
    let words: Vec<String> = stem
        .split(['-', '_'])
        .filter(|w| !w.is_empty())
        .map(|w| match w.to_ascii_lowercase().as_str() {
            "openai" => "OpenAI".into(),
            "minimax" => "MiniMax".into(),
            "opendesign" => "OpenDesign".into(),
            "openrouter" => "OpenRouter".into(),
            "deepseek" => "DeepSeek".into(),
            "mimo" => "MiMo".into(),
            "aihubmix" => "AIHubMix".into(),
            "302ai" => "302.AI".into(),
            "siliconflow" => "SiliconFlow".into(),
            "moonshot" => "Moonshot".into(),
            "github" => "GitHub".into(),
            "ai" => "AI".into(),
            _ => {
                let mut chars = w.chars();
                chars.next().map_or_else(String::new, |f| {
                    format!("{}{}", f.to_uppercase(), chars.as_str())
                })
            }
        })
        .collect();
    if words.is_empty() {
        "未命名项目".into()
    } else {
        words.join(" ")
    }
}
