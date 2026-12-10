//! 页内可浏览 MCP「发现黄页」主视图（`ui/matrix/mcp_directory.rs`）。
//!
//! - 搜索框（支持直接识别粘贴的 URL 或 `mcpServers` JSON 一键跳转导入）
//! - 5 个来源胶囊（`全部 | 官方精选 | Official Registry | Glama | Smithery`）+ 第三方目录密钥快捷入口
//! - 7 个分类胶囊（`全部 | 代码与 Git | 文档检索 | 数据库与云 | 设计与协作 | 搜索与网页 | 运维监控`）
//! - 响应式 2/3 列卡片网格；需密钥引导配置弹窗位于 `ui/matrix/mcp_guided_sheet.rs`。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::unbounded_channel;
use zenpie_api::mcp_registry as mcp;

use super::{MatrixWorkbenchView, WorkbenchProps};
use crate::hub::{Request, Response, find_installed_mcp_server};
use crate::matrix::Capability;
use crate::matrix::catalog::{
    McpAuthBadge, McpCategory, McpRegistrySource, attribution_display_and_url, filter_mcp_listings,
    mcp_source_badge, resolve_mcp_auth_badge, resolve_mcp_category,
};
use crate::matrix::paste::recognize_paste_input;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::components::{
    c, empty_state_card, info_pill, scroll_column, shadow_card_hover, shadow_thumb, status_pill,
    subtle_pill, text, weight,
};
use crate::ui::hub_drawer::format_synced_ago;
use crate::ui::key_sheet::open_add_key_sheet;
use crate::ui::motion::{
    ModalSheetSpec, mount_gated_skeleton_cards, presence_modal_sheet, state_layer_hover,
};

pub(super) struct GuidedSetupState {
    pub(super) preview: mcp::Preview,
    pub(super) endpoint_idx: usize,
    pub(super) secret_inputs: BTreeMap<String, Entity<InputState>>,
    pub(super) selected_agents: BTreeSet<String>,
}

pub(super) struct McpDirectoryView {
    pub(super) props: WorkbenchProps,
    workbench: WeakEntity<MatrixWorkbenchView>,
    search_input: Entity<InputState>,
    pub(super) source: McpRegistrySource,
    category: McpCategory,
    page: mcp::SearchPage,
    loading: bool,
    pub(super) action_busy_name: Option<String>,
    quick_add_target: Option<mcp::PreviewRequest>,
    pub(super) guided_open: bool,
    pub(super) guided: Option<GuidedSetupState>,
    pub(super) notice: Option<String>,
    pub(super) error: Option<String>,
    pub(super) _task: Option<Task<()>>,
    _sub: Subscription,
}

