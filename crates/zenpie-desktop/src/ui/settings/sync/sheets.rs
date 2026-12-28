use super::conflicts::render_sync_conflict_sheet;
use crate::ui::components::{
    ContainerDynExt, hairline_h, label, modal_header_bar, modal_window_sized, scroll_column,
    segmented_control,
};
use crate::ui::motion::modal_progress;
use cpui::Ui;
use cpui_icons::IconName;
use desktop_model::session::Command;
use desktop_model::session::{PendingReply, SessionClient};
use desktop_model::tokens::{Palette, type_scale};
use desktop_model::util::{format_repo_slug, parse_repo_slug};
use zenpie_api::{
    SyncBackendUiHints, SyncConfigDto, SyncConflictItem, SyncConflictPolicy, SyncTestRequest,
    SyncTestResult,
};

type OneshotRes<T> = Option<PendingReply<Result<T, String>>>;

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
    pub pending_test: OneshotRes<SyncTestResult>,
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
    pub pending_export: OneshotRes<String>,
    pub pending_import: OneshotRes<String>,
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
            let (o, r) = parse_repo_slug(&bound).unwrap_or((bound, String::new()));
            (String::new(), o, r)
        };
        let branch = if base.branch.trim().is_empty() {
            "main".into()
        } else {
            base.branch.clone()
        };
        self.config = SyncConfigFormState {
            open: true,
            auto_fetch: base.auto_fetch_interval_mins.to_string(),
            auto_sync: base.auto_sync,
            conflict_policy: base.conflict_policy,
            device_name: base.device_name.clone(),
            base,
            target,
            owner,
            repo,
            branch,
            focus_key,
            ..Default::default()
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
    pub tx: Option<&'a SessionClient>,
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

#[inline(never)]
pub(super) fn sheet_footer(
    ui: &mut Ui<'_>,
    p: &Palette,
    left: &mut dyn FnMut(&mut Ui<'_>),
    right: &mut dyn FnMut(&mut Ui<'_>),
) {
    hairline_h(ui, p);
    ui.row()
        .w_fill()
        .px(20.0)
        .py(12.0)
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .show(|ui| {
            ui.row().items_center().gap(6.0).show(|ui| left(ui));
            ui.row().items_center().gap(8.0).show(|ui| right(ui));
        });
}

#[inline(never)]
fn field_col(ui: &mut Ui<'_>, p: &Palette, title: &str, body: &mut dyn FnMut(&mut Ui<'_>)) {
    ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
        label(ui, type_scale::SUB, p.text_primary, title);
        body(ui);
    });
}

#[inline(never)]
fn status_msgs(ui: &mut Ui<'_>, p: &Palette, err: Option<&str>, ok: Option<&str>) {
    if let Some(e) = err {
        label(ui, type_scale::SUB, p.error, e).w_fill();
    }
    if let Some(m) = ok {
        label(ui, type_scale::SUB, p.ok, m).w_fill();
    }
}

fn poll_oneshot<T>(slot: &mut OneshotRes<T>) -> Option<Result<T, String>> {
    match slot.as_ref()?.poll() {
        Some(Ok(res)) => {
            *slot = None;
            Some(res)
        }
        Some(Err(())) => {
            *slot = None;
            Some(Err("本地服务连接已关闭".into()))
        }
        None => None,
    }
}

fn finish_oneshot<T>(
    slot: &mut OneshotRes<T>,
    busy: &mut bool,
    err: &mut Option<String>,
    ok_out: &mut Option<String>,
    on_ok: impl FnOnce(T) -> String,
) {
    if let Some(res) = poll_oneshot(slot) {
        *busy = false;
        match res {
            Ok(v) => {
                *err = None;
                *ok_out = Some(on_ok(v));
            }
            Err(e) => {
                *ok_out = None;
                *err = Some(e);
            }
        }
    }
}

fn dispatch_oneshot<T>(
    tx: Option<&SessionClient>,
    busy: &mut bool,
    err: &mut Option<String>,
    slot: &mut OneshotRes<T>,
    build: impl FnOnce(std::sync::mpsc::Sender<Result<T, String>>) -> Command,
) {
    let Some(sender) = tx else {
        *err = Some("连不上本地服务".into());
        return;
    };
    if sender.is_closed() {
        *err = Some("本地服务连接已关闭".into());
        return;
    }
    let rx = sender.request(build);
    *busy = true;
    *slot = Some(rx);
}

fn hint<'a>(
    hints: Option<&'a SyncBackendUiHints>,
    pick: fn(&'a SyncBackendUiHints) -> Option<&'a str>,
    fallback: &'a str,
) -> &'a str {
    hints.and_then(pick).unwrap_or(fallback)
}

