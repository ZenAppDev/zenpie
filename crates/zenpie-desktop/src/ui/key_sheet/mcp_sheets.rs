//! Shared remote MCP server & WebSearch source edit sheets preserved for zero-conflict
//! interoperability with `ui/matrix*`.

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::input::{Input, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{ActiveTheme, WindowExt};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{McpAuthHeaderInput, McpServerInfo, UpdateMcpServerRequest};

use super::{field_label, next_sheet_anim_id, send_hub_request, sheet_error_box, sheet_info_bar};
use crate::hub::{
    Request, SearchSourceDraft, default_search_base_url, search_sources_from_settings,
};
use crate::session::Command;
use crate::ui::ShellView;
use crate::ui::motion::animate_sheet_enter;

struct HeaderRowDraft {
    name_input: Entity<InputState>,
    secret_input: Entity<InputState>,
    bearer: bool,
    existing_pool: Option<String>,
    existing_mask: Option<String>,
}

struct McpServerEditSheetView {
    tx: UnboundedSender<Command>,
    server: McpServerInfo,
    label_input: Entity<InputState>,
    url_input: Entity<InputState>,
    headers: Vec<HeaderRowDraft>,
    confirm_delete: bool,
    busy: bool,
    error: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open remote MCP server edit sheet (preserves signature for `ui/matrix*`).
pub(in crate::ui) fn open_edit_mcp_server_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    server: McpServerInfo,
) {
    let title = format!("编辑 MCP 服务 · {}", server.label);
    let label_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("服务展示名称")
            .default_value(server.label.clone())
    });
    let url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://mcp.example.com/mcp")
            .default_value(server.url.clone())
    });
    let headers: Vec<HeaderRowDraft> = server
        .auth_headers
        .iter()
        .map(|h| {
            let mask = h.keys.first().map(|k| k.masked.clone());
            HeaderRowDraft {
                name_input: cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder("请求头名称，例如 authorization / x-api-key")
                        .default_value(h.name.clone())
                }),
                secret_input: cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .placeholder(if let Some(m) = &mask {
                            format!("当前 {m}（留空保留原密钥，填入新值将立即替换）")
                        } else {
                            "填写访问密钥（本地加密保存）".into()
                        })
                }),
                bearer: h.bearer,
                existing_pool: Some(h.pool.clone()),
                existing_mask: mask,
            }
        })
        .collect();
    let sheet_anim_id = next_sheet_anim_id("mcp-edit-sheet");
    let view = cx.new(|_| McpServerEditSheetView {
        tx,
        server,
        label_input,
        url_input,
        headers,
        confirm_delete: false,
        busy: false,
        error: None,
        sheet_anim_id,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(540.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl McpServerEditSheetView {
    fn add_header_row(
        &mut self,
        default_name: &str,
        bearer: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.headers.push(HeaderRowDraft {
            name_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("请求头名称，例如 authorization / x-api-key")
                    .default_value(default_name.to_string())
            }),
            secret_input: cx.new(|cx| {
                InputState::new(window, cx)
                    .masked(true)
                    .placeholder("粘贴密钥（本地加密保存）")
            }),
            bearer,
            existing_pool: None,
            existing_mask: None,
        });
        cx.notify();
    }

    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let label = self.label_input.read(cx).value().trim().to_string();
        let url = self.url_input.read(cx).value().trim().to_string();
        if label.is_empty() || url.is_empty() {
            self.error = Some("服务名称与接口地址均不能为空".into());
            cx.notify();
            return;
        }
        let mut auth_headers = Vec::new();
        for row in &self.headers {
            let name = row.name_input.read(cx).value().trim().to_string();
            let secret = row.secret_input.read(cx).value().trim().to_string();
            if name.is_empty() {
                self.error = Some("存在空白请求头名称，请填写或移除该行".into());
                cx.notify();
                return;
            }
            if secret.is_empty() && row.existing_pool.is_none() {
                self.error = Some(format!("新增请求头「{name}」时必须填写密钥"));
                cx.notify();
                return;
            }
            auth_headers.push(McpAuthHeaderInput {
                name: name.clone(),
                bearer: row.bearer,
                pool: row.existing_pool.clone(),
                secret: (!secret.is_empty()).then_some(secret),
                label: Some(name),
            });
        }

        self.busy = true;
        self.error = None;
        let req = Request::McpUpdateServer {
            id: self.server.id.clone(),
            req: UpdateMcpServerRequest {
                plugin_id: Some(self.server.plugin_id.clone()),
                label: Some(label),
                url: Some(url),
                auth_headers: Some(auth_headers),
            },
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }

    fn delete_server(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        let req = Request::McpDeleteServer {
            id: self.server.id.clone(),
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for McpServerEditSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        body = body
            .child(field_label("服务名称", Some(&self.server.id), cx))
            .child(Input::new(&self.label_input))
            .child(field_label(
                "远程服务地址 (URL)",
                Some("修改域名时会自动授权访问该域名"),
                cx,
            ))
            .child(Input::new(&self.url_input))
            .child(
                div()
                    .pt_1()
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(div().text_sm().font_medium().child("请求头与访问密钥"))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                Button::new("mcp-edit-add-bearer")
                                    .label("+ Bearer 令牌")
                                    .outline()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_header_row("authorization", true, window, cx);
                                    })),
                            )
                            .child(
                                Button::new("mcp-edit-add-custom")
                                    .label("+ 自定义请求头")
                                    .outline()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_header_row("x-api-key", false, window, cx);
                                    })),
                            ),
                    ),
            );

        if self.headers.is_empty() {
            body = body.child(sheet_info_bar(
                "当前免密钥（公开访问）。如需密钥，可点击上方添加 Bearer 令牌或自定义请求头。",
                cx,
            ));
        } else {
            for (idx, row) in self.headers.iter().enumerate() {
                body = body.child(
                    div()
                        .p_3()
                        .rounded(px(12.))
                        .bg(cx.theme().muted)
                        .flex()
                        .flex_col()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(div().flex_1().child(Input::new(&row.name_input)))
                                .child(
                                    Checkbox::new(SharedString::from(format!(
                                        "mcp-edit-bearer-{idx}"
                                    )))
                                    .label("Bearer 前缀")
                                    .checked(row.bearer)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(h) = this.headers.get_mut(idx) {
                                            h.bearer = *checked;
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "mcp-edit-rm-hdr-{idx}"
                                    )))
                                    .label("移除")
                                    .danger()
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if idx < this.headers.len() {
                                            this.headers.remove(idx);
                                        }
                                        cx.notify();
                                    })),
                                ),
                        )
                        .child(Input::new(&row.secret_input).mask_toggle())
                        .when_some(row.existing_mask.clone(), |d, mask| {
                            d.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("已加密保存（当前 {mask}，留空保持不变）")),
                            )
                        }),
                );
            }
        }

        let delete_ctrl = if self.confirm_delete {
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    Button::new("mcp-edit-del-confirm")
                        .label("确认永久删除服务")
                        .danger()
                        .compact()
                        .disabled(self.busy)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.delete_server(window, cx);
                        })),
                )
                .child(
                    Button::new("mcp-edit-del-abort")
                        .label("取消")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.confirm_delete = false;
                            cx.notify();
                        })),
                )
        } else {
            div().child(
                Button::new("mcp-edit-del")
                    .label("删除此 MCP 服务")
                    .danger()
                    .ghost()
                    .compact()
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.confirm_delete = true;
                        cx.notify();
                    })),
            )
        };

        let content = body.child(
            div()
                .pt_2()
                .flex()
                .items_center()
                .justify_between()
                .child(delete_ctrl)
                .child(
                    div()
                        .flex()
                        .gap_2()
                        .child(
                            Button::new("mcp-edit-cancel")
                                .label("取消")
                                .ghost()
                                .disabled(self.busy)
                                .on_click(|_, window, cx| window.close_sheet(cx)),
                        )
                        .child(
                            Button::new("mcp-edit-save")
                                .label("保存设置")
                                .primary()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save(window, cx);
                                })),
                        ),
                ),
        );
        animate_sheet_enter(content, self.sheet_anim_id.clone(), false)
    }
}

