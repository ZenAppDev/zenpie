use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::{
    ContainerDynExt, bounded_scroll_box, c, dot, hairline_h, info_pill, label, mask_account,
    mono_text, pointer_on_hover, state_layer_hover, status_color, subtle_pill, tonal_section,
    weight,
};
use crate::ui::motion::motion_for;
use cpui::{Key, Response, Ui};
use cpui_icons::IconName;
use desktop_model::matrix::{MatrixRow, tool_plugin_id};
use desktop_model::pages::Status;
use desktop_model::session::Command;
use desktop_model::tokens::{Palette, type_scale};
use std::borrow::Cow;
use std::f32::consts::FRAC_PI_2;
use zenpie_api::{McpServerInfo, McpServerToolInfo, PoolKeyStatus, ReflectedToolInfo};
use zenpie_decl::Targets;

pub fn friendly_category_label(cat: &str) -> &'static str {
    match cat.trim().to_ascii_lowercase().as_str() {
        "search" => "联网搜索与抓取",
        "media" => "图像与视频生成",
        _ => "扩展工具",
    }
}

pub fn friendly_capability_item(tool: &ReflectedToolInfo) -> (Cow<'_, str>, Cow<'_, str>) {
    let desc = tool.description.trim();
    match tool.name.trim() {
        "web_search" => (
            Cow::Borrowed("实时网页搜索"),
            Cow::Borrowed("按关键词检索最新网页信息、标题链接与精选摘要"),
        ),
        "fetch" => (
            Cow::Borrowed("网页正文抓取"),
            Cow::Borrowed("提取指定网页的正文内容，便于 AI 阅读完整资料"),
        ),
        "generate_image" => (
            Cow::Borrowed("AI 图像生成"),
            Cow::Borrowed(if desc.is_empty() {
                "调用已配置密钥的生图模型生成图片"
            } else {
                desc
            }),
        ),
        "generate_video" => (
            Cow::Borrowed("AI 视频生成"),
            Cow::Borrowed(if desc.is_empty() {
                "调用已配置密钥的视频模型生成视频片段"
            } else {
                desc
            }),
        ),
        "generation_result" => (
            Cow::Borrowed("异步生成结果查询"),
            Cow::Borrowed("轮询查询尚未完成的图像或视频异步生成任务状态，并获取最终结果链接"),
        ),
        other => (
            Cow::Borrowed(
                tool.title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(other),
            ),
            Cow::Borrowed(desc),
        ),
    }
}

pub fn summarize_tool_preview<'a>(
    mut names: impl Iterator<Item = &'a str>,
    total: usize,
) -> Cow<'a, str> {
    if total == 0 {
        return Cow::Borrowed("");
    }
    let Some(first) = names.next().map(str::trim).filter(|s| !s.is_empty()) else {
        return Cow::Borrowed("");
    };
    let second = names.next().map(str::trim).filter(|s| !s.is_empty());
    match (second, total) {
        (Some(sec), n) if n > 2 => Cow::Owned(format!("{first}、{sec} 等")),
        (Some(sec), _) => Cow::Owned(format!("{first}、{sec}")),
        (None, n) if n > 1 => Cow::Owned(format!("{first} 等")),
        (None, _) => Cow::Borrowed(first),
    }
}

fn render_tool_row(
    ui: &mut Ui<'_>,
    p: &Palette,
    idx: usize,
    title: &str,
    mono: bool,
    badge: Option<&str>,
    desc: &str,
) {
    if idx > 0 {
        hairline_h(ui, p);
    }
    ui.column().w_fill().px(12.0).py(9.0).gap(3.0).show(|ui| {
        ui.row()
            .w_fill()
            .flex_wrap()
            .items_center()
            .gap(6.0)
            .show(|ui| {
                if mono {
                    mono_text(ui, p.text_primary, title).font_weight(weight(600));
                } else {
                    label(ui, type_scale::SUB, p.text_primary, title).font_weight(weight(600));
                }
                if let Some(b) = badge {
                    subtle_pill(ui, p, b);
                }
            });
        if !desc.is_empty() {
            label(ui, type_scale::CAPTION, p.text_secondary, desc).w_fill();
        }
    });
}

