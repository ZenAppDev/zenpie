//! 右侧详情抽屉的动态反射 `Slot::Tools` 工具插件卡片与远程 MCP 服务连接/密钥轮换面板。

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::{McpServerInfo, PoolKeyStatus, ReflectedToolInfo};

use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::{MatrixRow, TOOL_PREFIX};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::components::{
    dot, hairline_h, info_pill, label, mask_account, mono_chip, mono_text, status_color,
    subtle_pill, tonal_section,
};

impl MatrixWorkbenchState {
    /// 渲染动态反射 `Slot::Tools` 插件工具详情卡片，并提供直达该插件通用 `ui-decl` 配置抽屉的入口。
    pub(super) fn render_inspector_reflected_tool_card(
        &self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        tool: Option<&ReflectedToolInfo>,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        let p = &props.palette;
        let inferred_plugin = row
            .assignment
            .id
            .strip_prefix(TOOL_PREFIX)
            .and_then(|rest| rest.split("::").next())
            .filter(|s| !s.is_empty());
        let plugin_id = tool
            .map(|t| t.plugin_id.as_str())
            .or(inferred_plugin)
            .unwrap_or_default()
            .to_string();

        tonal_section(ui, p).p(16.0).gap(10.0).children(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    label(ui, type_scale::GROUP, p.text_primary, "工具插件来源与配置");
                    if !plugin_id.is_empty()
                        && ui
                            .button("配置插件与密钥…")
                            .icon(IconName::Settings)
                            .primary()
                            .small()
                            .clicked()
                    {
                        effects.push(MatrixSideEffect::OpenPluginConfig {
                            plugin_id: plugin_id.clone(),
                        });
                    }
                });

            if let Some(info) = tool {
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        mono_chip(ui, p, &info.plugin_id);
                        if !info.plugin_name.trim().is_empty() {
                            subtle_pill(ui, p, info.plugin_name.trim());
                        }
                        if let Some(cat) = info
                            .category
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            info_pill(ui, p, cat);
                        }
                        if info
                            .annotations
                            .as_ref()
                            .and_then(|a| a.get("readOnlyHint"))
                            .and_then(serde_json::Value::as_bool)
                            == Some(true)
                        {
                            subtle_pill(ui, p, "只读");
                        }
                        if info
                            .annotations
                            .as_ref()
                            .and_then(|a| a.get("openWorldHint"))
                            .and_then(serde_json::Value::as_bool)
                            == Some(true)
                        {
                            subtle_pill(ui, p, "联网访问");
                        }
                    });
                if !info.description.trim().is_empty() {
                    label(ui, type_scale::SUB, p.text_primary, info.description.trim()).w_fill();
                }
                hairline_h(ui, p);
                label(
                    ui,
                    type_scale::CAPTION,
                    p.text_secondary,
                    "此工具由活跃的 Slot::Tools 工具插件动态反射到 MCP 网关；参数、密钥池、自定义端点与允许域名均在对应插件的通用配置抽屉中统一管理。",
                )
                .w_fill();
            } else {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "对应工具插件当前未启用或已卸载。可点击上方「配置插件与密钥…」检查插件状态，或关闭本条目的启用开关。",
                )
                .w_fill();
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
                    ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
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
