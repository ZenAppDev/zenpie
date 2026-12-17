pub use desktop_widgets::ui::settings::network::*;



use std::collections::BTreeMap;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{
    NetworkConfigDto, NetworkScopeRoutesDto, NetworkTestResultDto, ProxyProfileDto, ProxyTargetDto,
};

use super::network_routing::{
    render_proxy_target_pills, render_scope_and_entity_routing_card,
};
use super::{DEFAULT_PROXY_TEST_URL, friendly_proxy_source, truncating_mono_chip};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c_alpha, hairline_h, label, mono_chip, mono_text, padded_page, page_header_bar, scroll_column,
    section_heading, tonal_section, weight,
};

const NETWORK_LOCAL_STATE_KEY: &str = "settings-network-page-state";

impl ShellView {
    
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

        let effective_source_label = state
            .saved_config
            .effective_source
            .as_deref()
            .map(friendly_proxy_source)
            .unwrap_or_else(|| "自动检测系统代理".into());
        let effective_proxy_addr = state
            .saved_config
            .effective_proxy
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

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
                
                tonal_section(ui, &p).p(20.0).gap(14.0).children(|ui| {
                    let mut next_default_picked: Option<ProxyTargetDto> = None;
                    section_heading(ui, &p, IconName::Globe, "全局默认策略", |ui| {
                        next_default_picked = render_proxy_target_pills(
                            ui,
                            &p,
                            &state.default_target,
                            &state.proxies,
                            false,
                        );
                    });
                    if let Some(next_default) = next_default_picked {
                        state.default_target = next_default;
                        state.dirty = true;
                        state.save_requested_at_seq = None;
                    }

                    let strategy_hint = match &state.default_target {
                        ProxyTargetDto::Direct => {
                            "忽略系统代理与环境变量，默认所有对外网络请求直接连接目标服务器。"
                        }
                        ProxyTargetDto::Profile(_) => {
                            "默认所有未单独指定线路的对外请求都通过选中的代理线路转发。"
                        }
                        ProxyTargetDto::System | ProxyTargetDto::Inherit => {
                            "自动读取系统网络代理或环境变量（HTTP_PROXY / HTTPS_PROXY / ALL_PROXY），开箱即用。"
                        }
                    };
                    label(ui, type_scale::SUB, p.text_secondary, strategy_hint).w_fill();

                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .gap(8.0)
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!("当前生效：{effective_source_label}"),
                            );
                            if let Some(proxy) = &effective_proxy_addr {
                                truncating_mono_chip(ui, &p, proxy);
                            }
                        });

                    
                    hairline_h(ui, &p);
                    ui.row().w_fill().flex_wrap().gap(12.0).children(|ui| {
                        ui.column().w_fill().min_w(240.0).gap(5.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                "全局不走代理的地址（NO_PROXY，本机地址始终直连受保护）",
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

                    
                    hairline_h(ui, &p);
                    ui.row()
                        .w_fill()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(12.0)
                        .children(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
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

                            ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                                if state.dirty && ui.button("重置").ghost().clicked() {
                                    state.reset_to_saved();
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
                                if ui.button("保存并立即生效").primary().clicked() {
                                    state.save_requested_at_seq = Some(state.seen_config_seq);
                                    save_cmd = Some(state.build_draft_config());
                                }
                            });
                        });

                    if let Some(res) = &state.test_result {
                        render_network_test_banner(ui, &p, res);
                    }
                });

                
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

