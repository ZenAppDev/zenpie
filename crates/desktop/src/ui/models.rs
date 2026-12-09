//! 实时「模型与路由」页（02-layout.md §4.1 & §4.5）：
//! - 页签 0「供应商与凭据池」：聚焦模型供应商工作台，自动展示全部已安装/活跃的 `provider.*` 插件（含未绑 Key 与待启用插件）、
//!   API Key CRUD（按插件点选添加 / 原地修改轮换 / 删除）、OAuth/设备码账号登录、独立配额管理 Key、`provider-std` 自定义实例、
//!   以及上游模型目录发现与手动刷新（MCP 与联网搜索凭据归位至「能力中心 → MCP」）；
//! - 页签 1「路由与默认模型」：零 CLI 完整可视化配置 `router-core` 路由组、`default_route`、候选目标链与逻辑别名；
//! - 请求管线中间件编排与对等节点远端模型目录。

use std::collections::BTreeSet;

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use serde_json::Value;
use zenpie_api::{
    MiddlewareErrorPolicy, NetworkZone, PeerHealth, PeerInfo, PipelineSurface, PoolKeyStatus,
    PoolStatus, ProtocolConfig, ProtocolLossyMode, ProviderDescriptorInfo,
    ProviderModelFetchStatus, ProviderModelsEntry,
};

use super::components::{
    c, dot, empty_state_card, mono, mono_chip, page_header_bar, scroll_column, section_heading,
    status_pill, subtle_pill, surface_card, text,
};
use super::key_sheet::{
    KeyPoolOption, RouteCatalog, RouteModelOption, RoutePeerOption, RouteProviderOption,
    open_add_key_sheet, open_custom_pool_key_sheet, open_edit_key_sheet, open_provider_login_sheet,
    open_provider_std_instance_sheet, open_router_alias_sheet, open_router_route_sheet,
};
use super::state::{LiveMatrix, format_synced_ago, pipeline_status_to_config};
use super::*;
use crate::hub::{
    RouterCandidateDraft, RouterRouteDraft, apply_router_settings, router_aliases_from_settings,
    router_routes_from_settings,
};
use crate::plugins::InstalledPluginRow;
use crate::session::Command;

fn auth_supports_api_key(auth: &[String]) -> bool {
    auth.is_empty() || auth.iter().any(|m| m == "api_key")
}

fn login_methods(auth: &[String]) -> Vec<String> {
    auth.iter()
        .filter(|m| m.as_str() != "api_key")
        .cloned()
        .collect()
}

/// 判断一个插件 ID 是否归属模型供应商域（严格排除 `mcp-hub` / MCP / Skills / Agent / Router 等非模型供应商池）。
fn is_model_provider_plugin(
    providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
    plugin_id: &str,
) -> bool {
    if plugin_id.starts_with("mcp")
        || plugin_id.starts_with("skills")
        || plugin_id.starts_with("agent")
        || plugin_id.starts_with("router")
        || plugin_id.starts_with("protocol")
    {
        return false;
    }
    if providers.iter().any(|p| p.plugin_id == plugin_id) {
        return true;
    }
    if let Some(row) = installed.iter().find(|p| p.id == plugin_id) {
        return row.slots.iter().any(|s| s == "provider");
    }
    true
}

/// 从活跃供应商插件、`provider-std` 自定义实例与模型凭据池自动生成「添加 Key」抽屉的可选目标清单（排除 MCP/搜索凭据池）。
fn build_keypool_options(
    providers: &[ProviderDescriptorInfo],
    keypools: &[PoolStatus],
    installed: &[InstalledPluginRow],
    provider_std_settings: &Value,
) -> Vec<KeyPoolOption> {
    let mut seen: BTreeSet<(String, String)> = BTreeSet::new();
    let mut out = Vec::new();
    let key_count = |plugin: &str, pool: &str| {
        keypools
            .iter()
            .find(|kp| kp.plugin == plugin && kp.pool == pool)
            .map_or(0, |kp| kp.keys.len())
    };

    for desc in providers {
        if auth_supports_api_key(&desc.auth)
            && seen.insert((desc.plugin_id.clone(), desc.provider_id.clone()))
        {
            out.push(KeyPoolOption {
                plugin_id: desc.plugin_id.clone(),
                pool: desc.provider_id.clone(),
                label: if desc.name.trim().is_empty() {
                    desc.provider_id.clone()
                } else {
                    desc.name.clone()
                },
                key_count: key_count(&desc.plugin_id, &desc.provider_id),
                is_quota_pool: false,
            });
        }
        if let Some(qpool) = desc
            .quota_pool
            .as_deref()
            .filter(|q| *q != desc.provider_id.as_str())
            && seen.insert((desc.plugin_id.clone(), qpool.to_string()))
        {
            out.push(KeyPoolOption {
                plugin_id: desc.plugin_id.clone(),
                pool: qpool.to_string(),
                label: if desc.name.trim().is_empty() {
                    qpool.to_string()
                } else {
                    desc.name.clone()
                },
                key_count: key_count(&desc.plugin_id, qpool),
                is_quota_pool: true,
            });
        }
    }

    if is_provider_std_enabled(providers, installed)
        && let Some(instances) = provider_std_settings
            .get("instances")
            .and_then(Value::as_array)
    {
        for inst in instances {
            let Some(id) = inst
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            if seen.insert(("provider-std".to_string(), id.to_string())) {
                let label = inst
                    .get("label")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(id);
                out.push(KeyPoolOption {
                    plugin_id: "provider-std".to_string(),
                    pool: id.to_string(),
                    label: label.to_string(),
                    key_count: key_count("provider-std", id),
                    is_quota_pool: false,
                });
            }
        }
    }

    for kp in keypools {
        if !is_model_provider_plugin(providers, installed, &kp.plugin) {
            continue;
        }
        if seen.insert((kp.plugin.clone(), kp.pool.clone())) {
            out.push(KeyPoolOption {
                plugin_id: kp.plugin.clone(),
                pool: kp.pool.clone(),
                label: format!("{} / {}", kp.plugin, kp.pool),
                key_count: kp.keys.len(),
                is_quota_pool: false,
            });
        }
    }
    out
}

