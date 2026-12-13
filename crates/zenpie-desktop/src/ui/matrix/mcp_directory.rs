//! 页内可浏览 MCP「市场」主视图（`ui/matrix/mcp_directory.rs`）。
//!
//! - 搜索框（支持直接识别粘贴的 URL 或 `mcpServers` JSON 一键跳转导入）
//! - 5 个来源胶囊（`全部 | 官方精选 | Official Registry | Glama | Smithery`）+ 第三方目录密钥快捷入口
//! - 7 个分类胶囊（`全部 | 代码与 Git | 文档检索 | 数据库与云 | 设计与协作 | 搜索与网页 | 运维监控`）
//! - 响应式 2/3 列卡片网格；需密钥引导配置弹窗位于 `ui/matrix/mcp_guided_sheet.rs`。

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_api::mcp_registry as mcp;

use super::{MatrixSideEffect, MatrixWorkbenchState, WorkbenchProps};
use crate::hub::{Request, Response, find_installed_mcp_server};
use crate::matrix::Capability;
use crate::matrix::catalog::{
    McpAuthBadge, attribution_display_and_url, filter_mcp_listings, mcp_source_badge,
    resolve_mcp_auth_badge, resolve_mcp_category,
};
use crate::matrix::paste::looks_like_paste_shortcut;
use crate::pages::Status;
use crate::tokens::{Palette, grid_columns, sidebar_collapsed, size, type_scale};
use crate::ui::components::{
    c, empty_state_card, hairline_h, info_pill, label, pointer_on_hover, scroll_column,
    state_layer_hover, status_pill, subtle_pill, weight,
};
use crate::ui::hub_drawer::{HubStream, format_synced_ago, open_external_url};
use crate::ui::motion::{card_hover_shadow, mount_gated_skeleton_cards};

pub(super) const MCP_GUIDED_SHEET_KEY: &str = "mcp-guided-setup-sheet";

/// Responsive 2/3-column directory card grid metrics shared by MCP & Skills discovery views.
pub(super) fn directory_grid_metrics(ui: &Ui<'_>) -> (usize, f32) {
    let (vp_w, _) = ui.window_size();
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
    (cols, calc_w(cols))
}

/// Interactive bordered directory card shell shared by MCP & Skills discovery views.
pub(super) fn directory_card(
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
        .children(f);
}

pub(super) struct GuidedSetupState {
    pub(super) preview: mcp::Preview,
    pub(super) endpoint_idx: usize,
    pub(super) secret_values: BTreeMap<String, String>,
    pub(super) selected_agents: BTreeSet<String>,
}

pub(super) enum McpHubOp {
    Search { append: bool },
    Preview,
    Confirm,
}

#[derive(Default)]
pub(super) struct McpDirectoryState {
    pub(super) initialized: bool,
    pub(super) query: String,
    pub(super) debounce_deadline: Option<Instant>,
    pub(super) source_id: String,
    pub(super) category_code: String,
    pub(super) page: mcp::SearchPage,
    pub(super) loading: bool,
    pub(super) action_busy_name: Option<String>,
    pub(super) quick_add_target: Option<mcp::PreviewRequest>,
    pub(super) guided: Option<GuidedSetupState>,
    pub(super) notice: Option<String>,
    pub(super) error: Option<String>,
    pub(super) active_stream: Option<(McpHubOp, HubStream)>,
}

impl McpDirectoryState {
    pub(super) fn start_search(
        &mut self,
        ui: &mut Ui<'_>,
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
        match HubStream::send(&props.tx, ui.waker(), req) {
            Ok(stream) => {
                self.active_stream = Some((McpHubOp::Search { append }, stream));
            }
            Err(err) => {
                self.loading = false;
                self.error = Some(err);
            }
        }
    }

