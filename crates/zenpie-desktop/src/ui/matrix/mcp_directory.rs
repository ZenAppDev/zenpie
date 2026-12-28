use super::catalog_ui::{
    MarketplaceCardSpec, McpCardAuthKind, catalog_grid_metrics, category_icon,
    directory_status_banners, marketplace_section_header, render_marketplace_card,
    resolve_mcp_auth_kind,
};
use super::{MatrixWorkbenchState, WorkbenchProps};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    empty_state_card, info_pill, label, scroll_column, status_pill, subtle_pill,
};
use crate::ui::motion::mount_gated_skeleton_cards;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::hub::{Request, Response, find_installed_mcp_server};
use desktop_model::matrix::Capability;
use desktop_model::matrix::catalog::{
    McpCuratedCatalogMeta, attribution_display_and_url, filter_mcp_listings, mcp_source_badge,
    resolve_mcp_category,
};
use desktop_model::pages::Status;
use desktop_model::session::HubStream;
use desktop_model::tokens::{Palette, size, type_scale};
use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;
use zenpie_api::mcp_registry as mcp;

pub fn default_curated_mcp_listings(meta: &McpCuratedCatalogMeta) -> Vec<mcp::Listing> {
    meta.entries
        .iter()
        .map(|entry| mcp::Listing {
            name: entry.name.clone(),
            version: "curated".into(),
            title: if entry.title.trim().is_empty() {
                entry.name.clone()
            } else {
                entry.title.clone()
            },
            description: entry.description.clone(),
            streamable_http: true,
            source: Some("curated".into()),
            attribution: None,
            canonical_slug: None,
        })
        .collect()
}

fn is_curated_listing(meta: &McpCuratedCatalogMeta, item: &mcp::Listing) -> bool {
    item.source
        .as_deref()
        .is_some_and(|s| s.eq_ignore_ascii_case("curated"))
        || meta
            .entries
            .iter()
            .any(|e| e.name.eq_ignore_ascii_case(&item.name))
}

fn listing_host_subtitle<'a>(
    meta: &'a McpCuratedCatalogMeta,
    item: &'a mcp::Listing,
) -> Option<&'a str> {
    meta.entries
        .iter()
        .find(|e| e.name.eq_ignore_ascii_case(&item.name))
        .map(|e| e.host.trim())
        .filter(|h| !h.is_empty())
        .or_else(|| {
            let trimmed = item.name.trim();
            (!trimmed.is_empty() && !trimmed.eq_ignore_ascii_case(&item.title)).then_some(trimmed)
        })
}

pub struct GuidedSetupState {
    pub preview: mcp::Preview,
    pub endpoint_idx: usize,
    pub use_oauth: bool,
    pub oauth_recommended: bool,
    pub secret_values: BTreeMap<String, String>,
    pub selected_agents: BTreeSet<String>,
}

pub enum McpActionOp {
    Preview,
    Confirm,
}

#[derive(Default)]
pub struct McpDirectoryState {
    pub initialized: bool,
    pub query: String,
    pub debounce_deadline: Option<Instant>,
    pub source_id: String,
    pub source_menu_open: bool,
    pub category_code: String,
    pub hide_installed: bool,
    pub page: mcp::SearchPage,
    pub visible_limit: usize,
    pub loading: bool,
    pub action_busy_name: Option<String>,
    pub quick_add_target: Option<mcp::PreviewRequest>,
    pub guided: Option<GuidedSetupState>,
    pub oauth_launch_server: Option<zenpie_api::McpServerInfo>,
    pub notice: Option<String>,
    pub error: Option<String>,
    pub search_stream: Option<(bool, HubStream)>,
    pub action_stream: Option<(McpActionOp, HubStream)>,
}