/// 自动汇总路由编辑器所需的本机供应商、凭据池、已发现模型与对等节点目录（已配 Key 的供应商置前）。
fn build_route_catalog(
    providers: &[ProviderDescriptorInfo],
    keypools: &[PoolStatus],
    provider_models: &[ProviderModelsEntry],
    peers: &[PeerInfo],
) -> RouteCatalog {
    let mut provider_opts = Vec::new();
    for desc in providers {
        let models_entry = provider_models
            .iter()
            .find(|e| e.plugin_id == desc.plugin_id && e.provider_id == desc.provider_id);
        let default_pool = models_entry
            .map(|e| e.pool.trim())
            .filter(|p| !p.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| desc.provider_id.clone());

        // 同插件下其他供应商的 provider_id / 独立 quota_pool 不混入当前供应商的可选推理池
        let other_owned_pools: BTreeSet<&str> = providers
            .iter()
            .filter(|other| other.plugin_id == desc.plugin_id)
            .flat_map(|other| {
                let mut v = Vec::new();
                if other.provider_id != desc.provider_id {
                    v.push(other.provider_id.as_str());
                }
                if let Some(qp) = other.quota_pool.as_deref()
                    && qp != desc.provider_id.as_str()
                {
                    v.push(qp);
                }
                v
            })
            .collect();

        let mut pools = vec![default_pool.clone()];
        for kp in keypools {
            if kp.plugin == desc.plugin_id
                && !other_owned_pools.contains(kp.pool.as_str())
                && !pools.iter().any(|p| p == &kp.pool)
            {
                pools.push(kp.pool.clone());
            }
        }

        let has_keys = pools.iter().any(|pool_name| {
            keypools.iter().any(|kp| {
                kp.plugin == desc.plugin_id && kp.pool == *pool_name && !kp.keys.is_empty()
            })
        });
        let default_protocols = models_entry
            .map(|e| e.protocols.clone())
            .filter(|ps| !ps.is_empty())
            .unwrap_or_else(|| vec!["openai".to_string()]);
        let models = models_entry
            .map(|e| {
                e.models
                    .iter()
                    .map(|m| RouteModelOption {
                        id: m.id.clone(),
                        protocols: if m.protocols.is_empty() {
                            default_protocols.clone()
                        } else {
                            m.protocols.clone()
                        },
                    })
                    .collect()
            })
            .unwrap_or_default();

        provider_opts.push(RouteProviderOption {
            plugin_id: desc.plugin_id.clone(),
            provider_id: desc.provider_id.clone(),
            name: if desc.name.trim().is_empty() {
                desc.provider_id.clone()
            } else {
                desc.name.clone()
            },
            default_pool,
            pools,
            default_protocols,
            models,
            has_keys,
        });
    }
    provider_opts.sort_by_key(|opt| !opt.has_keys);

    let peer_opts = peers
        .iter()
        .map(|pr| RoutePeerOption {
            id: pr.id.clone(),
            name: pr.name.clone(),
            model_count: pr.model_count,
        })
        .collect();

    RouteCatalog {
        providers: provider_opts,
        peers: peer_opts,
    }
}

fn live_installed_plugins(live: &LiveMatrix) -> &[InstalledPluginRow] {
    live.local_plugins
        .as_ref()
        .map_or(&[], |lp| lp.installed.as_slice())
}

fn is_provider_std_enabled(
    providers: &[ProviderDescriptorInfo],
    installed: &[InstalledPluginRow],
) -> bool {
    providers.iter().any(|pr| pr.plugin_id == "provider-std")
        || installed
            .iter()
            .any(|pl| pl.id == "provider-std" && (pl.active || pl.enabled))
}