pub fn render_mcp_tool_rows(ui: &mut Ui<'_>, p: &Palette, tools: &[McpServerToolInfo]) {
    for (idx, tool) in tools.iter().enumerate() {
        let badge = tool
            .title
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty() && *t != tool.name);
        render_tool_row(ui, p, idx, &tool.name, true, badge, tool.description.trim());
    }
}

pub fn render_reflected_tool_rows(ui: &mut Ui<'_>, p: &Palette, tools: &[&ReflectedToolInfo]) {
    for (idx, tool) in tools.iter().enumerate() {
        let (cap_title, cap_desc) = friendly_capability_item(tool);
        let raw = tool.name.trim();
        let badge = (!raw.is_empty() && raw != cap_title.as_ref()).then_some(raw);
        render_tool_row(
            ui,
            p,
            idx,
            cap_title.as_ref(),
            false,
            badge,
            cap_desc.as_ref(),
        );
    }
}

fn render_secret_pool_group(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    (key_prefix, plugin_id, server_label, pool_name): (&str, &str, &str, &str),
    (display_title, raw_name, empty_btn, non_empty_btn, modal_prefix): (
        &str,
        &str,
        &str,
        &str,
        &str,
    ),
    keys: &[PoolKeyStatus],
    effects: &mut Vec<MatrixSideEffect>,
) {
    let p = &props.palette;
    hairline_h(ui, p);
    ui.key((key_prefix, pool_name), |ui| {
        ui.column().w_fill().gap(6.0).show(|ui| {
            ui.row()
                .w_fill()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap(8.0)
                .show(|ui| {
                    label(ui, type_scale::BODY, p.text_primary, display_title);
                    let btn = ui.button(if keys.is_empty() {
                        empty_btn
                    } else {
                        non_empty_btn
                    });
                    let clicked = if keys.is_empty() {
                        btn.primary().clicked()
                    } else {
                        btn.outline().clicked()
                    };
                    if clicked {
                        effects.push(MatrixSideEffect::OpenAddKey {
                            plugin: plugin_id.to_string(),
                            pool: pool_name.to_string(),
                            title: format!("{modal_prefix} · {server_label} ({raw_name})"),
                        });
                    }
                });
            for k in keys {
                render_saved_key_row(ui, props, plugin_id, pool_name, k, effects);
            }
        });
    });
}

