//! 矩阵工作台异步 Hub 通道桥接、外部链接安全打开，以及 MCP/搜索源/密钥池本地编辑弹窗。
//!
//! 保留 `ui.rs` 既有模块声明，并为 `ui/matrix/**` 提供零冲突的 CPUI 即时模式弹窗（添加/修改密钥、
//! 编辑远程 MCP 服务器、添加/编辑内置联网搜索引擎），避免跨片修改 `ui/key_sheet.rs`。

use std::sync::mpsc;

use cpui::{Side, Ui, Waker};
use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};
use zenpie_api::{
    AddPoolKeyRequest, McpAuthHeaderInput, McpServerInfo, PoolKeyStatus, UpdateMcpServerRequest,
    UpdatePoolKeyRequest,
};

use crate::hub::{
    Request, Response, SEARCH_KIND_SPECS, SearchSourceDraft, already_added_single_instance_names,
    default_add_search_kind_index, default_search_base_url, default_search_pool_for,
    is_search_kind_added, next_unique_search_source_id, prepare_search_source_with_initial_key,
    search_kind_spec, selectable_search_kinds, validate_and_build_search_source,
};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    bounded_scroll_box, c, hairline_h, label, pointer_on_hover, state_layer_hover, tonal_section,
    weight,
};

pub(in crate::ui) use super::state::format_synced_ago;

const KEY_MODAL_SHEET_KEY: &str = "matrix-hub-key-sheet";
const MCP_EDIT_SHEET_KEY: &str = "matrix-hub-mcp-edit-sheet";
const SEARCH_SOURCE_SHEET_KEY: &str = "matrix-hub-search-source-sheet";

/// 单条 `Command::Hub` 流式响应事件：`(done, response_or_error)`。
pub(in crate::ui) type HubStreamEvent = (bool, Result<Response, String>);

/// 非阻塞的 `Command::Hub` 流式响应通道，在后台转发线程收到块/终态时立即通过 `cpui::Waker` 唤醒 UI。
pub(in crate::ui) struct HubStream {
    rx: mpsc::Receiver<HubStreamEvent>,
}

impl HubStream {
    /// 发送一条 `Command::Hub` 请求并返回可按帧轮询的 [`HubStream`]。
    pub(in crate::ui) fn send(
        tx: &UnboundedSender<Command>,
        waker: Waker,
        request: Request,
    ) -> Result<Self, String> {
        let (reply_tx, mut reply_rx) = unbounded_channel();
        tx.send(Command::Hub {
            request: Box::new(request),
            reply: reply_tx,
        })
        .map_err(|_| "本地服务连接已断开，请稍后重试".to_string())?;

        let (std_tx, std_rx) = mpsc::channel();
        std::thread::spawn(move || {
            while let Some((done, res)) = reply_rx.blocking_recv() {
                let send_ok = std_tx.send((done, res)).is_ok();
                waker.wake();
                if done || !send_ok {
                    break;
                }
            }
        });
        Ok(Self { rx: std_rx })
    }

    /// 排空本帧已到达的所有流式响应，返回 `(events, disconnected_without_done)`。
    pub(in crate::ui) fn drain(&self) -> (Vec<HubStreamEvent>, bool) {
        let mut events = Vec::new();
        loop {
            match self.rx.try_recv() {
                Ok(ev) => events.push(ev),
                Err(mpsc::TryRecvError::Empty) => return (events, false),
                Err(mpsc::TryRecvError::Disconnected) => return (events, true),
            }
        }
    }
}

/// 在系统默认浏览器中安全打开 `http://` 或 `https://` 链接（纯安全 Rust，无 `unsafe`）。
pub(in crate::ui) fn open_external_url(url: &str) {
    let trimmed = url.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return;
    }
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let _ = std::process::Command::new("rundll32.exe")
            .args(["url.dll,FileProtocolHandler", trimmed])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(trimmed).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(trimmed).spawn();
    }
}

/// `ui/matrix/**` 内共享的次级编辑抽屉集合（挂在 `MatrixSearchStore` 中随窗口生命周期自动清理）。
#[derive(Default)]
pub(in crate::ui) struct MatrixModalSheets {
    key_sheet: Option<KeySheetState>,
    mcp_edit_sheet: Option<McpEditSheetState>,
    search_source_sheet: Option<SearchSourceSheetState>,
}