impl ShellView {
    /// 实时「模型与路由」页。
    pub(super) fn live_models(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tab_ctrl = self.segmented(
            "models-subtab",
            &["供应商与凭据池".into(), "路由与默认模型".into()],
            live.models_tab.min(1),
            |this, idx, _, cx| {
                if let Some(live) = &mut this.live {
                    live.models_tab = idx.min(1);
                }
                cx.notify();
            },
            cx,
        );

        let refreshing_models = live.provider_models_refreshing;
        let sub_toolbar = if live.models_tab == 0 {
            let zone_tabs = vec![
                "全部".to_string(),
                "本机".to_string(),
                "内网".to_string(),
                "远端".to_string(),
            ];
            let zone_ctrl = self.segmented(
                "models-zone-filter",
                &zone_tabs,
                self.zone_filter,
                |this, idx, _, _| {
                    this.zone_filter = idx;
                },
                cx,
            );
            let tx_custom = live.tx.clone();
            let tx_std = live.tx.clone();
            let installed = live_installed_plugins(live);
            let keypool_options = build_keypool_options(
                &live.providers,
                &live.keypools,
                installed,
                &live.provider_std_settings,
            );
            let has_std = is_provider_std_enabled(&live.providers, installed);
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(zone_ctrl)
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .when(has_std, |d| {
                            d.child(
                                Button::new("models-add-std-inst")
                                    .label("添加自定义实例")
                                    .icon(IconName::Plus)
                                    .outline()
                                    .compact()
                                    .on_click(move |_, window, cx| {
                                        open_provider_std_instance_sheet(
                                            window,
                                            cx,
                                            tx_std.clone(),
                                            None,
                                        );
                                    }),
                            )
                        })
                        .child(
                            Button::new("models-add-custom-pool")
                                .label("添加 Key")
                                .icon(IconName::Plus)
                                .outline()
                                .compact()
                                .on_click(move |_, window, cx| {
                                    open_custom_pool_key_sheet(
                                        window,
                                        cx,
                                        tx_custom.clone(),
                                        keypool_options.clone(),
                                    );
                                }),
                        )
                        .child(
                            Button::new("models-pull-upstream")
                                .label(if refreshing_models {
                                    "拉取中…"
                                } else {
                                    "拉取上游新模型"
                                })
                                .icon(IconName::RefreshCw)
                                .primary()
                                .compact()
                                .disabled(refreshing_models)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::RefreshProviderModels {
                                            plugin_id: None,
                                            provider_id: None,
                                            sync_routes: true,
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        } else {
            let tx_route = live.tx.clone();
            let tx_alias = live.tx.clone();
            let router_for_route = live.router_settings.clone();
            let router_for_alias = live.router_settings.clone();
            let catalog = build_route_catalog(
                &live.providers,
                &live.keypools,
                &live.provider_models.providers,
                &live.peers,
            );
            let route_names: Vec<String> = router_routes_from_settings(&live.router_settings)
                .into_iter()
                .map(|r| r.name)
                .collect();
            div()
                .flex_none()
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(10.))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "点选路由名称设为默认兜底模型，支持已安装供应商点选配置与多候选故障转移 / 轮询",
                ))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .flex_wrap()
                        .gap(px(8.))
                        .child(
                            Button::new("router-add-alias")
                                .label("新增别名")
                                .icon(IconName::Plus)
                                .outline()
                                .compact()
                                .on_click(move |_, window, cx| {
                                    open_router_alias_sheet(
                                        window,
                                        cx,
                                        tx_alias.clone(),
                                        router_for_alias.clone(),
                                        None,
                                        route_names.clone(),
                                    );
                                }),
                        )
                        .child(
                            Button::new("router-add-route")
                                .label("新增路由")
                                .icon(IconName::Plus)
                                .primary()
                                .compact()
                                .on_click(move |_, window, cx| {
                                    open_router_route_sheet(
                                        window,
                                        cx,
                                        tx_route.clone(),
                                        router_for_route.clone(),
                                        None,
                                        None,
                                        catalog.clone(),
                                    );
                                }),
                        ),
                )
        };

        let header = page_header_bar(
            p,
            "模型与路由",
            Some(if live.models_tab == 0 {
                "管理模型供应商 API Key、OAuth 账号登录、模型发现与请求管线（变更即时生效）".into()
            } else {
                "配置默认路由、模型候选回退/轮询链与逻辑别名（保存后实时推送生效）".into()
            }),
            Some(tab_ctrl.into_any_element()),
        );

        let body = if live.models_tab == 1 {
            self.router_editor_tab(live, cx)
        } else {
            self.providers_and_pools_tab(live, cx)
        };

        self.padded()
            .gap(px(12.))
            .child(header)
            .child(sub_toolbar)
            .child(body)
            .into_any_element()
    }

    fn providers_and_pools_tab(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette();
        let selected_zone = match self.zone_filter {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };
        let mut list = scroll_column("live-models-scroll").gap(px(14.));
        let show_local_pools = selected_zone.is_none() || selected_zone == Some(NetworkZone::Local);

        // 12 规范 §5.3：零插件极简态下保持静默；仅当存在已注册中间件时展示管线编排区
        if !live.pipeline.middlewares.is_empty() {
            list = list.child(self.pipeline_middleware_card(live, cx));
        }

        if !live.peers.is_empty() {
            let matching_peers: Vec<&PeerInfo> = live
                .peers
                .iter()
                .filter(|pr| selected_zone.is_none() || selected_zone == Some(pr.zone))
                .collect();
            if !matching_peers.is_empty() {
                let mut peer_models_card =
                    surface_card(p)
                        .p(px(16.))
                        .gap(px(10.))
                        .child(section_heading(
                            p,
                            IconName::Globe,
                            "对等节点远端模型目录（单跳汇聚）",
                            Some(
                                subtle_pill(p, format!("{} 个节点", matching_peers.len()))
                                    .into_any_element(),
                            ),
                        ));
                for pr in matching_peers {
                    let st = match pr.health {
                        PeerHealth::Online => Status::Ok,
                        PeerHealth::Degraded => Status::Warn,
                        PeerHealth::Unreachable | _ => Status::Error,
                    };
                    peer_models_card = peer_models_card.child(
                        div()
                            .pt(px(10.))
                            .border_t_1()
                            .border_color(c(p.hairline))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(16.))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(dot(p, st))
                                    .child(text(
                                        type_scale::BODY,
                                        p.text_primary,
                                        format!("{}（{}）", pr.name, zone_label(pr.zone)),
                                    )),
                            )
                            .child(mono_chip(
                                p,
                                format!("{}/* · {} 个模型", pr.id, pr.model_count),
                                cx,
                            )),
                    );
                }
                list = list.child(peer_models_card);
            }
        }

        if !show_local_pools {
            if live.peers.iter().all(|pr| selected_zone != Some(pr.zone)) {
                list = list.child(empty_state_card(
                    p,
                    IconName::Globe,
                    "当前安全域下暂无关联节点或 KeyPool",
                    "切换到「全部」或「本机」查看本机供应商凭据池。",
                    None,
                ));
            }
            return list;
        }

        let installed_rows = live_installed_plugins(live);
        let installed_provider_plugins: Vec<&InstalledPluginRow> = installed_rows
            .iter()
            .filter(|pl| pl.slots.iter().any(|sl| sl == "provider"))
            .collect();
        let has_model_pools = live
            .keypools
            .iter()
            .any(|kp| is_model_provider_plugin(&live.providers, installed_rows, &kp.plugin));

        if live.providers.is_empty() && !has_model_pools && installed_provider_plugins.is_empty() {
            list = list.child(empty_state_card(
                p,
                IconName::Cpu,
                "尚未安装任何模型供应商插件",
                "前往「插件中心」安装 provider-std / provider-minimax / provider-glm / provider-copilot / provider-zenmux 等供应商插件。",
                Some(
                    Button::new("models-go-plugins")
                        .label("前往插件中心")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto(PageId::Plugins);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ));
            return list;
        }

        // 1. 活跃供应商（来自 GET /api/v1/providers，包含已绑定与未绑定 Key 的所有供应商）
        let mut rendered_pools: BTreeSet<(String, String)> = BTreeSet::new();
        for desc in &live.providers {
            let pool = live
                .keypools
                .iter()
                .find(|kp| kp.plugin == desc.plugin_id && kp.pool == desc.provider_id);
            rendered_pools.insert((desc.plugin_id.clone(), desc.provider_id.clone()));
            let models_entry = live
                .provider_models
                .providers
                .iter()
                .find(|e| e.plugin_id == desc.plugin_id && e.provider_id == desc.provider_id);
            list = list.child(self.provider_card(live, desc, pool, models_entry, cx));
        }

        // 2. 标准协议与自定义供应商（provider-std）自定义实例管理（仅在 provider-std 已安装并启用时展示）
        let has_std = is_provider_std_enabled(&live.providers, installed_rows);
        if has_std
            && let Some(instances) = live
                .provider_std_settings
                .get("instances")
                .and_then(Value::as_array)
                .filter(|arr| !arr.is_empty())
        {
            let mut inst_card = surface_card(p)
                .p(px(16.))
                .gap(px(10.))
                .child(section_heading(
                    p,
                    IconName::Cpu,
                    format!(
                        "标准协议与自定义供应商 (OpenAI / Anthropic / Gemini) · 自定义实例（{}）",
                        instances.len()
                    ),
                    None,
                ));
            for (idx, inst) in instances.iter().enumerate() {
                let id = inst
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let label = inst
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(&id)
                    .to_string();
                let proto = inst
                    .get("protocol")
                    .and_then(Value::as_str)
                    .unwrap_or("openai")
                    .to_string();
                let base_url = inst
                    .get("base_url")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let tx_edit = live.tx.clone();
                let tx_del = live.tx.clone();
                let tuple = (id.clone(), label.clone(), proto.clone(), base_url.clone());
                let id_del = id.clone();
                inst_card = inst_card.child(
                    div()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(text(type_scale::BODY, p.text_primary, label))
                                .child(mono_chip(p, id, cx))
                                .child(subtle_pill(p, proto.to_uppercase()))
                                .child(
                                    mono(p.text_secondary, base_url, cx)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!("std-edit-{idx}")))
                                        .label("编辑")
                                        .outline()
                                        .compact()
                                        .on_click(move |_, window, cx| {
                                            open_provider_std_instance_sheet(
                                                window,
                                                cx,
                                                tx_edit.clone(),
                                                Some(tuple.clone()),
                                            );
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("std-del-{idx}")))
                                        .label("删除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(move |_, _, _| {
                                            let (reply, _) = tokio::sync::mpsc::unbounded_channel();
                                            let _ = tx_del.send(Command::Hub {
                                                request: Box::new(
                                                    crate::hub::Request::DeleteProviderStdInstance {
                                                        id: id_del.clone(),
                                                    },
                                                ),
                                                reply,
                                            });
                                        }),
                                ),
                        ),
                );
            }
            list = list.child(inst_card);
        }

        // 3. 其它模型供应商独立凭据池（如 zenmux-management 配额池、自定义模型池；严格排除 MCP/搜索凭据池）
        let extra_provider_pools: Vec<&PoolStatus> = live
            .keypools
            .iter()
            .filter(|kp| {
                !rendered_pools.contains(&(kp.plugin.clone(), kp.pool.clone()))
                    && is_model_provider_plugin(&live.providers, installed_rows, &kp.plugin)
            })
            .collect();
        for pool in extra_provider_pools {
            list = list.child(self.standalone_keypool_card(live, pool, None, cx));
        }

        // 4. 已安装但尚未启用的模型供应商插件（支持就地一键启用，无需跳转回插件中心）
        let inactive_providers: Vec<&InstalledPluginRow> = installed_provider_plugins
            .into_iter()
            .filter(|pl| !pl.active && !live.providers.iter().any(|pr| pr.plugin_id == pl.id))
            .collect();
        if !inactive_providers.is_empty() {
            let mut section = surface_card(p)
                .p(px(16.))
                .gap(px(10.))
                .child(section_heading(
                    p,
                    IconName::Cpu,
                    format!(
                        "已安装但尚未启用的供应商插件（{}）",
                        inactive_providers.len()
                    ),
                    Some(
                        Button::new("models-enable-in-plugins")
                            .label("前往插件中心")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goto(PageId::Plugins);
                                cx.notify();
                            }))
                            .into_any_element(),
                    ),
                ));
            for pl in inactive_providers {
                let needs_confirm = !pl.pending_reasons.is_empty();
                let pid = pl.id.clone();
                let host = pl.host;
                let sha = pl.sha256.clone();
                let action_btn = if needs_confirm && let Some(expected_sha256) = sha {
                    Button::new(SharedString::from(format!("models-confirm-prov-{}", pl.id)))
                        .label("确认并启用")
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::ConfirmPlugin {
                                    id: pid.clone(),
                                    host,
                                    expected_sha256: expected_sha256.clone(),
                                });
                            }
                            cx.notify();
                        }))
                } else {
                    Button::new(SharedString::from(format!("models-enable-prov-{}", pl.id)))
                        .label("启用插件")
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SetPluginEnabled {
                                    id: pid.clone(),
                                    host,
                                    enabled: true,
                                });
                            }
                            cx.notify();
                        }))
                };
                section = section.child(
                    div()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    if pl.name.trim().is_empty() {
                                        pl.id.clone()
                                    } else {
                                        pl.name.clone()
                                    },
                                ))
                                .child(mono_chip(p, pl.id.clone(), cx))
                                .child(mono_chip(p, format!("v{}", pl.version), cx))
                                .child(status_pill(
                                    p,
                                    if needs_confirm {
                                        Status::Warn
                                    } else {
                                        Status::Idle
                                    },
                                    if needs_confirm {
                                        "待确认信任"
                                    } else {
                                        "未启用"
                                    },
                                )),
                        )
                        .child(div().flex_none().child(action_btn)),
                );
            }
            list = list.child(section);
        }

        list
    }

    fn provider_card(
        &self,
        live: &LiveMatrix,
        desc: &ProviderDescriptorInfo,
        pool: Option<&PoolStatus>,
        models_entry: Option<&ProviderModelsEntry>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let keys: &[PoolKeyStatus] = pool.map_or(&[], |kp| kp.keys.as_slice());
        let healthy = keys.iter().filter(|k| k.health == "healthy").count();
        let status_badge = if keys.is_empty() {
            status_pill(p, Status::Idle, "待配置凭据")
        } else if healthy > 0 {
            status_pill(p, Status::Ok, format!("{healthy}/{} 健康", keys.len()))
        } else {
            status_pill(p, Status::Error, format!("0/{} 可用", keys.len()))
        };

        let tx_add = live.tx.clone();
        let tx_login = live.tx.clone();
        let tx_quota = live.tx.clone();
        let supports_key = auth_supports_api_key(&desc.auth);
        let oauth_methods = login_methods(&desc.auth);
        let mut actions = div().flex_none().flex().items_center().gap(px(6.));

        if supports_key {
            let pl = desc.plugin_id.clone();
            let pr = desc.provider_id.clone();
            let title = format!("添加 Key · {}", desc.name);
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "prov-add-key-{}-{}",
                    desc.plugin_id, desc.provider_id
                )))
                .label("添加 Key")
                .icon(IconName::Plus)
                .when(keys.is_empty() && oauth_methods.is_empty(), |b| b.primary())
                .when(!keys.is_empty() || !oauth_methods.is_empty(), |b| {
                    b.outline()
                })
                .compact()
                .on_click(move |_, window, cx| {
                    open_add_key_sheet(
                        window,
                        cx,
                        tx_add.clone(),
                        pl.clone(),
                        pr.clone(),
                        title.clone(),
                    );
                }),
            );
        }

        if !oauth_methods.is_empty() {
            let pl = desc.plugin_id.clone();
            let pr = desc.provider_id.clone();
            let name = desc.name.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "prov-login-{}-{}",
                    desc.plugin_id, desc.provider_id
                )))
                .label("账号登录")
                .when(keys.is_empty(), |b| b.primary())
                .when(!keys.is_empty(), |b| b.outline())
                .compact()
                .on_click(move |_, window, cx| {
                    open_provider_login_sheet(
                        window,
                        cx,
                        tx_login.clone(),
                        pl.clone(),
                        pr.clone(),
                        name.clone(),
                        oauth_methods.clone(),
                    );
                }),
            );
        }

        if let Some(qpool) = desc
            .quota_pool
            .as_deref()
            .filter(|q| *q != desc.provider_id.as_str())
        {
            let pl = desc.plugin_id.clone();
            let qp = qpool.to_string();
            let title = format!("配置配额管理 Key · {} ({qpool})", desc.name);
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "prov-quota-key-{}-{}",
                    desc.plugin_id, desc.provider_id
                )))
                .label("配额 Key")
                .outline()
                .compact()
                .on_click(move |_, window, cx| {
                    open_add_key_sheet(
                        window,
                        cx,
                        tx_quota.clone(),
                        pl.clone(),
                        qp.clone(),
                        title.clone(),
                    );
                }),
            );
        }

        if !keys.is_empty() {
            let pl_m = desc.plugin_id.clone();
            let pr_m = desc.provider_id.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!(
                    "prov-pull-models-{}-{}",
                    desc.plugin_id, desc.provider_id
                )))
                .label("拉取模型")
                .icon(IconName::RefreshCw)
                .ghost()
                .compact()
                .disabled(live.provider_models_refreshing)
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(live) = &mut this.live {
                        let _ = live.tx.send(Command::RefreshProviderModels {
                            plugin_id: Some(pl_m.clone()),
                            provider_id: Some(pr_m.clone()),
                            sync_routes: true,
                        });
                    }
                    cx.notify();
                })),
            );
        }

        if let Some(kp) = pool {
            let strategies = ["random", "round_robin", "failover"];
            let selected_idx = strategies
                .iter()
                .position(|s| *s == kp.strategy)
                .unwrap_or(0);
            let plugin_for_strat = kp.plugin.clone();
            let pool_for_strat = kp.pool.clone();
            actions = actions.child(self.segmented(
                &format!("kp-strat-{}-{}", kp.plugin, kp.pool),
                &["随机".into(), "轮询".into(), "故障转移".into()],
                selected_idx,
                move |this, idx, _, _| {
                    if let Some(live) = &mut this.live {
                        let chosen = strategies.get(idx).copied().unwrap_or("round_robin");
                        let _ = live.tx.send(Command::SetPoolStrategy {
                            plugin: plugin_for_strat.clone(),
                            pool: pool_for_strat.clone(),
                            strategy: chosen.to_string(),
                        });
                    }
                },
                cx,
            ));
        }

        let mut card = surface_card(p).p(px(16.)).gap(px(10.)).child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .flex_wrap()
                                .gap(px(8.))
                                .child(text(type_scale::GROUP, p.text_primary, desc.name.clone()))
                                .child(mono_chip(
                                    p,
                                    format!("{} / {}", desc.plugin_id, desc.provider_id),
                                    cx,
                                ))
                                .child(status_badge),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            {
                                let auth_str = if desc.auth.is_empty() {
                                    "认证方式：API Key".to_string()
                                } else {
                                    format!("认证方式：{}", desc.auth.join(" · "))
                                };
                                if desc.plugin_id == "provider-std" {
                                    format!(
                                        "标准协议与自定义供应商 (OpenAI / Anthropic / Gemini) · {auth_str}"
                                    )
                                } else {
                                    auth_str
                                }
                            },
                        )),
                )
                .child(actions),
        );

        if !keys.is_empty() {
            card =
                self.append_keypool_rows(card, live, &desc.plugin_id, &desc.provider_id, keys, cx);
        }

        if let Some(entry) = models_entry {
            card = card.child(self.discovered_models_strip(live, entry, cx));
        }
        card
    }

    fn discovered_models_strip(
        &self,
        live: &LiveMatrix,
        entry: &ProviderModelsEntry,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let sync_text = if entry.fetched_at == 0 {
            "尚未拉取".to_string()
        } else {
            format_synced_ago(Some(entry.fetched_at))
        };
        let status_tag = match entry.status {
            ProviderModelFetchStatus::Ok if !entry.stale => status_pill(
                p,
                Status::Ok,
                format!("{} 个模型 · {sync_text}", entry.models.len()),
            ),
            ProviderModelFetchStatus::Ok => status_pill(
                p,
                Status::Warn,
                format!("{} 个模型（待自动刷新）· {sync_text}", entry.models.len()),
            ),
            ProviderModelFetchStatus::Error => status_pill(
                p,
                Status::Error,
                format!("拉取异常 · 保留 {} 个缓存模型", entry.models.len()),
            ),
            ProviderModelFetchStatus::Unconfigured => subtle_pill(p, "绑定凭据后自动发现模型"),
            ProviderModelFetchStatus::Unsupported | _ => subtle_pill(p, "无在线模型列表接口"),
        };

        let mut box_div = div()
            .pt(px(10.))
            .border_t_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(text(type_scale::SUB, p.text_secondary, "上游模型目录"))
                            .child(status_tag),
                    )
                    .when_some(entry.error.clone(), |d, err| {
                        d.child(
                            text(type_scale::SUB, p.error, err)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        )
                    }),
            );

        if !entry.models.is_empty() {
            let mut chips = div().flex().flex_wrap().gap(px(6.));
            let existing_routes: BTreeSet<String> =
                router_routes_from_settings(&live.router_settings)
                    .into_iter()
                    .map(|r| r.name)
                    .collect();
            let catalog = build_route_catalog(
                &live.providers,
                &live.keypools,
                &live.provider_models.providers,
                &live.peers,
            );
            for (idx, m) in entry.models.iter().take(16).enumerate() {
                let routed = existing_routes.contains(&m.id);
                let tx_m = live.tx.clone();
                let rs_m = live.router_settings.clone();
                let catalog_m = catalog.clone();
                let model_id = m.id.clone();
                let prefill = (!routed).then(|| RouterRouteDraft {
                    name: m.id.clone(),
                    strategy: "failover".to_string(),
                    allow_cross_zone_fallback: false,
                    candidates: vec![RouterCandidateDraft {
                        is_peer: false,
                        plugin: entry.plugin_id.clone(),
                        provider: entry.provider_id.clone(),
                        pool: if entry.pool.trim().is_empty() || entry.pool == entry.provider_id {
                            String::new()
                        } else {
                            entry.pool.clone()
                        },
                        peer_id: String::new(),
                        model: m.id.clone(),
                        protocols: if m.protocols.is_empty() {
                            entry.protocols.clone()
                        } else {
                            m.protocols.clone()
                        },
                    }],
                });
                let edit_name = routed.then(|| m.id.clone());
                chips = chips.child(
                    div()
                        .id(SharedString::from(format!(
                            "disc-mod-{}-{}-{idx}",
                            entry.plugin_id, entry.provider_id
                        )))
                        .cursor_pointer()
                        .px(px(7.))
                        .py(px(2.))
                        .rounded(px(4.))
                        .bg(if routed {
                            c(p.accent).opacity(if p.is_dark() { 0.16 } else { 0.08 })
                        } else {
                            c(p.surface_subtle())
                        })
                        .border_1()
                        .border_color(if routed {
                            c(p.accent).opacity(0.35)
                        } else {
                            c(p.hairline)
                        })
                        .on_click(move |_, window, cx| {
                            open_router_route_sheet(
                                window,
                                cx,
                                tx_m.clone(),
                                rs_m.clone(),
                                edit_name.clone(),
                                prefill.clone(),
                                catalog_m.clone(),
                            );
                        })
                        .child(mono(
                            if routed {
                                p.accent_text()
                            } else {
                                p.text_secondary
                            },
                            model_id,
                            cx,
                        )),
                );
            }
            if entry.models.len() > 16 {
                chips = chips.child(subtle_pill(
                    p,
                    format!("+{} 更多模型", entry.models.len() - 16),
                ));
            }
            box_div = box_div.child(chips);
        }
        box_div
    }

    fn standalone_keypool_card(
        &self,
        live: &LiveMatrix,
        pool: &PoolStatus,
        badge: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let strategies = ["random", "round_robin", "failover"];
        let selected_idx = strategies
            .iter()
            .position(|s| *s == pool.strategy)
            .unwrap_or(0);
        let plugin_for_strat = pool.plugin.clone();
        let pool_for_strat = pool.pool.clone();
        let strat_ctrl = self.segmented(
            &format!("kp-strat-{}-{}", pool.plugin, pool.pool),
            &["随机".into(), "轮询".into(), "故障转移".into()],
            selected_idx,
            move |this, idx, _, _| {
                if let Some(live) = &mut this.live {
                    let chosen = strategies.get(idx).copied().unwrap_or("round_robin");
                    let _ = live.tx.send(Command::SetPoolStrategy {
                        plugin: plugin_for_strat.clone(),
                        pool: pool_for_strat.clone(),
                        strategy: chosen.to_string(),
                    });
                }
            },
            cx,
        );
        let tx_add = live.tx.clone();
        let pl_add = pool.plugin.clone();
        let po_add = pool.pool.clone();
        let add_title = format!("添加 Key · {} / {}", pool.plugin, pool.pool);

        let healthy = pool.keys.iter().filter(|k| k.health == "healthy").count();
        let card = surface_card(p).p(px(16.)).gap(px(10.)).child(
            div()
                .flex()
                .justify_between()
                .items_center()
                .gap(px(12.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(text(
                                    type_scale::GROUP,
                                    p.text_primary,
                                    format!("{} / {}", pool.plugin, pool.pool),
                                ))
                                .when_some(badge, |d, b| d.child(subtle_pill(p, b)))
                                .child(status_pill(
                                    p,
                                    if healthy > 0 {
                                        Status::Ok
                                    } else {
                                        Status::Warn
                                    },
                                    format!("{healthy}/{} 健康", pool.keys.len()),
                                )),
                        )
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("共 {} 把凭据 · 策略 {}", pool.keys.len(), pool.strategy),
                        )),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new(SharedString::from(format!(
                                "kp-add-{}-{}",
                                pool.plugin, pool.pool
                            )))
                            .label("添加 Key")
                            .icon(IconName::Plus)
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_add_key_sheet(
                                    window,
                                    cx,
                                    tx_add.clone(),
                                    pl_add.clone(),
                                    po_add.clone(),
                                    add_title.clone(),
                                );
                            }),
                        )
                        .child(strat_ctrl),
                ),
        );

        self.append_keypool_rows(card, live, &pool.plugin, &pool.pool, &pool.keys, cx)
    }

    fn append_keypool_rows(
        &self,
        mut card: Div,
        live: &LiveMatrix,
        plugin: &str,
        pool: &str,
        keys: &[PoolKeyStatus],
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        if keys.is_empty() {
            return card;
        }
        card = card.child(
            div()
                .pt(px(8.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .items_center()
                .gap(px(12.))
                .child(div().w(px(130.)).flex_none().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "备注",
                )))
                .child(div().flex_1().min_w_0().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "Key 掩码",
                )))
                .child(div().w(px(110.)).flex_none().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "状态",
                )))
                .child(div().w(px(115.)).flex_none().child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "权重 / 优先",
                )))
                .child(
                    div()
                        .w(px(155.))
                        .flex_none()
                        .flex()
                        .justify_end()
                        .child(text(type_scale::SUB, p.text_secondary, "操作")),
                ),
        );

        for k in keys {
            let st = match k.health.as_str() {
                "healthy" => Status::Ok,
                "cooldown" | "half_open" => Status::Warn,
                _ => Status::Error,
            };
            let health_desc = match (k.health.as_str(), k.cooldown_secs) {
                ("healthy", _) => "健康".to_string(),
                ("cooldown", Some(sec)) => format!("冷却 {sec}s"),
                ("cooldown", None) => "冷却中".to_string(),
                ("half_open", _) => "半开试探".to_string(),
                _ => "401 失效".to_string(),
            };
            let tx_edit = live.tx.clone();
            let plugin_edit = plugin.to_string();
            let pool_edit = pool.to_string();
            let key_clone = k.clone();
            let plugin_rm = plugin.to_string();
            let pool_rm = pool.to_string();
            let key_id = k.id;
            card =
                card.child(
                    div()
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(
                            div().w(px(130.)).flex_none().child(
                                text(type_scale::BODY, p.text_primary, k.label.clone())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                        )
                        .child(
                            div().flex_1().min_w_0().child(
                                mono(p.text_secondary, k.masked.clone(), cx)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                        )
                        .child(
                            div()
                                .w(px(110.))
                                .flex_none()
                                .child(status_pill(p, st, health_desc)),
                        )
                        .child(div().w(px(115.)).flex_none().child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("{} / {}", k.weight, k.priority),
                        )))
                        .child(
                            div()
                                .w(px(155.))
                                .flex_none()
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "kp-edit-{plugin}-{pool}-{key_id}"
                                    )))
                                    .label("修改 Key")
                                    .outline()
                                    .compact()
                                    .on_click(
                                        move |_, window, cx| {
                                            open_edit_key_sheet(
                                                window,
                                                cx,
                                                tx_edit.clone(),
                                                plugin_edit.clone(),
                                                pool_edit.clone(),
                                                key_clone.clone(),
                                            );
                                        },
                                    ),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "kp-del-{plugin}-{pool}-{key_id}"
                                    )))
                                    .label("删除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RemovePoolKey {
                                                plugin: plugin_rm.clone(),
                                                pool: pool_rm.clone(),
                                                key_id,
                                            });
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
        }
        card
    }

    /// 独占 `protocol` 槽位状态与降级策略控制卡（14 规范 §7.3）。
    fn protocol_translation_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Option<Div> {
        let active_id = live.protocol.active_plugin.as_ref()?;
        let p = self.palette();
        let cfg = live.protocol.config.clone();
        let caps = live.protocol.capabilities.as_ref();
        let pair_count = caps.map_or(0, |c| c.pairs.len());
        let protos_label = caps
            .filter(|c| !c.protocols.is_empty())
            .map(|c| c.protocols.join(" · "))
            .unwrap_or_else(|| "—".into());
        let is_strict = cfg.lossy_mode == ProtocolLossyMode::Strict;

        let mut cfg_best = cfg.clone();
        cfg_best.lossy_mode = ProtocolLossyMode::BestEffort;
        let mut cfg_strict = cfg.clone();
        cfg_strict.lossy_mode = ProtocolLossyMode::Strict;
        let mut cfg_warn = cfg.clone();
        cfg_warn.expose_warning_header = !cfg.expose_warning_header;

        let stats_text = format!(
            "活跃流 {} / {} · 成功 {} · 失败 {}",
            live.protocol.active_streams,
            live.protocol.max_instances,
            live.protocol.translations_ok,
            live.protocol.translations_failed
        );

        Some(
            surface_card(p)
                .p(px(16.))
                .gap(px(10.))
                .child(section_heading(
                    p,
                    IconName::ArrowRight,
                    format!("协议转换 · {active_id}"),
                    Some(
                        status_pill(p, Status::Ok, format!("{pair_count} 条跨协议路径"))
                            .into_any_element(),
                    ),
                ))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            format!("支持协议：{protos_label}"),
                        ))
                        .child(mono(p.text_tertiary(), stats_text, cx)),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(8.))
                        .child(text(type_scale::SUB, p.text_secondary, "降级模式："))
                        .child(
                            Button::new("proto-mode-best-effort")
                                .label("尽力映射 (best_effort)")
                                .when(!is_strict, |b| b.primary())
                                .when(is_strict, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ =
                                            live.tx.send(Command::SaveProtocol(ProtocolConfig {
                                                ..cfg_best.clone()
                                            }));
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("proto-mode-strict")
                                .label("严格模式 (strict)")
                                .when(is_strict, |b| b.primary())
                                .when(!is_strict, |b| b.outline())
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ =
                                            live.tx.send(Command::SaveProtocol(ProtocolConfig {
                                                ..cfg_strict.clone()
                                            }));
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("proto-toggle-warn-header")
                                .label(if cfg.expose_warning_header {
                                    "诊断警告头：开启"
                                } else {
                                    "诊断警告头：关闭"
                                })
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ =
                                            live.tx.send(Command::SaveProtocol(ProtocolConfig {
                                                ..cfg_warn.clone()
                                            }));
                                    }
                                    cx.notify();
                                })),
                        ),
                ),
        )
    }

    /// P0：「路由与默认模型」完整可视化编辑器（`router-core` `routes[]` / `default_route` / `aliases{}`）。
    fn router_editor_tab(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Stateful<Div> {
        let p = self.palette();
        let mut list = scroll_column("live-router-scroll").gap(px(14.));
        let routes = router_routes_from_settings(&live.router_settings);
        let aliases = router_aliases_from_settings(&live.router_settings);
        let default_route = live
            .router_settings
            .get("default_route")
            .and_then(Value::as_str)
            .map(str::to_string);
        let catalog = build_route_catalog(
            &live.providers,
            &live.keypools,
            &live.provider_models.providers,
            &live.peers,
        );

        // 0. 协议转换状态卡（14 规范 §7.3 / D7：零插件极简态自动静默，激活时在「模型与路由」内联展示）
        if let Some(card) = self.protocol_translation_card(live, cx) {
            list = list.child(card);
        }

        // 1. 默认路由卡
        let mut def_card = surface_card(p)
            .p(px(16.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Cpu,
                "默认兜底模型（default_route）",
                Some(match &default_route {
                    Some(d) => status_pill(p, Status::Ok, d.clone()).into_any_element(),
                    None => subtle_pill(p, "未指定默认模型").into_any_element(),
                }),
            ));
        if routes.is_empty() {
            def_card = def_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚无路由条目。可点击右上角「新增路由」，或在「供应商与凭据池」点击「拉取上游新模型」自动增量追加。",
            ));
        } else {
            let mut pills = div().flex().flex_wrap().gap(px(6.));
            for (idx, r) in routes.iter().enumerate() {
                let is_def = default_route.as_deref() == Some(r.name.as_str());
                let name = r.name.clone();
                let next_settings =
                    apply_router_settings(&live.router_settings, &routes, Some(&name), &aliases);
                pills = pills.child(
                    Button::new(SharedString::from(format!("rt-set-def-{idx}")))
                        .label(r.name.clone())
                        .when(is_def, |b| b.primary())
                        .when(!is_def, |b| b.outline())
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live
                                    .tx
                                    .send(Command::SaveRouterSettings(next_settings.clone()));
                            }
                            cx.notify();
                        })),
                );
            }
            if default_route.is_some() {
                let cleared = apply_router_settings(&live.router_settings, &routes, None, &aliases);
                pills = pills.child(
                    Button::new("rt-clear-def")
                        .label("清空默认")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SaveRouterSettings(cleared.clone()));
                            }
                            cx.notify();
                        })),
                );
            }
            def_card = def_card.child(pills);
        }
        list = list.child(def_card);

        // 2. 模型路由表
        let mut routes_card = surface_card(p)
            .p(px(16.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Network,
                format!("模型路由表（{} 条）", routes.len()),
                None,
            ));
        if routes.is_empty() {
            routes_card = routes_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "尚未配置任何模型路由。",
            ));
        } else {
            for (idx, r) in routes.iter().enumerate() {
                let is_def = default_route.as_deref() == Some(r.name.as_str());
                let cand_summary: String = r
                    .candidates
                    .iter()
                    .map(|c| {
                        if c.is_peer {
                            format!("peer:{}/{}", c.peer_id, c.model)
                        } else {
                            format!("{}/{}/{}", c.plugin, c.provider, c.model)
                        }
                    })
                    .collect::<Vec<_>>()
                    .join(" → ");
                let tx_edit = live.tx.clone();
                let rs_edit = live.router_settings.clone();
                let rname = r.name.clone();
                let catalog_edit = catalog.clone();

                let mut remaining = routes.clone();
                remaining.remove(idx);
                let next_def = if is_def {
                    None
                } else {
                    default_route.as_deref()
                };
                let after_del =
                    apply_router_settings(&live.router_settings, &remaining, next_def, &aliases);

                routes_card = routes_card.child(
                    div()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap(px(8.))
                                        .child(text(
                                            type_scale::BODY,
                                            p.text_primary,
                                            r.name.clone(),
                                        ))
                                        .when(is_def, |d| {
                                            d.child(status_pill(p, Status::Ok, "默认"))
                                        })
                                        .child(subtle_pill(
                                            p,
                                            if r.strategy == "round_robin" {
                                                "轮询"
                                            } else {
                                                "故障转移"
                                            },
                                        ))
                                        .when(r.allow_cross_zone_fallback, |d| {
                                            d.child(status_pill(p, Status::Warn, "允许跨安全域"))
                                        }),
                                )
                                .child(
                                    mono(p.text_secondary, cand_summary, cx)
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                ),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!("rt-edit-{idx}")))
                                        .label("编辑")
                                        .outline()
                                        .compact()
                                        .on_click(move |_, window, cx| {
                                            open_router_route_sheet(
                                                window,
                                                cx,
                                                tx_edit.clone(),
                                                rs_edit.clone(),
                                                Some(rname.clone()),
                                                None,
                                                catalog_edit.clone(),
                                            );
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("rt-del-{idx}")))
                                        .label("删除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let _ = live.tx.send(Command::SaveRouterSettings(
                                                    after_del.clone(),
                                                ));
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
        }
        list = list.child(routes_card);

        // 3. 逻辑别名表（aliases）
        let route_names: Vec<String> = routes.iter().map(|r| r.name.clone()).collect();
        let mut alias_card = surface_card(p)
            .p(px(16.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::BookOpen,
                format!("模型逻辑别名（{} 条）", aliases.len()),
                Some(
                    text(
                        type_scale::SUB,
                        p.text_secondary,
                        "可映射到本机路由名或 <peer_id>/<model>",
                    )
                    .into_any_element(),
                ),
            ));
        if aliases.is_empty() {
            alias_card =
                alias_card.child(text(type_scale::SUB, p.text_secondary, "当前无逻辑别名。"));
        } else {
            for (idx, (k, v)) in aliases.iter().enumerate() {
                let tx_edit = live.tx.clone();
                let rs_edit = live.router_settings.clone();
                let init_pair = (k.clone(), v.clone());
                let rnames = route_names.clone();
                let mut next_aliases = aliases.clone();
                next_aliases.remove(k);
                let after_del = apply_router_settings(
                    &live.router_settings,
                    &routes,
                    default_route.as_deref(),
                    &next_aliases,
                );
                alias_card = alias_card.child(
                    div()
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(mono_chip(p, k.clone(), cx))
                                .child(text(type_scale::SUB, p.text_secondary, "→"))
                                .child(mono(p.text_primary, v.clone(), cx)),
                        )
                        .child(
                            div()
                                .flex_none()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!("alias-edit-{idx}")))
                                        .label("编辑")
                                        .outline()
                                        .compact()
                                        .on_click(move |_, window, cx| {
                                            open_router_alias_sheet(
                                                window,
                                                cx,
                                                tx_edit.clone(),
                                                rs_edit.clone(),
                                                Some(init_pair.clone()),
                                                rnames.clone(),
                                            );
                                        }),
                                )
                                .child(
                                    Button::new(SharedString::from(format!("alias-del-{idx}")))
                                        .label("删除")
                                        .danger()
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let _ = live.tx.send(Command::SaveRouterSettings(
                                                    after_del.clone(),
                                                ));
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
        }
        list.child(alias_card)
    }

    fn pipeline_middleware_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let total = live.pipeline.middlewares.len();
        let mut card = surface_card(p)
            .p(px(16.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::Settings2,
                "请求管线（中间件 · 按序洋葱执行）",
                Some(
                    subtle_pill(
                        p,
                        format!(
                            "{total} 个已编排 · 活跃句柄 {}",
                            live.pipeline.live_body_handles
                        ),
                    )
                    .into_any_element(),
                ),
            ));

        for (idx, mw) in live.pipeline.middlewares.iter().enumerate() {
            let st = if !mw.active {
                Status::Idle
            } else if mw.error_count > 0 {
                Status::Warn
            } else if mw.enabled {
                Status::Ok
            } else {
                Status::Idle
            };
            let policy_label = match mw.on_error {
                MiddlewareErrorPolicy::FailClosed => "失败阻断",
                MiddlewareErrorPolicy::FailOpen | _ => "旁路放行",
            };
            let has_inf = mw.surfaces.contains(&PipelineSurface::Inference);
            let has_mcp = mw.surfaces.contains(&PipelineSurface::Mcp);
            let surface_label = match (has_inf, has_mcp) {
                (true, true) => "推理 + MCP",
                (true, false) => "仅推理",
                (false, true) => "仅 MCP",
                (false, false) => "未订阅入口",
            };
            let mut row_controls = div().flex_none().flex().items_center().gap(px(6.));
            if idx > 0 {
                row_controls = row_controls.child(
                    Button::new(SharedString::from(format!("mw-up-{}", mw.plugin_id)))
                        .label("上移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx < cfg.middlewares.len() && idx > 0 {
                                    cfg.middlewares.swap(idx - 1, idx);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            if idx + 1 < total {
                row_controls = row_controls.child(
                    Button::new(SharedString::from(format!("mw-down-{}", mw.plugin_id)))
                        .label("下移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx + 1 < cfg.middlewares.len() {
                                    cfg.middlewares.swap(idx, idx + 1);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            row_controls = row_controls
                .child(
                    Button::new(SharedString::from(format!("mw-surface-{}", mw.plugin_id)))
                        .label(surface_label)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    let inf = item.surfaces.contains(&PipelineSurface::Inference);
                                    let mcp = item.surfaces.contains(&PipelineSurface::Mcp);
                                    item.surfaces = match (inf, mcp) {
                                        (true, true) => vec![PipelineSurface::Inference],
                                        (true, false) => vec![PipelineSurface::Mcp],
                                        _ => vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                                    };
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("mw-policy-{}", mw.plugin_id)))
                        .label(policy_label)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.on_error = match item.on_error {
                                        MiddlewareErrorPolicy::FailClosed => {
                                            MiddlewareErrorPolicy::FailOpen
                                        }
                                        MiddlewareErrorPolicy::FailOpen | _ => {
                                            MiddlewareErrorPolicy::FailClosed
                                        }
                                    };
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("mw-toggle-{}", mw.plugin_id)))
                        .label(if mw.enabled { "已启用" } else { "已停用" })
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.enabled = !item.enabled;
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );

            card = card.child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono_chip(p, format!("#{}", idx + 1), cx))
                            .child(dot(p, st))
                            .child(text(type_scale::BODY, p.text_primary, mw.plugin_id.clone()))
                            .child(
                                text(
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "处理 {} · 短路 {} · 错误 {} · {}ms",
                                        mw.requests_processed,
                                        mw.short_circuited,
                                        mw.error_count,
                                        mw.timeout_ms
                                    ),
                                )
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                            ),
                    )
                    .child(row_controls),
            );
        }
        card
    }
}

