//! Shared in-page floating right drawers for single-key add/edit and plugin-driven MCP server
//! editing (`ui/matrix*`, `ui/plugins*`, `ui/usage*`).
//!
//! MCP server edit fields are driven generically by `mcp-hub`'s `zenpie-decl 1.1`
//! `edit_mcp_server` `ActionSpec` (zero hardcoded HTTP/stdio form layouts); encrypted auth headers
//! and env secrets are edited in masked inputs and submitted to gateway KeyPool (ADR-0022).

use std::fmt;

use cpui::{Key, Ui};
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{AddPoolKeyRequest, McpServerInfo, PoolKeyStatus, UpdatePoolKeyRequest};
use zenpie_decl::{FieldSpec, PluginUiDescribe};

use super::{PendingHubCall, field_label, sheet_error_box, sheet_info_bar, sheet_ok_box};
use crate::hub::{PreparedMcpSecret, Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, drawer_header_bar, floating_page_drawer, floating_page_drawer_sized, hairline_h, label,
    scroll_column, weight,
};
use crate::ui::motion::motion_for;
use crate::ui::plugins::decl_action_form::{DeclActionFormState, find_action};

const ACTION_EDIT_MCP: &str = "edit_mcp_server";

#[derive(Debug)]
enum KeySheetMode {
    Add {
        plugin: String,
        pool: String,
    },
    Edit {
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    },
}

#[derive(Debug)]
struct SheetMeta {
    title: String,
    pending: Option<PendingHubCall>,
    error: Option<String>,
}

impl SheetMeta {
    fn new(title: String) -> Self {
        Self {
            title,
            pending: None,
            error: None,
        }
    }

    fn poll_mcp_edit(&mut self, ui: &mut Ui<'_>) -> Option<(String, bool)> {
        let res = self.pending.as_mut()?.poll(ui)?;
        self.pending = None;
        match res {
            Ok(Response::Added(msg)) => Some((msg, false)),
            Ok(_) => Some(("MCPs 设置已更新".into(), false)),
            Err(err) => {
                self.error = Some(err);
                None
            }
        }
    }

    fn dispatch(
        &mut self,
        tx: Option<&UnboundedSender<Command>>,
        req: Request,
        offline_msg: &'static str,
    ) -> Option<(String, bool)> {
        if let Some(sender) = tx {
            self.error = None;
            self.pending = Some(PendingHubCall::start(sender, req));
            None
        } else {
            self.error = Some(offline_msg.into());
            Some((offline_msg.into(), true))
        }
    }
}

struct SingleKeySheetState {
    meta: SheetMeta,
    mode: KeySheetMode,
    label: String,
    secret: String,
    weight: String,
    priority: String,
    done: Option<String>,
}

impl fmt::Debug for SingleKeySheetState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SingleKeySheetState")
            .field("meta", &self.meta)
            .field("mode", &self.mode)
            .field("label", &self.label)
            .field("secret", &"<redacted>")
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .field("done", &self.done)
            .finish()
    }
}

struct SecretRowDraft {
    name: String,
    secret: String,
    bearer: bool,
    existing_pool: Option<String>,
    existing_mask: Option<String>,
}

impl fmt::Debug for SecretRowDraft {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SecretRowDraft")
            .field("name", &self.name)
            .field("secret", &"<redacted>")
            .field("bearer", &self.bearer)
            .field("existing_pool", &self.existing_pool)
            .field("existing_mask", &self.existing_mask)
            .finish()
    }
}

#[derive(Debug)]
struct McpServerEditSheetState {
    meta: SheetMeta,
    server: McpServerInfo,
    form: DeclActionFormState,
    secrets: Vec<SecretRowDraft>,
    confirm_delete: bool,
}

/// Window-scoped holder for shared single-key and plugin-driven MCP server CPUI sheets.
#[derive(Debug, Default)]
pub(in crate::ui) struct KeySheetHost {
    single_key: Option<SingleKeySheetState>,
    mcp_edit: Option<McpServerEditSheetState>,
}

impl KeySheetHost {
    pub(in crate::ui) fn open_add_key(&mut self, plugin: String, pool: String, title: String) {
        self.single_key = Some(SingleKeySheetState {
            meta: SheetMeta::new(title),
            mode: KeySheetMode::Add { plugin, pool },
            label: "default".into(),
            secret: String::new(),
            weight: "1".into(),
            priority: "0".into(),
            done: None,
        });
    }

