//! 多设备同步右侧页内浮动抽屉（仓库配置 / 离线导入导出快照 / 冲突完整对比裁决）。

use std::time::Duration;

use cpui::{Key, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{
    SyncConfigDto, SyncConflictItem, SyncConflictPolicy, SyncResolutionChoice, SyncTestRequest,
    SyncTestResult,
};
use zenpie_x::sync::{format_repo_slug, parse_repo_slug};

use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, drawer_header_bar, floating_page_drawer_sized, hairline_h, label, mono_text, scroll_column,
};
use crate::ui::motion::motion_for;

#[derive(Debug, Default)]
pub(super) struct SyncConfigFormState {
    pub(super) open: bool,
    pub(super) base: SyncConfigDto,
    pub(super) github_owner: String,
    pub(super) github_repo: String,
    pub(super) git_token: String,
    pub(super) clear_git_token: bool,
    pub(super) branch: String,
    pub(super) device_name: String,
    pub(super) auto_fetch: String,
    pub(super) auto_sync: bool,
    pub(super) conflict_policy: SyncConflictPolicy,
    pub(super) sync_key_phrase: String,
    pub(super) focus_key: bool,
    pub(super) testing: bool,
    pub(super) test_msg: Option<String>,
    pub(super) pending_test: Option<oneshot::Receiver<Result<SyncTestResult, String>>>,
    pub(super) error: Option<String>,
}

#[derive(Debug, Default)]
pub(super) struct SyncSnapshotFormState {
    pub(super) open: bool,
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
    pub(super) fn close_all(&mut self) {
        self.config.open = false;
        self.snapshot.open = false;
        self.conflict.item = None;
    }

    pub(super) fn any_open(&self) -> bool {
        self.config.open || self.snapshot.open || self.conflict.item.is_some()
    }

    pub(super) fn open_config(&mut self, _ui: &mut Ui<'_>, base: SyncConfigDto, focus_key: bool) {
        self.close_all();
        let (github_owner, github_repo) =
            if !base.github_owner.trim().is_empty() || !base.github_repo.trim().is_empty() {
                (base.github_owner.clone(), base.github_repo.clone())
            } else {
                parse_repo_slug(&base.remote_url).unwrap_or_default()
            };
        let branch = if base.branch.trim().is_empty() {
            "main".to_string()
        } else {
            base.branch.clone()
        };
        let auto_fetch = base.auto_fetch_interval_mins.to_string();
        let auto_sync = base.auto_sync;
        let conflict_policy = base.conflict_policy;
        let device_name = base.device_name.clone();
        self.config = SyncConfigFormState {
            open: true,
            base,
            github_owner,
            github_repo,
            git_token: String::new(),
            clear_git_token: false,
            branch,
            device_name,
            auto_fetch,
            auto_sync,
            conflict_policy,
            sync_key_phrase: String::new(),
            focus_key,
            testing: false,
            test_msg: None,
            pending_test: None,
            error: None,
        };
    }

    pub(super) fn open_snapshot(&mut self, _ui: &mut Ui<'_>) {
        self.close_all();
        self.snapshot = SyncSnapshotFormState {
            open: true,
            ..Default::default()
        };
    }

    pub(super) fn open_conflict(&mut self, _ui: &mut Ui<'_>, item: SyncConflictItem) {
        self.close_all();
        self.conflict.item = Some(item);
    }
}

pub(super) struct SyncDrawerCtx<'a> {
    pub(super) tx: Option<&'a UnboundedSender<Command>>,
    pub(super) reduce_motion: bool,
    pub(super) allow_escape: bool,
}

pub(super) fn render_sync_sheets(
    ui: &mut Ui<'_>,
    p: &Palette,
    sheets: &mut SyncSheetsState,
    ctx: SyncDrawerCtx<'_>,
) {
    render_sync_config_sheet(ui, p, &mut sheets.config, &ctx);
    render_sync_snapshot_sheet(ui, p, &mut sheets.snapshot, &ctx);
    render_sync_conflict_sheet(ui, p, &mut sheets.conflict, &ctx);
}

