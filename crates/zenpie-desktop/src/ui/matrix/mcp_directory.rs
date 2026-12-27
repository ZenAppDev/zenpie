use super::{MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, empty_state_card, info_pill, label, pointer_on_hover, scroll_column, status_pill,
    subtle_pill,
};
use crate::ui::hub_drawer::{HubStream, open_external_url};
use crate::ui::motion::{card_hover_shadow, mount_gated_skeleton_cards};
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::hub::{Request, Response, find_installed_mcp_server};
use desktop_model::matrix::Capability;
use desktop_model::matrix::catalog::{
    McpAuthBadge, attribution_display_and_url, filter_mcp_listings, mcp_source_badge,
    resolve_mcp_auth_badge, resolve_mcp_category,
};
use desktop_model::pages::Status;
use desktop_model::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;
use zenpie_api::mcp_registry as mcp;

pub fn directory_grid_metrics(ui: &Ui<'_>) -> (usize, f32) {
    let (vp_w, _) = ui.window_size();
    let sb_w = if sidebar_collapsed(vp_w) {
        size::SIDEBAR_COLLAPSED_W
    } else {
        size::SIDEBAR_W
    };
    let avail = (vp_w - sb_w - 2.0 * size::CONTENT_PAD.1)
        .min(size::CONTENT_MAX_W - 2.0 * size::CONTENT_PAD.1)
        .max(340.0);
    let mut cols = grid_columns(vp_w).clamp(1, 3);
    let calc_w = |n: usize| ((avail - size::GRID_GAP * (n as f32 - 1.0)) / n as f32).floor();
    while cols > 1 && calc_w(cols) < 280.0 {
        cols -= 1;
    }
    (cols, calc_w(cols))
}

pub fn directory_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    hover_shadow: (f32, f32, cpui::Color),
    f: impl FnOnce(&mut Ui<'_>),
) {
    let (hover_blur, hover_oy, hover_col) = hover_shadow;
    ui.column()
        .w_fill()
        .p(16.0)
        .rounded(size::CARD_RADIUS)
        .bg(c(p.canvas))
        .border(1.0, c(p.hairline))
        .hover(|s| {
            s.border(1.0, c(p.border_strong))
                .shadow(hover_blur, hover_oy, hover_col)
        })
        .justify_between()
        .gap(12.0)
        .show(f);
}

pub struct GuidedSetupState {
    pub preview: mcp::Preview,
    pub endpoint_idx: usize,
    pub use_oauth: bool,
    pub oauth_recommended: bool,
    pub secret_values: BTreeMap<String, String>,
    pub selected_agents: BTreeSet<String>,
}

pub enum McpHubOp {
    Search { append: bool },
    Preview,
    Confirm,
}

#[derive(Default)]
pub struct McpDirectoryState {
    pub initialized: bool,
    pub query: String,
    pub debounce_deadline: Option<Instant>,
    pub source_id: String,
    pub category_code: String,
    pub page: mcp::SearchPage,
    pub visible_limit: usize,
    pub loading: bool,
    pub action_busy_name: Option<String>,
    pub quick_add_target: Option<mcp::PreviewRequest>,
    pub guided: Option<GuidedSetupState>,
    pub oauth_launch_server: Option<zenpie_api::McpServerInfo>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub active_stream: Option<(McpHubOp, HubStream)>,
}

impl McpDirectoryState {
    pub fn start_search(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        force: bool,
        cursor: Option<String>,
    ) {
        self.debounce_deadline = None;
        let query = self.query.trim().to_string();
        let append = cursor.is_some();
        let source_val = props
            .mcp_curated_meta
            .find_source(&self.source_id)
            .id
            .clone();
        let req = Request::McpSearch(mcp::Search {
            query,
            source: Some(source_val),
            cursor,
            cache_only: false,
            force,
        });
        self.loading = true;
        self.error = None;
        match HubStream::send(&props.tx, req) {
            Ok(stream) => {
                self.active_stream = Some((McpHubOp::Search { append }, stream));
            }
            Err(err) => {
                self.loading = false;
                self.error = Some(err);
            }
        }
    }

