//! Shared CPUI right-edge modal sheets for single-key add/edit and remote MCP server editing
//! (`ui/matrix*`, `ui/plugins*`, `ui/usage*`).

use cpui::Ui;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPoolKeyRequest, McpAuthHeaderInput, McpEnvInput, McpServerInfo, PoolKeyStatus,
    UpdateMcpServerRequest, UpdatePoolKeyRequest,
};

use super::{PendingHubCall, field_label, sheet_error_box, sheet_info_bar, sheet_ok_box};
use crate::hub::{Request, Response};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, label, scroll_column, weight};

const SINGLE_KEY_SHEET_KEY: &str = "zenpie-single-key-sheet";
const MCP_EDIT_SHEET_KEY: &str = "zenpie-mcp-edit-sheet";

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
    opened: bool,
    pending: Option<PendingHubCall>,
    error: Option<String>,
}

impl SheetMeta {
    fn new(title: String) -> Self {
        Self {
            title,
            opened: false,
            pending: None,
            error: None,
        }
    }

    fn open_once(&mut self, ui: &mut Ui<'_>, key: &'static str) {
        if !self.opened {
            ui.open_dialog(key);
            self.opened = true;
        }
    }

    fn poll_simple(&mut self, ui: &mut Ui<'_>, ok_msg: &'static str) -> Option<(String, bool)> {
        let res = self.pending.as_mut()?.poll(ui)?;
        self.pending = None;
        match res {
            Ok(_) => Some((ok_msg.into(), false)),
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

#[derive(Debug)]
struct SingleKeySheetState {
    meta: SheetMeta,
    mode: KeySheetMode,
    label: String,
    secret: String,
    weight: String,
    priority: String,
    done: Option<String>,
}

#[derive(Debug)]
struct HeaderRowDraft {
    name: String,
    secret: String,
    bearer: bool,
    existing_pool: Option<String>,
    existing_mask: Option<String>,
}

#[derive(Debug)]
struct McpServerEditSheetState {
    meta: SheetMeta,
    server: McpServerInfo,
    label: String,
    url: String,
    command: String,
    args: String,
    headers: Vec<HeaderRowDraft>,
    confirm_delete: bool,
}

/// Window-scoped holder for shared single-key and MCP server CPUI sheets.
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

    pub(in crate::ui) fn open_mcp_edit(&mut self, server: McpServerInfo) {
        let headers = if server.command.is_some() {
            server
                .env
                .iter()
                .map(|item| HeaderRowDraft {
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
                .map(|h| HeaderRowDraft {
                    name: h.name.clone(),
                    secret: String::new(),
                    bearer: h.bearer,
                    existing_pool: Some(h.pool.clone()),
                    existing_mask: h.keys.first().map(|k| k.masked.clone()),
                })
                .collect()
        };
        self.mcp_edit = Some(McpServerEditSheetState {
            meta: SheetMeta::new(format!("编辑 MCP 服务 · {}", server.label)),
            label: server.label.clone(),
            url: server.url.clone(),
            command: server.command.clone().unwrap_or_default(),
            args: server.args.join("\n"),
            server,
            headers,
            confirm_delete: false,
        });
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

    /// Open remote MCP server edit sheet on the active workspace.
    pub fn open_mcp_server_editor(&mut self, server: McpServerInfo) {
        self.models_ui.key_sheets.open_mcp_edit(server);
    }

    /// Render any active single-key or MCP server sheet overlay.
    pub fn render_key_sheets_overlay(&mut self, ui: &mut Ui<'_>) {
        let p = *self.palette();
        let tx = self.live.as_ref().map(|l| l.tx.clone());
        let tx_ref = tx.as_ref();
        let ks = &mut self.models_ui.key_sheets;
        let mut toast = None;
        drive_sheet(
            ui,
            &mut ks.single_key,
            SINGLE_KEY_SHEET_KEY,
            &mut toast,
            |u, s| render_single_key_sheet(u, &p, tx_ref, s),
        );
        drive_sheet(
            ui,
            &mut ks.mcp_edit,
            MCP_EDIT_SHEET_KEY,
            &mut toast,
            |u, s| render_mcp_edit_sheet(u, &p, tx_ref, s),
        );
        if let Some((msg, is_err)) = toast {
            self.push_toast(msg, is_err);
        }
    }
}

fn drive_sheet<S>(
    ui: &mut Ui<'_>,
    slot: &mut Option<S>,
    key: &'static str,
    toast: &mut Option<(String, bool)>,
    render: impl FnOnce(&mut Ui<'_>, &mut S) -> (bool, Option<(String, bool)>),
) {
    if let Some(st) = slot.as_mut() {
        let (should_close, next_toast) = render(ui, st);
        if next_toast.is_some() {
            *toast = next_toast;
        }
        if should_close {
            ui.close_dialog(key);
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

fn sheet_footer_end(ui: &mut Ui<'_>, busy: bool, save_label: &str) -> (bool, bool) {
    let mut out = (false, false);
    ui.row().w_fill().pt(8.0).justify_end().children(|ui| {
        out = sheet_cancel_save(ui, busy, save_label);
    });
    out
}

fn render_single_key_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    tx: Option<&UnboundedSender<Command>>,
    st: &mut SingleKeySheetState,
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
    st.meta.open_once(ui, SINGLE_KEY_SHEET_KEY);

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

    ui.sheet(SINGLE_KEY_SHEET_KEY)
        .title(title)
        .size(480.0)
        .children(|ui| {
            scroll_column(ui).gap(12.0).children(|ui| {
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

                let (c, s) = sheet_footer_end(ui, busy, save_lbl);
                cancel_clicked |= c;
                submit_clicked |= s;
            });
        });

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

    (
        cancel_clicked || ui.dialog_dismissed(SINGLE_KEY_SHEET_KEY),
        toast,
    )
}

fn render_mcp_edit_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    tx: Option<&UnboundedSender<Command>>,
    st: &mut McpServerEditSheetState,
) -> (bool, Option<(String, bool)>) {
    if let Some(toast) = st.meta.poll_simple(ui, "MCP 服务设置已更新") {
        return (true, Some(toast));
    }
    st.meta.open_once(ui, MCP_EDIT_SHEET_KEY);

    let busy = st.meta.pending.is_some();
    let title = st.meta.title.clone();
    let server_id = st.server.id.clone();
    let is_stdio = st.server.command.is_some();
    let mut add_header: Option<(&'static str, bool)> = None;
    let mut remove_idx: Option<usize> = None;
    let (mut save_clicked, mut delete_confirmed, mut cancel_clicked) = (false, false, false);

    ui.sheet(MCP_EDIT_SHEET_KEY)
        .title(title)
        .size(540.0)
        .children(|ui| {
            scroll_column(ui).gap(12.0).children(|ui| {
                if let Some(err) = &st.meta.error {
                    sheet_error_box(ui, p, err);
                }
                labeled_input(ui, p, "服务名称", Some(&server_id), &mut st.label, "服务展示名称");
                if is_stdio {
                    labeled_input(
                        ui,
                        p,
                        "stdio 启动命令",
                        Some("直接运行命令，不经过 shell"),
                        &mut st.command,
                        "uvx / npx / 可执行文件路径",
                    );
                    field_label(ui, p, "启动参数", Some("每行一个参数，参数内的空格会保留"));
                    ui.textarea(&mut st.args).multiline(4).mono();
                } else {
                    labeled_input(
                        ui,
                        p,
                        "远程服务地址 (URL)",
                        Some("公网 HTTPS，或 127.0.0.1 / ::1 的明文 HTTP"),
                        &mut st.url,
                        "https://mcp.example.com/mcp 或 http://127.0.0.1:17321/mcp",
                    );
                }

                ui.row().w_fill().pt(4.0).items_center().justify_between().gap(8.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        if is_stdio { "环境变量（值加密保存）" } else { "请求头与访问密钥" },
                    )
                    .font_weight(weight(600));
                    ui.row().gap(6.0).children(|ui| {
                        if is_stdio {
                            if ui.button("+ 环境变量").outline().small().disabled(busy).clicked() {
                                add_header = Some(("API_KEY", false));
                            }
                        } else {
                            if ui.button("+ Bearer 令牌").outline().small().disabled(busy).clicked() {
                                add_header = Some(("authorization", true));
                            }
                            if ui.button("+ 自定义请求头").outline().small().disabled(busy).clicked() {
                                add_header = Some(("x-api-key", false));
                            }
                        }
                    });
                });

                if st.headers.is_empty() {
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
                    for (idx, row) in st.headers.iter_mut().enumerate() {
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
                                            .placeholder(if is_stdio { "环境变量名，例如 API_KEY" } else { "请求头名称，例如 authorization / x-api-key" })
                                            .w_fill();
                                        if !is_stdio {
                                            ui.checkbox(&mut row.bearer, "Bearer 前缀");
                                        }
                                        if ui.button("移除").danger().ghost().small().disabled(busy).clicked() {
                                            remove_idx = Some(idx);
                                        }
                                    });
                                    let ph = match &row.existing_mask {
                                        Some(m) => format!("当前 {m}（留空保留原密钥，填入新值将立即替换）"),
                                        None => if is_stdio {
                                            "填写环境变量值（本地加密保存）".into()
                                        } else {
                                            "粘贴密钥（本地加密保存）".into()
                                        },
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
                                    }
                                });
                        });
                    }
                }

                ui.row().w_fill().pt(8.0).items_center().justify_between().gap(8.0).children(|ui| {
                    ui.row().items_center().gap(6.0).children(|ui| {
                        if st.confirm_delete {
                            if ui.button("确认永久删除服务").danger().small().disabled(busy).clicked() {
                                delete_confirmed = true;
                            }
                            if ui.button("取消").ghost().small().disabled(busy).clicked() {
                                st.confirm_delete = false;
                            }
                        } else if ui.button("删除此 MCP 服务").danger().ghost().small().disabled(busy).clicked() {
                            st.confirm_delete = true;
                        }
                    });
                    let (c, s) = sheet_cancel_save(ui, busy, "保存设置");
                    cancel_clicked |= c;
                    save_clicked |= s;
                });
            });
        });

