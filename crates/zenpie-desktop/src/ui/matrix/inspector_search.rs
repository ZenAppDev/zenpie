//! 右侧详情抽屉的 MCP 接口连接、请求头密钥轮换与内置联网搜索引擎优先级配置面板。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{McpServerInfo, PoolKeyStatus};

use super::skill_meta::{
    WEBSEARCH_FETCH_ID, WEBSEARCH_PRIMARY_ID, effective_search_sources_from_json,
};
use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::hub::{
    SEARCH_KIND_SPECS, SearchSourceDraft, default_search_base_url, next_unique_search_source_id,
    search_kind_spec,
};
use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::components::{
    dot, hairline_h, label, mask_account, mono_text, status_color, tonal_section, weight,
};

impl MatrixWorkbenchState {
    pub(super) fn render_inspector_websearch_tools_card(
        &self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        target_rows: &[MatrixRow],
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let p = &props.palette;
        let ws_row = target_rows
            .iter()
            .find(|r| r.assignment.id == WEBSEARCH_PRIMARY_ID)
            .cloned();
        let fetch_row = target_rows
            .iter()
            .find(|r| r.assignment.id == WEBSEARCH_FETCH_ID)
            .cloned();

        let sources = effective_search_sources_from_json(&props.mcp_settings);
        let any_extract_engine = sources.iter().any(|s| s.enabled && s.supports_extract());

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            label(ui, type_scale::GROUP, p.text_primary, "内置联网工具开关");

            if let Some(ws) = ws_row {
                let mut ws_on = ws.assignment.enabled;
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        ui.column().w_fill().gap(2.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, "联网搜索 (web_search)");
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "按下方搜索引擎优先级实时检索最新网页资料",
                            );
                        });
                        if ui.switch(&mut ws_on, "").changed() {
                            let mut next = ws.clone();
                            next.assignment.enabled = ws_on;
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch: vec![next],
                            });
                        }
                    });
            }

            if let Some(ft) = fetch_row {
                let mut ft_on = ft.assignment.enabled;
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(10.0)
                    .children(|ui| {
                        ui.column().w_fill().gap(2.0).children(|ui| {
                            label(ui, type_scale::BODY, p.text_primary, "网页正文抓取 (fetch)");
                            label(
                                ui,
                                type_scale::SUB,
                                if ft_on && !any_extract_engine {
                                    p.warn
                                } else {
                                    p.text_secondary
                                },
                                if ft_on && !any_extract_engine {
                                    "当前已启用的搜索引擎暂不支持正文抓取，建议开启 AnySearch、Tavily 或 Exa"
                                } else {
                                    "提取指定网页的正文内容（需启用 AnySearch、Tavily 或 Exa）"
                                },
                            );
                        });
                        if ui.switch(&mut ft_on, "").changed() {
                            let mut next = ft.clone();
                            next.assignment.enabled = ft_on;
                            effects.push(MatrixSideEffect::MutateRows {
                                cell_key: None,
                                batch: vec![next],
                            });
                        }
                    });
            }
        });
    }

    pub(super) fn render_inspector_search_sources_card(
        &self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let p = &props.palette;
        let sources = effective_search_sources_from_json(&props.mcp_settings);

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            ui.row()
                .w_fill()
                .items_center()
                .justify_between()
                .gap(10.0)
                .children(|ui| {
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        format!("搜索引擎与密钥（{} 个）", sources.len()),
                    );
                    if ui
                        .button("添加引擎")
                        .icon(IconName::Plus)
                        .outline()
                        .small()
                        .clicked()
                    {
                        effects.push(MatrixSideEffect::OpenSearchSource {
                            plugin_id: props.plugin_id.clone(),
                            existing: sources.clone(),
                            edit_index: None,
                            preset_kind: None,
                        });
                    }
                });

            if sources.iter().all(|s| !s.enabled) {
                label(
                    ui,
                    type_scale::SUB,
                    p.warn,
                    "尚未启用任何搜索引擎，可在下方一键启用 AnySearch（免密钥）、Tavily、Exa、Brave 或自建 SearXNG。",
                );
            }

            for (idx, src) in sources.iter().enumerate() {
                hairline_h(ui, p);
                let display_name = search_kind_spec(&src.kind)
                    .map(|s| s.display_name)
                    .unwrap_or(src.kind.as_str());
                let mut src_enabled = src.enabled;

                ui.key(("insp-src", src.id.as_str()), |ui| {
                    ui.column().w_fill().gap(6.0).children(|ui| {
                        ui.row()
                            .w_fill()
                            .items_center()
                            .justify_between()
                            .gap(8.0)
                            .children(|ui| {
                                ui.column().w_fill().children(|ui| {
                                    label(ui, type_scale::BODY, p.text_primary, &src.id)
                                        .font_weight(weight(500));
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "{display_name}{} · {}",
                                            if src.supports_extract() {
                                                "（支持正文抓取）"
                                            } else {
                                                ""
                                            },
                                            src.base_url
                                        ),
                                    )
                                    .truncate();
                                });

                                ui.row().items_center().gap(4.0).children(|ui| {
                                    if idx > 0 && ui.button("优先").ghost().small().clicked() {
                                        let mut up_list = sources.clone();
                                        up_list.swap(idx - 1, idx);
                                        effects.push(MatrixSideEffect::SaveSearchSources {
                                            plugin_id: props.plugin_id.clone(),
                                            sources: up_list,
                                        });
                                    }
                                    if ui.switch(&mut src_enabled, "").changed() {
                                        let mut next_list = sources.clone();
                                        next_list[idx].enabled = src_enabled;
                                        effects.push(MatrixSideEffect::SaveSearchSources {
                                            plugin_id: props.plugin_id.clone(),
                                            sources: next_list,
                                        });
                                    }
                                    if ui.button("编辑").outline().small().clicked() {
                                        effects.push(MatrixSideEffect::OpenSearchSource {
                                            plugin_id: props.plugin_id.clone(),
                                            existing: sources.clone(),
                                            edit_index: Some(idx),
                                            preset_kind: None,
                                        });
                                    }
                                    if ui.button("移除").danger().small().clicked() {
                                        let mut del_list = sources.clone();
                                        del_list.remove(idx);
                                        effects.push(MatrixSideEffect::SaveSearchSources {
                                            plugin_id: props.plugin_id.clone(),
                                            sources: del_list,
                                        });
                                    }
                                });
                            });

                        if let Some(pool_name) = src.required_or_effective_pool() {
                            let keys = props
                                .keypools
                                .iter()
                                .find(|kp| kp.plugin == props.plugin_id && kp.pool == pool_name)
                                .map(|kp| kp.keys.as_slice())
                                .unwrap_or(&[]);
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if keys.is_empty() && !src.allows_anonymous() {
                                            p.warn
                                        } else {
                                            p.text_secondary
                                        },
                                        if keys.is_empty() {
                                            if src.allows_anonymous() {
                                                "当前可免密钥使用，添加密钥可提升额度".to_string()
                                            } else {
                                                "尚未添加密钥".to_string()
                                            }
                                        } else {
                                            format!("已保存 {} 把密钥", keys.len())
                                        },
                                    );
                                    if ui.button("添加密钥").outline().small().clicked() {
                                        effects.push(MatrixSideEffect::OpenAddKey {
                                            plugin: props.plugin_id.clone(),
                                            pool: pool_name.to_string(),
                                            title: format!("添加搜索引擎密钥 · {}", src.id),
                                        });
                                    }
                                });
                            for k in keys {
                                render_saved_key_row(
                                    ui,
                                    props,
                                    &props.plugin_id,
                                    pool_name,
                                    k,
                                    effects,
                                );
                            }
                        }
                    });
                });
            }

            let missing: Vec<_> = SEARCH_KIND_SPECS
                .iter()
                .filter(|spec| {
                    !sources.iter().any(|s| {
                        s.kind.eq_ignore_ascii_case(spec.kind)
                            || s.id.eq_ignore_ascii_case(spec.kind)
                    })
                })
                .copied()
                .collect();
            if !missing.is_empty() {
                hairline_h(ui, p);
                label(ui, type_scale::SUB, p.text_secondary, "快捷添加内置引擎");
                ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                    for spec in missing {
                        let kind = spec.kind;
                        if kind == "searxng" {
                            if ui.button("+ SearXNG（自建）").outline().small().clicked() {
                                effects.push(MatrixSideEffect::OpenSearchSource {
                                    plugin_id: props.plugin_id.clone(),
                                    existing: sources.clone(),
                                    edit_index: None,
                                    preset_kind: Some("searxng"),
                                });
                            }
                        } else if ui
                            .button(format!("+ {}", spec.display_name))
                            .outline()
                            .small()
                            .clicked()
                        {
                            let new_id = next_unique_search_source_id(&sources, kind);
                            let mut with_new = sources.clone();
                            with_new.push(SearchSourceDraft {
                                id: new_id,
                                kind: kind.to_string(),
                                base_url: default_search_base_url(kind).to_string(),
                                pool: Some(kind.to_string()),
                                enabled: true,
                                mix: None,
                            });
                            effects.push(MatrixSideEffect::SaveSearchSources {
                                plugin_id: props.plugin_id.clone(),
                                sources: with_new,
                            });
                        }
                    }
                });
            }
        });
    }

    /// 渲染远程 MCP 服务器详情卡片；若用户确认删除服务器返回 `true` 以便关闭抽屉。
    pub(super) fn render_inspector_mcp_server_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        server: &McpServerInfo,
        effects: &mut Vec<MatrixSideEffect>,
    ) -> bool {
        let p = &props.palette;
        let confirming = self.pending_delete_mcp.as_deref() == Some(server.id.as_str());
        let mut deleted_close = false;

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "接口连接与访问密钥");
                    ui.row()
                        .flex_wrap()
                        .items_center()
                        .gap(6.0)
                        .children(|ui| {
                            if ui
                                .button("测试连接")
                                .icon(IconName::Refresh)
                                .outline()
                                .small()
                                .clicked()
                            {
                                let _ = props.tx.send(Command::TestMcpServer {
                                    id: server.id.clone(),
                                });
                            }
                            if ui.button("编辑连接").outline().small().clicked() {
                                effects.push(MatrixSideEffect::OpenEditMcpServer(server.clone()));
                            }
                            if confirming {
                                if ui.button("确认删除").danger().small().clicked() {
                                    self.pending_delete_mcp = None;
                                    let _ = props.tx.send(Command::DeleteMcpServer {
                                        id: server.id.clone(),
                                    });
                                    deleted_close = true;
                                }
                                if ui.button("取消").ghost().small().clicked() {
                                    self.pending_delete_mcp = None;
                                }
                            } else if ui.button("删除").danger().small().clicked() {
                                self.pending_delete_mcp = Some(server.id.clone());
                            }
                        });
                });

            mono_text(ui, p.text_primary, &server.url).truncate();

            if let Some(res) = props.mcp_test_results.get(&server.id) {
                let st = if res.ok { Status::Ok } else { Status::Error };
                let msg = if res.ok {
                    match res.tool_count {
                        Some(n) => format!("连接正常 · 读取到 {n} 个工具 · {} ms", res.latency_ms),
                        None => format!("连接正常 · {} ms", res.latency_ms),
                    }
                } else {
                    format!(
                        "连接失败（{} ms）：{}",
                        res.latency_ms,
                        res.message.as_deref().unwrap_or("请检查网络或访问密钥")
                    )
                };
                ui.row().w_fill().items_center().gap(6.0).children(|ui| {
                    dot(ui, p, st);
                    label(ui, type_scale::SUB, status_color(p, st), &msg).w_fill();
                });
            }

            if server.auth_headers.is_empty() {
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "当前为免密钥连接");
                        if ui.button("配置密钥").outline().small().clicked() {
                            effects.push(MatrixSideEffect::OpenEditMcpServer(server.clone()));
                        }
                    });
            } else {
                for hdr in &server.auth_headers {
                    hairline_h(ui, p);
                    let hdr_title = if hdr.bearer {
                        format!("{} (Bearer)", hdr.name)
                    } else {
                        hdr.name.clone()
                    };
                    ui.key(("insp-hdr", hdr.pool.as_str()), |ui| {
                        ui.column().w_fill().gap(6.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .children(|ui| {
                                    label(ui, type_scale::BODY, p.text_primary, &hdr_title);
                                    let btn = ui
                                        .button(if hdr.keys.is_empty() {
                                            "填写密钥"
                                        } else {
                                            "添加密钥"
                                        })
                                        .small();
                                    let clicked = if hdr.keys.is_empty() {
                                        btn.primary().clicked()
                                    } else {
                                        btn.outline().clicked()
                                    };
                                    if clicked {
                                        effects.push(MatrixSideEffect::OpenAddKey {
                                            plugin: server.plugin_id.clone(),
                                            pool: hdr.pool.clone(),
                                            title: format!(
                                                "添加访问密钥 · {} ({})",
                                                server.label, hdr.name
                                            ),
                                        });
                                    }
                                });
                            for k in &hdr.keys {
                                render_saved_key_row(
                                    ui,
                                    props,
                                    &server.plugin_id,
                                    &hdr.pool,
                                    k,
                                    effects,
                                );
                            }
                        });
                    });
                }
            }
        });

        deleted_close
    }
}

