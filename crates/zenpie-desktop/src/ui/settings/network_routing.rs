//! Multi-proxy gateways table and per-scope / per-provider / per-agent routing pickers
//! for `设置 -> 网络与代理`.

use std::collections::BTreeMap;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{NetworkScopeRoutesDto, ProxyProfileDto, ProxyTargetDto};

use crate::agent_labels::canonical_agent_key;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, label, mono_chip, pointer_on_hover, section_heading, state_layer_hover,
    tonal_section, weight,
};
use crate::ui::state::LiveMatrix;

/// Actions emitted by the proxy gateways table and routing sections.
#[derive(Default)]
pub(super) struct ProxyTableActions {
    pub(super) test_single_url: Option<String>,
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
    let base = base.trim_matches('-').to_string();
    let stem = if base.is_empty() {
        "gateway".to_string()
    } else {
        base
    };
    if !existing.iter().any(|p| p.id.eq_ignore_ascii_case(&stem)) {
        return stem;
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

/// Render a compact horizontal flow of proxy target choice pills (`继承默认` / `跟随系统` / `直连` / named profiles).
pub(super) fn render_proxy_target_pills(
    ui: &mut Ui<'_>,
    p: &Palette,
    current: &ProxyTargetDto,
    proxies: &[ProxyProfileDto],
    allow_inherit: bool,
) -> Option<ProxyTargetDto> {
    let hover_bg = state_layer_hover(p, false);
    let mut picked: Option<ProxyTargetDto> = None;

    let mut options: Vec<(String, ProxyTargetDto)> = Vec::with_capacity(proxies.len() + 3);
    if allow_inherit {
        options.push(("继承默认".into(), ProxyTargetDto::Inherit));
    }
    options.push(("跟随系统".into(), ProxyTargetDto::System));
    options.push(("直连".into(), ProxyTargetDto::Direct));
    for prof in proxies {
        let lbl = if prof.name.trim().is_empty() {
            prof.id.clone()
        } else {
            prof.name.clone()
        };
        options.push((lbl, ProxyTargetDto::Profile(prof.id.clone())));
    }

    ui.flow().w_fill().gap(6.0).children(|ui| {
        for (lbl, target) in options {
            let active = *current == target;
            let (_, resp) = ui
                .row()
                .h(26.0)
                .px(10.0)
                .rounded(size::COMPACT_CONTROL_RADIUS)
                .bg(c(if active {
                    p.primary_container
                } else {
                    p.surface_container
                }))
                .border(1.0, c(if active { p.accent } else { p.hairline }))
                .when(!active, |r| r.hover(|h| h.bg(hover_bg)))
                .items_center()
                .children_with_response(|ui| {
                    label(
                        ui,
                        type_scale::CAPTION,
                        if active {
                            p.accent_text
                        } else {
                            p.text_primary
                        },
                        &lbl,
                    )
                    .font_weight(weight(if active { 600 } else { 500 }));
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() && !active {
                picked = Some(target);
            }
        }
    });

    picked
}

/// Render the named proxy gateways management card (`proxies`) with inline add/edit/delete/test.
#[expect(
    clippy::too_many_arguments,
    reason = "proxy table renderer mutates draft fields and reports single-row test action"
)]
pub(super) fn render_proxy_gateways_card(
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
        section_heading(ui, p, IconName::Server, "代理网关表（支持多个不同地址与端口）", |ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_secondary,
                if proxies.is_empty() {
                    "尚未添加命名网关".to_string()
                } else {
                    format!("已配置 {} 个网关", proxies.len())
                },
            );
        });

        label(
            ui,
            type_scale::SUB,
            p.text_secondary,
            "可同时登记公司内网网关、本地代理软件（http:// / https:// / socks5:// / socks5h://）或海外节点，并在下方按功能、供应商或 AI 工具独立分流。",
        );

        for (idx, prof) in proxies.iter_mut().enumerate() {
            let is_default = matches!(default_target, ProxyTargetDto::Profile(id) if id == &prof.id);
            hairline_h(ui, p);
            ui.key(("proxy-profile-row", &prof.id, idx), |ui| {
                ui.column().w_fill().gap(8.0).children(|ui| {
                    ui.row()
                        .w_fill()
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
                            ui.row().items_center().gap(6.0).children(|ui| {
                                if ui
                                    .button("测试连通")
                                    .outline()
                                    .disabled(testing || prof.url.trim().is_empty())
                                    .clicked()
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

                    ui.row().w_fill().gap(10.0).children(|ui| {
                        ui.column().w(180.0).gap(4.0).children(|ui| {
                            label(ui, type_scale::CAPTION, p.text_secondary, "网关名称");
                            if ui
                                .text_input(&mut prof.name)
                                .placeholder("例如：海外代理")
                                .w_fill()
                                .response()
                                .changed()
                            {
                                *dirty = true;
                                *save_requested_at_seq = None;
                            }
                        });
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(ui, type_scale::CAPTION, p.text_secondary, "代理地址");
                            if ui
                                .text_input(&mut prof.url)
                                .placeholder("http://127.0.0.1:7897 或 socks5h://10.0.0.2:1080")
                                .mono()
                                .w_fill()
                                .response()
                                .changed()
                            {
                                *dirty = true;
                                *save_requested_at_seq = None;
                            }
                        });
                    });
                });
            });
        }