    if let Some((default_name, bearer)) = add_header {
        st.headers.push(HeaderRowDraft {
            name: default_name.into(),
            secret: String::new(),
            bearer,
            existing_pool: None,
            existing_mask: None,
        });
    }
    if let Some(idx) = remove_idx
        && idx < st.headers.len()
    {
        st.headers.remove(idx);
    }

    if delete_confirmed {
        let _ = st.meta.dispatch(
            tx,
            Request::McpDeleteServer {
                id: st.server.id.clone(),
            },
            "本地服务未连接，无法删除",
        );
    } else if save_clicked {
        let lbl = st.label.trim().to_string();
        let endpoint = if is_stdio {
            st.command.trim()
        } else {
            st.url.trim()
        };
        if lbl.is_empty() || endpoint.is_empty() {
            st.meta.error = Some(if is_stdio {
                "服务名称与启动命令均不能为空".into()
            } else {
                "服务名称与接口地址均不能为空".into()
            });
        } else if is_stdio {
            let parsed: Result<Vec<McpEnvInput>, String> = st
                .headers
                .iter()
                .map(|row| {
                    let name = row.name.trim().to_string();
                    if name.is_empty() {
                        return Err("存在空白环境变量名，请填写或移除该行".into());
                    }
                    if row.secret.is_empty() && row.existing_pool.is_none() {
                        return Err(format!("新增环境变量「{name}」时必须填写值"));
                    }
                    Ok(McpEnvInput {
                        label: Some(name.clone()),
                        name,
                        pool: row.existing_pool.clone(),
                        secret: (!row.secret.is_empty()).then(|| row.secret.clone()),
                    })
                })
                .collect();
            match parsed {
                Err(err) => st.meta.error = Some(err),
                Ok(env) => {
                    let args = st
                        .args
                        .lines()
                        .filter(|line| !line.is_empty())
                        .map(str::to_string)
                        .collect();
                    let req = Request::McpUpdateServer {
                        id: st.server.id.clone(),
                        req: UpdateMcpServerRequest {
                            plugin_id: Some(st.server.plugin_id.clone()),
                            label: Some(lbl),
                            command: Some(st.command.trim().to_string()),
                            args: Some(args),
                            env: Some(env),
                            ..UpdateMcpServerRequest::default()
                        },
                    };
                    let _ = st.meta.dispatch(tx, req, "本地服务未连接，无法保存");
                }
            }
        } else {
            let parsed: Result<Vec<McpAuthHeaderInput>, String> = st
                .headers
                .iter()
                .map(|row| {
                    let (name, secret) =
                        (row.name.trim().to_string(), row.secret.trim().to_string());
                    if name.is_empty() {
                        return Err("存在空白请求头名称，请填写或移除该行".into());
                    }
                    if secret.is_empty() && row.existing_pool.is_none() {
                        return Err(format!("新增请求头「{name}」时必须填写密钥"));
                    }
                    Ok(McpAuthHeaderInput {
                        label: Some(name.clone()),
                        name,
                        bearer: row.bearer,
                        pool: row.existing_pool.clone(),
                        secret: (!secret.is_empty()).then_some(secret),
                    })
                })
                .collect();
            match parsed {
                Err(err) => st.meta.error = Some(err),
                Ok(auth_headers) => {
                    let req = Request::McpUpdateServer {
                        id: st.server.id.clone(),
                        req: UpdateMcpServerRequest {
                            plugin_id: Some(st.server.plugin_id.clone()),
                            label: Some(lbl),
                            url: Some(st.url.trim().to_string()),
                            auth_headers: Some(auth_headers),
                            ..UpdateMcpServerRequest::default()
                        },
                    };
                    let _ = st.meta.dispatch(tx, req, "本地服务未连接，无法保存");
                }
            }
        }
    }

    let dismissed = cancel_clicked || ui.dialog_dismissed(MCP_EDIT_SHEET_KEY);
    (dismissed, None)
}