    pub fn start_listing_add(
        &mut self,
        _ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        hit: &mcp::Listing,
        prefer_quick_one_click: bool,
    ) {
        let preview_hint = props
            .mcp_curated_meta
            .find_source(&self.source_id)
            .preview_hint
            .clone();
        let preview_req = mcp::PreviewRequest {
            name: hit.name.clone(),
            version: hit.version.clone(),
            source: hit.source.clone().or(preview_hint),
        };
        self.action_busy_name = Some(hit.name.clone());
        self.quick_add_target = prefer_quick_one_click.then(|| preview_req.clone());
        self.error = None;
        self.notice = None;
        match HubStream::send(&props.tx, Request::McpPreview(preview_req)) {
            Ok(stream) => {
                self.active_stream = Some((McpHubOp::Preview, stream));
            }
            Err(err) => {
                self.action_busy_name = None;
                self.quick_add_target = None;
                self.error = Some(err);
            }
        }
    }

    pub fn poll_async(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        if !self.initialized {
            self.initialized = true;
            self.start_search(ui, props, false, None);
        }

        if let Some(deadline) = self.debounce_deadline {
            let now = Instant::now();
            if now >= deadline {
                self.start_search(ui, props, false, None);
            } else {
                ui.request_repaint_after(deadline.saturating_duration_since(now));
            }
        }

        let Some((op, stream)) = self.active_stream.take() else {
            return;
        };
        let (events, disconnected) = stream.drain();
        let mut finished = false;
        let mut loaded_preview: Option<mcp::Preview> = None;

        for (done, res) in events {
            if done {
                finished = true;
            }
            match &op {
                McpHubOp::Search { append } => {
                    self.loading = !done;
                    match res {
                        Ok(Response::McpPage(mut next_page)) => {
                            if *append {
                                for item in next_page.items {
                                    if !self.page.items.iter().any(|x| x.name == item.name) {
                                        self.page.items.push(item);
                                    }
                                }
                                self.page.next_cursor = next_page.next_cursor;
                                self.page.fetched_at = next_page.fetched_at;
                                self.page.offline = next_page.offline;
                            } else if next_page.fetched_at.is_some()
                                || !next_page.items.is_empty()
                                || done
                            {
                                std::mem::swap(&mut self.page, &mut next_page);
                            }
                        }
                        Ok(_) => {}
                        Err(err) => self.error = Some(err),
                    }
                }
                McpHubOp::Preview => {
                    if done {
                        self.action_busy_name = None;
                    }
                    match res {
                        Ok(Response::McpPreview(preview)) => {
                            loaded_preview = Some(preview);
                        }
                        Ok(_) => {}
                        Err(err) => {
                            self.action_busy_name = None;
                            self.quick_add_target = None;
                            self.error = Some(err);
                        }
                    }
                }
                McpHubOp::Confirm => {
                    if done {
                        self.action_busy_name = None;
                    }
                    match res {
                        Ok(Response::Added(msg)) => {
                            self.guided = None;
                            self.notice = Some(msg);
                        }
                        Ok(Response::McpServerSaved(info)) => {
                            self.guided = None;
                            if info
                                .oauth
                                .as_ref()
                                .is_some_and(|o| o.enabled && !o.signed_in)
                            {
                                self.oauth_launch_server = Some(info);
                            } else {
                                self.notice = Some(format!("已添加 MCPs「{}」", info.label));
                            }
                        }
                        Ok(_) => {}
                        Err(err) => self.error = Some(err),
                    }
                }
            }
        }

        if !finished && !disconnected {
            self.active_stream = Some((op, stream));
        } else if disconnected && !finished {
            self.loading = false;
            self.action_busy_name = None;
            if matches!(op, McpHubOp::Search { .. }) {
                self.error = Some("本地服务连接已断开，请稍后重试".into());
            }
        }

        if let Some(preview) = loaded_preview {
            self.on_preview_loaded(ui, props, preview);
        }
    }

    pub fn on_preview_loaded(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        preview: mcp::Preview,
    ) {
        let quick_record = self.quick_add_target.take();
        if let Some(record) = quick_record
            && let Some(first_ep) = preview.endpoints.first()
            && preview.endpoints.len() == 1
            && first_ep.headers.iter().all(|h| !h.required)
        {
            let confirm_req = Request::McpConfirm(mcp::Confirm {
                plugin_id: props.plugin_id.clone(),
                record,
                sha256: preview.sha256,
                url: first_ep.url.clone(),
                agents: Vec::new(),
                headers: BTreeMap::new(),
            });
            self.dispatch_confirm(ui, props, preview.listing.name, confirm_req);
            return;
        }

        let mut secret_values = BTreeMap::new();
        if let Some(ep) = preview.endpoints.first() {
            for field in &ep.headers {
                secret_values.insert(field.name.clone(), String::new());
            }
        }
        let oauth_recommended = props
            .mcp_curated_meta
            .entries
            .iter()
            .any(|e| e.oauth_supported && e.name.eq_ignore_ascii_case(&preview.listing.name));
        self.guided = Some(GuidedSetupState {
            preview,
            endpoint_idx: 0,
            use_oauth: oauth_recommended,
            oauth_recommended,
            secret_values,
            selected_agents: BTreeSet::new(),
        });
    }
}