    pub(in crate::ui) fn open_edit_key(
        &mut self,
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    ) {
        self.single_key = Some(SingleKeySheetState {
            meta: SheetMeta::new(format!("修改密钥 · {pool}")),
            label: key.label.clone(),
            secret: String::new(),
            weight: key.weight.to_string(),
            priority: key.priority.to_string(),
            mode: KeySheetMode::Edit { plugin, pool, key },
            done: None,
        });
    }

    pub(in crate::ui) fn open_mcp_edit(
        &mut self,
        server: McpServerInfo,
        describe: Option<&PluginUiDescribe>,
    ) {
        let is_stdio = server.command.is_some();
        let secrets = if is_stdio {
            server
                .env
                .iter()
                .map(|item| SecretRowDraft {
                    name: item.name.clone(),
                    secret: String::new(),
                    bearer: false,
                    existing_pool: Some(item.pool.clone()),
                    existing_mask: item.keys.first().map(|k| k.masked.clone()),
                })
                .collect()
        } else {
            server
                .auth_headers
                .iter()
                .map(|h| SecretRowDraft {
                    name: h.name.clone(),
                    secret: String::new(),
                    bearer: h.bearer,
                    existing_pool: Some(h.pool.clone()),
                    existing_mask: h.keys.first().map(|k| k.masked.clone()),
                })
                .collect()
        };

        let mut initial = Map::new();
        initial.insert("label".into(), json!(server.label));
        initial.insert("url".into(), json!(server.url));
        initial.insert(
            "command".into(),
            json!(server.command.clone().unwrap_or_default()),
        );
        initial.insert("args".into(), json!(server.args));
        let mut context = Map::new();
        context.insert(
            "transport".into(),
            json!(if is_stdio { "stdio" } else { "http" }),
        );
        context.insert("id".into(), json!(server.id));

        let inputs = describe
            .and_then(|d| find_action(d, ACTION_EDIT_MCP))
            .map(|a| a.inputs.as_slice())
            .unwrap_or(&[]);
        let mut form = DeclActionFormState::from_inputs(inputs, &initial, context);
        // Seed text fields even when describe is still loading so values appear immediately once loaded.
        form.text
            .entry("label".into())
            .or_insert_with(|| server.label.clone());
        form.text
            .entry("url".into())
            .or_insert_with(|| server.url.clone());
        form.text
            .entry("command".into())
            .or_insert_with(|| server.command.clone().unwrap_or_default());
        form.text
            .entry("args".into())
            .or_insert_with(|| server.args.join("\n"));

        self.mcp_edit = Some(McpServerEditSheetState {
            meta: SheetMeta::new(format!("编辑 MCPs · {}", server.label)),
            server,
            form,
            secrets,
            confirm_delete: false,
        });
    }

    pub(in crate::ui) fn close_mcp_edit(&mut self, _ui: &mut Ui<'_>) {
        self.mcp_edit = None;
    }

    pub(in crate::ui) fn clear_all(&mut self) {
        self.single_key = None;
        self.mcp_edit = None;
    }

    pub(in crate::ui) fn has_open_sheet(&self) -> bool {
        self.single_key.is_some() || self.mcp_edit.is_some()
    }

    #[cfg(test)]
    pub(in crate::ui) fn has_mcp_edit(&self) -> bool {
        self.mcp_edit.is_some()
    }
}

impl ShellView {
    /// Open single-key add sheet for a `(plugin, secret_id)` target on the active workspace.
    pub fn open_secret_add_sheet(&mut self, plugin: String, pool: String, title: String) {
        self.models_ui.key_sheets.open_add_key(plugin, pool, title);
    }

    /// Open single-key edit/replace sheet for an existing saved key on the active workspace.
    pub fn open_secret_edit_sheet(&mut self, plugin: String, pool: String, key: PoolKeyStatus) {
        self.models_ui.key_sheets.open_edit_key(plugin, pool, key);
    }

    /// Open plugin-driven MCP server edit sheet on the active workspace (blocked when `mcp-hub` is absent).
    pub fn open_mcp_server_editor(&mut self, server: McpServerInfo) {
        let mcp_active = self.live.as_ref().is_some_and(|live| {
            live.mcp_enabled
                || self.capabilities.iter().any(|c| c.slot == "mcp")
                || live.local_plugins.as_ref().is_some_and(|snap| {
                    snap.installed
                        .iter()
                        .any(|r| r.enabled && r.active && r.slots.iter().any(|s| s == "mcp"))
                })
        });
        if !mcp_active {
            self.push_toast("尚未启用 MCPs 核心组件，请先在插件市场安装并启用", true);
            return;
        }
        let describe = if let Some(live) = &self.live {
            live.ensure_plugin_ui_loaded(&server.plugin_id);
            live.plugin_describe(&server.plugin_id).cloned()
        } else {
            None
        };
        self.models_ui
            .key_sheets
            .open_mcp_edit(server, describe.as_ref());
    }