impl McpDirectoryView {
    pub(super) fn new(
        props: WorkbenchProps,
        workbench: WeakEntity<MatrixWorkbenchView>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("搜索 MCP 服务（如 GitHub、Context7、Supabase、Figma）或直接粘贴地址…")
        });
        let sub = cx.subscribe_in(
            &search_input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::Change) {
                    let raw = state.read(cx).value().to_string();
                    if raw.trim_start().starts_with('{') || raw.contains("://") {
                        cx.notify();
                        return;
                    }
                    this.trigger_search(false, None, Duration::from_millis(240), window, cx);
                }
            },
        );
        let mut view = Self {
            props,
            workbench,
            search_input,
            source: McpRegistrySource::All,
            category: McpCategory::All,
            page: mcp::SearchPage::default(),
            loading: false,
            action_busy_name: None,
            quick_add_target: None,
            guided_open: false,
            guided: None,
            notice: None,
            error: None,
            _task: None,
            _sub: sub,
        };
        view.trigger_search(false, None, Duration::ZERO, window, cx);
        view
    }

    pub(super) fn sync(&mut self, props: WorkbenchProps, cx: &mut Context<Self>) {
        if self.props != props {
            self.props = props;
            cx.notify();
        }
    }

    fn trigger_search(
        &mut self,
        force: bool,
        cursor: Option<String>,
        delay: Duration,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let query = self.search_input.read(cx).value().trim().to_string();
        let req = Request::McpSearch(mcp::Search {
            query,
            source: Some(self.source.api_value().to_string()),
            cursor: cursor.clone(),
            cache_only: false,
            force,
        });
        let append = cursor.is_some();
        self.loading = true;
        self.error = None;
        let tx = self.props.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            if !delay.is_zero() {
                cx.background_executor().timer(delay).await;
            }
            let (reply, mut rx) = unbounded_channel();
            if tx
                .send(Command::Hub {
                    request: Box::new(req),
                    reply,
                })
                .is_ok()
            {
                while let Some((done, res)) = rx.recv().await {
                    let _ = this.update_in(cx, |view, _, cx| {
                        view.loading = !done;
                        match res {
                            Ok(Response::McpPage(mut next_page)) => {
                                if append {
                                    for item in next_page.items {
                                        if !view.page.items.iter().any(|x| x.name == item.name) {
                                            view.page.items.push(item);
                                        }
                                    }
                                    view.page.next_cursor = next_page.next_cursor;
                                    view.page.fetched_at = next_page.fetched_at;
                                    view.page.offline = next_page.offline;
                                } else if next_page.fetched_at.is_some()
                                    || !next_page.items.is_empty()
                                    || done
                                {
                                    std::mem::swap(&mut view.page, &mut next_page);
                                }
                            }
                            Ok(_) => {}
                            Err(err) => view.error = Some(err),
                        }
                        cx.notify();
                    });
                    if done {
                        return;
                    }
                }
            }
            let _ = this.update_in(cx, |view, _, cx| {
                view.loading = false;
                view.error = Some("本地服务连接已断开，请稍后重试".into());
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn start_listing_add(
        &mut self,
        hit: &mcp::Listing,
        prefer_quick_one_click: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let preview_req = mcp::PreviewRequest {
            name: hit.name.clone(),
            version: hit.version.clone(),
            source: hit.source.clone().or_else(|| self.source.preview_hint()),
        };
        self.action_busy_name = Some(hit.name.clone());
        self.quick_add_target = prefer_quick_one_click.then(|| preview_req.clone());
        self.error = None;
        self.notice = None;
        let tx = self.props.tx.clone();

        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, mut rx) = unbounded_channel();
            if tx
                .send(Command::Hub {
                    request: Box::new(Request::McpPreview(preview_req)),
                    reply,
                })
                .is_ok()
            {
                while let Some((done, res)) = rx.recv().await {
                    let _ = this.update_in(cx, |view, window, cx| {
                        if done {
                            view.action_busy_name = None;
                        }
                        match res {
                            Ok(Response::McpPreview(preview)) => {
                                view.on_preview_loaded(preview, window, cx);
                            }
                            Ok(_) => {}
                            Err(err) => {
                                view.action_busy_name = None;
                                view.quick_add_target = None;
                                view.error = Some(err);
                            }
                        }
                        cx.notify();
                    });
                    if done {
                        return;
                    }
                }
            }
        }));
        cx.notify();
    }

    fn on_preview_loaded(
        &mut self,
        preview: mcp::Preview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let quick_record = self.quick_add_target.take();
        if let Some(record) = quick_record
            && let Some(first_ep) = preview.endpoints.first()
            && preview.endpoints.len() == 1
            && first_ep.headers.iter().all(|h| !h.required)
        {
            let confirm_req = Request::McpConfirm(mcp::Confirm {
                plugin_id: self.props.plugin_id.clone(),
                record,
                sha256: preview.sha256,
                url: first_ep.url.clone(),
                agents: Vec::new(),
                headers: BTreeMap::new(),
            });
            self.dispatch_confirm(preview.listing.name, confirm_req, window, cx);
            return;
        }

        let mut secret_inputs = BTreeMap::new();
        if let Some(ep) = preview.endpoints.first() {
            for field in &ep.headers {
                secret_inputs.insert(
                    field.name.clone(),
                    cx.new(|cx| {
                        InputState::new(window, cx)
                            .masked(true)
                            .placeholder(if field.required {
                                "必填密钥（自动加密存储）"
                            } else {
                                "选填密钥（留空则免密钥连接）"
                            })
                    }),
                );
            }
        }
        self.guided = Some(GuidedSetupState {
            preview,
            endpoint_idx: 0,
            secret_inputs,
            selected_agents: BTreeSet::new(),
        });
        self.guided_open = true;
        cx.notify();
    }

    fn render_mcp_card(
        &self,
        idx: usize,
        item: &mcp::Listing,
        card_w: f32,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = &self.props.palette;
        let installed = find_installed_mcp_server(
            &self.props.mcp_servers,
            None,
            None,
            Some(&item.name),
            Some(&item.title),
        );
        let auth_badge = resolve_mcp_auth_badge(None, item);
        let cat = resolve_mcp_category(None, item);
        let src_badge = mcp_source_badge(item.source.as_deref());
        let attribution = item
            .attribution
            .as_deref()
            .and_then(attribution_display_and_url);
        let is_busy = self.action_busy_name.as_deref() == Some(item.name.as_str());
        let hover_shadows = shadow_card_hover(p);

        let key_pill = match auth_badge {
            McpAuthBadge::Keyless { .. } => status_pill(p, Status::Ok, "免密钥"),
            McpAuthBadge::RequiredKey => status_pill(p, Status::Warn, "需密钥"),
        };

        let cta_row = if let Some(existing) = installed {
            let existing_id = existing.id.clone();
            let wb = self.workbench.clone();
            div().flex().items_center().justify_end().child(
                Button::new(SharedString::from(format!("mcp-card-manage-{idx}")))
                    .label("已添加 · 管理")
                    .outline()
                    .compact()
                    .on_click(move |_, _, cx| {
                        let _ = wb.update(cx, |w, cx| {
                            w.jump_to_assigned_entry(Capability::Mcp, existing_id.clone(), cx);
                        });
                    }),
            )
        } else if !item.streamable_http {
            div().flex().items_center().justify_end().child(text(
                type_scale::CAPTION,
                p.text_tertiary,
                "暂仅提供本地命令行包",
            ))
        } else if auth_badge.requires_secret() {
            let hit = item.clone();
            div().flex().items_center().justify_end().child(
                Button::new(SharedString::from(format!("mcp-card-guided-{idx}")))
                    .label(if is_busy {
                        "读取中…"
                    } else {
                        "填入密钥并添加…"
                    })
                    .primary()
                    .compact()
                    .disabled(is_busy)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.start_listing_add(&hit, false, window, cx);
                    })),
            )
        } else {
            let hit_quick = item.clone();
            let hit_opt = item.clone();
            let has_opt_key = matches!(
                auth_badge,
                McpAuthBadge::Keyless {
                    optional_key_available: true
                }
            );
            div()
                .flex()
                .items_center()
                .justify_end()
                .gap(px(6.))
                .when(has_opt_key, |d| {
                    d.child(
                        Button::new(SharedString::from(format!("mcp-card-optkey-{idx}")))
                            .label("填密钥…")
                            .ghost()
                            .compact()
                            .disabled(is_busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.start_listing_add(&hit_opt, false, window, cx);
                            })),
                    )
                })
                .child(
                    Button::new(SharedString::from(format!("mcp-card-quick-{idx}")))
                        .label(if is_busy {
                            "添加中…"
                        } else {
                            "一键添加"
                        })
                        .primary()
                        .compact()
                        .disabled(is_busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.start_listing_add(&hit_quick, true, window, cx);
                        })),
                )
        };

        div()
            .w(px(card_w))
            .p(px(16.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.canvas))
            .border_1()
            .border_color(c(p.hairline))
            .hover(move |d| {
                d.border_color(c(p.border_strong))
                    .shadow(hover_shadows.clone())
            })
            .flex()
            .flex_col()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .justify_between()
                            .gap(px(8.))
                            .child(
                                text(type_scale::GROUP, p.text_primary, item.title.clone())
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(key_pill),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(6.))
                            .when_some(src_badge, |d, b| {
                                d.child(if b == "官方精选" {
                                    info_pill(p, b)
                                } else {
                                    subtle_pill(p, b)
                                })
                            })
                            .when(item.streamable_http, |d| d.child(subtle_pill(p, "HTTP")))
                            .child(subtle_pill(p, cat.label()))
                            .when_some(attribution, |d, (lbl, url_opt)| {
                                if let Some(href) = url_opt {
                                    d.child(
                                        div()
                                            .id(SharedString::from(format!("mcp-attr-{idx}")))
                                            .cursor_pointer()
                                            .child(text(
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                format!("来源 {lbl} ↗"),
                                            ))
                                            .on_click(move |_, _, cx| cx.open_url(&href)),
                                    )
                                } else {
                                    d.child(text(
                                        type_scale::CAPTION,
                                        p.text_tertiary,
                                        format!("来源 {lbl}"),
                                    ))
                                }
                            }),
                    )
                    .child(div().max_h(px(40.)).overflow_hidden().child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        item.description.clone(),
                    ))),
            )
            .child(cta_row)
    }
}