impl McpDirectoryState {
    pub fn has_pending_stream(&self) -> bool {
        self.search_stream.is_some() || self.action_stream.is_some()
    }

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
        match props.tx.hub(req) {
            Ok(stream) => {
                self.search_stream = Some((append, stream));
            }
            Err(err) => {
                self.loading = false;
                if self.query.trim().is_empty()
                    && self.page.items.is_empty()
                    && !props.mcp_curated_meta.entries.is_empty()
                {
                    self.page.items = default_curated_mcp_listings(&props.mcp_curated_meta);
                }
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
        match props.tx.hub(Request::McpPreview(preview_req)) {
            Ok(stream) => {
                self.action_stream = Some((McpActionOp::Preview, stream));
            }
            Err(err) => {
                self.action_busy_name = None;
                self.quick_add_target = None;
                self.error = Some(err);
            }
        }
    }

    pub fn poll_async(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let can_seed_curated = self.source_id.is_empty()
            || self.source_id.eq_ignore_ascii_case("all")
            || self.source_id.eq_ignore_ascii_case("curated");
        if self.page.items.is_empty()
            && self.query.trim().is_empty()
            && can_seed_curated
            && !props.mcp_curated_meta.entries.is_empty()
        {
            self.page.items = default_curated_mcp_listings(&props.mcp_curated_meta);
        }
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

        if let Some((append, stream)) = self.search_stream.take() {
            let (events, disconnected) = stream.drain();
            let mut finished = false;
            for (done, res) in events {
                if done {
                    finished = true;
                }
                self.loading = !done;
                match res {
                    Ok(Response::McpPage(mut next_page)) => {
                        if append {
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
                            if next_page.items.is_empty()
                                && self.query.trim().is_empty()
                                && can_seed_curated
                                && !props.mcp_curated_meta.entries.is_empty()
                            {
                                next_page.items =
                                    default_curated_mcp_listings(&props.mcp_curated_meta);
                            }
                            std::mem::swap(&mut self.page, &mut next_page);
                        }
                    }
                    Ok(_) => {}
                    Err(err) => self.error = Some(err),
                }
            }
            if !finished && !disconnected {
                self.search_stream = Some((append, stream));
            } else if disconnected && !finished {
                self.loading = false;
                self.error = Some("本地服务连接已断开，请稍后重试".into());
            }
        }

        let Some((op, stream)) = self.action_stream.take() else {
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
                McpActionOp::Preview => {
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
                McpActionOp::Confirm => {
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
            self.action_stream = Some((op, stream));
        } else if disconnected && !finished {
            self.action_busy_name = None;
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
        let oauth_recommended = props.mcp_curated_meta.entries.iter().any(|e| {
            (e.oauth_supported || e.auth_mode.eq_ignore_ascii_case("oauth"))
                && e.name.eq_ignore_ascii_case(&preview.listing.name)
        });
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

fn render_mcp_listing_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    props: &WorkbenchProps,
    item: &mcp::Listing,
    busy_name: Option<&str>,
    jump_manage_id: &mut Option<String>,
    add_listing: &mut Option<(mcp::Listing, bool)>,
) {
    let meta = &props.mcp_curated_meta;
    let installed = find_installed_mcp_server(
        &props.mcp_servers,
        None,
        None,
        Some(&item.name),
        item.canonical_slug.as_deref(),
    );
    let curated = is_curated_listing(meta, item);
    let auth_kind = resolve_mcp_auth_kind(meta, item);
    let cat_code = resolve_mcp_category(meta, None, item);
    let src_badge = mcp_source_badge(meta, item.source.as_deref());
    let attribution = item
        .attribution
        .as_deref()
        .and_then(attribution_display_and_url);
    let is_busy = busy_name == Some(item.name.as_str());
    let host_sub = listing_host_subtitle(meta, item);
    let (subtitle, subtitle_href): (Option<String>, Option<String>) = match attribution {
        Some((lbl, href)) => (Some(lbl), href),
        None => (host_sub.map(str::to_string), None),
    };
    let description = if item.description.trim().is_empty() {
        "暂无服务简介。"
    } else {
        item.description.trim()
    };

    let display_title = if item.title.trim().is_empty() {
        item.name.as_str()
    } else {
        item.title.as_str()
    };

    render_marketplace_card(
        ui,
        p,
        MarketplaceCardSpec {
            icon: category_icon(Capability::Mcp, &cat_code),
            emphasized_icon: curated || installed.is_some(),
            title: display_title,
            subtitle: subtitle.as_deref(),
            subtitle_href: subtitle_href.as_deref(),
            description,
            featured: curated,
            installed_badge: installed.map(|_| "已配置"),
        },
        |ui| {
            if installed.is_none()
                && !curated
                && let Some(b) = src_badge
            {
                subtle_pill(ui, p, b);
            }
        },
        |_| {},
        |ui| {
            if !cat_code.eq_ignore_ascii_case("all") {
                subtle_pill(ui, p, meta.category_label(&cat_code));
            }
            match auth_kind {
                McpCardAuthKind::OAuth => info_pill(ui, p, "OAuth 2.1"),
                McpCardAuthKind::Keyless { .. } => status_pill(ui, p, Status::Ok, "免密钥"),
                McpCardAuthKind::RequiredKey => subtle_pill(ui, p, "需密钥"),
            }
            if !item.streamable_http {
                subtle_pill(ui, p, "仅本地");
            }
        },
        |ui| {
            if let Some(existing) = installed {
                if ui.button("管理").outline().clicked() {
                    *jump_manage_id = Some(existing.id.clone());
                }
            } else if !item.streamable_http {
                label(ui, type_scale::CAPTION, p.text_tertiary, "仅命令行包");
            } else {
                match auth_kind {
                    McpCardAuthKind::OAuth => {
                        if ui
                            .button(if is_busy {
                                "准备中…"
                            } else {
                                "OAuth 接入"
                            })
                            .primary()
                            .loading(is_busy)
                            .clicked()
                        {
                            *add_listing = Some((item.clone(), false));
                        }
                    }
                    McpCardAuthKind::RequiredKey => {
                        if ui
                            .button(if is_busy {
                                "读取中…"
                            } else {
                                "配置并添加"
                            })
                            .primary()
                            .loading(is_busy)
                            .clicked()
                        {
                            *add_listing = Some((item.clone(), false));
                        }
                    }
                    McpCardAuthKind::Keyless { optional_key } => {
                        if optional_key
                            && ui
                                .button("填密钥")
                                .icon(IconName::Key)
                                .ghost()
                                .icon_only()
                                .tooltip("填写可选密钥后添加")
                                .disabled(is_busy)
                                .clicked()
                        {
                            *add_listing = Some((item.clone(), false));
                        }
                        if ui
                            .button(if is_busy {
                                "添加中…"
                            } else {
                                "一键添加"
                            })
                            .primary()
                            .loading(is_busy)
                            .clicked()
                        {
                            *add_listing = Some((item.clone(), true));
                        }
                    }
                }
            }
        },
    );
}

impl MatrixWorkbenchState {
    pub fn render_mcp_directory_tab(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        self.mcp_directory.poll_async(ui, props);

        let p = props.palette;
        let meta = &props.mcp_curated_meta;
        let query_trimmed = self.mcp_directory.query.trim().to_string();
        let hide_installed = self.mcp_directory.hide_installed;

        let mut jump_manage_id: Option<String> = None;
        let mut load_more_cursor: Option<String> = None;
        let mut add_listing: Option<(mcp::Listing, bool)> = None;
        let mut expand_more = false;
        let mut reset_filters = false;
        let mut open_sources = false;
        let mut open_manual = false;

        let (cols, card_w) = catalog_grid_metrics(ui);
        let (_, vp_h) = ui.window_size();
        let default_cap = ((vp_h / 180.0).ceil().max(4.0) as usize * cols as usize * 2).max(24);
        let visible_limit = self.mcp_directory.visible_limit.max(default_cap);

        let local_q = if self.mcp_directory.loading && !query_trimmed.is_empty() {
            query_trimmed.as_str()
        } else {
            ""
        };
        let filtered: Vec<mcp::Listing> = filter_mcp_listings(
            meta,
            &self.mcp_directory.page.items,
            &self.mcp_directory.category_code,
            local_q,
        )
        .into_iter()
        .filter(|item| {
            !hide_installed
                || find_installed_mcp_server(
                    &props.mcp_servers,
                    None,
                    None,
                    Some(&item.name),
                    item.canonical_slug.as_deref(),
                )
                .is_none()
        })
        .collect();

        let (curated_items, community_items): (Vec<&mcp::Listing>, Vec<&mcp::Listing>) = filtered
            .iter()
            .partition(|item| is_curated_listing(meta, item));

        let shown_community = community_items.len().min(visible_limit);
        let hidden_community = community_items.len().saturating_sub(shown_community);
        let loading_note =
            if self.mcp_directory.loading && !self.mcp_directory.page.items.is_empty() {
                Some(if query_trimmed.is_empty() {
                    "正在同步社区 MCP 目录…".to_string()
                } else {
                    format!("正在在线检索「{query_trimmed}」…")
                })
            } else {
                None
            };
        let busy_name = self.mcp_directory.action_busy_name.clone();
        let has_active_filters = !query_trimmed.is_empty()
            || !self.mcp_directory.category_code.eq_ignore_ascii_case("all")
            || hide_installed
            || !self.mcp_directory.source_id.eq_ignore_ascii_case("all");

        scroll_column(ui).pt(4.0).gap(18.0).show(|ui| {
            directory_status_banners(
                ui,
                &p,
                self.mcp_directory.notice.as_deref(),
                (self.mcp_directory.guided.is_none())
                    .then_some(self.mcp_directory.error.as_deref())
                    .flatten(),
                loading_note.as_deref(),
            );

            if self.mcp_directory.loading && self.mcp_directory.page.items.is_empty() {
                mount_gated_skeleton_cards(ui, &p, 6, card_w, true, true);
            } else if filtered.is_empty() {
                empty_state_card(
                    ui,
                    &p,
                    IconName::Search,
                    "未找到匹配的 MCPs",
                    "可重置筛选条件或切换市场来源，也可以点击「手动添加」直接填入或粘贴服务配置。",
                    |ui| {
                        ui.row().flex_wrap().items_center().gap(8.0).show(|ui| {
                            if has_active_filters && ui.button("重置筛选").outline().clicked() {
                                reset_filters = true;
                            }
                            if ui.button("管理来源").outline().clicked() {
                                open_sources = true;
                            }
                            if ui.button("手动添加").primary().clicked() {
                                open_manual = true;
                            }
                        });
                    },
                );
            } else {
                if !curated_items.is_empty() {
                    ui.column().w_fill().gap(10.0).show(|ui| {
                        let sub = if query_trimmed.is_empty() {
                            Some("开箱即用的主流官方远程 MCP，支持免密钥或 OAuth 2.1 一键接入")
                        } else {
                            None
                        };
                        marketplace_section_header(
                            ui,
                            &p,
                            IconName::Sparkle,
                            "官方精选",
                            curated_items.len(),
                            sub,
                            |_| {},
                        );
                        ui.grid_cols(cols)
                            .w_fill()
                            .gap(size::GRID_GAP)
                            .items_stretch()
                            .show(|ui| {
                                for (idx, item) in curated_items.iter().enumerate() {
                                    ui.key(("mcp-curated", (idx, item.name.as_str())), |ui| {
                                        render_mcp_listing_card(
                                            ui,
                                            &p,
                                            props,
                                            item,
                                            busy_name.as_deref(),
                                            &mut jump_manage_id,
                                            &mut add_listing,
                                        );
                                    });
                                }
                            });
                    });
                }

                if !community_items.is_empty() {
                    ui.column().w_fill().gap(10.0).show(|ui| {
                        let title = if query_trimmed.is_empty() {
                            "社区与更多目录"
                        } else {
                            "在线目录结果"
                        };
                        let sub = if query_trimmed.is_empty() {
                            Some("来自官方 MCP Registry 与社区市场源")
                        } else {
                            None
                        };
                        marketplace_section_header(
                            ui,
                            &p,
                            IconName::Globe,
                            title,
                            community_items.len(),
                            sub,
                            |ui| {
                                if ui.button("切换来源").ghost().clicked() {
                                    open_sources = true;
                                }
                            },
                        );
                        ui.grid_cols(cols)
                            .w_fill()
                            .gap(size::GRID_GAP)
                            .items_stretch()
                            .show(|ui| {
                                for (idx, item) in
                                    community_items[..shown_community].iter().enumerate()
                                {
                                    ui.key(("mcp-community", (idx, item.name.as_str())), |ui| {
                                        render_mcp_listing_card(
                                            ui,
                                            &p,
                                            props,
                                            item,
                                            busy_name.as_deref(),
                                            &mut jump_manage_id,
                                            &mut add_listing,
                                        );
                                    });
                                }
                            });
                    });

                    if hidden_community > 0 {
                        ui.row().w_fill().pt(4.0).justify_center().show(|ui| {
                            if ui
                                .button(format!("展开更多（剩余 {hidden_community} 项）"))
                                .outline()
                                .clicked()
                            {
                                expand_more = true;
                            }
                        });
                    } else if let Some(cursor) = &self.mcp_directory.page.next_cursor {
                        ui.row().w_fill().pt(4.0).justify_center().show(|ui| {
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
                } else if let Some(cursor) = &self.mcp_directory.page.next_cursor {
                    ui.row().w_fill().pt(4.0).justify_center().show(|ui| {
                        if ui
                            .button("加载更多社区服务")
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

        if reset_filters {
            let need_reload = !self.mcp_directory.query.trim().is_empty()
                || !self.mcp_directory.source_id.eq_ignore_ascii_case("all");
            self.mcp_directory.query.clear();
            self.mcp_directory.category_code = "all".into();
            self.mcp_directory.hide_installed = false;
            self.mcp_directory.source_id = "all".into();
            self.mcp_directory.source_menu_open = false;
            if need_reload {
                self.mcp_directory.start_search(ui, props, false, None);
            }
        }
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
        if open_sources {
            self.open_mcp_sources_drawer();
        } else if open_manual {
            self.open_paste_sheet(ui, props, None);
        }
    }
}