    /// Render any active single-key or MCP server in-page floating drawer inside the workspace sheet.
    pub fn render_key_sheets_overlay(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let reduce_motion = self.reduce_motion();
        let allow_escape = !self.palette_open && !self.remote_sheet_open;
        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let tx_ref = tx.as_ref();
        let mcp_plugin_id = self
            .models_ui
            .key_sheets
            .mcp_edit
            .as_ref()
            .map(|st| st.server.plugin_id.clone());
        let mcp_ui_ctx = mcp_plugin_id.and_then(|pid| {
            self.live.as_ref().map(|live| {
                (
                    live.plugin_describe(&pid).cloned(),
                    live.plugin_ui_loading.contains(&pid),
                    live.plugin_ui_errors.get(&pid).cloned(),
                )
            })
        });

        let ks = &mut self.models_ui.key_sheets;
        let single_progress = ui.animate_with(
            "zenpie-single-key-drawer",
            if ks.single_key.is_some() { 1.0 } else { 0.0 },
            motion_for(reduce_motion, 0.18),
        );
        let mcp_progress = ui.animate_with(
            "zenpie-mcp-edit-drawer",
            if ks.mcp_edit.is_some() { 1.0 } else { 0.0 },
            motion_for(reduce_motion, 0.18),
        );
        let mut toast = None;
        drive_sheet(&mut ks.single_key, &mut toast, |s| {
            render_single_key_sheet(ui, &p, tx_ref, s, single_progress, allow_escape)
        });
        drive_sheet(&mut ks.mcp_edit, &mut toast, |s| {
            let ctx = match &mcp_ui_ctx {
                Some((d, l, e)) => McpEditDrawerCtx {
                    describe: d.as_ref(),
                    describe_loading: *l,
                    describe_error: e.as_deref(),
                    progress: mcp_progress,
                    allow_escape,
                },
                None => McpEditDrawerCtx {
                    describe: None,
                    describe_loading: false,
                    describe_error: None,
                    progress: mcp_progress,
                    allow_escape,
                },
            };
            render_mcp_edit_sheet(ui, &p, tx_ref, ctx, s)
        });
        if let Some((msg, is_err)) = toast {
            self.push_toast(msg, is_err);
        }
    }
}

fn drive_sheet<S>(
    slot: &mut Option<S>,
    toast: &mut Option<(String, bool)>,
    render: impl FnOnce(&mut S) -> (bool, Option<(String, bool)>),
) {
    if let Some(st) = slot.as_mut() {
        let (should_close, next_toast) = render(st);
        if next_toast.is_some() {
            *toast = next_toast;
        }
        if should_close {
            *slot = None;
        }
    }
}

fn labeled_input(
    ui: &mut Ui<'_>,
    p: &Palette,
    title: &str,
    hint: Option<&str>,
    val: &mut String,
    placeholder: &str,
) {
    field_label(ui, p, title, hint);
    ui.text_input(val).placeholder(placeholder).w_fill();
}

fn sheet_cancel_save(ui: &mut Ui<'_>, busy: bool, save_label: &str) -> (bool, bool) {
    let (mut cancel, mut save) = (false, false);
    ui.row().items_center().gap(8.0).children(|ui| {
        cancel = ui.button("取消").ghost().disabled(busy).clicked();
        save = ui.button(save_label).primary().loading(busy).clicked();
    });
    (cancel, save)
}

