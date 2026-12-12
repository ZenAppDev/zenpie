//! 右侧详情抽屉的扩展工具能力卡片与远程 MCP 服务连接/密钥轮换面板。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{McpServerInfo, PoolKeyStatus, ReflectedToolInfo};

use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::{MatrixRow, tool_plugin_id};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::components::{
    dot, hairline_h, info_pill, label, mask_account, mono_text, status_color, subtle_pill,
    tonal_section, weight,
};

fn friendly_category_label(cat: &str) -> &'static str {
    match cat.trim().to_ascii_lowercase().as_str() {
        "search" => "联网搜索与抓取",
        "media" => "图像与视频生成",
        _ => "扩展工具",
    }
}

fn friendly_capability_item(tool: &ReflectedToolInfo) -> (String, String) {
    match tool.name.trim() {
        "web_search" => (
            "实时网页搜索".to_string(),
            "按关键词检索最新网页信息、标题链接与精选摘要".to_string(),
        ),
        "fetch" => (
            "网页正文抓取".to_string(),
            "提取指定网页的正文内容，便于 AI 阅读完整资料".to_string(),
        ),
        "generate_image" => {
            let desc = tool.description.trim();
            (
                "AI 图像生成".to_string(),
                if desc.is_empty() {
                    "调用已配置密钥的生图模型生成图片".to_string()
                } else {
                    desc.to_string()
                },
            )
        }
        "generate_video" => {
            let desc = tool.description.trim();
            (
                "AI 视频生成".to_string(),
                if desc.is_empty() {
                    "调用已配置密钥的视频模型生成视频片段".to_string()
                } else {
                    desc.to_string()
                },
            )
        }
        "generation_result" => (
            "异步生成结果查询".to_string(),
            "轮询查询尚未完成的图像或视频异步生成任务状态，并获取最终结果链接".to_string(),
        ),
        other => {
            let title = tool
                .title
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(other)
                .to_string();
            (title, tool.description.trim().to_string())
        }
    }
}

