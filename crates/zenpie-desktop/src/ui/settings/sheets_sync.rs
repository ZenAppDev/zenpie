//! 多设备同步右侧表单抽屉（仓库配置 / 离线导入导出快照 / 冲突完整对比裁决弹窗）。

use std::time::Duration;

use cpui::{Scrollbar, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{SyncConfigDto, SyncConflictItem, SyncConflictPolicy, SyncResolutionChoice};

use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, hairline_h, label, mono_text};

pub(super) const SYNC_CONFIG_SHEET_KEY: &str = "settings-sync-config-sheet";
pub(super) const SYNC_SNAPSHOT_SHEET_KEY: &str = "settings-sync-snapshot-sheet";
pub(super) const SYNC_CONFLICT_SHEET_KEY: &str = "settings-sync-conflict-sheet";

#[derive(Debug, Default)]
pub(super) struct SyncConfigFormState {
    pub(super) base: SyncConfigDto,
    pub(super) remote_url: String,
    pub(super) branch: String,
    pub(super) device_name: String,
    pub(super) proxy_mode: usize,
    pub(super) proxy_custom: String,
    pub(super) auto_fetch: String,
    pub(super) auto_sync: bool,
    pub(super) conflict_policy: SyncConflictPolicy,
    pub(super) sync_key_phrase: String,
    pub(super) focus_key: bool,
    pub(super) error: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct SyncSnapshotFormState {
    pub(super) include_secrets: bool,
    pub(super) payload: String,
    pub(super) busy: bool,
    pub(super) status_msg: Option<String>,
    pub(super) error: Option<String>,
    pub(super) pending_export: Option<oneshot::Receiver<Result<String, String>>>,
    pub(super) pending_import: Option<oneshot::Receiver<Result<String, String>>>,
}

#[derive(Debug, Default)]
pub(super) struct SyncConflictModalState {
    pub(super) item: Option<SyncConflictItem>,
}

/// 聚合于同步设置页 `local_mut` 中的同步配置、快照导出导入与冲突裁决抽屉状态。
#[derive(Debug, Default)]
pub(super) struct SyncSheetsState {
    pub(super) config: SyncConfigFormState,
    pub(super) snapshot: SyncSnapshotFormState,
    pub(super) conflict: SyncConflictModalState,
}

impl SyncSheetsState {
    pub(super) fn open_config(&mut self, ui: &mut Ui<'_>, base: SyncConfigDto, focus_key: bool) {
        let (proxy_mode, proxy_custom) = match base.proxy.trim() {
            "" | "inherit" => (0, String::new()),
            "direct" => (1, String::new()),
            other => (2, other.to_string()),
        };
        let branch = if base.branch.trim().is_empty() {
            "main".to_string()
        } else {
            base.branch.clone()
        };
        let auto_fetch = base.auto_fetch_interval_mins.to_string();
        let auto_sync = base.auto_sync;
        let conflict_policy = base.conflict_policy;
        let remote_url = base.remote_url.clone();
        let device_name = base.device_name.clone();
        self.config = SyncConfigFormState {
            base,
            remote_url,
            branch,
            device_name,
            proxy_mode,
            proxy_custom,
            auto_fetch,
            auto_sync,
            conflict_policy,
            sync_key_phrase: String::new(),
            focus_key,
            error: None,
        };
        ui.open_dialog(SYNC_CONFIG_SHEET_KEY);
    }

    pub(super) fn open_snapshot(&mut self, ui: &mut Ui<'_>) {
        self.snapshot = SyncSnapshotFormState::default();
        ui.open_dialog(SYNC_SNAPSHOT_SHEET_KEY);
    }