struct SearchSourceSheetView {
    tx: UnboundedSender<Command>,
    plugin_id: String,
    existing: Vec<SearchSourceDraft>,
    edit_index: Option<usize>,
    kind_idx: usize,
    id_input: Entity<InputState>,
    base_url_input: Entity<InputState>,
    pool_input: Entity<InputState>,
    api_key_input: Option<Entity<InputState>>,
    enabled: bool,
    busy: bool,
    error: Option<String>,
    sheet_anim_id: SharedString,
    _task: Option<Task<()>>,
}

/// Open add/edit WebSearch source sheet (preserves signature for `ui/matrix*`).
pub(in crate::ui) fn open_search_source_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin_id: String,
    existing: Vec<SearchSourceDraft>,
    edit_index: Option<usize>,
    preset_kind: Option<&str>,
) {
    let specs = &crate::hub::SEARCH_KIND_SPECS;
    let cur = edit_index.and_then(|i| existing.get(i)).cloned();
    let kind_idx = cur
        .as_ref()
        .and_then(|c| {
            specs
                .iter()
                .position(|s| s.kind.eq_ignore_ascii_case(&c.kind))
        })
        .unwrap_or_else(|| crate::hub::default_add_search_kind_index(&existing, preset_kind));
    let default_kind = specs[kind_idx].kind;
    let id_default = cur
        .as_ref()
        .map(|c| c.id.clone())
        .unwrap_or_else(|| crate::hub::next_unique_search_source_id(&existing, default_kind));
    let base_default = cur
        .as_ref()
        .map(|c| c.base_url.clone())
        .unwrap_or_else(|| default_search_base_url(default_kind).to_string());
    let pool_default = cur
        .as_ref()
        .map(|c| c.pool.clone().unwrap_or_default())
        .unwrap_or_else(|| crate::hub::default_search_pool_for(default_kind, &id_default));
    let enabled = cur.as_ref().is_none_or(|c| c.enabled);

    let title = if edit_index.is_some() {
        format!("编辑搜索源 · {id_default}")
    } else {
        "添加联网搜索源".to_string()
    };
    let id_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("搜索源唯一名称，如 tavily / searxng-2")
            .default_value(id_default)
    });
    let base_url_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("https://api.tavily.com 或自建 SearXNG 地址")
            .default_value(base_default)
    });
    let pool_input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("留空表示免密钥访问（仅 AnySearch / SearXNG 支持）")
            .default_value(pool_default)
    });
    let api_key_input = edit_index.is_none().then(|| {
        cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("选填：立即绑定一把 API 密钥（留空可保存后在卡片内填写）")
        })
    });
    let sheet_anim_id = next_sheet_anim_id("search-source-sheet");

    let view = cx.new(|_| SearchSourceSheetView {
        tx,
        plugin_id,
        existing,
        edit_index,
        kind_idx,
        id_input,
        base_url_input,
        pool_input,
        api_key_input,
        enabled,
        busy: false,
        error: None,
        sheet_anim_id,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _window, _cx| {
        sheet
            .size(px(500.))
            .overlay_closable(false)
            .title(title.clone())
            .child(view.clone())
    });
}