        // Inline add new proxy gateway row
        hairline_h(ui, p);
        ui.column().w_fill().gap(8.0).children(|ui| {
            label(ui, type_scale::SUB, p.text_primary, "添加新代理网关")
                .font_weight(weight(600));
            ui.row().w_fill().items_end().gap(10.0).children(|ui| {
                ui.column().w(160.0).gap(4.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "名称");
                    ui.text_input(new_name)
                        .placeholder("如：公司网关 / 海外代理")
                        .w_fill();
                });
                ui.column().w_fill().gap(4.0).children(|ui| {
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

/// Render system scope routing + per-provider + per-agent proxy override cards.
#[expect(
    clippy::too_many_arguments,
    reason = "routing card binds live provider/agent metadata with mutable route maps"
)]
pub(super) fn render_scope_and_entity_routing_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    live: &LiveMatrix,
    proxies: &[ProxyProfileDto],
    scopes: &mut NetworkScopeRoutesDto,
    provider_routes: &mut BTreeMap<String, ProxyTargetDto>,
    agent_routes: &mut BTreeMap<String, ProxyTargetDto>,
    dirty: &mut bool,
    save_requested_at_seq: &mut Option<u64>,
) {
    tonal_section(ui, p).p(20.0).gap(14.0).children(|ui| {
        section_heading(
            ui,
            p,
            IconName::Diagram,
            "系统功能与分流策略",
            |ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "未单独指定的项目默认继承全局代理策略",
                );
            },
        );

        let scope_rows: [(&str, &str, &mut ProxyTargetDto); 4] = [
            (
                "应用更新（OTA）",
                "版本检查与客户端更新包下载",
                &mut scopes.ota_update,
            ),
            (
                "Git 配置同步",
                "跨设备加密配置备份与拉取",
                &mut scopes.git_sync,
            ),
            (
                "插件市场与下载",
                "插件目录索引刷新与 Wasm 包下载",
                &mut scopes.plugin_registry,
            ),
            (
                "MCP、技能与工具插件",
                "外部 MCP 服务、联网搜索与观察者出站请求",
                &mut scopes.mcp_and_tools,
            ),
        ];
        for (title, desc, slot) in scope_rows {
            hairline_h(ui, p);
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(16.0)
                .children(|ui| {
                    ui.column().w(220.0).gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, title).font_weight(weight(500));
                        label(ui, type_scale::CAPTION, p.text_secondary, desc);
                    });
                    if let Some(next) = render_proxy_target_pills(ui, p, slot, proxies, true) {
                        *slot = next;
                        *dirty = true;
                        *save_requested_at_seq = None;
                    }
                });
        }

        // Per-provider overrides
        let mut provider_entries: Vec<(String, String)> = live
            .providers
            .iter()
            .map(|pr| {
                let key = format!("{}/{}", pr.plugin_id, pr.provider_id);
                let title = if pr.name.trim().is_empty() {
                    pr.provider_id.clone()
                } else {
                    pr.name.clone()
                };
                (key, title)
            })
            .collect();
        for existing_key in provider_routes.keys() {
            if !provider_entries.iter().any(|(k, _)| k == existing_key) {
                provider_entries.push((existing_key.clone(), existing_key.clone()));
            }
        }
        provider_entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        if !provider_entries.is_empty() {
            hairline_h(ui, p);
            label(ui, type_scale::GROUP, p.text_primary, "按模型供应商分流")
                .font_weight(weight(600));
            for (key, title) in provider_entries {
                let current = provider_routes
                    .get(&key)
                    .cloned()
                    .unwrap_or(ProxyTargetDto::Inherit);
                ui.key(("prov-proxy-route", &key), |ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(16.0)
                        .children(|ui| {
                            ui.column().w(220.0).gap(2.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &title)
                                    .font_weight(weight(500))
                                    .truncate();
                                label(ui, type_scale::CAPTION, p.text_secondary, &key).truncate();
                            });
                            if let Some(next) =
                                render_proxy_target_pills(ui, p, &current, proxies, true)
                            {
                                if next.is_inherit() {
                                    provider_routes.remove(&key);
                                } else {
                                    provider_routes.insert(key.clone(), next);
                                }
                                *dirty = true;
                                *save_requested_at_seq = None;
                            }
                        });
                });
            }
        }

        // Per-agent overrides
        let mut agent_entries: Vec<(String, String)> = live
            .agent_rows
            .iter()
            .filter(|a| a.detected || a.active)
            .map(|a| {
                let key = canonical_agent_key(&a.plugin_id);
                let title = if a.name.trim().is_empty() {
                    key.clone()
                } else {
                    a.name.clone()
                };
                (key, title)
            })
            .collect();
        for existing_key in agent_routes.keys() {
            if !agent_entries.iter().any(|(k, _)| k == existing_key) {
                agent_entries.push((existing_key.clone(), existing_key.clone()));
            }
        }
        agent_entries.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));

        if !agent_entries.is_empty() {
            hairline_h(ui, p);
            label(
                ui,
                type_scale::GROUP,
                p.text_primary,
                "按 AI 工具分流（优先级高于供应商）",
            )
            .font_weight(weight(600));
            for (key, title) in agent_entries {
                let current = agent_routes
                    .get(&key)
                    .cloned()
                    .unwrap_or(ProxyTargetDto::Inherit);
                ui.key(("agent-proxy-route", &key), |ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(16.0)
                        .children(|ui| {
                            ui.column().w(220.0).gap(2.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, &title)
                                    .font_weight(weight(500))
                                    .truncate();
                                label(ui, type_scale::CAPTION, p.text_secondary, &key).truncate();
                            });
                            if let Some(next) =
                                render_proxy_target_pills(ui, p, &current, proxies, true)
                            {
                                if next.is_inherit() {
                                    agent_routes.remove(&key);
                                } else {
                                    agent_routes.insert(key.clone(), next);
                                }
                                *dirty = true;
                                *save_requested_at_seq = None;
                            }
                        });
                });
            }
        }
    });
}