#[cfg(test)]
mod tests {
    use zenpie_api::ProviderModelItem;

    use super::*;
    use crate::plugins::PluginHost;

    fn sample_installed(id: &str, slots: &[&str]) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            slots: slots.iter().map(|s| (*s).to_string()).collect(),
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: vec![],
            capabilities: Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn keypool_options_auto_populate_from_providers_and_exclude_mcp_pools() {
        let providers = vec![
            ProviderDescriptorInfo {
                plugin_id: "provider-glm".into(),
                plugin_name: "GLM".into(),
                provider_id: "glm".into(),
                name: "GLM (BigModel)".into(),
                auth: vec!["api_key".into(), "bigmodel".into()],
                quota_supported: Some(true),
                quota_pool: None,
            },
            ProviderDescriptorInfo {
                plugin_id: "provider-zenmux".into(),
                plugin_name: "ZenMux".into(),
                provider_id: "zenmux".into(),
                name: "ZenMux".into(),
                auth: vec!["api_key".into()],
                quota_supported: Some(true),
                quota_pool: Some("zenmux-management".into()),
            },
        ];
        let keypools = vec![
            PoolStatus {
                plugin: "provider-glm".into(),
                pool: "glm".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "main".into(),
                    masked: "glm-••••1234".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            },
            PoolStatus {
                plugin: "mcp-hub".into(),
                pool: "context7".into(),
                strategy: "round_robin".into(),
                keys: vec![],
            },
        ];
        let installed = vec![
            sample_installed("provider-glm", &["provider"]),
            sample_installed("provider-zenmux", &["provider"]),
            sample_installed("mcp-hub", &["mcp"]),
        ];

        assert!(!is_model_provider_plugin(&providers, &installed, "mcp-hub"));
        assert!(is_model_provider_plugin(
            &providers,
            &installed,
            "provider-glm"
        ));

        let opts = build_keypool_options(&providers, &keypools, &installed, &Value::Null);
        assert_eq!(opts.len(), 3);
        assert_eq!(opts[0].plugin_id, "provider-glm");
        assert_eq!(opts[0].key_count, 1);
        assert_eq!(opts[1].plugin_id, "provider-zenmux");
        assert_eq!(opts[1].pool, "zenmux");
        assert!(!opts[1].is_quota_pool);
        assert_eq!(opts[2].pool, "zenmux-management");
        assert!(opts[2].is_quota_pool);
        assert!(opts.iter().all(|o| !o.plugin_id.starts_with("mcp")));
    }