pub fn render_sync_config_sheet(
    ui: &mut Ui<'_>,
    p: &Palette,
    state: &mut SyncConfigFormState,
    ctx: &SyncDrawerCtx<'_>,
) {
    let progress = modal_progress(
        ui,
        "settings-sync-config-drawer",
        state.open,
        ctx.reduce_motion,
    );
    if progress <= 0.01 {
        return;
    }

    finish_oneshot(
        &mut state.pending_test,
        &mut state.testing,
        &mut state.error,
        &mut state.test_msg,
        |ok| ok.message,
    );

    let h = ctx.backend_ui;
    let single = h.is_some_and(|x| !x.supports_owner_repo);
    let dialog_title = hint(h, |x| x.dialog_title.as_deref(), "配置远程同步仓库");
    let dialog_desc = hint(
        h,
        |x| x.dialog_description.as_deref(),
        "填好仓库和访问令牌就能同步，不用在本机装 Git。",
    );
    let has_remote = !state.base.remote_url.trim().is_empty();
    let mut close_now = false;
    let mut test_clicked = false;
    let mut submit_cfg = None;

    let modal = modal_window_sized(ui, p, 540.0, 620.0, progress, ctx.allow_escape, |ui| {
        close_now |= modal_header_bar(ui, p, dialog_title, None).clicked();
        scroll_column(ui).px(20.0).py(16.0).gap(14.0).show(|ui| {
            label(ui, type_scale::SUB, p.text_secondary, dialog_desc).w_fill();
            status_msgs(ui, p, state.error.as_deref(), state.test_msg.as_deref());

            if single {
                let lbl = hint(h, |x| x.target_label.as_deref(), "私有同步仓库");
                let ph = hint(
                    h,
                    |x| x.target_placeholder.as_deref(),
                    "直接粘贴 owner/repo 或 github.com/owner/repo",
                );
                field_col(ui, p, lbl, &mut |ui| {
                    ui.text_input(&mut state.target)
                        .placeholder(ph)
                        .mono()
                        .w_fill()
                        .when(!state.focus_key, |e| e.autofocus());
                    let (tone, txt) = match form_owner_repo(state) {
                        Some((o, r)) => (p.ok, format!("已识别：{o}/{r}")),
                        None if !state.target.trim().is_empty() => {
                            (p.error, "认不出这个地址，请检查后重新粘贴".into())
                        }
                        None => (
                            p.text_secondary,
                            "owner/repo、github.com/owner/repo 或完整链接都行，粘进来自动识别"
                                .into(),
                        ),
                    };
                    label(ui, type_scale::CAPTION, tone, txt).w_fill();
                });
            } else {
                let o_lbl = hint(h, |x| x.owner_label.as_deref(), "账号或组织名");
                let o_ph = hint(h, |x| x.owner_placeholder.as_deref(), "例如 your-name");
                let r_lbl = hint(h, |x| x.repo_label.as_deref(), "私有仓库名");
                let r_ph = hint(h, |x| x.repo_placeholder.as_deref(), "例如 zenpie-sync");
                ui.row().w_fill().gap(10.0).show(|ui| {
                    field_col(ui, p, o_lbl, &mut |ui| {
                        let inp = ui
                            .text_input(&mut state.owner)
                            .placeholder(o_ph)
                            .mono()
                            .w_fill();
                        if !state.focus_key {
                            let _ = inp.autofocus();
                        }
                    });
                    field_col(ui, p, r_lbl, &mut |ui| {
                        ui.text_input(&mut state.repo)
                            .placeholder(r_ph)
                            .mono()
                            .w_fill();
                    });
                });
            }

            let t_lbl = hint(h, |x| x.token_label.as_deref(), "访问令牌（Token）");
            let t_ph = if state.base.has_git_token && !state.clear_token {
                "已保存令牌，留空就不改；填新的会覆盖"
            } else {
                hint(
                    h,
                    |x| x.token_placeholder.as_deref(),
                    "填有私有仓库读写权限的访问令牌",
                )
            };
            ui.column().w_fill().gap(4.0).show(|ui| {
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        label(ui, type_scale::SUB, p.text_primary, t_lbl);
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
                    .placeholder(t_ph)
                    .mono()
                    .w_fill();
                let note = if state.clear_token {
                    "保存后会删掉这台电脑上存的令牌。"
                } else {
                    "令牌只存在这台电脑上，不会传到仓库。"
                };
                label(ui, type_scale::CAPTION, p.text_secondary, note).w_fill();
            });

            ui.row().w_fill().gap(10.0).show(|ui| {
                field_col(ui, p, "分支", &mut |ui| {
                    ui.text_input(&mut state.branch)
                        .placeholder("main")
                        .mono()
                        .w_fill();
                });
                field_col(ui, p, "本机设备名称", &mut |ui| {
                    ui.text_input(&mut state.device_name)
                        .placeholder("留空自动使用本机名称（如 windows-pc）")
                        .w_fill();
                });
            });

            field_col(
                ui,
                p,
                "每隔多少分钟自动检查更新（0 = 不自动，推荐 15）",
                &mut |ui| {
                    ui.text_input(&mut state.auto_fetch)
                        .placeholder("0 表示手动检查，如 15")
                        .w_fill();
                },
            );
            ui.checkbox(
                &mut state.auto_sync,
                "检查到更新就自动同步（关掉就只提醒、不动手）",
            );

            field_col(ui, p, "两边都改了同一个文件时", &mut |ui| {
                let cur = usize::from(matches!(state.conflict_policy, SyncConflictPolicy::Manual));
                if let Some(idx) =
                    segmented_control(ui, p, &["智能覆盖（推荐）", "暂停手动选择"], cur)
                {
                    state.conflict_policy = if idx == 1 {
                        SyncConflictPolicy::Manual
                    } else {
                        SyncConflictPolicy::LatestWins
                    };
                }
            });

            field_col(
                ui,
                p,
                "同步恢复口令（可选，换电脑时用它解开加密内容）",
                &mut |ui| {
                    ui.text_input(&mut state.sync_key_phrase)
                        .password()
                        .revealable()
                        .placeholder("可选：填另一台电脑上生成的恢复口令")
                        .w_fill()
                        .when(state.focus_key, |e| e.autofocus());
                    let note = match &state.base.sync_key_fingerprint {
                        Some(fp) => format!("已设置恢复口令（指纹 {fp}），留空就不改。"),
                        None => "口令只存在这台电脑上，不会传到仓库。".into(),
                    };
                    label(ui, type_scale::CAPTION, p.text_secondary, note).w_fill();
                },
            );
        });

        let base_cfg = state.base.clone();
        let mut disconnect_clicked = false;
        let mut cancel_clicked = false;
        let mut save_clicked = false;
        sheet_footer(
            ui,
            p,
            &mut |ui| {
                let lbl = if state.testing {
                    "测试中…"
                } else {
                    "测试连接"
                };
                if ui.button(lbl).outline().disabled(state.testing).clicked() {
                    test_clicked = true;
                }
                if has_remote && ui.button("断开同步仓库").danger().clicked() {
                    disconnect_clicked = true;
                }
            },
            &mut |ui| {
                if ui.button("取消").ghost().clicked() {
                    cancel_clicked = true;
                }
                if ui.button("保存配置").primary().clicked() {
                    save_clicked = true;
                }
            },
        );
        if disconnect_clicked {
            let mut next = base_cfg;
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
        if cancel_clicked {
            close_now = true;
        }
        if save_clicked {
            match build_sync_config(state) {
                Ok(next) => {
                    submit_cfg = Some(next);
                    close_now = true;
                }
                Err(e) => state.error = Some(e),
            }
        }
    });

    if modal.should_close() {
        close_now = true;
    }
    if test_clicked {
        state.error = None;
        state.test_msg = None;
        let branch = if state.branch.trim().is_empty() {
            "main".into()
        } else {
            state.branch.trim().into()
        };
        match form_owner_repo(state) {
            None => {
                state.error = Some(if single {
                    "请先粘贴 GitHub 私有仓库地址（owner/repo 或 github.com/owner/repo）".into()
                } else {
                    "请先填写账号名和私有仓库名".into()
                });
            }
            Some((owner, repo)) => {
                let tok = state.token.trim().to_string();
                let request = SyncTestRequest {
                    remote_url: format!("{owner}/{repo}"),
                    branch,
                    git_token: (!tok.is_empty()).then_some(tok),
                };
                dispatch_oneshot(
                    ctx.tx,
                    &mut state.testing,
                    &mut state.error,
                    &mut state.pending_test,
                    |reply| Command::SyncTestConnection { request, reply },
                );
            }
        }
    }
    if let (Some(cfg), Some(tx)) = (submit_cfg, ctx.tx) {
        let _ = tx.send(Command::SyncUpdateConfig(cfg));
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
    let t = state.target.trim();
    let o = state.owner.trim();
    let r = state.repo.trim();
    if !t.is_empty() {
        parse_repo_slug(t).or_else(|| parse_repo_slug(&format!("{t}/{r}")))
    } else {
        parse_repo_slug(&format!("{o}/{r}")).or_else(|| parse_repo_slug(o))
    }
}

pub fn build_sync_config(state: &SyncConfigFormState) -> Result<SyncConfigDto, String> {
    let (remote_url, owner, repo) = match form_owner_repo(state) {
        Some((o, r)) => (format!("{o}/{r}"), o, r),
        None if state.target.trim().is_empty()
            && state.owner.trim().is_empty()
            && state.repo.trim().is_empty() =>
        {
            (String::new(), String::new(), String::new())
        }
        None => {
            return Err(
                "认不出这个仓库地址，请粘贴 owner/repo、github.com/owner/repo 或完整链接".into(),
            );
        }
    };
    let branch = if state.branch.trim().is_empty() {
        "main".into()
    } else {
        state.branch.trim().into()
    };
    let auto_fetch_raw = state.auto_fetch.trim();
    let auto_fetch_interval_mins = if auto_fetch_raw.is_empty() {
        0
    } else {
        auto_fetch_raw
            .parse::<u32>()
            .map_err(|_| "自动检查频率需要填写非负整数（分钟）".to_string())?
    };
    let phrase = (!state.sync_key_phrase.trim().is_empty())
        .then(|| state.sync_key_phrase.trim().to_string());
    let git_token = (!state.token.trim().is_empty()).then(|| state.token.trim().to_string());

    let mut next = state.base.clone();
    let was_empty = next.remote_url.trim().is_empty();
    next.remote_url = remote_url.clone();
    next.github_owner = owner;
    next.github_repo = repo;
    next.branch = branch;
    next.device_name = state.device_name.trim().to_string();
    next.proxy = "inherit".into();
    next.auto_fetch_interval_mins = auto_fetch_interval_mins;
    next.auto_sync = state.auto_sync;
    next.conflict_policy = state.conflict_policy;
    next.generate_sync_key = false;
    if phrase.is_some() {
        next.sync_secrets = true;
    }
    next.sync_key_phrase = phrase;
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
    let progress = modal_progress(
        ui,
        "settings-sync-snapshot-drawer",
        state.open,
        ctx.reduce_motion,
    );
    if progress <= 0.01 {
        return;
    }

    let payload_slot = &mut state.payload;
    finish_oneshot(
        &mut state.pending_export,
        &mut state.busy,
        &mut state.error,
        &mut state.status_msg,
        |json| {
            *payload_slot = json;
            "已导出当前配置，可复制到另一台电脑导入".into()
        },
    );
    finish_oneshot(
        &mut state.pending_import,
        &mut state.busy,
        &mut state.error,
        &mut state.status_msg,
        |msg| msg,
    );

    let mut close_now = false;
    let mut export_clicked = false;
    let mut import_clicked = false;
    let mut copy_clicked = false;

    let modal = modal_window_sized(ui, p, 620.0, 620.0, progress, ctx.allow_escape, |ui| {
        close_now |= modal_header_bar(ui, p, "离线配置导入 / 导出", None).clicked();
        let has_payload = !state.payload.trim().is_empty();
        scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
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
            status_msgs(ui, p, state.error.as_deref(), state.status_msg.as_deref());
            ui.textarea(&mut state.payload)
                .placeholder(
                    "点击「导出配置」生成 JSON，或粘贴来自其他电脑的配置 JSON 后点击「导入配置」…",
                )
                .multiline(14)
                .mono()
                .h(320.0)
                .w_fill();
        });
        sheet_footer(
            ui,
            p,
            &mut |ui| {
                let lbl = if state.busy {
                    "处理中…"
                } else {
                    "导出配置"
                };
                if ui.button(lbl).outline().disabled(state.busy).clicked() {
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
            },
            &mut |ui| {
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
            },
        );
    });

    if modal.should_close() {
        close_now = true;
    }
    if copy_clicked {
        ui.copy_text(&state.payload);
        state.status_msg = Some("已复制配置内容到剪贴板".into());
    }
    if export_clicked {
        state.error = None;
        state.status_msg = None;
        let include_secrets = state.include_secrets;
        dispatch_oneshot(
            ctx.tx,
            &mut state.busy,
            &mut state.error,
            &mut state.pending_export,
            |reply| Command::SyncExportSnapshot {
                include_secrets,
                reply,
            },
        );
    }
    if import_clicked {
        let json = state.payload.trim().to_string();
        if json.is_empty() {
            state.error = Some("请先粘贴配置 JSON 再执行导入".into());
        } else {
            state.error = None;
            state.status_msg = None;
            dispatch_oneshot(
                ctx.tx,
                &mut state.busy,
                &mut state.error,
                &mut state.pending_import,
                |reply| Command::SyncImportSnapshot { json, reply },
            );
        }
    }
    if close_now {
        state.open = false;
        state.pending_export = None;
        state.pending_import = None;
        state.busy = false;
    }
}