fn render_saved_key_row(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    plugin_id: &str,
    pool_name: &str,
    k: &PoolKeyStatus,
    effects: &mut Vec<MatrixSideEffect>,
) {
    let p = &props.palette;
    let st = match k.health.as_str() {
        "healthy" => Status::Ok,
        "cooldown" | "half_open" => Status::Warn,
        _ => Status::Error,
    };
    let health_text = match k.health.as_str() {
        "healthy" => "正常",
        "cooldown" | "half_open" => "限流恢复中",
        _ => "密钥无效",
    };

    ui.key(("saved-key", (pool_name, k.id)), |ui| {
        ui.row()
            .w_fill()
            .py(4.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                    dot(ui, p, st);
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        mask_account(&k.label, props.hide_accounts),
                    )
                    .truncate();
                    mono_text(ui, p.text_secondary, &k.masked);
                    label(ui, type_scale::CAPTION, status_color(p, st), health_text);
                });
                ui.row().items_center().gap(4.0).children(|ui| {
                    if ui.button("修改").outline().small().clicked() {
                        effects.push(MatrixSideEffect::OpenEditKey {
                            plugin: plugin_id.to_string(),
                            pool: pool_name.to_string(),
                            key: k.clone(),
                        });
                    }
                    if ui.button("删除").danger().small().clicked() {
                        let _ = props.tx.send(Command::RemovePoolKey {
                            plugin: plugin_id.to_string(),
                            pool: pool_name.to_string(),
                            key_id: k.id,
                        });
                    }
                });
            });
    });
}