impl SearchSourceSheetView {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let spec = crate::hub::SEARCH_KIND_SPECS[self.kind_idx];
        let id = self.id_input.read(cx).value().to_string();
        let base_url = self.base_url_input.read(cx).value().to_string();
        let pool_raw = self.pool_input.read(cx).value().to_string();
        let draft = match crate::hub::validate_and_build_search_source(
            &self.existing,
            self.edit_index,
            spec.kind,
            &id,
            &base_url,
            &pool_raw,
            self.enabled,
        ) {
            Ok(d) => d,
            Err(msg) => {
                self.error = Some(msg);
                cx.notify();
                return;
            }
        };

        let raw_secret = self
            .api_key_input
            .as_ref()
            .map(|input| input.read(cx).value().to_string());
        let (draft, initial_api_key) = crate::hub::prepare_search_source_with_initial_key(
            draft,
            self.edit_index.is_none(),
            raw_secret.as_deref(),
        );

        let mut next = self.existing.clone();
        if let Some(idx) = self.edit_index {
            if idx < next.len() {
                next[idx] = draft;
            }
        } else {
            next.push(draft);
        }

        self.busy = true;
        self.error = None;
        let req = Request::SaveSearchSources {
            plugin_id: self.plugin_id.clone(),
            sources: next,
            initial_api_key,
        };
        self._task = Some(send_hub_request(
            self.tx.clone(),
            req,
            window,
            cx,
            |view, res, window, cx| {
                view.busy = false;
                match res {
                    Ok(_) => window.close_sheet(cx),
                    Err(e) => view.error = Some(e),
                }
            },
        ));
        cx.notify();
    }
}

