//! 右侧详情抽屉的 MCP 接口连接、请求头密钥轮换与内置联网搜索引擎优先级配置面板。

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_api::McpServerInfo;

use super::{
    MatrixWorkbenchView, WEBSEARCH_FETCH_ID, WEBSEARCH_PRIMARY_ID, WorkbenchProps,
    effective_search_sources_from_json, send_save_search_sources,
};
use crate::hub::{
    SEARCH_KIND_SPECS, SearchSourceDraft, default_search_base_url, next_unique_search_source_id,
    search_kind_spec,
};
use crate::matrix::MatrixRow;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::components::{
    dot, hairline_h, mask_account, mono, status_color, text, tonal_section, weight,
};
use crate::ui::key_sheet::{
    open_add_key_sheet, open_edit_key_sheet, open_edit_mcp_server_sheet, open_search_source_sheet,
};

impl MatrixWorkbenchView {
    pub(super) fn inspector_websearch_tools_card(
        &self,
        props: &WorkbenchProps,
        target_rows: &[MatrixRow],
        cx: &mut Context<Self>,
    ) -> Div {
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

        let mut card = tonal_section(p).p(px(16.)).gap(px(10.)).child(text(
            type_scale::GROUP,
            p.text_primary,
            "内置联网工具开关",
        ));

        if let Some(ws) = ws_row {
            let ws_on = ws.assignment.enabled;
            card = card.child(hairline_h(p)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "联网搜索 (web_search)",
                            ))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "按下方搜索引擎优先级实时检索最新网页资料",
                            )),
                    )
                    .child(
                        Switch::new("insp-ws-search-sw")
                            .cursor_pointer()
                            .checked(ws_on)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = ws.clone();
                                next.assignment.enabled = *checked;
                                this.dispatch_row_mutation(None, vec![next], cx);
                            })),
                    ),
            );
        }

        if let Some(ft) = fetch_row {
            let ft_on = ft.assignment.enabled;
            card = card.child(hairline_h(p)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "网页正文抓取 (fetch)",
                            ))
                            .child(text(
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
                            )),
                    )
                    .child(
                        Switch::new("insp-ws-fetch-sw")
                            .cursor_pointer()
                            .checked(ft_on)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = ft.clone();
                                next.assignment.enabled = *checked;
                                this.dispatch_row_mutation(None, vec![next], cx);
                            })),
                    ),
            );
        }
        card
    }

    pub(super) fn inspector_search_sources_card(
        &self,
        props: &WorkbenchProps,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &props.palette;
        let sources = effective_search_sources_from_json(&props.mcp_settings);
        let tx_add_src = props.tx.clone();
        let pid_add = props.plugin_id.clone();
        let existing_add = sources.clone();

        let mut card = tonal_section(p).p(px(16.)).gap(px(10.)).child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(10.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    format!("搜索引擎与密钥（{} 个）", sources.len()),
                ))
                .child(
                    Button::new("insp-add-search-src")
                        .label("添加引擎")
                        .icon(IconName::Plus)
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_search_source_sheet(
                                window,
                                cx,
                                tx_add_src.clone(),
                                pid_add.clone(),
                                existing_add.clone(),
                                None,
                                None,
                            );
                        }),
                ),
        );

        if sources.iter().all(|s| !s.enabled) {
            card = card.child(text(
                type_scale::SUB,
                p.warn,
                "尚未启用任何搜索引擎，可在下方一键启用 AnySearch（免密钥）、Tavily、Exa、Brave 或自建 SearXNG。",
            ));
        }

        for (idx, src) in sources.iter().enumerate() {
            let src_id = src.id.clone();
            let pid = props.plugin_id.clone();
            let mut on_list = sources.clone();
            on_list[idx].enabled = true;
            let mut off_list = sources.clone();
            off_list[idx].enabled = false;
            let mut del_list = sources.clone();
            del_list.remove(idx);

            let tx_edit = props.tx.clone();
            let pid_edit = props.plugin_id.clone();
            let existing_edit = sources.clone();

            let mut actions = div().flex_none().flex().items_center().gap(px(4.));
            if idx > 0 {
                let mut up_list = sources.clone();
                up_list.swap(idx - 1, idx);
                let pid_up = props.plugin_id.clone();
                actions = actions.child(
                    Button::new(SharedString::from(format!("insp-src-up-{src_id}")))
                        .label("优先")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_search_sources(&pid_up, up_list.clone(), cx);
                        })),
                );
            }
            let pid_sw = pid.clone();
            let pid_del = pid.clone();
            actions = actions
                .child(
                    Switch::new(SharedString::from(format!("insp-src-en-{src_id}")))
                        .cursor_pointer()
                        .checked(src.enabled)
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            this.save_search_sources(
                                &pid_sw,
                                if *checked {
                                    on_list.clone()
                                } else {
                                    off_list.clone()
                                },
                                cx,
                            );
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("insp-src-edit-{src_id}")))
                        .label("编辑")
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            open_search_source_sheet(
                                window,
                                cx,
                                tx_edit.clone(),
                                pid_edit.clone(),
                                existing_edit.clone(),
                                Some(idx),
                                None,
                            );
                        }),
                )
                .child(
                    Button::new(SharedString::from(format!("insp-src-del-{src_id}")))
                        .label("移除")
                        .danger()
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.save_search_sources(&pid_del, del_list.clone(), cx);
                        })),
                );

            let display_name = search_kind_spec(&src.kind)
                .map(|s| s.display_name)
                .unwrap_or(src.kind.as_str());
            let mut block = div().flex().flex_col().gap(px(6.)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .child(
                                text(type_scale::BODY, p.text_primary, src.id.clone())
                                    .font_weight(weight(500)),
                            )
                            .child(
                                text(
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
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                            ),
                    )
                    .child(actions),
            );

            if let Some(pool_name) = src.required_or_effective_pool() {
                let keys = props
                    .keypools
                    .iter()
                    .find(|kp| kp.plugin == props.plugin_id && kp.pool == pool_name)
                    .map(|kp| kp.keys.as_slice())
                    .unwrap_or(&[]);
                let tx_ak = props.tx.clone();
                let pl_ak = props.plugin_id.clone();
                let po_ak = pool_name.to_string();
                let title_ak = format!("添加搜索引擎密钥 · {}", src.id);
                block = block.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(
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
                        ))
                        .child(
                            Button::new(SharedString::from(format!("insp-src-ak-{src_id}")))
                                .label("添加密钥")
                                .outline()
                                .compact()
                                .on_click(move |_, window, cx| {
                                    open_add_key_sheet(
                                        window,
                                        cx,
                                        tx_ak.clone(),
                                        pl_ak.clone(),
                                        po_ak.clone(),
                                        title_ak.clone(),
                                    );
                                }),
                        ),
                );
                for k in keys {
                    block = block.child(self.render_saved_key_row(
                        props,
                        &props.plugin_id,
                        pool_name,
                        k,
                        cx,
                    ));
                }
            }
            card = card.child(hairline_h(p)).child(block);
        }

        let missing: Vec<_> = SEARCH_KIND_SPECS
            .iter()
            .filter(|spec| {
                !sources.iter().any(|s| {
                    s.kind.eq_ignore_ascii_case(spec.kind) || s.id.eq_ignore_ascii_case(spec.kind)
                })
            })
            .copied()
            .collect();
        if !missing.is_empty() {
            let mut quick = div().flex().flex_wrap().gap(px(6.));
            for spec in missing {
                let kind = spec.kind;
                if kind == "searxng" {
                    let tx_s = props.tx.clone();
                    let pid_s = props.plugin_id.clone();
                    let ex_s = sources.clone();
                    quick = quick.child(
                        Button::new("insp-quick-searxng")
                            .label("+ SearXNG（自建）")
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_search_source_sheet(
                                    window,
                                    cx,
                                    tx_s.clone(),
                                    pid_s.clone(),
                                    ex_s.clone(),
                                    None,
                                    Some("searxng"),
                                );
                            }),
                    );
                } else {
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
                    let pid_q = props.plugin_id.clone();
                    quick = quick.child(
                        Button::new(SharedString::from(format!("insp-quick-{kind}")))
                            .label(format!("+ {}", spec.display_name))
                            .outline()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.save_search_sources(&pid_q, with_new.clone(), cx);
                            })),
                    );
                }
            }
            card = card
                .child(hairline_h(p))
                .child(text(type_scale::SUB, p.text_secondary, "快捷添加内置引擎"))
                .child(quick);
        }

        card
    }

    fn save_search_sources(
        &mut self,
        plugin_id: &str,
        sources: Vec<SearchSourceDraft>,
        cx: &mut Context<Self>,
    ) {
        if let Some(props) = &mut self.props {
            props.mcp_settings =
                crate::hub::apply_search_sources_to_settings(&props.mcp_settings, &sources);
        }
        let pid = plugin_id.to_string();
        let _ = self.shell.update(cx, |shell, _| {
            if let Some(live) = &mut shell.live {
                send_save_search_sources(live, &pid, sources);
            }
        });
        cx.notify();
    }

    pub(super) fn inspector_mcp_server_card(
        &self,
        props: &WorkbenchProps,
        server: &McpServerInfo,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &props.palette;
        let tx_test = props.tx.clone();
        let test_id = server.id.clone();
        let tx_edit = props.tx.clone();
        let srv_edit = server.clone();
        let del_id = server.id.clone();
        let tx_del = props.tx.clone();
        let confirming = self.pending_delete_mcp.as_deref() == Some(server.id.as_str());

        let mut actions = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(
                Button::new("insp-mcp-test")
                    .label("测试连接")
                    .icon(IconName::RefreshCw)
                    .outline()
                    .compact()
                    .on_click(move |_, _, _| {
                        let _ = tx_test.send(Command::TestMcpServer {
                            id: test_id.clone(),
                        });
                    }),
            )
            .child(
                Button::new("insp-mcp-edit")
                    .label("编辑连接")
                    .outline()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_edit_mcp_server_sheet(window, cx, tx_edit.clone(), srv_edit.clone());
                    }),
            );

        if confirming {
            let confirm_id = del_id.clone();
            actions = actions
                .child(
                    Button::new("insp-mcp-del-confirm")
                        .label("确认删除")
                        .danger()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.pending_delete_mcp = None;
                            this.inspected_entry_id = None;
                            let _ = tx_del.send(Command::DeleteMcpServer {
                                id: confirm_id.clone(),
                            });
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("insp-mcp-del-cancel")
                        .label("取消")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.pending_delete_mcp = None;
                            cx.notify();
                        })),
                );
        } else {
            actions = actions.child(
                Button::new("insp-mcp-del")
                    .label("删除")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.pending_delete_mcp = Some(del_id.clone());
                        cx.notify();
                    })),
            );
        }

        let mut card = tonal_section(p)
            .p(px(16.))
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "接口连接与访问密钥",
                    ))
                    .child(actions),
            )
            .child(mono(p.text_primary, server.url.clone(), cx));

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
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(dot(p, st))
                    .child(text(type_scale::SUB, status_color(p, st), msg)),
            );
        }

        if server.auth_headers.is_empty() {
            let tx_auth = props.tx.clone();
            let srv_auth = server.clone();
            card = card.child(hairline_h(p)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, "当前为免密钥连接"))
                    .child(
                        Button::new("insp-mcp-add-auth")
                            .label("配置密钥")
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_edit_mcp_server_sheet(
                                    window,
                                    cx,
                                    tx_auth.clone(),
                                    srv_auth.clone(),
                                );
                            }),
                    ),
            );
        } else {
            for hdr in &server.auth_headers {
                let tx_ak = props.tx.clone();
                let pl = server.plugin_id.clone();
                let pool = hdr.pool.clone();
                let add_title = format!("添加访问密钥 · {} ({})", server.label, hdr.name);
                let hdr_title = if hdr.bearer {
                    format!("{} (Bearer)", hdr.name)
                } else {
                    hdr.name.clone()
                };
                let mut hdr_box = div().flex().flex_col().gap(px(6.)).child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(text(type_scale::BODY, p.text_primary, hdr_title))
                        .child(
                            Button::new(SharedString::from(format!("insp-hdr-add-{}", hdr.pool)))
                                .label(if hdr.keys.is_empty() {
                                    "填写密钥"
                                } else {
                                    "添加密钥"
                                })
                                .when(hdr.keys.is_empty(), |b| b.primary())
                                .when(!hdr.keys.is_empty(), |b| b.outline())
                                .compact()
                                .on_click(move |_, window, cx| {
                                    open_add_key_sheet(
                                        window,
                                        cx,
                                        tx_ak.clone(),
                                        pl.clone(),
                                        pool.clone(),
                                        add_title.clone(),
                                    );
                                }),
                        ),
                );
                for k in &hdr.keys {
                    hdr_box = hdr_box.child(self.render_saved_key_row(
                        props,
                        &server.plugin_id,
                        &hdr.pool,
                        k,
                        cx,
                    ));
                }
                card = card.child(hairline_h(p)).child(hdr_box);
            }
        }
        card
    }

    fn render_saved_key_row(
        &self,
        props: &WorkbenchProps,
        plugin_id: &str,
        pool_name: &str,
        k: &zenpie_api::PoolKeyStatus,
        cx: &App,
    ) -> Div {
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
        let tx_ek = props.tx.clone();
        let pl_e = plugin_id.to_string();
        let po_e = pool_name.to_string();
        let key_clone = k.clone();
        let tx_rm = props.tx.clone();
        let pl_r = plugin_id.to_string();
        let po_r = pool_name.to_string();
        let kid = k.id;

        div()
            .py(px(4.))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, st))
                    .child(text(
                        type_scale::SUB,
                        p.text_primary,
                        mask_account(&k.label, props.hide_accounts),
                    ))
                    .child(mono(p.text_secondary, k.masked.clone(), cx))
                    .child(text(type_scale::CAPTION, status_color(p, st), health_text)),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        Button::new(SharedString::from(format!("insp-k-edit-{po_e}-{kid}")))
                            .label("修改")
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_edit_key_sheet(
                                    window,
                                    cx,
                                    tx_ek.clone(),
                                    pl_e.clone(),
                                    po_e.clone(),
                                    key_clone.clone(),
                                );
                            }),
                    )
                    .child(
                        Button::new(SharedString::from(format!("insp-k-del-{po_r}-{kid}")))
                            .label("删除")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(move |_, _, _| {
                                let _ = tx_rm.send(Command::RemovePoolKey {
                                    plugin: pl_r.clone(),
                                    pool: po_r.clone(),
                                    key_id: kid,
                                });
                            }),
                    ),
            )
    }
}