impl MatrixWorkbenchState {
    pub fn render_mcp_directory_tab(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        self.mcp_directory.poll_async(ui, props);

        let p = props.palette;
        let mut jump_manage_id: Option<String> = None;
        let mut load_more_cursor: Option<String> = None;
        let mut add_listing: Option<(mcp::Listing, bool)> = None;
        let meta = &props.mcp_curated_meta;

        let (cols, card_w) = directory_grid_metrics(ui);
        let (_, vp_h) = ui.window_size();
        let default_cap = ((vp_h / 180.0).ceil().max(4.0) as usize * cols * 2).max(24);
        let visible_limit = self.mcp_directory.visible_limit.max(default_cap);
        let mut expand_more = false;

        let filtered = filter_mcp_listings(
            meta,
            &self.mcp_directory.page.items,
            &self.mcp_directory.category_code,
            "",
        );
        let shown_count = filtered.len().min(visible_limit);
        let hidden_count = filtered.len().saturating_sub(shown_count);

        scroll_column(ui)
            .pt(4.0)
            .gap(14.0)
            .show(|ui| {
                if let Some(msg) = &self.mcp_directory.notice {
                    ui.row().show(|ui| status_pill(ui, &p, Status::Ok, msg));
                }
                if let Some(err) = &self.mcp_directory.error
                    && self.mcp_directory.guided.is_none()
                {
                    ui.row()
                        .show(|ui| status_pill(ui, &p, Status::Error, err));
                }

                if self.mcp_directory.loading && self.mcp_directory.page.items.is_empty() {
                    mount_gated_skeleton_cards(ui, &p, 6, card_w, true, true);
                } else if filtered.is_empty() {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::Search,
                        "未找到匹配的 MCPs",
                        "可切换上方分类筛选或点击顶部「管理市场源」切换来源，也可以点击「手动添加」直接填入或粘贴服务配置。",
                        |_| {},
                    );
                } else {
                    let hover_shadow = card_hover_shadow(&p);
                    ui.grid_cols(cols as u32)
                        .w_fill()
                        .gap(size::GRID_GAP)
                        .items_stretch()
                        .show(|ui| {
                            for (idx, item) in filtered[..shown_count].iter().enumerate() {
                            let installed = find_installed_mcp_server(
                                &props.mcp_servers,
                                None,
                                None,
                                Some(&item.name),
                                item.canonical_slug.as_deref(),
                            );
                            let auth_badge = resolve_mcp_auth_badge(meta, None, item);
                            let cat_code = resolve_mcp_category(meta, None, item);
                            let src_badge = mcp_source_badge(meta, item.source.as_deref());
                            let attribution = item
                                .attribution
                                .as_deref()
                                .and_then(attribution_display_and_url);
                            let is_busy = self.mcp_directory.action_busy_name.as_deref()
                                == Some(item.name.as_str());

                            ui.key(("mcp-card", (idx, item.name.as_str())), |ui| {
                                directory_card(ui, &p, hover_shadow, |ui| {
                                        ui.column().w_fill().gap(8.0).show(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .items_start()
                                                .justify_between()
                                                .gap(8.0)
                                                .show(|ui| {
                                                    ui.column().w_fill().min_w(0.0).show(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::GROUP,
                                                            p.text_primary,
                                                            &item.title,
                                                        )
                                                        .w_fill()
                                                        .truncate();
                                                    });
                                                    let pill_txt =
                                                        auth_badge.pill_label(&meta.auth_badge_rules);
                                                    match auth_badge {
                                                        McpAuthBadge::Keyless { .. } => {
                                                            status_pill(ui, &p, Status::Ok, pill_txt);
                                                        }
                                                        McpAuthBadge::RequiredKey => {
                                                            status_pill(
                                                                ui, &p, Status::Warn, pill_txt,
                                                            );
                                                        }
                                                    }
                                                });

                                            ui.row()
                                                .w_fill()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(6.0)
                                                .show(|ui| {
                                                    if let Some(b) = src_badge {
                                                        if item
                                                            .source
                                                            .as_deref()
                                                            .is_some_and(|s| {
                                                                s.eq_ignore_ascii_case("curated")
                                                            })
                                                        {
                                                            info_pill(ui, &p, b);
                                                        } else {
                                                            subtle_pill(ui, &p, b);
                                                        }
                                                    }
                                                    if item.streamable_http {
                                                        subtle_pill(ui, &p, "HTTP");
                                                    }
                                                    if !cat_code.eq_ignore_ascii_case("all") {
                                                        subtle_pill(
                                                            ui,
                                                            &p,
                                                            meta.category_label(&cat_code),
                                                        );
                                                    }
                                                    if let Some((lbl, url_opt)) = attribution {
                                                        if let Some(href) = url_opt {
                                                            let (_, lk_resp) = ui
                                                                .row()
                                                                .show_with_response(|ui| {
                                                                    label(
                                                                        ui,
                                                                        type_scale::CAPTION,
                                                                        p.text_tertiary,
                                                                        format!("来源 {lbl} ↗"),
                                                                    );
                                                                });
                                                            pointer_on_hover(ui, &lk_resp);
                                                            if lk_resp.clicked() {
                                                                open_external_url(&href);
                                                            }
                                                        } else {
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                p.text_tertiary,
                                                                format!("来源 {lbl}"),
                                                            );
                                                        }
                                                    }
                                                });

                                            ui.column()
                                                .w_fill()
                                                .min_h(38.0)
                                                .show(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        &item.description,
                                                    )
                                                    .w_fill()
                                                    .line_clamp(2);
                                                });
                                        });


                                        ui.row()
                                            .w_fill()
                                            .flex_wrap()
                                            .items_center()
                                            .justify_end()
                                            .gap(6.0)
                                            .show(|ui| {
                                                if let Some(existing) = installed {
                                                    if ui
                                                        .button("已添加 · 管理")
                                                        .outline()
                                                        .clicked()
                                                    {
                                                        jump_manage_id = Some(existing.id.clone());
                                                    }
                                                } else if !item.streamable_http {
                                                    label(
                                                        ui,
                                                        type_scale::CAPTION,
                                                        p.text_tertiary,
                                                        "暂仅提供本地命令行包",
                                                    );
                                                } else if auth_badge.requires_secret() {
                                                    if ui
                                                        .button(if is_busy {
                                                            "读取中…"
                                                        } else {
                                                            "填入密钥并添加…"
                                                        })
                                                        .primary()
                                                        .disabled(is_busy)
                                                        .clicked()
                                                    {
                                                        add_listing = Some((item.clone(), false));
                                                    }
                                                } else {
                                                    let has_opt_key = matches!(
                                                        auth_badge,
                                                        McpAuthBadge::Keyless {
                                                            optional_key_available: true
                                                        }
                                                    );
                                                    if has_opt_key
                                                        && ui
                                                            .button("填密钥…")
                                                            .ghost()
                                                            .disabled(is_busy)
                                                            .clicked()
                                                    {
                                                        add_listing = Some((item.clone(), false));
                                                    }
                                                    if ui
                                                        .button(if is_busy {
                                                            "添加中…"
                                                        } else {
                                                            "一键添加"
                                                        })
                                                        .primary()
                                                        .disabled(is_busy)
                                                        .clicked()
                                                    {
                                                        add_listing = Some((item.clone(), true));
                                                    }
                                                }
                                            });
                                    });
                            });
                        }
                    });

                    if hidden_count > 0 {
                        ui.row().w_fill().pt(6.0).justify_center().show(|ui| {
                            if ui
                                .button(format!("展开更多（剩余 {hidden_count} 项）"))
                                .outline()
                                .clicked()
                            {
                                expand_more = true;
                            }
                        });
                    } else if let Some(cursor) = &self.mcp_directory.page.next_cursor {
                        ui.row().w_fill().pt(6.0).justify_center().show(|ui| {
                            if ui
                                .button("加载更多服务")
                                .outline()
                                .disabled(self.mcp_directory.loading)
                                .clicked()
                            {
                                load_more_cursor = Some(cursor.clone());
                            }
                        });
                    }
                }
            });

        if expand_more {
            self.mcp_directory.visible_limit = visible_limit.saturating_add(48);
        }
        if let Some(cursor) = load_more_cursor {
            self.mcp_directory
                .start_search(ui, props, false, Some(cursor));
        }

        if let Some((hit, quick)) = add_listing {
            self.mcp_directory.start_listing_add(ui, props, &hit, quick);
        }
        if let Some(existing_id) = jump_manage_id {
            self.jump_to_assigned_entry(ui, Capability::Mcp, existing_id);
        }
    }
}