impl Render for McpDirectoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.props.palette;
        let query = self.search_input.read(cx).value().to_string();
        let paste_detected = (!query.trim().is_empty()
            && (query.contains("://") || query.trim_start().starts_with('{')))
        .then(|| recognize_paste_input(&query, Capability::Mcp).ok())
        .flatten();

        let mut source_pills = div().flex().flex_wrap().items_center().gap(px(6.));
        for src in McpRegistrySource::ALL {
            let active = self.source == src;
            let hover_bg = state_layer_hover(&p, false);
            let shadows = shadow_thumb(&p);
            source_pills = source_pills.child(
                div()
                    .id(SharedString::from(format!(
                        "mcp-dir-src-{}",
                        src.api_value()
                    )))
                    .h(px(26.))
                    .px(px(10.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .cursor_pointer()
                    .bg(if active {
                        c(p.segment_thumb)
                    } else {
                        c(p.surface_container)
                    })
                    .border_1()
                    .border_color(if active {
                        c(p.border_strong)
                    } else {
                        c(p.hairline)
                    })
                    .when(active, move |d| d.shadow(shadows))
                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::CAPTION,
                            if active {
                                p.text_primary
                            } else {
                                p.text_secondary
                            },
                            src.label(),
                        )
                        .font_weight(weight(if active {
                            600
                        } else {
                            500
                        })),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.source != src {
                            this.source = src;
                            this.page = mcp::SearchPage::default();
                            this.trigger_search(false, None, Duration::ZERO, window, cx);
                        }
                    })),
            );
        }

        let registry_key_btn = self
            .source
            .optional_registry_key_pool()
            .map(|(pool, title)| {
                let has_key = self.props.keypools.iter().any(|kp| {
                    kp.plugin == self.props.plugin_id && kp.pool == pool && !kp.keys.is_empty()
                });
                let tx_k = self.props.tx.clone();
                let pid_k = self.props.plugin_id.clone();
                let pool_s = pool.to_string();
                let title_s = title.to_string();
                Button::new("mcp-dir-reg-key")
                    .label(if has_key {
                        "已配置目录密钥"
                    } else {
                        "配置目录搜索密钥"
                    })
                    .outline()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_add_key_sheet(
                            window,
                            cx,
                            tx_k.clone(),
                            pid_k.clone(),
                            pool_s.clone(),
                            title_s.clone(),
                        );
                    })
            });

        let mut cat_chips = div().flex().flex_wrap().items_center().gap(px(6.));
        for cat in McpCategory::ALL {
            let active = self.category == cat;
            let hover_bg = state_layer_hover(&p, active);
            cat_chips = cat_chips.child(
                div()
                    .id(SharedString::from(format!("mcp-dir-cat-{}", cat.code())))
                    .debug_selector({
                        let code = cat.code();
                        move || format!("mcp-dir-cat-{code}")
                    })
                    .h(px(28.))
                    .px(px(12.))
                    .rounded(px(size::COMPACT_TRACK_RADIUS))
                    .cursor_pointer()
                    .bg(if active {
                        c(p.primary_container)
                    } else {
                        c(p.surface_container)
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .items_center()
                    .child(
                        text(
                            type_scale::SUB,
                            if active {
                                p.on_primary_container
                            } else {
                                p.text_secondary
                            },
                            cat.label(),
                        )
                        .font_weight(weight(if active {
                            600
                        } else {
                            500
                        })),
                    )
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.category = cat;
                        cx.notify();
                    })),
            );
        }

        let sync_note = self.page.fetched_at.map(|_| {
            let ago = format_synced_ago(self.page.fetched_at);
            if self.page.offline {
                format!("离线缓存 · {ago}")
            } else {
                ago
            }
        });

        let header_controls = div()
            .w_full()
            .flex_shrink_0()
            .px(px(24.))
            .py(px(14.))
            .border_b_1()
            .border_color(c(p.hairline))
            .bg(c(p.surface_container_low))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().child(Input::new(&self.search_input)))
                    .when_some(paste_detected, |d, _| {
                        let prefill = query.clone();
                        let wb = self.workbench.clone();
                        d.child(
                            Button::new("mcp-dir-paste-jump")
                                .label("识别到粘贴地址 · 一键导入")
                                .primary()
                                .compact()
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.search_input
                                        .update(cx, |s, cx| s.set_value("", window, cx));
                                    let val = prefill.clone();
                                    let _ =
                                        wb.update(cx, |w, cx| w.open_paste_sheet(Some(val), cx));
                                })),
                        )
                    })
                    .child(
                        Button::new("mcp-dir-refresh")
                            .label("刷新")
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.trigger_search(true, None, Duration::ZERO, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .child(source_pills)
                            .when_some(registry_key_btn, |d, b| d.child(b)),
                    )
                    .when_some(sync_note, |d, note| {
                        d.child(text(type_scale::CAPTION, p.text_tertiary, note))
                    }),
            )
            .child(cat_chips);

        let vp_w = f32::from(window.viewport_size().width);
        let sb_w = if sidebar_collapsed(vp_w) {
            size::SIDEBAR_COLLAPSED_W
        } else {
            size::SIDEBAR_W
        };
        let avail = (vp_w - sb_w - 58.0).max(340.0);
        let mut cols = grid_columns(vp_w).clamp(1, 3);
        let calc_w = |n: usize| ((avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor();
        while cols > 1 && calc_w(cols) < 280.0 {
            cols -= 1;
        }
        let card_w = calc_w(cols);

        let filtered = filter_mcp_listings(&self.page.items, self.category, "");
        let mut content = scroll_column("mcp-directory-scroll")
            .px(px(24.))
            .pt(px(16.))
            .gap(px(14.));

        if let Some(msg) = &self.notice {
            content = content.child(status_pill(&p, Status::Ok, msg.clone()));
        }
        if let Some(err) = &self.error
            && !self.guided_open
        {
            content = content.child(status_pill(&p, Status::Error, err.clone()));
        }

        if let Some(skel) =
            mount_gated_skeleton_cards(&p, 6, card_w, self.loading, self.page.items.is_empty())
        {
            content = content.child(skel);
        } else if filtered.is_empty() {
            content = content.child(empty_state_card(
                &p,
                IconName::Search,
                "未找到匹配的 MCP 服务",
                "可切换上方分类/来源筛选，或点击右上角「+ 手动添加 / 粘贴导入」直接填入服务地址。",
                None,
            ));
        } else {
            let mut grid = div().w_full().flex().flex_wrap().gap(px(size::GRID_GAP));
            for (idx, item) in filtered.iter().enumerate() {
                grid = grid.child(self.render_mcp_card(idx, item, card_w, cx));
            }
            content = content.child(grid);

            if let Some(cursor) = &self.page.next_cursor {
                let next_c = cursor.clone();
                content = content.child(
                    div().pt(px(6.)).flex().justify_center().child(
                        Button::new("mcp-dir-load-more")
                            .label("加载更多服务")
                            .outline()
                            .disabled(self.loading)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.trigger_search(
                                    false,
                                    Some(next_c.clone()),
                                    Duration::ZERO,
                                    window,
                                    cx,
                                );
                            })),
                    ),
                );
            }
        }

        let guided_modal = presence_modal_sheet(
            ModalSheetSpec {
                presence_id: "mcp-guided-setup-sheet",
                backdrop_id: "mcp-guided-setup-backdrop",
                is_open: self.guided_open,
                top_pad: 46.0,
                palette: &p,
            },
            window,
            cx,
            |this, _, _, cx| {
                this.guided_open = false;
                cx.notify();
            },
            |window, cx| self.build_guided_sheet_card(window, cx),
        );

        div()
            .debug_selector(|| "mcp-yellow-pages-root".to_string())
            .relative()
            .size_full()
            .flex()
            .flex_col()
            .child(header_controls)
            .child(content)
            .when_some(guided_modal, |d, el| d.child(el))
    }
}
