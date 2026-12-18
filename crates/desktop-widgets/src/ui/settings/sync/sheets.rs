use super::conflicts::render_sync_conflict_sheet;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::{
    drawer_header_bar, floating_page_drawer_sized, hairline_h, label, scroll_column,
    segmented_control,
};
use crate::ui::motion::motion_for;
use cpui::{Key, Ui};
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{
    SyncBackendUiHints, SyncConfigDto, SyncConflictItem, SyncConflictPolicy, SyncTestRequest,
    SyncTestResult,
};
use zenpie_x::sync::{format_repo_slug, parse_repo_slug};

#[derive(Debug, Default)]
pub struct SyncConfigFormState {
    pub open: bool,
    pub base: SyncConfigDto,
    pub target: String,
    pub owner: String,
    pub repo: String,
    pub token: String,
    pub clear_token: bool,
    pub branch: String,
    pub device_name: String,
    pub auto_fetch: String,
    pub auto_sync: bool,
    pub conflict_policy: SyncConflictPolicy,
    pub sync_key_phrase: String,
    pub focus_key: bool,
    pub testing: bool,
    pub test_msg: Option<String>,
    pub pending_test: Option<oneshot::Receiver<Result<SyncTestResult, String>>>,
    pub error: Option<String>,
}

#[derive(Debug, Default)]
pub struct SyncSnapshotFormState {
    pub open: bool,
    pub include_secrets: bool,
    pub payload: String,
    pub busy: bool,
    pub status_msg: Option<String>,
    pub error: Option<String>,
    pub pending_export: Option<oneshot::Receiver<Result<String, String>>>,
    pub pending_import: Option<oneshot::Receiver<Result<String, String>>>,
}

#[derive(Debug, Default)]
pub struct SyncConflictModalState {
    pub item: Option<SyncConflictItem>,
}

#[derive(Debug, Default)]
pub struct SyncSheetsState {
    pub config: SyncConfigFormState,
    pub snapshot: SyncSnapshotFormState,
    pub conflict: SyncConflictModalState,
}

impl SyncSheetsState {
    pub fn close_all(&mut self) {
        self.config.open = false;
        self.snapshot.open = false;
        self.conflict.item = None;
    }