    pub(super) fn open_conflict(&mut self, ui: &mut Ui<'_>, item: SyncConflictItem) {
        self.conflict.item = Some(item);
        ui.open_dialog(SYNC_CONFLICT_SHEET_KEY);
    }
}

pub(super) fn render_sync_sheets(
    ui: &mut Ui<'_>,
    p: &Palette,
    sheets: &mut SyncSheetsState,
    tx: Option<&UnboundedSender<Command>>,
) {
    render_sync_config_sheet(ui, p, &mut sheets.config, tx);
    render_sync_snapshot_sheet(ui, p, &mut sheets.snapshot, tx);
    render_sync_conflict_sheet(ui, p, &mut sheets.conflict, tx);
}

fn render_sync_config_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncConfigFormState,
    tx: Option<&UnboundedSender<Command>>,
) {
    let has_remote = !state.base.remote_url.trim().is_empty();
    let proxy_labels = ["跟随全局", "直连网络", "自定义代理"];

    let mut close_now = false;
    let mut submit_cfg: Option<SyncConfigDto> = None;

    ui.sheet(SYNC_CONFIG_SHEET_KEY)
        .title("配置多设备同步仓库")
        .size(520.0)
        .children(|ui| {
            ui.scroll()
                    .fill()
                    .scrollbar(Scrollbar::Never)
                    .children(|ui| {
                ui.column().w_fill().gap(14.0).p(4.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "请务必使用你自己的私有 Git 仓库进行多设备同步；本机密钥均以普通 0600 文件存于 .zenpie/data/，不依赖系统钥匙串。",
                    );

                    if let Some(err) = &state.error {
                        label(ui, type_scale::SUB, p.error, err);
                    }

                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "私有 Git 仓库地址");
                        let mut input = ui
                            .text_input(&mut state.remote_url)
                            .placeholder("git@github.com:yourname/zenpie-sync.git 或 https://...")
                            .mono()
                            .w_fill();
                        if !state.focus_key {
                            input = input.autofocus();
                        }
                        drop(input);
                    });

                    ui.row().w_fill().gap(10.0).children(|ui| {
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "分支");
                            ui.text_input(&mut state.branch)
                                .placeholder("main")
                                .mono()
                                .w_fill();
                        });
                        ui.column().w_fill().gap(4.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, "本机电脑名称");
                            ui.text_input(&mut state.device_name)
                                .placeholder("留空自动使用本机名称（如 macbook-pro）")
                                .w_fill();
                        });
                    });

                    ui.column().w_fill().gap(6.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "Git 网络代理");
                        ui.row().gap(6.0).items_center().children(|ui| {
                            for (idx, lbl) in proxy_labels.iter().enumerate() {
                                let active = state.proxy_mode == idx;
                                let btn = ui.button(*lbl).small();
                                let clicked = if active {
                                    btn.primary().clicked()
                                } else {
                                    btn.outline().clicked()
                                };
                                if clicked {
                                    state.proxy_mode = idx;
                                    state.error = None;
                                }
                            }
                        });
                        if state.proxy_mode == 2 {
                            ui.text_input(&mut state.proxy_custom)
                                .placeholder("http://127.0.0.1:7897 或 socks5://127.0.0.1:7890")
                                .mono()
                                .w_fill();
                        }
                    });

                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_primary,
                            "自动检查仓库更新周期（分钟，0 为手动，推荐 15）",
                        );
                        ui.text_input(&mut state.auto_fetch)
                            .placeholder("0 表示手动检查，如 15")
                            .w_fill();
                    });

                    ui.checkbox(
                        &mut state.auto_sync,
                        "到达周期时自动执行双向同步（关闭时仅只读检查）",
                    );

                    ui.column().w_fill().gap(6.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, "并发冲突处理策略");
                        ui.row().gap(6.0).items_center().children(|ui| {
                            let is_latest =
                                !matches!(state.conflict_policy, SyncConflictPolicy::Manual);
                            let latest_btn = ui.button("较新优先（自动）").small();
                            let latest_clicked = if is_latest {
                                latest_btn.primary().clicked()
                            } else {
                                latest_btn.outline().clicked()
                            };
                            if latest_clicked {
                                state.conflict_policy = SyncConflictPolicy::LatestWins;
                            }

                            let manual_btn = ui.button("手动裁决（暂停提示）").small();
                            let manual_clicked = if !is_latest {
                                manual_btn.primary().clicked()
                            } else {
                                manual_btn.outline().clicked()
                            };
                            if manual_clicked {
                                state.conflict_policy = SyncConflictPolicy::Manual;
                            }
                        });
                    });

                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_primary,
                            "填写同步恢复口令（选填，开启加密同步密钥时使用）",
                        );
                        let mut key_input = ui
                            .text_input(&mut state.sync_key_phrase)
                            .password()
                            .revealable()
                            .placeholder("选填：在新电脑上填写其他电脑生成的同步恢复口令")
                            .w_fill();
                        if state.focus_key {
                            key_input = key_input.autofocus();
                        }
                        drop(key_input);
                        label(
                            ui,
                            type_scale::CAPTION,
                            p.text_secondary,
                            if let Some(fp) = &state.base.sync_key_fingerprint {
                                format!("当前已绑定同步恢复口令（指纹 {fp} · 存于 .zenpie/data/sync.key），留空则保持不变。")
                            } else {
                                "口令保存在本机 .zenpie/data/sync.key（0600 文件）中，不会上传到 Git 仓库；同步仓库必须设为私有。".into()
                            },
                        );
                    });
                });
            });

            ui.row()
                .w_fill()
                .pt(8.0)
                .items_center()
                .justify_between()
                .gap(8.0)
                .children(|ui| {
                    ui.row().children(|ui| {
                        if has_remote && ui.button("断开同步仓库").danger().small().clicked() {
                            let mut next = state.base.clone();
                            next.enabled = false;
                            next.remote_url.clear();
                            next.sync_key_phrase = None;
                            next.generate_sync_key = false;
                            submit_cfg = Some(next);
                            close_now = true;
                        }
                    });

                    ui.row().items_center().gap(8.0).children(|ui| {
                        if ui.button("取消").ghost().clicked() {
                            close_now = true;
                        }
                        if ui.button("保存配置").primary().clicked() {
                            match build_sync_config(state) {
                                Ok(next) => {
                                    submit_cfg = Some(next);
                                    close_now = true;
                                }
                                Err(err) => {
                                    state.error = Some(err);
                                }
                            }
                        }
                    });
                });
        });

    if let Some(cfg) = submit_cfg
        && let Some(sender) = tx
    {
        let _ = sender.send(Command::SyncUpdateConfig(cfg));
    }
    if close_now {
        ui.close_dialog(SYNC_CONFIG_SHEET_KEY);
    }
    if ui.dialog_dismissed(SYNC_CONFIG_SHEET_KEY) {
        state.error = None;
    }
}