enum KeySheetMode {
    Add,
    Edit { key_id: u64, masked: String },
}

struct KeySheetState {
    mode: KeySheetMode,
    plugin: String,
    pool: String,
    title: String,
    label_val: String,
    secret_val: String,
    busy: bool,
    error: Option<String>,
    stream: Option<HubStream>,
}

struct McpHeaderDraft {
    name: String,
    secret: String,
    bearer: bool,
    existing_pool: Option<String>,
    existing_mask: Option<String>,
}

struct McpEditSheetState {
    server: McpServerInfo,
    label_val: String,
    url_val: String,
    headers: Vec<McpHeaderDraft>,
    confirm_delete: bool,
    busy: bool,
    error: Option<String>,
    stream: Option<HubStream>,
}

struct SearchSourceSheetState {
    plugin_id: String,
    existing: Vec<SearchSourceDraft>,
    edit_index: Option<usize>,
    kind_idx: usize,
    id_val: String,
    base_url_val: String,
    pool_val: String,
    api_key_val: String,
    enabled: bool,
    busy: bool,
    error: Option<String>,
    stream: Option<HubStream>,
}

impl MatrixModalSheets {
    pub(in crate::ui) fn open_add_key(
        &mut self,
        ui: &mut Ui<'_>,
        plugin: String,
        pool: String,
        title: String,
    ) {
        self.key_sheet = Some(KeySheetState {
            mode: KeySheetMode::Add,
            plugin,
            pool,
            title,
            label_val: String::new(),
            secret_val: String::new(),
            busy: false,
            error: None,
            stream: None,
        });
        ui.open_dialog(KEY_MODAL_SHEET_KEY);
    }

    pub(in crate::ui) fn open_edit_key(
        &mut self,
        ui: &mut Ui<'_>,
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    ) {
        self.key_sheet = Some(KeySheetState {
            mode: KeySheetMode::Edit {
                key_id: key.id,
                masked: key.masked,
            },
            plugin,
            pool,
            title: format!("修改密钥 · {}", key.label),
            label_val: key.label,
            secret_val: String::new(),
            busy: false,
            error: None,
            stream: None,
        });
        ui.open_dialog(KEY_MODAL_SHEET_KEY);
    }

    pub(in crate::ui) fn open_edit_mcp_server(&mut self, ui: &mut Ui<'_>, server: McpServerInfo) {
        let headers = server
            .auth_headers
            .iter()
            .map(|h| McpHeaderDraft {
                name: h.name.clone(),
                secret: String::new(),
                bearer: h.bearer,
                existing_pool: Some(h.pool.clone()),
                existing_mask: h.keys.first().map(|k| k.masked.clone()),
            })
            .collect();
        self.mcp_edit_sheet = Some(McpEditSheetState {
            label_val: server.label.clone(),
            url_val: server.url.clone(),
            server,
            headers,
            confirm_delete: false,
            busy: false,
            error: None,
            stream: None,
        });
        ui.open_dialog(MCP_EDIT_SHEET_KEY);
    }

    pub(in crate::ui) fn open_search_source(
        &mut self,
        ui: &mut Ui<'_>,
        plugin_id: String,
        existing: Vec<SearchSourceDraft>,
        edit_index: Option<usize>,
        preset_kind: Option<&str>,
    ) {
        let (kind_idx, id_val, base_url_val, pool_val, enabled) =
            if let Some(idx) = edit_index.filter(|&i| i < existing.len()) {
                let src = &existing[idx];
                let k_idx = SEARCH_KIND_SPECS
                    .iter()
                    .position(|s| s.kind.eq_ignore_ascii_case(&src.kind))
                    .unwrap_or(0);
                (
                    k_idx,
                    src.id.clone(),
                    src.base_url.clone(),
                    src.pool.clone().unwrap_or_default(),
                    src.enabled,
                )
            } else {
                let k_idx = default_add_search_kind_index(&existing, preset_kind);
                let kind = SEARCH_KIND_SPECS.get(k_idx).map_or("tavily", |s| s.kind);
                let id = next_unique_search_source_id(&existing, kind);
                let url = default_search_base_url(kind).to_string();
                let pool = default_search_pool_for(kind, &id);
                (k_idx, id, url, pool, true)
            };

        self.search_source_sheet = Some(SearchSourceSheetState {
            plugin_id,
            existing,
            edit_index,
            kind_idx,
            id_val,
            base_url_val,
            pool_val,
            api_key_val: String::new(),
            enabled,
            busy: false,
            error: None,
            stream: None,
        });
        ui.open_dialog(SEARCH_SOURCE_SHEET_KEY);
    }