    pub(super) fn start_listing_add(
        &mut self,
        ui: &mut Ui<'_>,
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
        match HubStream::send(&props.tx, ui.waker(), Request::McpPreview(preview_req)) {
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

    pub(super) fn poll_async(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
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
                            ui.close_dialog(MCP_GUIDED_SHEET_KEY);
                            self.notice = Some(msg);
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

    fn on_preview_loaded(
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
        self.guided = Some(GuidedSetupState {
            preview,
            endpoint_idx: 0,
            secret_values,
            selected_agents: BTreeSet::new(),
        });
        ui.open_dialog(MCP_GUIDED_SHEET_KEY);
    }
}

impl MatrixWorkbenchState {
    pub(super) fn render_mcp_directory_tab(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        effects: &mut Vec<MatrixSideEffect>,
    ) {
        self.mcp_directory.poll_async(ui, props);

        let p = props.palette;
        let query_snapshot = self.mcp_directory.query.clone();
        let paste_detected = props.plugin_ui.is_some()
            && looks_like_paste_shortcut(&query_snapshot, Capability::Mcp);

        let mut jump_paste_prefill: Option<String> = None;
        let mut jump_manage_id: Option<String> = None;
        let mut trigger_refresh = false;
        let mut switch_source: Option<String> = None;
        let mut load_more_cursor: Option<String> = None;
        let mut add_listing: Option<(mcp::Listing, bool)> = None;
        let meta = &props.mcp_curated_meta;
        if self.mcp_directory.source_id.is_empty() {
            self.mcp_directory.source_id = "all".into();
        }
        if self.mcp_directory.category_code.is_empty()
            || !meta.has_category(&self.mcp_directory.category_code)
        {
            self.mcp_directory.category_code = "all".into();
        }
        let active_source = meta.find_source(&self.mcp_directory.source_id);
        let active_source_id = active_source.id.as_str();

        let thumb_spec = p.shadow_thumb_spec()[0];
        let thumb_shadow = cpui::Color::hex(0x000000).alpha(thumb_spec.alpha);

        // Header controls (search bar + source pills + category chips)
        ui.column()
            .w_fill()
            .px(24.0)
            .py(14.0)
            .bg(c(p.surface_container_low))
            .gap(10.0)
            .children(|ui| {
                // Row 1: Search input + paste jump + refresh
                ui.row().w_fill().items_center().gap(10.0).children(|ui| {
                    let resp = ui
                        .text_input(&mut self.mcp_directory.query)
                        .placeholder(
                            "搜索 MCPs（如 GitHub、Context7、Supabase、Figma）或直接粘贴地址…",
                        )
                        .icon(IconName::Search)
                        .clearable()
                        .w_fill()
                        .response();
                    if resp.changed() {
                        let raw = self.mcp_directory.query.trim();
                        if !(raw.starts_with('{') || raw.contains("://")) {
                            self.mcp_directory.debounce_deadline =
                                Some(Instant::now() + Duration::from_millis(240));
                            ui.request_repaint_after(Duration::from_millis(240));
                        }
                    }
                    if resp.submitted() {
                        let raw = self.mcp_directory.query.trim();
                        if raw.starts_with('{') || raw.contains("://") {
                            jump_paste_prefill = Some(self.mcp_directory.query.clone());
                        } else {
                            trigger_refresh = true;
                        }
                    }

                    if paste_detected && ui.button("识别到粘贴地址 · 一键导入").primary().clicked()
                    {
                        jump_paste_prefill = Some(self.mcp_directory.query.clone());
                        self.mcp_directory.query.clear();
                    }

                    if ui
                        .button("刷新")
                        .icon(IconName::Refresh)
                        .outline()
                        .disabled(self.mcp_directory.loading)
                        .clicked()
                    {
                        trigger_refresh = true;
                    }
                });

                // Row 2: 5 source pills + optional directory key button + synced ago note
                let sync_note = self.mcp_directory.page.fetched_at.map(|_| {
                    let ago = format_synced_ago(self.mcp_directory.page.fetched_at);
                    if self.mcp_directory.page.offline {
                        format!("离线缓存 · {ago}")
                    } else {
                        ago
                    }
                });

                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).children(|ui| {
                            ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                for src in meta.sources_or_default() {
                                    let active = active_source_id.eq_ignore_ascii_case(&src.id);
                                    let hover_bg = state_layer_hover(&p, false);
                                    let (_, resp) = ui
                                        .row()
                                        .h(32.0)
                                        .px(12.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .bg(c(if active {
                                            p.segment_thumb
                                        } else {
                                            p.surface_container
                                        }))
                                        .border(
                                            1.0,
                                            c(if active { p.border_strong } else { p.hairline }),
                                        )
                                        .when(active, |r| {
                                            r.shadow(
                                                thumb_spec.blur,
                                                thumb_spec.offset_y,
                                                thumb_shadow,
                                            )
                                        })
                                        .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                                        .items_center()
                                        .children_with_response(|ui| {
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                if active {
                                                    p.text_primary
                                                } else {
                                                    p.text_secondary
                                                },
                                                &src.label,
                                            )
                                            .font_weight(weight(if active { 600 } else { 500 }));
                                        });
                                    pointer_on_hover(ui, &resp);
                                    if resp.clicked() && !active {
                                        switch_source = Some(src.id.clone());
                                    }
                                }
                            });

                            if let Some(pool) = active_source
                                .optional_key_pool
                                .as_deref()
                                .map(str::trim)
                                .filter(|s| !s.is_empty())
                            {
                                let title = active_source
                                    .optional_key_label
                                    .as_deref()
                                    .map(str::trim)
                                    .filter(|s| !s.is_empty())
                                    .unwrap_or("目录搜索密钥");
                                let has_key = props.keypools.iter().any(|kp| {
                                    kp.plugin == props.plugin_id
                                        && kp.pool == pool
                                        && !kp.keys.is_empty()
                                });
                                if ui
                                    .button(if has_key {
                                        "已配置目录密钥"
                                    } else {
                                        "配置目录搜索密钥"
                                    })
                                    .outline()
                                    .clicked()
                                {
                                    effects.push(MatrixSideEffect::OpenAddKey {
                                        plugin: props.plugin_id.clone(),
                                        pool: pool.to_string(),
                                        title: title.to_string(),
                                    });
                                }
                            }
                        });

                        if let Some(note) = sync_note {
                            label(ui, type_scale::CAPTION, p.text_tertiary, note);
                        }
                    });

                // Row 3: dynamic category chips
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .gap(6.0)
                    .children(|ui| {
                        for cat in meta.categories_or_default() {
                            #[cfg(test)]
                            self.test_probes
                                .mcp_dir_categories_rendered
                                .push(cat.code.clone());

                            let active = self
                                .mcp_directory
                                .category_code
                                .eq_ignore_ascii_case(&cat.code);
                            let hover_bg = state_layer_hover(&p, active);
                            let (_, resp) = ui
                                .row()
                                .h(32.0)
                                .px(12.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(if active {
                                    p.primary_container
                                } else {
                                    p.surface_container
                                }))
                                .hover(|s| s.bg(hover_bg))
                                .items_center()
                                .children_with_response(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_secondary
                                        },
                                        &cat.label,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 }));
                                });
                            pointer_on_hover(ui, &resp);
                            if resp.clicked() {
                                self.mcp_directory.category_code = cat.code.clone();
                            }
                        }
                    });
            });
        hairline_h(ui, &p);

        // Responsive 2/3-col card width calculation
        let (cols, card_w) = directory_grid_metrics(ui);

        let filtered = filter_mcp_listings(
            meta,
            &self.mcp_directory.page.items,
            &self.mcp_directory.category_code,
            "",
        );

        scroll_column(ui)
            .px(24.0)
            .pt(16.0)
            .gap(14.0)
            .children(|ui| {
                if let Some(msg) = &self.mcp_directory.notice {
                    ui.row().children(|ui| status_pill(ui, &p, Status::Ok, msg));
                }
                if let Some(err) = &self.mcp_directory.error
                    && self.mcp_directory.guided.is_none()
                {
                    ui.row()
                        .children(|ui| status_pill(ui, &p, Status::Error, err));
                }

                if self.mcp_directory.loading && self.mcp_directory.page.items.is_empty() {
                    mount_gated_skeleton_cards(ui, &p, 6, card_w, true, true);
                } else if filtered.is_empty() {
                    empty_state_card(
                        ui,
                        &p,
                        IconName::Search,
                        "未找到匹配的 MCPs",
                        "可切换上方分类/来源筛选，或点击右上角「+ 手动添加 / 粘贴导入」直接填入服务地址。",
                        |_| {},
                    );
                } else {
                    let hover_shadow = card_hover_shadow(&p);
                    ui.grid_cols(cols as u32)
                        .w_fill()
                        .gap(size::GRID_GAP)
                        .items_stretch()
                        .children(|ui| {
                            for (idx, item) in filtered.iter().enumerate() {
                            let installed = find_installed_mcp_server(
                                &props.mcp_servers,
                                None,
                                None,
                                Some(&item.name),
                                Some(&item.title),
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
                                        ui.column().w_fill().gap(8.0).children(|ui| {
                                            ui.row()
                                                .w_fill()
                                                .items_start()
                                                .justify_between()
                                                .gap(8.0)
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::GROUP,
                                                        p.text_primary,
                                                        &item.title,
                                                    )
                                                    .w_fill()
                                                    .truncate();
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
                                                .children(|ui| {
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
                                                                .children_with_response(|ui| {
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
                                                .max_h(40.0)
                                                .overflow_hidden()
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::SUB,
                                                        p.text_secondary,
                                                        &item.description,
                                                    );
                                                });
                                        });

                                        // Card CTA row
                                        ui.row()
                                            .w_fill()
                                            .items_center()
                                            .justify_end()
                                            .gap(6.0)
                                            .children(|ui| {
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

                    if let Some(cursor) = &self.mcp_directory.page.next_cursor {
                        ui.row().w_fill().pt(6.0).justify_center().children(|ui| {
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

        // Apply directory interactions
        if let Some(src_id) = switch_source {
            self.mcp_directory.source_id = src_id;
            self.mcp_directory.page = mcp::SearchPage::default();
            self.mcp_directory.start_search(ui, props, false, None);
        } else if trigger_refresh {
            self.mcp_directory.start_search(ui, props, true, None);
        } else if let Some(cursor) = load_more_cursor {
            self.mcp_directory
                .start_search(ui, props, false, Some(cursor));
        }

        if let Some((hit, quick)) = add_listing {
            self.mcp_directory.start_listing_add(ui, props, &hit, quick);
        }
        if let Some(prefill) = jump_paste_prefill {
            self.open_paste_sheet(ui, props, Some(prefill));
        }
        if let Some(existing_id) = jump_manage_id {
            self.jump_to_assigned_entry(ui, Capability::Mcp, existing_id);
        }

        // Render 480px Guided Setup sheet if open
        self.mcp_directory.render_guided_sheet(ui, props);
    }
}