fn build_sync_config(state: &SyncConfigFormState) -> Result<SyncConfigDto, String> {
    let remote_url = state.remote_url.trim().to_string();
    let branch_raw = state.branch.trim().to_string();
    let branch = if branch_raw.is_empty() {
        "main".to_string()
    } else {
        branch_raw
    };
    let device_name = state.device_name.trim().to_string();
    let proxy = match state.proxy_mode {
        0 => "inherit".to_string(),
        1 => "direct".to_string(),
        _ => {
            let custom = state.proxy_custom.trim().to_string();
            if custom.is_empty() {
                return Err("选择自定义代理时请填写代理地址，或切回「跟随全局」".into());
            }
            custom
        }
    };
    let auto_fetch_raw = state.auto_fetch.trim();
    let auto_fetch_interval_mins = if auto_fetch_raw.is_empty() {
        0
    } else {
        auto_fetch_raw
            .parse::<u32>()
            .map_err(|_| "自动检查频率需要填写非负整数（分钟）".to_string())?
    };
    let phrase_raw = state.sync_key_phrase.trim().to_string();
    let sync_key_phrase = (!phrase_raw.is_empty()).then_some(phrase_raw);

    let mut next = state.base.clone();
    let was_empty = next.remote_url.trim().is_empty();
    next.remote_url = remote_url.clone();
    next.branch = branch;
    next.device_name = device_name;
    next.proxy = proxy;
    next.auto_fetch_interval_mins = auto_fetch_interval_mins;
    next.auto_sync = state.auto_sync;
    next.conflict_policy = state.conflict_policy;
    next.generate_sync_key = false;
    if sync_key_phrase.is_some() {
        next.sync_secrets = true;
    }
    next.sync_key_phrase = sync_key_phrase;
    if remote_url.is_empty() {
        next.enabled = false;
    } else if was_empty {
        next.enabled = true;
    }
    Ok(next)
}