    pub fn open_config(
        &mut self,
        _ui: &mut Ui<'_>,
        base: SyncConfigDto,
        focus_key: bool,
        single_target: bool,
    ) {
        self.close_all();
        let bound = if base.remote_url.trim().is_empty() {
            format_repo_slug(&base.github_owner, &base.github_repo).unwrap_or_default()
        } else {
            base.remote_url.clone()
        };
        let (target, owner, repo) = if single_target {
            (bound, String::new(), String::new())
        } else {
            let (owner, repo) = parse_repo_slug(&bound).unwrap_or((bound, String::new()));
            (String::new(), owner, repo)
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
            target,
            owner,
            repo,
            token: String::new(),
            clear_token: false,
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

    pub fn open_snapshot(&mut self, _ui: &mut Ui<'_>) {
        self.close_all();
        self.snapshot = SyncSnapshotFormState {
            open: true,
            ..Default::default()
        };
    }

    pub fn open_conflict(&mut self, _ui: &mut Ui<'_>, item: SyncConflictItem) {
        self.close_all();
        self.conflict.item = Some(item);
    }
}

pub struct SyncDrawerCtx<'a> {
    pub tx: Option<&'a UnboundedSender<Command>>,
    pub reduce_motion: bool,
    pub allow_escape: bool,
    pub backend_ui: Option<&'a SyncBackendUiHints>,
}

pub fn render_sync_sheets(
    ui: &mut Ui<'_>,
    p: &Palette,
    sheets: &mut SyncSheetsState,
    ctx: SyncDrawerCtx<'_>,
) {
    render_sync_config_sheet(ui, p, &mut sheets.config, &ctx);
    render_sync_snapshot_sheet(ui, p, &mut sheets.snapshot, &ctx);
    render_sync_conflict_sheet(ui, p, &mut sheets.conflict, &ctx);
}

pub fn render_sync_config_sheet(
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
            Err(oneshot::error::TryRecvError::Empty) => {}
        }
    }

    let hints = ctx.backend_ui;
    let single_target = hints.is_some_and(|h| !h.supports_owner_repo);
    let dialog_title = hints
        .and_then(|h| h.dialog_title.as_deref())
        .unwrap_or("配置远程同步仓库");
    let dialog_desc = hints
        .and_then(|h| h.dialog_description.as_deref())
        .unwrap_or("填好仓库和访问令牌就能同步，不用在本机装 Git。");
    let target_label = hints
        .and_then(|h| h.target_label.as_deref())
        .unwrap_or("私有同步仓库");
    let target_ph = hints
        .and_then(|h| h.target_placeholder.as_deref())
        .unwrap_or("直接粘贴 owner/repo 或 github.com/owner/repo");
    let owner_label = hints
        .and_then(|h| h.owner_label.as_deref())
        .unwrap_or("账号或组织名");
    let owner_ph = hints
        .and_then(|h| h.owner_placeholder.as_deref())
        .unwrap_or("例如 your-name");
    let repo_label = hints
        .and_then(|h| h.repo_label.as_deref())
        .unwrap_or("私有仓库名");
    let repo_ph = hints
        .and_then(|h| h.repo_placeholder.as_deref())
        .unwrap_or("例如 zenpie-sync");
    let token_label = hints
        .and_then(|h| h.token_label.as_deref())
        .unwrap_or("访问令牌（Token）");
    let token_ph = hints
        .and_then(|h| h.token_placeholder.as_deref())
        .unwrap_or("填有私有仓库读写权限的访问令牌");

    let has_remote = !state.base.remote_url.trim().is_empty();
    let slide_offset = 24.0 * (1.0 - progress);
    let mut close_now = false;
    let mut test_clicked = false;
    let mut submit_cfg: Option<SyncConfigDto> = None;

    let drawer = floating_page_drawer_sized(ui, p, 540.0, slide_offset, progress, |ui| {
        if drawer_header_bar(ui, p, dialog_title, None).clicked() {
            close_now = true;
        }
        scroll_column(ui)
            .px(20.0)
            .py(16.0)
            .gap(14.0)
            .children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, dialog_desc).w_fill();

                if let Some(err) = &state.error {
                    label(ui, type_scale::SUB, p.error, err).w_fill();
                }
                if let Some(msg) = &state.test_msg {
                    label(ui, type_scale::SUB, p.ok, msg).w_fill();
                }

                if single_target {
                    ui.column().w_fill().gap(4.0).children(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, target_label);
                        let mut input = ui
                            .text_input(&mut state.target)
                            .placeholder(target_ph)
                            .mono()
                            .w_fill();
                        if !state.focus_key {
                            input = input.autofocus();
                        }
                        drop(input);
                        let typed = !state.target.trim().is_empty();
                        let (hint_tone, hint_text) = match form_owner_repo(state) {
                            Some((owner, repo)) => (p.ok, format!("已识别：{owner}/{repo}")),
                            None if typed => {
                                (p.error, "认不出这个地址，请检查后重新粘贴".to_string())
                            }
                            None => (
                                p.text_secondary,
                                "owner/repo、github.com/owner/repo 或完整链接都行，粘进来自动识别"
                                    .to_string(),
                            ),
                        };
                        label(ui, type_scale::CAPTION, hint_tone, hint_text).w_fill();
                    });
                } else {
                    ui.row().w_fill().gap(10.0).children(|ui| {
                        ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, owner_label);
                            let mut input = ui
                                .text_input(&mut state.owner)
                                .placeholder(owner_ph)
                                .mono()
                                .w_fill();
                            if !state.focus_key {
                                input = input.autofocus();
                            }
                            drop(input);
                        });
                        ui.column().w_fill().min_w(0.0).gap(4.0).children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, repo_label);
                            ui.text_input(&mut state.repo)
                                .placeholder(repo_ph)
                                .mono()
                                .w_fill();
                        });
                    });
                }

                ui.column().w_fill().gap(4.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .gap(8.0)
                        .children(|ui| {
                            label(ui, type_scale::SUB, p.text_primary, token_label);
                            if state.base.has_git_token
                                && !state.clear_token
                                && ui.button("清除已存令牌").ghost().clicked()
                            {
                                state.clear_token = true;
                                state.token.clear();
                            }
                        });
                    ui.text_input(&mut state.token)
                        .password()
                        .revealable()
                        .placeholder(if state.base.has_git_token && !state.clear_token {
                            "已保存令牌，留空就不改；填新的会覆盖"
                        } else {
                            token_ph
                        })
                        .mono()
                        .w_fill();
                    label(
                        ui,
                        type_scale::CAPTION,
                        p.text_secondary,
                        if state.clear_token {
                            "保存后会删掉这台电脑上存的令牌。"
                        } else {
                            "令牌只存在这台电脑上，不会传到仓库。"
                        },
                    )
                    .w_fill();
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
                        label(ui, type_scale::SUB, p.text_primary, "本机设备名称");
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
                        "每隔多少分钟自动检查更新（0 = 不自动，推荐 15）",
                    );
                    ui.text_input(&mut state.auto_fetch)
                        .placeholder("0 表示手动检查，如 15")
                        .w_fill();
                });

                ui.checkbox(
                    &mut state.auto_sync,
                    "检查到更新就自动同步（关掉就只提醒、不动手）",
                );

                ui.column().w_fill().gap(6.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        "两边都改了同一个文件时",
                    );
                    let is_manual = matches!(state.conflict_policy, SyncConflictPolicy::Manual);
                    let labels = ["用较新的那份", "先问我"];
                    if let Some(idx) = segmented_control(ui, p, &labels, usize::from(is_manual)) {
                        state.conflict_policy = if idx == 1 {
                            SyncConflictPolicy::Manual
                        } else {
                            SyncConflictPolicy::LatestWins
                        };
                    }
                });

                ui.column().w_fill().gap(4.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_primary,
                        "同步恢复口令（可选，换电脑时用它解开加密内容）",
                    );
                    let mut key_input = ui
                        .text_input(&mut state.sync_key_phrase)
                        .password()
                        .revealable()
                        .placeholder("可选：填另一台电脑上生成的恢复口令")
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
                            format!("已设置恢复口令（指纹 {fp}），留空就不改。")
                        } else {
                            "口令只存在这台电脑上，不会传到仓库。".into()
                        },
                    )
                    .w_fill();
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
        let branch = if state.branch.trim().is_empty() {
            "main".to_string()
        } else {
            state.branch.trim().to_string()
        };
        match form_owner_repo(state) {
            None => {
                state.error = Some(if single_target {
                    "请先粘贴 GitHub 私有仓库地址（owner/repo 或 github.com/owner/repo）".into()
                } else {
                    "请先填写账号名和私有仓库名".into()
                });
            }
            Some(_) if ctx.tx.is_none() => {
                state.error = Some("连不上本地服务".into());
            }
            Some((owner, repo)) => {
                let sender = ctx.tx.expect("tx checked");
                let token_in = state.token.trim().to_string();
                let req = SyncTestRequest {
                    remote_url: format!("{owner}/{repo}"),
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
                } else {
                    state.error = Some("连不上本地服务".into());
                }
            }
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

fn form_owner_repo(state: &SyncConfigFormState) -> Option<(String, String)> {
    let target = state.target.trim();
    let repo = state.repo.trim();
    parse_repo_slug(target).or_else(|| parse_repo_slug(&format!("{target}/{repo}")))
}

pub fn build_sync_config(state: &SyncConfigFormState) -> Result<SyncConfigDto, String> {
    let (remote_url, owner, repo) = match form_owner_repo(state) {
        Some((owner, repo)) => (format!("{owner}/{repo}"), owner, repo),
        None if state.target.trim().is_empty() && state.repo.trim().is_empty() => {
            (String::new(), String::new(), String::new())
        }
        None => {
            return Err(
                "认不出这个仓库地址，请粘贴 owner/repo、github.com/owner/repo 或完整链接".into(),
            );
        }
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
    let token_raw = state.token.trim().to_string();
    let git_token = (!token_raw.is_empty()).then_some(token_raw);

    let mut next = state.base.clone();
    let was_empty = next.remote_url.trim().is_empty();
    next.remote_url = remote_url.clone();
    next.github_owner = owner;
    next.github_repo = repo;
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
    next.clear_git_token = state.clear_token && git_token.is_none();
    next.git_token = git_token;
    if remote_url.is_empty() {
        next.enabled = false;
    } else if was_empty {
        next.enabled = true;
    }
    Ok(next)
}

pub fn render_sync_snapshot_sheet(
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
            Err(oneshot::error::TryRecvError::Empty) => {}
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
            Err(oneshot::error::TryRecvError::Empty) => {}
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
                    "适用于离线电脑间的配置迁移，导入时会自动使用本机主密钥重新加密保存。",
                )
                .w_fill();

                ui.checkbox(
                    &mut state.include_secrets,
                    "导出时包含未加密的 API 密钥（高度敏感，仅限离线安全传输）",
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