fn render_sync_config_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncConfigFormState,
    ctx: &SyncDrawerCtx<'_>,
) {
    let progress = ui.animate_with(
        "settings-sync-config-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(ctx.reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return;
    }

    // 非阻塞轮询连接测试结果
    if let Some(rx) = &mut state.pending_test {
        match rx.try_recv() {
            Ok(Ok(res)) => {
                state.pending_test = None;
                state.testing = false;
                state.error = None;
                state.test_msg = Some(res.message);
            }
            Ok(Err(err)) => {
                state.pending_test = None;
                state.testing = false;
                state.test_msg = None;
                state.error = Some(err);
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                state.pending_test = None;
                state.testing = false;
                state.error = Some("本地服务连接已关闭".into());
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                ui.request_repaint_after(Duration::from_millis(30));
            }
        }
    }

    // 支持粘贴 `owner/repo` 或 GitHub URL 自动拆成用户名 + 仓库名
    if let Some((po, pr)) = parse_repo_slug(&state.github_owner) {
        state.github_owner = po;
        state.github_repo = pr;
    } else if let Some((po, pr)) = parse_repo_slug(&state.github_repo) {
        state.github_owner = po;
        state.github_repo = pr;
    }

    let has_remote = !state.base.remote_url.trim().is_empty();
    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut test_clicked = false;
    let mut submit_cfg: Option<SyncConfigDto> = None;

    let drawer = floating_page_drawer_sized(ui, p, 540.0, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, "配置 GitHub 私有同步仓库", None).clicked() {
            close_now = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(14.0)
            .children(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            "填写你自己的 GitHub 用户名、私有仓库名和上传 Token（PAT）即可直连同步，无需安装系统 Git，网络自动跟随全局代理设置。",
                        );

                        if let Some(err) = &state.error {
                            label(ui, type_scale::SUB, p.error, err).w_fill();
                        }
                        if let Some(msg) = &state.test_msg {
                            label(ui, type_scale::SUB, p.ok, msg).w_fill();
                        }

                        ui.row().w_fill().gap(10.0).children(|ui| {
                            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, "GitHub 用户名");
                                let mut input = ui
                                    .text_input(&mut state.github_owner)
                                    .placeholder("例如 MCapricorns")
                                    .mono()
                                    .w_fill();
                                if !state.focus_key {
                                    input = input.autofocus();
                                }
                                drop(input);
                            });
                            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, "私有仓库名");
                                ui.text_input(&mut state.github_repo)
                                    .placeholder("例如 config-zenpie")
                                    .mono()
                                    .w_fill();
                            });
                        });

                        ui.column().w_fill().gap(4.0).children(|ui| {
                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .gap(8.0)
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_primary,
                                        "GitHub 上传 Token（PAT）",
                                    );
                                    if state.base.has_git_token
                                        && !state.clear_git_token
                                        && ui.button("清除已存 Token").ghost().clicked()
                                    {
                                        state.clear_git_token = true;
                                        state.git_token.clear();
                                    }
                                });
                            ui.text_input(&mut state.git_token)
                                .password()
                                .revealable()
                                .placeholder(if state.base.has_git_token && !state.clear_git_token {
                                    "已保存 Token，留空保持不变；输入新 Token 将覆盖"
                                } else {
                                    "ghp_... 或 github_pat_...（需目标私有仓库 Contents 读写权限）"
                                })
                                .mono()
                                .w_fill();
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                if state.clear_git_token {
                                    "保存后将清除本机已保存的 GitHub Token。"
                                } else if state.base.has_git_token {
                                    "当前已保存 GitHub Token（存于 .zenpie/data/sync-git.token，0600 文件，绝不上传到仓库）。"
                                } else {
                                    "Token 仅以 0600 文件保存在本机 .zenpie/data/sync-git.token，绝不会上传到同步仓库。"
                                },
                            );
                        });

                        ui.row().w_fill().gap(10.0).children(|ui| {
                            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, "分支");
                                ui.text_input(&mut state.branch)
                                    .placeholder("main")
                                    .mono()
                                    .w_fill();
                            });
                            ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                                label(ui, type_scale::SUB, p.text_primary, "本机电脑名称");
                                ui.text_input(&mut state.device_name)
                                    .placeholder("留空自动使用本机名称（如 windows-pc）")
                                    .w_fill();
                            });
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
                            ui.row().flex_wrap().gap(6.0).items_center().children(|ui| {
                                let is_latest =
                                    !matches!(state.conflict_policy, SyncConflictPolicy::Manual);
                                let latest_btn = ui.button("较新优先（自动）");
                                let latest_clicked = if is_latest {
                                    latest_btn.primary().clicked()
                                } else {
                                    latest_btn.outline().clicked()
                                };
                                if latest_clicked {
                                    state.conflict_policy = SyncConflictPolicy::LatestWins;
                                }

                                let manual_btn = ui.button("手动裁决（暂停提示）");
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

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.row().items_center().gap(6.0).children(|ui| {
                    if ui
                        .button(if state.testing {
                            "测试中…"
                        } else {
                            "测试连接"
                        })
                        .outline()
                        .disabled(state.testing)
                        .clicked()
                    {
                        test_clicked = true;
                    }
                    if has_remote && ui.button("断开同步仓库").danger().clicked() {
                        let mut next = state.base.clone();
                        next.enabled = false;
                        next.remote_url.clear();
                        next.github_owner.clear();
                        next.github_repo.clear();
                        next.sync_key_phrase = None;
                        next.generate_sync_key = false;
                        next.git_token = None;
                        next.clear_git_token = false;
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

    if drawer.outside_clicked || (ctx.allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }

    if test_clicked {
        state.error = None;
        state.test_msg = None;
        let owner = state.github_owner.trim().to_string();
        let repo = state.github_repo.trim().to_string();
        let branch = if state.branch.trim().is_empty() {
            "main".to_string()
        } else {
            state.branch.trim().to_string()
        };
        if owner.is_empty() || repo.is_empty() {
            state.error = Some("请先填写 GitHub 用户名和私有仓库名".into());
        } else if let Some(sender) = ctx.tx {
            let token_in = state.git_token.trim().to_string();
            let req = SyncTestRequest {
                github_owner: owner,
                github_repo: repo,
                remote_url: String::new(),
                branch,
                git_token: (!token_in.is_empty()).then_some(token_in),
            };
            let (reply, rx) = oneshot::channel();
            if sender
                .send(Command::SyncTestConnection {
                    request: req,
                    reply,
                })
                .is_ok()
            {
                state.testing = true;
                state.pending_test = Some(rx);
                ui.request_repaint_after(Duration::from_millis(30));
            } else {
                state.error = Some("本地服务连接已关闭".into());
            }
        } else {
            state.error = Some("本地服务连接已关闭".into());
        }
    }

    if let Some(cfg) = submit_cfg
        && let Some(sender) = ctx.tx
    {
        let _ = sender.send(Command::SyncUpdateConfig(cfg));
    }
    if close_now {
        state.open = false;
        state.error = None;
        state.test_msg = None;
        state.pending_test = None;
        state.testing = false;
    }
}

fn build_sync_config(state: &SyncConfigFormState) -> Result<SyncConfigDto, String> {
    let owner = state.github_owner.trim().to_string();
    let repo = state.github_repo.trim().to_string();
    let remote_url = if owner.is_empty() && repo.is_empty() {
        String::new()
    } else {
        format_repo_slug(&owner, &repo)
            .ok_or_else(|| "请填写有效的用户名和私有仓库名".to_string())?
    };
    let branch_raw = state.branch.trim().to_string();
    let branch = if branch_raw.is_empty() {
        "main".to_string()
    } else {
        branch_raw
    };
    let device_name = state.device_name.trim().to_string();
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
    let token_raw = state.git_token.trim().to_string();
    let git_token = (!token_raw.is_empty()).then_some(token_raw);

    let mut next = state.base.clone();
    let was_empty = next.remote_url.trim().is_empty();
    next.remote_url = remote_url.clone();
    if let Some((po, pr)) = parse_repo_slug(&remote_url) {
        next.github_owner = po;
        next.github_repo = pr;
    } else {
        next.github_owner.clear();
        next.github_repo.clear();
    }
    next.branch = branch;
    next.device_name = device_name;
    next.proxy = "inherit".into();
    next.auto_fetch_interval_mins = auto_fetch_interval_mins;
    next.auto_sync = state.auto_sync;
    next.conflict_policy = state.conflict_policy;
    next.generate_sync_key = false;
    if sync_key_phrase.is_some() {
        next.sync_secrets = true;
    }
    next.sync_key_phrase = sync_key_phrase;
    next.clear_git_token = state.clear_git_token && git_token.is_none();
    next.git_token = git_token;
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
    ctx: &SyncDrawerCtx<'_>,
) {
    let progress = ui.animate_with(
        "settings-sync-snapshot-drawer",
        if state.open { 1.0 } else { 0.0 },
        motion_for(ctx.reduce_motion, 0.18),
    );
    if !state.open || progress <= 0.0 {
        return;
    }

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

    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut export_clicked = false;
    let mut import_clicked = false;
    let mut copy_clicked = false;

    let drawer = floating_page_drawer_sized(ui, p, 620.0, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, "离线配置导入 / 导出", None).clicked() {
            close_now = true;
        }
        let has_payload = !state.payload.trim().is_empty();

        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(12.0)
            .children(|ui| {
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
                    label(ui, type_scale::SUB, p.error, err).w_fill();
                }
                if let Some(msg) = &state.status_msg {
                    label(ui, type_scale::SUB, p.ok, msg).w_fill();
                }

                ui.textarea(&mut state.payload)
                    .placeholder(
                        "点击「导出配置」生成 JSON，或粘贴来自其他电脑的配置 JSON 后点击「导入配置」…",
                    )
                    .multiline(14)
                    .mono()
                    .h(320.0)
                    .w_fill();
            });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                ui.row().items_center().gap(6.0).children(|ui| {
                    if ui
                        .button(if state.busy {
                            "处理中…"
                        } else {
                            "导出配置"
                        })
                        .outline()
                        .disabled(state.busy)
                        .clicked()
                    {
                        export_clicked = true;
                    }
                    if has_payload
                        && ui
                            .button("复制 JSON")
                            .icon(IconName::Copy)
                            .ghost()
                            .clicked()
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

    if drawer.outside_clicked || (ctx.allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }

    if copy_clicked {
        ui.copy_text(&state.payload);
        state.status_msg = Some("已复制配置内容到剪贴板".into());
    }
    if export_clicked {
        state.error = None;
        state.status_msg = None;
        if let Some(sender) = ctx.tx {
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
        } else if let Some(sender) = ctx.tx {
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
        state.open = false;
        state.pending_export = None;
        state.pending_import = None;
        state.busy = false;
    }
}

fn render_sync_conflict_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncConflictModalState,
    ctx: &SyncDrawerCtx<'_>,
) {
    let progress = ui.animate_with(
        "settings-sync-conflict-drawer",
        if state.item.is_some() { 1.0 } else { 0.0 },
        motion_for(ctx.reduce_motion, 0.18),
    );
    let Some(item) = state.item.clone() else {
        return;
    };
    if progress <= 0.0 {
        return;
    }

    let slide_offset = 24.0 * (1.0 - progress);
    let mut resolve_choice: Option<SyncResolutionChoice> = None;
    let mut close_now = false;

    let drawer = floating_page_drawer_sized(ui, p, 680.0, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, "配置冲突完整对比", None).clicked() {
            close_now = true;
        }
        ui.column()
            .w_fill()
            .px(20.0)
            .pt(14.0)
            .pb(10.0)
            .gap(4.0)
            .children(|ui| {
                mono_text(ui, p.text_primary, &item.path);
                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    format!(
                        "本机版本 {} · 远程版本 {}（已暂停自动写入，请选择保留哪一版）",
                        item.local_hash
                            .as_deref()
                            .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                        item.remote_hash
                            .as_deref()
                            .map_or("—", |h| &h[..h.floor_char_boundary(8)]),
                    ),
                );
            });
        hairline_h(ui, p);

        scroll_column(ui).px(20.0).py(14.0).children(|ui| {
            ui.row().w_fill().gap(10.0).children(|ui| {
                ui.column()
                    .w_fill()
                    .min_w(0.0)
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
                        .w_fill()
                        .selectable();
                    });

                ui.column()
                    .w_fill()
                    .min_w(0.0)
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
                        .w_fill()
                        .selectable();
                    });
            });
        });

        hairline_h(ui, p);
        ui.row()
            .w_fill()
            .px(20.0)
            .py(12.0)
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(8.0)
            .children(|ui| {
                if ui.button("暂不处理").ghost().clicked() {
                    close_now = true;
                }
                ui.row().items_center().gap(8.0).children(|ui| {
                    if ui.button("保留本机版本").outline().clicked() {
                        resolve_choice = Some(SyncResolutionChoice::KeepLocal);
                        close_now = true;
                    }
                    if ui.button("使用远程版本").primary().clicked() {
                        resolve_choice = Some(SyncResolutionChoice::AcceptRemote);
                        close_now = true;
                    }
                });
            });
    });

    if drawer.outside_clicked || (ctx.allow_escape && ui.take_key(Key::Escape)) {
        close_now = true;
    }
    if let Some(choice) = resolve_choice
        && let Some(sender) = ctx.tx
    {
        let _ = sender.send(Command::SyncResolve {
            path: item.path,
            choice,
        });
    }
    if close_now {
        state.item = None;
    }
}