fn render_single_key_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    tx: Option<&UnboundedSender<Command>>,
    st: &mut SingleKeySheetState,
    progress: f32,
    allow_escape: bool,
) -> (bool, Option<(String, bool)>) {
    let mut toast = None;
    if let Some(call) = st.meta.pending.as_mut()
        && let Some(res) = call.poll(ui)
    {
        st.meta.pending = None;
        match res {
            Ok(Response::Added(msg)) => {
                st.done = Some(msg.clone());
                return (true, Some((msg, false)));
            }
            Ok(_) => return (true, Some(("密钥已保存".into(), false))),
            Err(err) => st.meta.error = Some(err),
        }
    }

    let busy = st.meta.pending.is_some();
    let (mut cancel_clicked, mut submit_clicked) = (false, false);
    let title = st.meta.title.clone();
    let is_edit = matches!(st.mode, KeySheetMode::Edit { .. });
    let info_line = match &st.mode {
        KeySheetMode::Add { plugin, pool } => format!("密钥标识：{plugin} · {pool}"),
        KeySheetMode::Edit { plugin, pool, key } => {
            format!("当前已保存密钥 {}（{} · {}）", key.masked, plugin, pool)
        }
    };
    let (lbl_ph, key_lbl, key_ph, save_lbl) = if is_edit {
        (
            "备注名称",
            "新密钥（留空保留原密钥）",
            "留空保留原密钥，填入新值将立即替换并恢复可用状态",
            "保存修改",
        )
    } else {
        (
            "例如：主力密钥 / 团队账号",
            "API 密钥 / 访问令牌",
            "粘贴 API 密钥或访问令牌（本地加密保存）",
            "保存密钥",
        )
    };

    let slide_offset = 24.0 * (1.0 - progress);
    let drawer = floating_page_drawer(ui, p, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, &title, None).clicked() {
            cancel_clicked = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(12.0)
            .children(|ui| {
                if let Some(err) = &st.meta.error {
                    sheet_error_box(ui, p, err);
                }
                if let Some(ok) = &st.done {
                    sheet_ok_box(ui, p, ok);
                }
                sheet_info_bar(ui, p, &info_line);
                labeled_input(
                    ui,
                    p,
                    "备注名称",
                    Some("便于区分多把密钥"),
                    &mut st.label,
                    lbl_ph,
                );
                field_label(ui, p, key_lbl, Some("本地加密保存，点击右侧眼睛切换可见"));
                let resp = ui
                    .text_input(&mut st.secret)
                    .password()
                    .revealable()
                    .autofocus()
                    .placeholder(key_ph)
                    .w_fill();
                submit_clicked |= resp.submitted() && !busy;

                ui.row().w_fill().gap(12.0).children(|ui| {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        field_label(ui, p, "权重", Some(">= 1"));
                        ui.text_input(&mut st.weight).w_fill();
                    });
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        field_label(ui, p, "优先级", Some("数字越小越先使用"));
                        ui.text_input(&mut st.priority).w_fill();
                    });
                });
            });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
            .justify_end()
            .children(|ui| {
                let (c, s) = sheet_cancel_save(ui, busy, save_lbl);
                cancel_clicked |= c;
                submit_clicked |= s;
            });
    });

    if drawer.outside_clicked || (allow_escape && ui.take_key(Key::Escape)) {
        cancel_clicked = true;
    }

    if submit_clicked {
        let (lbl, secret) = (st.label.trim().to_string(), st.secret.trim().to_string());
        let w = st.weight.trim().parse::<u32>().unwrap_or(1).max(1);
        let prio = st.priority.trim().parse::<u32>().unwrap_or(0);
        let req = match &st.mode {
            KeySheetMode::Add { plugin, pool } if secret.is_empty() => {
                st.meta.error = Some("请填写 API 密钥或访问令牌".into());
                None
            }
            KeySheetMode::Add { plugin, pool } => Some(Request::AddPoolKey {
                plugin: plugin.clone(),
                pool: pool.clone(),
                req: AddPoolKeyRequest {
                    label: if lbl.is_empty() {
                        "default".into()
                    } else {
                        lbl
                    },
                    secret,
                    weight: w,
                    priority: prio,
                },
            }),
            KeySheetMode::Edit { plugin, pool, key } => Some(Request::UpdatePoolKey {
                plugin: plugin.clone(),
                pool: pool.clone(),
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if lbl.is_empty() {
                        key.label.clone()
                    } else {
                        lbl
                    }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(w),
                    priority: Some(prio),
                },
            }),
        };
        if let Some(request) = req {
            toast = st
                .meta
                .dispatch(tx, request, "本地服务未连接，无法保存密钥");
        }
    }

    (cancel_clicked, toast)
}

fn next_default_env_name(rows: &[SecretRowDraft]) -> String {
    let base = "API_KEY";
    if !rows
        .iter()
        .any(|r| r.name.trim().eq_ignore_ascii_case(base))
    {
        return base.to_string();
    }
    for n in 2.. {
        let cand = format!("{base}_{n}");
        if !rows
            .iter()
            .any(|r| r.name.trim().eq_ignore_ascii_case(&cand))
        {
            return cand;
        }
    }
    unreachable!("unbounded counter always finds a unique env name")
}