fn render_sync_snapshot_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncSnapshotFormState,
    tx: Option<&UnboundedSender<Command>>,
) {
    // 非阻塞轮询异步 oneshot 响应（仅在导出/导入执行中请求短暂重绘，空闲零开销）。
    if let Some(rx) = &mut state.pending_export {
        match rx.try_recv() {
            Ok(Ok(json)) => {
                state.pending_export = None;
                state.busy = false;
                state.payload = json;
                state.error = None;
                state.status_msg = Some("已导出当前配置，可复制到另一台电脑导入".into());
            }
            Ok(Err(err)) => {
                state.pending_export = None;
                state.busy = false;
                state.error = Some(err);
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                state.pending_export = None;
                state.busy = false;
                state.error = Some("本地服务连接已关闭".into());
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                ui.request_repaint_after(Duration::from_millis(30));
            }
        }
    }
    if let Some(rx) = &mut state.pending_import {
        match rx.try_recv() {
            Ok(Ok(msg)) => {
                state.pending_import = None;
                state.busy = false;
                state.error = None;
                state.status_msg = Some(msg);
            }
            Ok(Err(err)) => {
                state.pending_import = None;
                state.busy = false;
                state.error = Some(err);
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                state.pending_import = None;
                state.busy = false;
                state.error = Some("本地服务连接已关闭".into());
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                ui.request_repaint_after(Duration::from_millis(30));
            }
        }
    }

    let mut close_now = false;
    let mut export_clicked = false;
    let mut import_clicked = false;
    let mut copy_clicked = false;

    ui.sheet(SYNC_SNAPSHOT_SHEET_KEY)
        .title("离线配置导入 / 导出")
        .size(620.0)
        .children(|ui| {
            let has_payload = !state.payload.trim().is_empty();

            ui.column().fill().gap(12.0).p(4.0).children(|ui| {
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "适用于离线电脑间的配置迁移，导入时会自动使用本机密钥重新加密保存。",
                );

                ui.checkbox(
                    &mut state.include_secrets,
                    "导出时包含密钥明文（高敏感，请仅通过离线加密方式传输）",
                );

                if let Some(err) = &state.error {
                    label(ui, type_scale::SUB, p.error, err);
                }
                if let Some(msg) = &state.status_msg {
                    label(ui, type_scale::SUB, p.ok, msg);
                }

                ui.textarea(&mut state.payload)
                    .placeholder(
                        "点击「导出配置」生成 JSON，或粘贴来自其他电脑的配置 JSON 后点击「导入配置」…",
                    )
                    .multiline(14)
                    .mono()
                    .h(320.0)
                    .w_fill();

                ui.row()
                    .w_fill()
                    .pt(4.0)
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        ui.row().items_center().gap(6.0).children(|ui| {
                            if ui
                                .button(if state.busy { "处理中…" } else { "导出配置" })
                                .outline()
                                .disabled(state.busy)
                                .clicked()
                            {
                                export_clicked = true;
                            }
                            if has_payload
                                && ui.button("复制 JSON").icon(IconName::Copy).ghost().clicked()
                            {
                                copy_clicked = true;
                            }
                        });

                        ui.row().items_center().gap(8.0).children(|ui| {
                            if ui.button("关闭").ghost().clicked() {
                                close_now = true;
                            }
                            if ui
                                .button("导入配置")
                                .primary()
                                .disabled(state.busy || !has_payload)
                                .clicked()
                            {
                                import_clicked = true;
                            }
                        });
                    });
            });
        });

    if copy_clicked {
        ui.copy_text(&state.payload);
        state.status_msg = Some("已复制配置内容到剪贴板".into());
    }
    if export_clicked {
        state.error = None;
        state.status_msg = None;
        if let Some(sender) = tx {
            let (reply, rx) = oneshot::channel();
            if sender
                .send(Command::SyncExportSnapshot {
                    include_secrets: state.include_secrets,
                    reply,
                })
                .is_ok()
            {
                state.busy = true;
                state.pending_export = Some(rx);
                ui.request_repaint_after(Duration::from_millis(30));
            } else {
                state.error = Some("本地服务连接已关闭".into());
            }
        } else {
            state.error = Some("本地服务连接已关闭".into());
        }
    }
    if import_clicked {
        let json = state.payload.trim().to_string();
        if json.is_empty() {
            state.error = Some("请先粘贴配置 JSON 再执行导入".into());
        } else if let Some(sender) = tx {
            state.error = None;
            state.status_msg = None;
            let (reply, rx) = oneshot::channel();
            if sender
                .send(Command::SyncImportSnapshot { json, reply })
                .is_ok()
            {
                state.busy = true;
                state.pending_import = Some(rx);
                ui.request_repaint_after(Duration::from_millis(30));
            } else {
                state.error = Some("本地服务连接已关闭".into());
            }
        } else {
            state.error = Some("本地服务连接已关闭".into());
        }
    }
    if close_now {
        ui.close_dialog(SYNC_SNAPSHOT_SHEET_KEY);
    }
    if ui.dialog_dismissed(SYNC_SNAPSHOT_SHEET_KEY) {
        state.pending_export = None;
        state.pending_import = None;
        state.busy = false;
    }
}