    #[core::prelude::v1::test]
    fn route_catalog_prioritizes_configured_providers_and_attaches_models() {
        let providers = vec![
            ProviderDescriptorInfo {
                plugin_id: "provider-zenmux".into(),
                plugin_name: "ZenMux".into(),
                provider_id: "zenmux".into(),
                name: "ZenMux".into(),
                auth: vec!["api_key".into()],
                quota_supported: Some(true),
                quota_pool: Some("zenmux-management".into()),
            },
            ProviderDescriptorInfo {
                plugin_id: "provider-glm".into(),
                plugin_name: "GLM".into(),
                provider_id: "glm".into(),
                name: "GLM (BigModel)".into(),
                auth: vec!["api_key".into()],
                quota_supported: Some(true),
                quota_pool: None,
            },
        ];
        let keypools = vec![
            PoolStatus {
                plugin: "provider-glm".into(),
                pool: "glm".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 1,
                    label: "main".into(),
                    masked: "glm-••••1234".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            },
            PoolStatus {
                plugin: "provider-zenmux".into(),
                pool: "zenmux-management".into(),
                strategy: "round_robin".into(),
                keys: vec![PoolKeyStatus {
                    id: 2,
                    label: "mgmt".into(),
                    masked: "zm-••••9999".into(),
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: 0,
                }],
            },
        ];
        let models = vec![ProviderModelsEntry {
            plugin_id: "provider-glm".into(),
            provider_id: "glm".into(),
            label: "GLM".into(),
            pool: "glm".into(),
            protocols: vec!["openai".into(), "anthropic".into()],
            status: ProviderModelFetchStatus::Ok,
            models: vec![ProviderModelItem {
                id: "glm-4.7".into(),
                name: "GLM-4.7".into(),
                protocols: vec!["openai".into()],
                ..ProviderModelItem::default()
            }],
            ..ProviderModelsEntry::default()
        }];

        let catalog = build_route_catalog(&providers, &keypools, &models, &[]);
        assert_eq!(catalog.providers.len(), 2);
        // 已配 Key 的 GLM 排在第一位，未配推理 Key 的 ZenMux（仅有管理池）排在第二位且不包含管理池
        assert_eq!(catalog.providers[0].provider_id, "glm");
        assert!(catalog.providers[0].has_keys);
        assert_eq!(catalog.providers[0].models.len(), 1);
        assert_eq!(catalog.providers[0].models[0].id, "glm-4.7");
        assert_eq!(catalog.providers[1].provider_id, "zenmux");
        assert!(!catalog.providers[1].has_keys);
        assert_eq!(catalog.providers[1].pools, vec!["zenmux".to_string()]);
    }
}