fn build_mcp_prepare_payload(
    st: &McpServerEditSheetState,
    inputs: &[FieldSpec],
) -> Result<(Map<String, Value>, Vec<PreparedMcpSecret>), String> {
    let values = st.form.build_values(inputs)?;
    let is_stdio = st.server.command.is_some();
    let kind = if is_stdio { "env" } else { "header" };
    let mut secrets = Vec::with_capacity(st.secrets.len());
    for row in &st.secrets {
        let name = row.name.trim().to_string();
        if name.is_empty() {
            return Err(if is_stdio {
                "存在空白环境变量名，请填写或移除该行".into()
            } else {
                "存在空白请求头名称，请填写或移除该行".into()
            });
        }
        let secret_opt = if is_stdio {
            (!row.secret.is_empty()).then(|| row.secret.clone())
        } else {
            let trimmed = row.secret.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        };
        let has_existing_secret = row.existing_pool.is_some() && row.existing_mask.is_some();
        if secret_opt.is_none() && !has_existing_secret {
            return Err(if is_stdio {
                format!("环境变量「{name}」必须填写值或移除该行")
            } else {
                format!("请求头「{name}」必须填写密钥或移除该行")
            });
        }
        secrets.push(PreparedMcpSecret {
            kind: kind.to_string(),
            name,
            bearer: row.bearer,
            secret: secret_opt,
            existing_pool: row.existing_pool.clone(),
            has_existing_secret,
        });
    }
    Ok((values, secrets))
}

struct McpEditDrawerCtx<'a> {
    describe: Option<&'a PluginUiDescribe>,
    describe_loading: bool,
    describe_error: Option<&'a str>,
    progress: f32,
    allow_escape: bool,
}