impl MatrixWorkbenchState {
    /// 渲染扩展工具插件能力详情卡片，并提供直达该插件配置抽屉的入口；若用户移除失效条目则返回 `true` 关闭抽屉。
    pub(super) fn render_inspector_reflected_tool_card(
        &self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        tools: &[&ReflectedToolInfo],
        effects: &mut Vec<MatrixSideEffect>,
    ) -> bool {
        let p = &props.palette;
        let inferred_plugin = tool_plugin_id(&row.assignment.id);
        let plugin_id = tools
            .first()
            .map(|t| t.plugin_id.as_str())
            .filter(|s| !s.trim().is_empty())
            .or(inferred_plugin)
            .unwrap_or_default()
            .to_string();
        let mut removed_close = false;

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "包含能力与插件设置");
                    if !plugin_id.is_empty()
                        && ui
                            .button("配置插件与密钥…")
                            .icon(IconName::Settings)
                            .primary()
                            .clicked()
                    {
                        effects.push(MatrixSideEffect::OpenPluginConfig {
                            plugin_id: plugin_id.clone(),
                        });
                    }
                });

            if let Some(first) = tools.first().copied() {
                let any_read_only = tools.iter().any(|info| {
                    info.annotations
                        .as_ref()
                        .and_then(|a| a.get("readOnlyHint"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                });
                let any_open_world = tools.iter().any(|info| {
                    info.annotations
                        .as_ref()
                        .and_then(|a| a.get("openWorldHint"))
                        .and_then(serde_json::Value::as_bool)
                        == Some(true)
                });

                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        if !first.plugin_name.trim().is_empty() {
                            subtle_pill(ui, p, first.plugin_name.trim());
                        }
                        if let Some(cat) = first
                            .category
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            info_pill(ui, p, friendly_category_label(cat));
                        }
                        if tools.len() > 1 {
                            subtle_pill(ui, p, format!("共 {} 项能力", tools.len()));
                        }
                        if any_read_only {
                            subtle_pill(ui, p, "只读查询");
                        }
                        if any_open_world {
                            subtle_pill(ui, p, "联网访问");
                        }
                    });

                for tool in tools {
                    let (cap_title, cap_desc) = friendly_capability_item(tool);
                    ui.column().w_fill().gap(2.0).children(|ui| {
                        label(ui, type_scale::BODY, p.text_primary, &cap_title)
                            .font_weight(weight(600));
                        if !cap_desc.is_empty() {
                            label(ui, type_scale::SUB, p.text_secondary, &cap_desc).w_fill();
                        }
                    });
                }

                hairline_h(ui, p);
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_secondary,
                    if tools.len() > 1 {
                        "开启本条目并勾选 AI 工具后，以上能力会一并提供给对应工具，无需分别开关。服务商密钥、接口地址与允许访问的域名可在「配置插件与密钥…」中统一设置。"
                    } else {
                        "服务商密钥、自定义接口地址与允许访问的域名可在上方「配置插件与密钥…」中统一设置。"
                    },
                )
                .w_fill();
            } else {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "对应工具插件当前未启用或已卸载。可点击上方「配置插件与密钥…」安装或启用该插件，或点击下方按钮移除此失效条目。",
                )
                .w_fill();
                ui.row().w_fill().justify_end().children(|ui| {
                    if ui.button("移除旧条目").danger().small().clicked() {
                        let _ = props.tx.send(Command::RemoveMatrixEntry {
                            capability: row.capability,
                            entry_id: row.assignment.id.clone(),
                        });
                        removed_close = true;
                    }
                });
            }
        });
        removed_close
    }

    /// 渲染 MCPs（HTTP / 回环 / stdio）详情卡片；若用户确认删除服务返回 `true` 以便关闭抽屉。
    pub(super) fn render_inspector_mcp_server_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        server: &McpServerInfo,
        effects: &mut Vec<MatrixSideEffect>,
    ) -> bool {
        let p = &props.palette;
        let is_stdio = server.command.is_some();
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
                    label(
                        ui,
                        type_scale::GROUP,
                        p.text_primary,
                        if is_stdio {
                            "启动命令与环境变量"
                        } else {
                            "接口连接与访问密钥"
                        },
                    );
                    ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                        if ui
                            .button("测试连接")
                            .icon(IconName::Refresh)
                            .outline()
                            .clicked()
                        {
                            let _ = props.tx.send(Command::TestMcpServer {
                                id: server.id.clone(),
                            });
                        }
                        if ui.button("编辑连接").outline().clicked() {
                            effects.push(MatrixSideEffect::OpenEditMcpServer(server.clone()));
                        }
                        if confirming {
                            if ui.button("确认删除").danger().clicked() {
                                self.pending_delete_mcp = None;
                                let _ = props.tx.send(Command::DeleteMcpServer {
                                    id: server.id.clone(),
                                });
                                deleted_close = true;
                            }
                            if ui.button("取消").ghost().clicked() {
                                self.pending_delete_mcp = None;
                            }
                        } else if ui.button("删除").danger().clicked() {
                            self.pending_delete_mcp = Some(server.id.clone());
                        }
                    });
                });

            mono_text(ui, p.text_primary, server.endpoint()).truncate();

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

            if is_stdio {
                if server.env.is_empty() {
                    hairline_h(ui, p);
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                "当前没有自定义环境变量",
                            );
                            if ui.button("配置环境变量").outline().clicked() {
                                effects.push(MatrixSideEffect::OpenEditMcpServer(server.clone()));
                            }
                        });
                } else {
                    for env_item in &server.env {
                        hairline_h(ui, p);
                        ui.key(("insp-env", env_item.pool.as_str()), |ui| {
                            ui.column().w_fill().gap(6.0).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .children(|ui| {
                                        label(ui, type_scale::BODY, p.text_primary, &env_item.name);
                                        let btn = ui.button(if env_item.keys.is_empty() {
                                            "填写值"
                                        } else {
                                            "添加值"
                                        });
                                        let clicked = if env_item.keys.is_empty() {
                                            btn.primary().clicked()
                                        } else {
                                            btn.outline().clicked()
                                        };
                                        if clicked {
                                            effects.push(MatrixSideEffect::OpenAddKey {
                                                plugin: server.plugin_id.clone(),
                                                pool: env_item.pool.clone(),
                                                title: format!(
                                                    "设置环境变量 · {} ({})",
                                                    server.label, env_item.name
                                                ),
                                            });
                                        }
                                    });
                                for k in &env_item.keys {
                                    render_saved_key_row(
                                        ui,
                                        props,
                                        &server.plugin_id,
                                        &env_item.pool,
                                        k,
                                        effects,
                                    );
                                }
                            });
                        });
                    }
                }
            } else if server.auth_headers.is_empty() {
                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "当前为免密钥连接");
                        if ui.button("配置密钥").outline().clicked() {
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
                                    let btn = ui.button(if hdr.keys.is_empty() {
                                        "填写密钥"
                                    } else {
                                        "添加密钥"
                                    });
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
                    if ui.button("修改").outline().clicked() {
                        effects.push(MatrixSideEffect::OpenEditKey {
                            plugin: plugin_id.to_string(),
                            pool: pool_name.to_string(),
                            key: k.clone(),
                        });
                    }
                    if ui.button("删除").danger().clicked() {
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