impl Render for SearchSourceSheetView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let specs = &crate::hub::SEARCH_KIND_SPECS;
        let is_edit = self.edit_index.is_some();
        let active_spec = specs[self.kind_idx];
        let selectable = crate::hub::selectable_search_kinds(&self.existing, self.edit_index);
        let added_cloud_names =
            crate::hub::already_added_single_instance_names(&self.existing, self.edit_index);
        let has_existing_searxng =
            crate::hub::is_search_kind_added(&self.existing, "searxng", self.edit_index);

        let mut body = div().flex().flex_col().gap_3().pb_4();
        if let Some(err) = &self.error {
            body = body.child(sheet_error_box(err, cx));
        }

        let mut presets = div().flex().flex_wrap().gap_2();
        for (i, spec) in specs.iter().enumerate() {
            let is_selectable = selectable.contains(&i);
            if !is_edit && !is_selectable {
                continue;
            }
            let chip_label: String = if !is_selectable {
                format!("{}（已添加）", spec.display_name)
            } else if spec.kind == "searxng" && !is_edit && has_existing_searxng {
                "SearXNG（新增自建实例）".to_string()
            } else {
                spec.option_label.to_string()
            };
            let new_kind = spec.kind.to_string();
            let new_default_url = spec.default_base_url.to_string();
            let new_allows_anon = spec.allows_anonymous;

            presets = presets.child(
                Button::new(SharedString::from(format!("search-kind-{i}")))
                    .label(chip_label)
                    .when(i == self.kind_idx, |b| b.primary())
                    .when(i != self.kind_idx, |b| b.outline())
                    .disabled(!is_selectable || self.busy)
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let prev_kind = crate::hub::SEARCH_KIND_SPECS[this.kind_idx].kind;
                        this.kind_idx = i;
                        this.error = None;
                        if this.edit_index.is_none() {
                            let next_id =
                                crate::hub::next_unique_search_source_id(&this.existing, &new_kind);
                            let next_pool =
                                crate::hub::default_search_pool_for(&new_kind, &next_id);
                            this.id_input
                                .update(cx, |s, cx| s.set_value(next_id, window, cx));
                            this.base_url_input.update(cx, |s, cx| {
                                s.set_value(new_default_url.clone(), window, cx)
                            });
                            this.pool_input
                                .update(cx, |s, cx| s.set_value(next_pool, window, cx));
                        } else {
                            let prev_default_url = default_search_base_url(prev_kind);
                            let cur_url = this.base_url_input.read(cx).value().trim().to_string();
                            if cur_url.is_empty()
                                || (!prev_default_url.is_empty() && cur_url == prev_default_url)
                            {
                                this.base_url_input.update(cx, |s, cx| {
                                    s.set_value(new_default_url.clone(), window, cx)
                                });
                            }
                            let cur_pool = this.pool_input.read(cx).value().trim().to_string();
                            let cur_id = this.id_input.read(cx).value().trim().to_string();
                            if (cur_pool.is_empty() && !new_allows_anon)
                                || cur_pool.eq_ignore_ascii_case(prev_kind)
                            {
                                let next_pool = crate::hub::default_search_pool_for(
                                    &new_kind,
                                    if cur_id.is_empty() {
                                        &new_kind
                                    } else {
                                        &cur_id
                                    },
                                );
                                this.pool_input
                                    .update(cx, |s, cx| s.set_value(next_pool, window, cx));
                            }
                        }
                        cx.notify();
                    })),
            );
        }

        let already_added_note = (!is_edit && !added_cloud_names.is_empty()).then(|| {
            format!(
                "已添加的内置引擎：{}（如需修改请在列表中点击「编辑」）",
                added_cloud_names.join("、")
            )
        });
        let url_hint = if active_spec.kind == "searxng" {
            "必填，填写自建实例地址（如 https://searx.example.com）"
        } else {
            "默认使用官方地址，也可改为自建代理"
        };
        let pool_hint = match active_spec.kind {
            "searxng" => "选填，留空表示免密钥访问",
            "anysearch" => "可留空免密钥使用，填密钥标识可在卡片内添加密钥提升额度",
            _ => "用于绑定该引擎的 API 密钥标识（留空默认同标识）",
        };
        let show_api_key_field = !is_edit && active_spec.kind != "searxng";

        let content = body
            .child(field_label("搜索引擎类型", None, cx))
            .child(presets)
            .when_some(already_added_note, |d, note| {
                d.child(sheet_info_bar(note, cx))
            })
            .child(field_label(
                "搜索源标识",
                Some("唯一名称，不可与已有源重复"),
                cx,
            ))
            .child(Input::new(&self.id_input))
            .child(field_label("接口地址", Some(url_hint), cx))
            .child(Input::new(&self.base_url_input))
            .child(field_label("关联密钥标识", Some(pool_hint), cx))
            .child(Input::new(&self.pool_input))
            .when(show_api_key_field, |d| {
                d.when_some(self.api_key_input.as_ref(), |d, key_input| {
                    d.child(field_label(
                        "API 密钥",
                        Some("选填，留空可保存后在卡片内随时添加或管理多把密钥"),
                        cx,
                    ))
                    .child(Input::new(key_input).mask_toggle())
                })
            })
            .child(
                Switch::new("search-source-enabled")
                    .cursor_pointer()
                    .label("启用此搜索源")
                    .checked(self.enabled)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.enabled = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .pt_2()
                    .flex()
                    .justify_end()
                    .gap_2()
                    .child(
                        Button::new("search-src-cancel")
                            .label("取消")
                            .ghost()
                            .disabled(self.busy)
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("search-src-save")
                            .label("保存搜索源")
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.save(window, cx);
                            })),
                    ),
            );
        animate_sheet_enter(content, self.sheet_anim_id.clone(), false)
    }
}

impl ShellView {
    /// Open MCP server edit sheet on the active workspace.
    pub fn open_mcp_server_editor(
        &self,
        server: McpServerInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &self.live {
            open_edit_mcp_server_sheet(window, cx, live.tx.clone(), server);
        }
    }

    /// Open WebSearch source editor sheet on the active workspace.
    pub fn open_web_search_source_editor(
        &self,
        plugin_id: String,
        edit_index: Option<usize>,
        preset_kind: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &self.live {
            let existing = search_sources_from_settings(&live.mcp_settings);
            open_search_source_sheet(
                window,
                cx,
                live.tx.clone(),
                plugin_id,
                existing,
                edit_index,
                preset_kind,
            );
        }
    }
}