fn render_sync_conflict_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncConflictModalState,
    tx: Option<&UnboundedSender<Command>>,
) {
    let Some(item) = state.item.clone() else {
        return;
    };
    let mut resolve_choice: Option<SyncResolutionChoice> = None;
    let mut close_now = false;

    ui.sheet(SYNC_CONFLICT_SHEET_KEY)
        .title("配置冲突完整对比")
        .size(680.0)
        .children(|ui| {
            ui.column().fill().gap(12.0).p(4.0).children(|ui| {
                mono_text(ui, p.text_primary, &item.path);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!(
                        "本机版本 {} · 远程版本 {}（已暂停自动写入，请选择保留哪一版）",
                        item.local_hash
                            .as_deref()
                            .map_or("—", |h| &h[..h.len().min(8)]),
                        item.remote_hash
                            .as_deref()
                            .map_or("—", |h| &h[..h.len().min(8)]),
                    ),
                );
                hairline_h(ui, p);

                ui.scroll()
                    .fill()
                    .scrollbar(Scrollbar::Never)
                    .children(|ui| {
                        ui.row().w_fill().gap(10.0).children(|ui| {
                            ui.column()
                                .w_fill()
                                .p(10.0)
                                .gap(6.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(c(p.surface_container_high))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, "本机版本内容");
                                    mono_text(
                                        ui,
                                        p.text_primary,
                                        if item.local_preview.trim().is_empty() {
                                            "（本机版本已删除或为空）"
                                        } else {
                                            item.local_preview.as_str()
                                        },
                                    )
                                    .selectable();
                                });

                            ui.column()
                                .w_fill()
                                .p(10.0)
                                .gap(6.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(c(p.surface_container_high))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, "远程版本内容");
                                    mono_text(
                                        ui,
                                        p.text_primary,
                                        if item.remote_preview.trim().is_empty() {
                                            "（远程版本已删除或为空）"
                                        } else {
                                            item.remote_preview.as_str()
                                        },
                                    )
                                    .selectable();
                                });
                        });
                    });

                hairline_h(ui, p);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .children(|ui| {
                        if ui.button("暂不处理").ghost().small().clicked() {
                            close_now = true;
                        }
                        ui.row().items_center().gap(8.0).children(|ui| {
                            if ui.button("保留本机版本").outline().small().clicked() {
                                resolve_choice = Some(SyncResolutionChoice::KeepLocal);
                                close_now = true;
                            }
                            if ui.button("使用远程版本").primary().small().clicked() {
                                resolve_choice = Some(SyncResolutionChoice::AcceptRemote);
                                close_now = true;
                            }
                        });
                    });
            });
        });

    if let Some(choice) = resolve_choice
        && let Some(sender) = tx
    {
        let _ = sender.send(Command::SyncResolve {
            path: item.path,
            choice,
        });
    }
    if close_now {
        ui.close_dialog(SYNC_CONFLICT_SHEET_KEY);
        state.item = None;
    }
    if ui.dialog_dismissed(SYNC_CONFLICT_SHEET_KEY) {
        state.item = None;
    }
}