impl MatrixWorkbenchState {
    #[expect(
        clippy::too_many_arguments,
        reason = "Disclosure helper encapsulates key, count, preview, motion, and lazy body renderer"
    )]
    #[inline(always)]
    pub fn render_tools_disclosure(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        entry_key: &str,
        count: usize,
        collapsed_preview: &str,
        reduce_motion: bool,
        render_items: impl FnOnce(&mut Ui<'_>),
    ) {
        let mut render_items = Some(render_items);
        self.render_tools_disclosure_dyn(
            ui,
            p,
            entry_key,
            count,
            collapsed_preview,
            reduce_motion,
            &mut |ui| {
                if let Some(f) = render_items.take() {
                    f(ui);
                }
            },
        );
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "Non-generic inner helper for render_tools_disclosure"
    )]
    #[inline(never)]
    fn render_tools_disclosure_dyn(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        entry_key: &str,
        count: usize,
        collapsed_preview: &str,
        reduce_motion: bool,
        render_items: &mut dyn FnMut(&mut Ui<'_>),
    ) {
        let expanded = self.mcp_tools_expanded(entry_key);
        let hover_bg = state_layer_hover(p, false);
        let (arrow_col, arrow_active_col) = (c(p.text_secondary), c(p.text_primary));
        let mut next_expanded = expanded;

        ui.key(("mcp-tools-disclosure", entry_key), |ui| {
            let turn = ui.animate_with(
                "arrow-turn",
                if expanded { 1.0 } else { 0.0 },
                motion_for(reduce_motion, 0.14),
            );
            ui.column()
                .w_fill()
                .p(1.0)
                .rounded(8.0)
                .bg(c(p.canvas))
                .border(1.0, c(p.hairline))
                .show(|ui| {
                    let (chevron_resp, header_resp) = ui
                        .row()
                        .w_fill()
                        .px(10.0)
                        .py(8.0)
                        .when(expanded, |r| {
                            r.rounded_t(7.0).bg(c(p.surface_container_low))
                        })
                        .when(!expanded, |r| r.rounded(7.0))
                        .hover(|s| s.bg(hover_bg))
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .show_with_response_ret(|ui| -> Response {
                            let c_resp = ui
                                .row()
                                .w_fill()
                                .min_w(0.0)
                                .items_center()
                                .gap(6.0)
                                .show_ret(|ui| -> Response {
                                    let resp = ui
                                        .canvas(16.0, 16.0)
                                        .rounded(4.0)
                                        .pointer_events_none()
                                        .keys(&[Key::Space, Key::Enter, Key::Right, Key::Left])
                                        .aria_label(format_args!(
                                            "{}提供的接口 ({count})",
                                            if expanded { "收起" } else { "展开" }
                                        ))
                                        .paint(|painter| {
                                            let (w, h) = painter.size();
                                            let (cx, cy) = (
                                                if w > 0.0 { w * 0.5 } else { 8.0 },
                                                if h > 0.0 { h * 0.5 } else { 8.0 },
                                            );
                                            let (sin, cos) = (turn * FRAC_PI_2).sin_cos();
                                            let at = |x: f32, y: f32| {
                                                (cx + x * cos - y * sin, cy + x * sin + y * cos)
                                            };
                                            let col = if painter.response().focused() {
                                                arrow_active_col
                                            } else {
                                                arrow_col
                                            };
                                            painter.line(at(-2.0, -3.5), at(2.0, 0.0), 1.5, col);
                                            painter.line(at(2.0, 0.0), at(-2.0, 3.5), 1.5, col);
                                        });
                                    label(ui, type_scale::SUB, p.text_primary, "提供的接口")
                                        .font_weight(weight(600));
                                    subtle_pill(ui, p, format_args!("{count} 个"));
                                    if !expanded && !collapsed_preview.is_empty() {
                                        ui.row().w_fill().min_w(0.0).show(|ui| {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                collapsed_preview,
                                            )
                                            .w_fill()
                                            .truncate();
                                        });
                                    }
                                    resp
                                });
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_tertiary,
                                if expanded { "收起" } else { "展开" },
                            );
                            c_resp
                        });
                    pointer_on_hover(ui, &header_resp);
                    let click_toggle = header_resp.clicked();
                    let key_toggle = ui.key_pressed_on(&chevron_resp, Key::Space)
                        || ui.key_pressed_on(&chevron_resp, Key::Enter);
                    next_expanded = if click_toggle || key_toggle {
                        !expanded
                    } else if !expanded && ui.key_pressed_on(&chevron_resp, Key::Right) {
                        true
                    } else if expanded && ui.key_pressed_on(&chevron_resp, Key::Left) {
                        false
                    } else {
                        expanded
                    };
                    if click_toggle {
                        ui.focus(&chevron_resp);
                    }
                    if next_expanded {
                        hairline_h(ui, p);
                        if count > 6 {
                            bounded_scroll_box(ui, 240.0).show(|ui| render_items(ui));
                        } else {
                            render_items(ui);
                        }
                    }
                });
        });
        if next_expanded != expanded {
            self.set_mcp_tools_expanded(entry_key, next_expanded);
        }
    }

    pub fn render_mcp_tools_list(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        server_id: &str,
        tools: &[McpServerToolInfo],
        reduce_motion: bool,
    ) {
        let preview = if self.mcp_tools_expanded(server_id) {
            Cow::Borrowed("")
        } else {
            summarize_tool_preview(tools.iter().map(|t| t.name.as_str()), tools.len())
        };
        self.render_tools_disclosure(
            ui,
            p,
            server_id,
            tools.len(),
            preview.as_ref(),
            reduce_motion,
            |ui| render_mcp_tool_rows(ui, p, tools),
        );
    }

    pub fn render_inspector_reflected_tool_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        tools: &[&ReflectedToolInfo],
        effects: &mut Vec<MatrixSideEffect>,
    ) -> bool {
        let p = &props.palette;
        let plugin_id = tools
            .first()
            .map(|t| t.plugin_id.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| tool_plugin_id(&row.assignment.id))
            .unwrap_or_default();
        let mut removed_close = false;

        tonal_section(ui, p).p(16.0).gap(10.0).show(|ui| {
            ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, "包含能力与插件设置");
                if !plugin_id.is_empty() && ui.button("配置插件与密钥…").icon(IconName::Settings).primary().clicked() {
                    effects.push(MatrixSideEffect::OpenPluginConfig { plugin_id: plugin_id.to_string() });
                }
            });
            if let Some(first) = tools.first().copied() {
                let any_hint = |k: &str| tools.iter().any(|i| i.annotations.as_ref().and_then(|a| a.get(k)).and_then(zenpie_api::json::Value::as_bool) == Some(true));
                ui.row().w_fill().flex_wrap().items_center().gap(6.0).show(|ui| {
                    if !first.plugin_name.trim().is_empty() { subtle_pill(ui, p, first.plugin_name.trim()); }
                    if let Some(cat) = first.category.as_deref().map(str::trim).filter(|s| !s.is_empty()) { info_pill(ui, p, friendly_category_label(cat)); }
                    if tools.len() > 1 { subtle_pill(ui, p, format!("共 {} 项能力", tools.len())); }
                    if any_hint("readOnlyHint") { subtle_pill(ui, p, "只读查询"); }
                    if any_hint("openWorldHint") { subtle_pill(ui, p, "联网访问"); }
                });
                let entry_key = row.assignment.id.as_str();
                let preview_pair = (!self.mcp_tools_expanded(entry_key)).then(|| [
                    tools.first().map(|t| friendly_capability_item(t).0),
                    tools.get(1).map(|t| friendly_capability_item(t).0),
                ]);
                let preview = preview_pair.as_ref()
                    .map(|pair| summarize_tool_preview(pair.iter().flatten().map(Cow::as_ref), tools.len()))
                    .unwrap_or(Cow::Borrowed(""));
                self.render_tools_disclosure(ui, p, entry_key, tools.len(), preview.as_ref(), props.reduce_motion, |ui| render_reflected_tool_rows(ui, p, tools));
                hairline_h(ui, p);
                label(ui, type_scale::CAPTION, p.text_secondary, if !props.workspace_is_local {
                    "开启本条目后，以上能力将通过当前远程服务器对外提供。服务商密钥、接口地址与允许访问的域名可在「配置插件与密钥…」中统一设置。"
                } else if tools.len() > 1 {
                    "开启本条目并勾选 AI 工具后，以上能力会一并提供给对应 AI 工具，无需分别开关。服务商密钥、接口地址与允许访问的域名可在「配置插件与密钥…」中统一设置。"
                } else {
                    "服务商密钥、自定义接口地址与允许访问的域名可在上方「配置插件与密钥…」中统一设置。"
                }).w_fill();
            } else {
                label(ui, type_scale::SUB, p.text_secondary, "对应工具插件当前未启用或已卸载。可点击上方「配置插件与密钥…」安装或启用该插件，或点击下方按钮移除此失效条目。").w_fill();
                ui.row().w_fill().justify_end().show(|ui| {
                    if ui.button("移除旧条目").danger().clicked() {
                        self.expanded_mcp_tools.remove(row.assignment.id.as_str());
                        let _ = props.tx.send(Command::RemoveMatrixEntry { capability: row.capability, entry_id: row.assignment.id.clone() });
                        removed_close = true;
                    }
                });
            }
        });
        removed_close
    }

    pub fn render_inspector_mcp_server_card(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        row: &MatrixRow,
        server: &McpServerInfo,
        effects: &mut Vec<MatrixSideEffect>,
    ) -> bool {
        let p = &props.palette;
        let is_stdio = server.command.is_some();
        let confirming = self.pending_delete_mcp.as_deref() == Some(server.id.as_str());
        let mut deleted_close = false;
        let assigned_enabled = row.assignment.enabled
            && match &row.assignment.targets {
                Targets::Global => true,
                Targets::Specific { agents } => !agents.is_empty(),
                _ => false,
            };
        let oauth_needs_login = server
            .oauth
            .as_ref()
            .is_some_and(|o| o.enabled && (!o.signed_in || o.dead));
        let should_probe = !is_stdio
            && !oauth_needs_login
            && match props.mcp_test_results.get(&server.id) {
                None => !self.auto_tested_mcp_servers.contains_key(&server.id),
                Some(res) => {
                    res.ok
                        && res.tool_count.unwrap_or(0) > 0
                        && res.tools.is_empty()
                        && assigned_enabled
                        && self.auto_tested_mcp_servers.get(&server.id).copied() != Some(true)
                }
            };
        if should_probe {
            self.auto_tested_mcp_servers
                .insert(server.id.clone(), assigned_enabled);
            let _ = props.tx.send(Command::TestMcpServer {
                id: server.id.clone(),
            });
        }
        let (mut open_oauth_login, mut trigger_oauth_logout) = (false, false);

        tonal_section(ui, p).p(16.0).gap(10.0).show(|ui| {
            ui.row().w_fill().flex_wrap().items_center().justify_between().gap(8.0).show(|ui| {
                label(ui, type_scale::GROUP, p.text_primary, if is_stdio { "启动命令与环境变量" } else { "接口连接与访问密钥" });
                ui.row().flex_wrap().items_center().gap(6.0).show(|ui| {
                    if ui.button("测试连接").icon(IconName::Refresh).outline().clicked() {
                        let _ = props.tx.send(Command::TestMcpServer { id: server.id.clone() });
                    }
                    if ui.button("编辑连接").outline().clicked() {
                        effects.push(MatrixSideEffect::OpenEditMcpServer(Box::new(server.clone())));
                    }
                    if confirming {
                        if ui.button("确认删除").danger().clicked() {
                            self.pending_delete_mcp = None;
                            self.expanded_mcp_tools.remove(server.id.as_str());
                            self.auto_tested_mcp_servers.remove(server.id.as_str());
                            let _ = props.tx.send(Command::DeleteMcpServer { id: server.id.clone() });
                            deleted_close = true;
                        }
                        if ui.button("取消").ghost().clicked() { self.pending_delete_mcp = None; }
                    } else if ui.button("删除").danger().clicked() {
                        self.pending_delete_mcp = Some(server.id.clone());
                    }
                });
            });

            mono_text(ui, p.text_primary, server.endpoint()).w_fill().selectable();

            if let Some(res) = props.mcp_test_results.get(&server.id) {
                let st = if res.ok { Status::Ok } else { Status::Error };
                let msg = if res.ok {
                    match res.tool_count {
                        Some(n) => format!("连接正常 · 读取到 {n} 个工具 · {} ms", res.latency_ms),
                        None => format!("连接正常 · {} ms", res.latency_ms),
                    }
                } else {
                    format!("连接失败（{} ms）：{}", res.latency_ms, res.message.as_deref().unwrap_or("请检查网络或访问密钥"))
                };
                ui.row().w_fill().items_center().gap(6.0).show(|ui| {
                    dot(ui, p, st);
                    label(ui, type_scale::SUB, status_color(p, st), &msg).w_fill();
                });
                if !res.ok && !is_stdio && super::mcp_oauth_sheet::looks_like_oauth_401(res.message.as_deref()) {
                    ui.row().w_fill().pt(2.0).show(|ui| {
                        open_oauth_login |= ui.button("使用 OAuth 授权登录").primary().clicked();
                    });
                }
                if res.ok {
                    if !res.tools.is_empty() {
                        self.render_mcp_tools_list(ui, p, server.id.as_str(), &res.tools, props.reduce_motion);
                    } else if res.tool_count == Some(0) {
                        label(ui, type_scale::CAPTION, p.text_tertiary, "该 MCP 服务当前未暴露任何工具接口。");
                    } else if let Some(n) = res.tool_count {
                        let hint = if !props.workspace_is_local && !row.assignment.enabled {
                            format!("已探测到 {n} 个工具；启用该服务后点击「测试连接」即可查看完整接口列表。")
                        } else if props.workspace_is_local && !assigned_enabled {
                            format!("已探测到 {n} 个工具；启用并分配给任意 AI 工具（或切换为「全部 AI 工具」）后点击「测试连接」即可查看完整接口列表。")
                        } else {
                            format!("已探测到 {n} 个工具；点击上方「测试连接」重新读取接口列表。")
                        };
                        label(ui, type_scale::CAPTION, p.text_tertiary, hint).w_fill();
                    }
                }
            } else if is_stdio {
                label(ui, type_scale::CAPTION, p.text_tertiary, "点击上方「测试连接」以探测连通性并读取接口列表。").w_fill();
            } else {
                ui.row().w_fill().items_center().gap(6.0).show(|ui| {
                    ui.spinner().size(12.0);
                    label(ui, type_scale::CAPTION, p.text_tertiary, "正在读取服务接口列表…");
                });
            }

            if is_stdio {
                if server.env.is_empty() {
                    hairline_h(ui, p);
                    ui.row().w_fill().items_center().justify_between().gap(8.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "当前没有自定义环境变量");
                        if ui.button("配置环境变量").outline().clicked() {
                            effects.push(MatrixSideEffect::OpenEditMcpServer(Box::new(server.clone())));
                        }
                    });
                } else {
                    for env_item in &server.env {
                        render_secret_pool_group(ui, props, ("insp-env", &server.plugin_id, &server.label, &env_item.pool), (&env_item.name, &env_item.name, "填写值", "添加值", "设置环境变量"), &env_item.keys, effects);
                    }
                }
            } else if server.auth_headers.is_empty() {
                if !server.oauth.as_ref().is_some_and(|o| o.enabled || o.signed_in) {
                    hairline_h(ui, p);
                    ui.row().w_fill().items_center().justify_between().gap(8.0).show(|ui| {
                        label(ui, type_scale::SUB, p.text_secondary, "当前为免密钥连接");
                        if ui.button("配置密钥").outline().clicked() {
                            effects.push(MatrixSideEffect::OpenEditMcpServer(Box::new(server.clone())));
                        }
                    });
                }
            } else {
                for hdr in &server.auth_headers {
                    let title: Cow<'_, str> = if hdr.bearer { Cow::Owned(format!("{} (Bearer)", hdr.name)) } else { Cow::Borrowed(hdr.name.as_str()) };
                    render_secret_pool_group(ui, props, ("insp-hdr", &server.plugin_id, &server.label, &hdr.pool), (title.as_ref(), &hdr.name, "填写密钥", "添加密钥", "添加访问密钥"), &hdr.keys, effects);
                }
            }
            if !is_stdio {
                match super::mcp_oauth_sheet::render_inspector_oauth_section(ui, p, server, self.oauth_logout_call.is_some()) {
                    super::mcp_oauth_sheet::InspectorOAuthAction::StartLogin => open_oauth_login = true,
                    super::mcp_oauth_sheet::InspectorOAuthAction::Logout => trigger_oauth_logout = true,
                    super::mcp_oauth_sheet::InspectorOAuthAction::None => {}
                }
            }
        });

        if open_oauth_login {
            self.open_mcp_oauth_sheet(server.clone());
        } else if trigger_oauth_logout {
            self.dispatch_mcp_oauth_logout(&props.tx, server.id.clone());
        }
        deleted_close
    }
}

pub fn render_saved_key_row(
    ui: &mut Ui<'_>,
    props: &WorkbenchProps,
    plugin_id: &str,
    pool_name: &str,
    k: &PoolKeyStatus,
    effects: &mut Vec<MatrixSideEffect>,
) {
    let p = &props.palette;
    let (st, health_text) = match k.health.as_str() {
        "healthy" => (Status::Ok, "正常"),
        "cooldown" | "half_open" => (Status::Warn, "限流恢复中"),
        _ => (Status::Error, "密钥无效"),
    };
    ui.key(("saved-key", (pool_name, k.id)), |ui| {
        ui.row()
            .w_fill()
            .py(4.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .show(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(0.0)
                    .flex_wrap()
                    .items_center()
                    .gap(8.0)
                    .show(|ui| {
                        dot(ui, p, st);
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_primary,
                            mask_account(&k.label, props.hide_accounts),
                        );
                        mono_text(
                            ui,
                            p.text_secondary,
                            mask_account(&k.masked, props.hide_accounts),
                        );
                        label(ui, type_scale::CAPTION, status_color(p, st), health_text);
                    });
                ui.row().items_center().gap(4.0).show(|ui| {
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