    /// 渲染所有激活的矩阵次级编辑抽屉并轮询其异步 `HubStream` 响应。
    pub(in crate::ui) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> Option<String> {
        let mut toast = None;
        if let Some(msg) = self.render_key_sheet(ui, p, tx) {
            toast = Some(msg);
        }
        if let Some(msg) = self.render_mcp_edit_sheet(ui, p, tx) {
            toast = Some(msg);
        }
        if let Some(msg) = self.render_search_source_sheet(ui, p, tx) {
            toast = Some(msg);
        }
        toast
    }

    fn render_key_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> Option<String> {
        if ui.dialog_dismissed(KEY_MODAL_SHEET_KEY) {
            self.key_sheet = None;
            return None;
        }
        let state = self.key_sheet.as_mut()?;

        let mut finished_toast: Option<String> = None;
        let mut close_now = false;
        if let Some(stream) = &state.stream {
            let (events, disconnected) = stream.drain();
            let mut done_seen = false;
            for (done, res) in events {
                if done {
                    done_seen = true;
                    state.busy = false;
                }
                match res {
                    Ok(Response::Added(msg)) => {
                        finished_toast = Some(msg);
                        close_now = true;
                    }
                    Ok(_) => {}
                    Err(err) => state.error = Some(err),
                }
            }
            if done_seen || disconnected {
                state.stream = None;
                if disconnected && !done_seen && state.busy {
                    state.busy = false;
                    state.error = Some("本地服务连接已断开，请稍后重试".into());
                }
            }
        }
        if close_now {
            ui.close_dialog(KEY_MODAL_SHEET_KEY);
            self.key_sheet = None;
            return finished_toast;
        }

        let mut submit = false;
        let mut cancel = false;
        let title = state.title.clone();
        let is_edit = matches!(state.mode, KeySheetMode::Edit { .. });
        let secret_placeholder = match &state.mode {
            KeySheetMode::Add => "粘贴 API Key / 访问令牌（本地加密保存）".to_string(),
            KeySheetMode::Edit { masked, .. } => {
                format!("当前 {masked}（留空保留原密钥，填入新值将替换）")
            }
        };

        ui.sheet(KEY_MODAL_SHEET_KEY)
            .title(&title)
            .side(Side::Right)
            .size(460.0)
            .children(|ui| {
                ui.column().w_fill().gap(12.0).children(|ui| {
                    if let Some(err) = &state.error {
                        ui.row()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c(p.error_soft))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.error, err);
                            });
                    }
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "密钥备注名称（选填）",
                    );
                    ui.text_input(&mut state.label_val)
                        .placeholder("例如：主账号 / 团队共享");

                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        if is_edit {
                            "新密钥（选填）"
                        } else {
                            "密钥内容"
                        },
                    );
                    let submitted = ui
                        .text_input(&mut state.secret_val)
                        .password()
                        .revealable()
                        .placeholder(&secret_placeholder)
                        .submitted();
                    if submitted && !state.busy {
                        submit = true;
                    }

                    ui.row()
                        .w_fill()
                        .pt(6.0)
                        .justify_end()
                        .gap(8.0)
                        .children(|ui| {
                            if ui.button("取消").ghost().disabled(state.busy).clicked() {
                                cancel = true;
                            }
                            if ui
                                .button(if state.busy {
                                    "保存中…"
                                } else {
                                    "保存密钥"
                                })
                                .primary()
                                .disabled(state.busy)
                                .clicked()
                            {
                                submit = true;
                            }
                        });
                });
            });

        if cancel {
            ui.close_dialog(KEY_MODAL_SHEET_KEY);
            self.key_sheet = None;
            return None;
        }

        if submit {
            let trimmed_label = state.label_val.trim().to_string();
            let trimmed_secret = state.secret_val.trim().to_string();
            let req = match &state.mode {
                KeySheetMode::Add => {
                    if trimmed_secret.is_empty() {
                        state.error = Some("请填写密钥内容".into());
                        return None;
                    }
                    Request::AddPoolKey {
                        plugin: state.plugin.clone(),
                        pool: state.pool.clone(),
                        req: AddPoolKeyRequest {
                            label: if trimmed_label.is_empty() {
                                state.pool.clone()
                            } else {
                                trimmed_label
                            },
                            secret: trimmed_secret,
                            weight: 1,
                            priority: 0,
                        },
                    }
                }
                KeySheetMode::Edit { key_id, .. } => {
                    if trimmed_label.is_empty() && trimmed_secret.is_empty() {
                        state.error = Some("请修改备注名称或填入新密钥".into());
                        return None;
                    }
                    Request::UpdatePoolKey {
                        plugin: state.plugin.clone(),
                        pool: state.pool.clone(),
                        key_id: *key_id,
                        req: UpdatePoolKeyRequest {
                            label: (!trimmed_label.is_empty()).then_some(trimmed_label),
                            secret: (!trimmed_secret.is_empty()).then_some(trimmed_secret),
                            weight: None,
                            priority: None,
                        },
                    }
                }
            };
            state.error = None;
            match HubStream::send(tx, ui.waker(), req) {
                Ok(stream) => {
                    state.busy = true;
                    state.stream = Some(stream);
                }
                Err(err) => state.error = Some(err),
            }
        }
        None
    }

    fn render_mcp_edit_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> Option<String> {
        if ui.dialog_dismissed(MCP_EDIT_SHEET_KEY) {
            self.mcp_edit_sheet = None;
            return None;
        }
        let state = self.mcp_edit_sheet.as_mut()?;

        let mut finished_toast: Option<String> = None;
        let mut close_now = false;
        if let Some(stream) = &state.stream {
            let (events, disconnected) = stream.drain();
            let mut done_seen = false;
            for (done, res) in events {
                if done {
                    done_seen = true;
                    state.busy = false;
                }
                match res {
                    Ok(Response::McpServerSaved(info)) => {
                        finished_toast = Some(format!("已更新 MCP 服务「{}」", info.label));
                        close_now = true;
                    }
                    Ok(Response::Added(msg)) => {
                        finished_toast = Some(msg);
                        close_now = true;
                    }
                    Ok(_) => {}
                    Err(err) => state.error = Some(err),
                }
            }
            if done_seen || disconnected {
                state.stream = None;
                if disconnected && !done_seen && state.busy {
                    state.busy = false;
                    state.error = Some("本地服务连接已断开，请稍后重试".into());
                }
            }
        }
        if close_now {
            ui.close_dialog(MCP_EDIT_SHEET_KEY);
            self.mcp_edit_sheet = None;
            return finished_toast;
        }

        let title = format!("编辑 MCP 服务 · {}", state.server.label);
        let mut cancel = false;
        let mut save = false;
        let mut do_delete = false;

        ui.sheet(MCP_EDIT_SHEET_KEY)
            .title(&title)
            .side(Side::Right)
            .size(540.0)
            .children(|ui| {
                bounded_scroll_box(ui, 620.0).gap(12.0).children(|ui| {
                    if let Some(err) = &state.error {
                        ui.row()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c(p.error_soft))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.error, err);
                            });
                    }

                    label(ui, type_scale::SUB, p.text_secondary, "服务展示名称");
                    ui.text_input(&mut state.label_val)
                        .placeholder("服务展示名称");

                    label(ui, type_scale::SUB, p.text_secondary, "远程 HTTP 接口地址");
                    ui.text_input(&mut state.url_val)
                        .placeholder("https://mcp.example.com/mcp");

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
                                "访问密钥 / 请求头（选填）",
                            );
                            ui.row().gap(6.0).children(|ui| {
                                if ui.button("+ Bearer 密钥").outline().small().clicked() {
                                    state.headers.push(McpHeaderDraft {
                                        name: "authorization".into(),
                                        secret: String::new(),
                                        bearer: true,
                                        existing_pool: None,
                                        existing_mask: None,
                                    });
                                }
                                if ui.button("+ 自定义请求头").outline().small().clicked() {
                                    state.headers.push(McpHeaderDraft {
                                        name: "X-API-Key".into(),
                                        secret: String::new(),
                                        bearer: false,
                                        existing_pool: None,
                                        existing_mask: None,
                                    });
                                }
                            });
                        });

                    let mut remove_idx = None;
                    for (idx, hdr) in state.headers.iter_mut().enumerate() {
                        ui.key(("mcp-edit-hdr", idx), |ui| {
                            tonal_section(ui, p).p(10.0).gap(6.0).children(|ui| {
                                ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                    ui.text_input(&mut hdr.name)
                                        .placeholder("请求头名称，例如 authorization / x-api-key")
                                        .w_fill();
                                    ui.checkbox(&mut hdr.bearer, "Bearer");
                                    if ui.button("移除").danger().small().clicked() {
                                        remove_idx = Some(idx);
                                    }
                                });
                                let ph = match &hdr.existing_mask {
                                    Some(m) => {
                                        format!("当前 {m}（留空保留原密钥，填入新值将立即替换）")
                                    }
                                    None => "填写访问密钥（本地加密保存）".into(),
                                };
                                ui.text_input(&mut hdr.secret)
                                    .password()
                                    .revealable()
                                    .placeholder(&ph);
                            });
                        });
                    }
                    if let Some(idx) = remove_idx {
                        state.headers.remove(idx);
                    }

                    hairline_h(ui, p);
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            ui.row().items_center().gap(6.0).children(|ui| {
                                if state.confirm_delete {
                                    if ui
                                        .button("确认删除服务")
                                        .danger()
                                        .small()
                                        .disabled(state.busy)
                                        .clicked()
                                    {
                                        do_delete = true;
                                    }
                                    if ui.button("取消").ghost().small().clicked() {
                                        state.confirm_delete = false;
                                    }
                                } else if ui
                                    .button("删除服务")
                                    .danger()
                                    .small()
                                    .disabled(state.busy)
                                    .clicked()
                                {
                                    state.confirm_delete = true;
                                }
                            });
                            ui.row().items_center().gap(8.0).children(|ui| {
                                if ui.button("取消").ghost().disabled(state.busy).clicked() {
                                    cancel = true;
                                }
                                if ui
                                    .button(if state.busy {
                                        "保存中…"
                                    } else {
                                        "保存更改"
                                    })
                                    .primary()
                                    .disabled(state.busy)
                                    .clicked()
                                {
                                    save = true;
                                }
                            });
                        });
                });
            });

        if cancel {
            ui.close_dialog(MCP_EDIT_SHEET_KEY);
            self.mcp_edit_sheet = None;
            return None;
        }
        if do_delete {
            state.error = None;
            match HubStream::send(
                tx,
                ui.waker(),
                Request::McpDeleteServer {
                    id: state.server.id.clone(),
                },
            ) {
                Ok(stream) => {
                    state.busy = true;
                    state.stream = Some(stream);
                }
                Err(err) => state.error = Some(err),
            }
            return None;
        }
        if save {
            let lbl = state.label_val.trim().to_string();
            let url = state.url_val.trim().to_string();
            if lbl.is_empty() || url.is_empty() {
                state.error = Some("服务名称与接口地址均不能为空".into());
                return None;
            }
            let mut auth_headers = Vec::new();
            for hdr in &state.headers {
                let name = hdr.name.trim().to_string();
                let secret = hdr.secret.trim().to_string();
                if name.is_empty() {
                    state.error = Some("请补全请求头名称，或移除空白行".into());
                    return None;
                }
                if hdr.existing_pool.is_none() && secret.is_empty() {
                    state.error = Some(format!("请为新增请求头「{name}」填写密钥"));
                    return None;
                }
                auth_headers.push(McpAuthHeaderInput {
                    name: name.clone(),
                    bearer: hdr.bearer,
                    pool: hdr.existing_pool.clone(),
                    secret: (!secret.is_empty()).then_some(secret),
                    label: Some(name),
                });
            }
            state.error = None;
            match HubStream::send(
                tx,
                ui.waker(),
                Request::McpUpdateServer {
                    id: state.server.id.clone(),
                    req: UpdateMcpServerRequest {
                        label: Some(lbl),
                        url: Some(url),
                        plugin_id: Some(state.server.plugin_id.clone()),
                        auth_headers: Some(auth_headers),
                    },
                },
            ) {
                Ok(stream) => {
                    state.busy = true;
                    state.stream = Some(stream);
                }
                Err(err) => state.error = Some(err),
            }
        }
        None
    }

    fn render_search_source_sheet(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
    ) -> Option<String> {
        if ui.dialog_dismissed(SEARCH_SOURCE_SHEET_KEY) {
            self.search_source_sheet = None;
            return None;
        }
        let state = self.search_source_sheet.as_mut()?;

        let mut finished_toast: Option<String> = None;
        let mut close_now = false;
        if let Some(stream) = &state.stream {
            let (events, disconnected) = stream.drain();
            let mut done_seen = false;
            for (done, res) in events {
                if done {
                    done_seen = true;
                    state.busy = false;
                }
                match res {
                    Ok(Response::Added(msg)) => {
                        finished_toast = Some(msg);
                        close_now = true;
                    }
                    Ok(_) => {}
                    Err(err) => state.error = Some(err),
                }
            }
            if done_seen || disconnected {
                state.stream = None;
                if disconnected && !done_seen && state.busy {
                    state.busy = false;
                    state.error = Some("本地服务连接已断开，请稍后重试".into());
                }
            }
        }
        if close_now {
            ui.close_dialog(SEARCH_SOURCE_SHEET_KEY);
            self.search_source_sheet = None;
            return finished_toast;
        }

        let is_edit = state.edit_index.is_some();
        let active_spec = SEARCH_KIND_SPECS
            .get(state.kind_idx)
            .copied()
            .unwrap_or(SEARCH_KIND_SPECS[0]);
        let selectable = selectable_search_kinds(&state.existing, state.edit_index);
        let added_cloud_names =
            already_added_single_instance_names(&state.existing, state.edit_index);
        let title = if is_edit {
            "编辑搜索引擎".to_string()
        } else {
            "添加搜索引擎".to_string()
        };

        let mut cancel = false;
        let mut save = false;

        ui.sheet(SEARCH_SOURCE_SHEET_KEY)
            .title(&title)
            .side(Side::Right)
            .size(500.0)
            .children(|ui| {
                bounded_scroll_box(ui, 620.0).gap(12.0).children(|ui| {
                    if let Some(err) = &state.error {
                        ui.row()
                            .w_fill()
                            .p(10.0)
                            .rounded(8.0)
                            .bg(c(p.error_soft))
                            .children(|ui| {
                                label(ui, type_scale::SUB, p.error, err);
                            });
                    }

                    label(ui, type_scale::SUB, p.text_secondary, "搜索引擎类型");
                    ui.row().w_fill().flex_wrap().gap(6.0).children(|ui| {
                        for &spec_idx in &selectable {
                            let spec = SEARCH_KIND_SPECS[spec_idx];
                            let active = spec.kind == active_spec.kind;
                            let disabled = !is_edit
                                && spec.kind != "searxng"
                                && is_search_kind_added(&state.existing, spec.kind, None);
                            let hover = state_layer_hover(p, active);
                            let (_, resp) = ui
                                .row()
                                .h(28.0)
                                .px(11.0)
                                .rounded(size::COMPACT_TRACK_RADIUS)
                                .bg(c(if active {
                                    p.primary_container
                                } else {
                                    p.surface_container_high
                                }))
                                .when(!disabled, |r| r.hover(|s| s.bg(hover)))
                                .when(disabled, |r| r.opacity(0.45))
                                .items_center()
                                .children_with_response(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        spec.display_name,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 }));
                                });
                            if !disabled {
                                pointer_on_hover(ui, &resp);
                            }
                            if !disabled && resp.clicked() && !active {
                                state.kind_idx = spec_idx;
                                if !is_edit {
                                    let next_id =
                                        next_unique_search_source_id(&state.existing, spec.kind);
                                    state.id_val = next_id.clone();
                                    state.base_url_val =
                                        default_search_base_url(spec.kind).to_string();
                                    state.pool_val = default_search_pool_for(spec.kind, &next_id);
                                }
                            }
                        }
                    });

                    if !is_edit && !added_cloud_names.is_empty() {
                        tonal_section(ui, p).p(10.0).children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "已添加的内置引擎：{}（如需修改请在列表中点击「编辑」）",
                                    added_cloud_names.join("、")
                                ),
                            );
                        });
                    }

                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "搜索源标识（唯一名称，不可与已有源重复）",
                    );
                    ui.text_input(&mut state.id_val)
                        .placeholder(active_spec.kind);

                    let url_hint = if active_spec.kind == "searxng" {
                        "接口地址（必填，填写自建实例地址，如 https://searx.example.com）"
                    } else {
                        "接口地址（默认使用官方地址，也可改为自建代理）"
                    };
                    label(ui, type_scale::SUB, p.text_secondary, url_hint);
                    ui.text_input(&mut state.base_url_val)
                        .placeholder(default_search_base_url(active_spec.kind));

                    let pool_hint = match active_spec.kind {
                        "searxng" => "关联密钥标识（选填，留空表示免密钥访问）",
                        "anysearch" => "关联密钥标识（可留空免密钥使用，填标识可添加密钥提升额度）",
                        _ => "关联密钥标识（用于绑定该引擎的 API 密钥，留空默认同标识）",
                    };
                    label(ui, type_scale::SUB, p.text_secondary, pool_hint);
                    ui.text_input(&mut state.pool_val);

                    if !is_edit && active_spec.kind != "searxng" {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "API 密钥（选填，留空可保存后在卡片内随时添加或管理多把密钥）",
                        );
                        ui.text_input(&mut state.api_key_val)
                            .password()
                            .revealable()
                            .placeholder("粘贴 API Key（本地加密存储）");
                    }

                    ui.switch(&mut state.enabled, "启用此搜索源");

                    if let Some(spec) = search_kind_spec(active_spec.kind)
                        && spec.supports_extract
                    {
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_tertiary,
                            "该引擎同时支持网页正文抓取（fetch）",
                        );
                    }

                    ui.row()
                        .w_fill()
                        .pt(6.0)
                        .justify_end()
                        .gap(8.0)
                        .children(|ui| {
                            if ui.button("取消").ghost().disabled(state.busy).clicked() {
                                cancel = true;
                            }
                            if ui
                                .button(if state.busy {
                                    "保存中…"
                                } else {
                                    "保存搜索源"
                                })
                                .primary()
                                .disabled(state.busy)
                                .clicked()
                            {
                                save = true;
                            }
                        });
                });
            });

        if cancel {
            ui.close_dialog(SEARCH_SOURCE_SHEET_KEY);
            self.search_source_sheet = None;
            return None;
        }
        if save {
            let built = match validate_and_build_search_source(
                &state.existing,
                state.edit_index,
                active_spec.kind,
                &state.id_val,
                &state.base_url_val,
                &state.pool_val,
                state.enabled,
            ) {
                Ok(draft) => draft,
                Err(err) => {
                    state.error = Some(err);
                    return None;
                }
            };
            let initial_key_opt =
                (!is_edit && active_spec.kind != "searxng").then_some(state.api_key_val.as_str());
            let (final_draft, initial_api_key) =
                prepare_search_source_with_initial_key(built, is_edit, initial_key_opt);

            let mut next_sources = state.existing.clone();
            if let Some(idx) = state.edit_index.filter(|&i| i < next_sources.len()) {
                next_sources[idx] = final_draft;
            } else {
                next_sources.push(final_draft);
            }
            state.error = None;
            match HubStream::send(
                tx,
                ui.waker(),
                Request::SaveSearchSources {
                    plugin_id: state.plugin_id.clone(),
                    sources: next_sources,
                    initial_api_key,
                },
            ) {
                Ok(stream) => {
                    state.busy = true;
                    state.stream = Some(stream);
                }
                Err(err) => state.error = Some(err),
            }
        }
        None
    }
}