fn render_mcp_edit_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    tx: Option<&UnboundedSender<Command>>,
    ctx: McpEditDrawerCtx<'_>,
    st: &mut McpServerEditSheetState,
) -> (bool, Option<(String, bool)>) {
    let McpEditDrawerCtx {
        describe,
        describe_loading,
        describe_error,
        progress,
        allow_escape,
    } = ctx;
    if let Some(toast) = st.meta.poll_mcp_edit(ui) {
        return (true, Some(toast));
    }

    let busy = st.meta.pending.is_some();
    let title = st.meta.title.clone();
    let is_stdio = st.server.command.is_some();
    let edit_action = describe.and_then(|d| find_action(d, ACTION_EDIT_MCP));
    let mut add_secret: Option<(String, bool)> = None;
    let mut remove_idx: Option<usize> = None;
    let mut reload_ui = false;
    let (mut save_clicked, mut delete_confirmed, mut cancel_clicked) = (false, false, false);

    let slide_offset = 24.0 * (1.0 - progress);
    let drawer = floating_page_drawer_sized(ui, p, 540.0, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, &title, None).clicked() {
            cancel_clicked = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(12.0)
            .children(|ui| {
                if let Some(err) = &st.meta.error {
                    sheet_error_box(ui, p, err);
                }

                if let Some(action) = edit_action {
                    st.form
                        .render(ui, p, "mcp-edit", &action.inputs, busy);
                } else {
                    let msg = if describe_loading {
                        "正在加载核心插件声明式表单定义…".to_string()
                    } else if let Some(err) = describe_error {
                        format!("加载插件表单定义失败：{err}")
                    } else {
                        "当前 MCPs 插件未提供 `edit_mcp_server` 表单定义，请更新插件后重试。"
                            .to_string()
                    };
                    sheet_info_bar(ui, p, &msg);
                    if !describe_loading && ui.button("重新加载").outline().clicked() {
                        reload_ui = true;
                    }
                }

                if edit_action.is_some() {
                    ui.row()
                        .w_fill()
                        .pt(4.0)
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_primary,
                                if is_stdio {
                                    "环境变量（值加密保存）"
                                } else {
                                    "请求头与访问密钥"
                                },
                            )
                            .font_weight(weight(600));
                            ui.row().gap(6.0).children(|ui| {
                                if is_stdio {
                                    if ui.button("+ 环境变量").outline().disabled(busy).clicked() {
                                        add_secret = Some((next_default_env_name(&st.secrets), false));
                                    }
                                } else {
                                    if ui.button("+ Bearer 令牌").outline().disabled(busy).clicked() {
                                        add_secret = Some(("authorization".into(), true));
                                    }
                                    if ui.button("+ 自定义请求头").outline().disabled(busy).clicked() {
                                        add_secret = Some(("x-api-key".into(), false));
                                    }
                                }
                            });
                        });

                    if st.secrets.is_empty() {
                        sheet_info_bar(
                            ui,
                            p,
                            if is_stdio {
                                "当前没有自定义环境变量。"
                            } else {
                                "当前免密钥（公开访问）。如需密钥，可点击上方添加 Bearer 令牌或自定义请求头。"
                            },
                        );
                    } else {
                        for (idx, row) in st.secrets.iter_mut().enumerate() {
                            ui.key(idx, |ui| {
                                ui.column()
                                    .w_fill()
                                    .p(12.0)
                                    .gap(8.0)
                                    .rounded(size::CARD_RADIUS)
                                    .bg(c(p.surface_container_high))
                                    .children(|ui| {
                                        ui.row().w_fill().items_center().gap(8.0).children(|ui| {
                                            ui.text_input(&mut row.name)
                                                .placeholder(if is_stdio {
                                                    "环境变量名，例如 API_KEY"
                                                } else {
                                                    "请求头名称，例如 authorization / x-api-key"
                                                })
                                                .w_fill();
                                            if !is_stdio {
                                                ui.checkbox(&mut row.bearer, "Bearer 前缀");
                                            }
                                            if ui.button("移除").danger().ghost().disabled(busy).clicked() {
                                                remove_idx = Some(idx);
                                            }
                                        });
                                        let ph = match &row.existing_mask {
                                            Some(m) => format!(
                                                "当前 {m}（留空保留原密钥，填入新值将立即替换）"
                                            ),
                                            None if is_stdio => {
                                                "填写环境变量值（本地加密保存）".into()
                                            }
                                            None => "粘贴密钥（本地加密保存）".into(),
                                        };
                                        ui.text_input(&mut row.secret)
                                            .password()
                                            .revealable()
                                            .placeholder(ph)
                                            .w_fill();
                                        if let Some(mask) = &row.existing_mask {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.text_secondary,
                                                format!("已加密保存（当前 {mask}，留空保持不变）"),
                                            );
                                        } else if row.existing_pool.is_some() {
                                            label(
                                                ui,
                                                type_scale::CAPTION,
                                                p.warn,
                                                "当前未保存有效值，请填入新值或移除该项",
                                            );
                                        }
                                    });
                            });
                        }
                    }
                }
            });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.row().items_center().gap(6.0).children(|ui| {
                    if st.confirm_delete {
                        if ui
                            .button("确认永久删除服务")
                            .danger()
                            .disabled(busy)
                            .clicked()
                        {
                            delete_confirmed = true;
                        }
                        if ui.button("取消").ghost().disabled(busy).clicked() {
                            st.confirm_delete = false;
                        }
                    } else if ui
                        .button("删除此 MCPs")
                        .danger()
                        .ghost()
                        .disabled(busy)
                        .clicked()
                    {
                        st.confirm_delete = true;
                    }
                });
                let (c, s) = sheet_cancel_save(ui, busy || edit_action.is_none(), "保存设置");
                cancel_clicked |= c;
                save_clicked |= s;
            });
    });

    if drawer.outside_clicked || (allow_escape && ui.take_key(Key::Escape)) {
        cancel_clicked = true;
    }

    if reload_ui && let Some(sender) = tx {
        let _ = sender.send(Command::LoadPluginUi(st.server.plugin_id.clone()));
    }
    if let Some((default_name, bearer)) = add_secret {
        st.secrets.push(SecretRowDraft {
            name: default_name,
            secret: String::new(),
            bearer,
            existing_pool: None,
            existing_mask: None,
        });
    }
    if let Some(idx) = remove_idx
        && idx < st.secrets.len()
    {
        st.secrets.remove(idx);
    }

    if delete_confirmed {
        let _ = st.meta.dispatch(
            tx,
            Request::McpDeleteServer {
                id: st.server.id.clone(),
            },
            "本地服务未连接，无法删除",
        );
    } else if save_clicked && let Some(action) = edit_action {
        match build_mcp_prepare_payload(st, &action.inputs) {
            Err(err) => st.meta.error = Some(err),
            Ok((values, secrets)) => {
                let req = Request::McpPrepareAndUpdate {
                    plugin_id: st.server.plugin_id.clone(),
                    server_id: st.server.id.clone(),
                    values,
                    secrets,
                };
                let _ = st.meta.dispatch(tx, req, "本地服务未连接，无法保存");
            }
        }
    }

    (cancel_clicked, None)
}

#[cfg(test)]
#[path = "mcp_sheets_tests.rs"]
mod tests;
