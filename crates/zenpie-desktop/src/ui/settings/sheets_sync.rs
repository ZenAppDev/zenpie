use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{SyncConfigDto, SyncConflictPolicy};

use crate::session::Command;
use crate::ui::*;

struct SyncConfigSheet {
    tx: UnboundedSender<Command>,
    base: SyncConfigDto,
    remote_url: Entity<InputState>,
    branch: Entity<InputState>,
    device_name: Entity<InputState>,
    proxy_mode: usize,
    proxy_custom: Entity<InputState>,
    auto_fetch: Entity<InputState>,
    auto_sync: bool,
    conflict_policy: SyncConflictPolicy,
    sync_key_phrase: Entity<InputState>,
    error: Option<String>,
}

pub(super) fn open_sync_config_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    base: SyncConfigDto,
    focus_key: bool,
) {
    let (proxy_mode, custom_val) = match base.proxy.trim() {
        "" | "inherit" => (0, String::new()),
        "direct" => (1, String::new()),
        other => (2, other.to_string()),
    };
    let remote_url = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.remote_url.clone())
            .placeholder("git@github.com:yourname/zenpie-sync.git 或 https://...")
    });
    let branch = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(if base.branch.trim().is_empty() {
                "main".to_string()
            } else {
                base.branch.clone()
            })
            .placeholder("main")
    });
    let device_name = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.device_name.clone())
            .placeholder("留空自动使用本机名称（如 macbook-pro）")
    });
    let proxy_custom = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(custom_val)
            .placeholder("http://127.0.0.1:7897 或 socks5://127.0.0.1:7890")
    });
    let auto_fetch = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(base.auto_fetch_interval_mins.to_string())
            .placeholder("0 表示手动检查，如 30")
    });
    let sync_key_phrase = cx.new(|cx| {
        InputState::new(window, cx)
            .masked(true)
            .placeholder("选填：在新电脑上填写其他电脑生成的同步恢复口令")
    });
    let focus_target = if focus_key {
        sync_key_phrase.clone()
    } else {
        remote_url.clone()
    };
    let auto_sync = base.auto_sync;
    let conflict_policy = base.conflict_policy;
    let view = cx.new(|_| SyncConfigSheet {
        tx,
        base,
        remote_url,
        branch,
        device_name,
        proxy_mode,
        proxy_custom,
        auto_fetch,
        auto_sync,
        conflict_policy,
        sync_key_phrase,
        error: None,
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title("配置多设备同步仓库")
            .child(view.clone())
    });
}

impl SyncConfigSheet {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let remote_url = self.remote_url.read(cx).value().trim().to_string();
        let branch_raw = self.branch.read(cx).value().trim().to_string();
        let branch = if branch_raw.is_empty() {
            "main".to_string()
        } else {
            branch_raw
        };
        let device_name = self.device_name.read(cx).value().trim().to_string();
        let proxy = match self.proxy_mode {
            0 => "inherit".to_string(),
            1 => "direct".to_string(),
            _ => {
                let custom = self.proxy_custom.read(cx).value().trim().to_string();
                if custom.is_empty() {
                    self.error = Some("选择自定义代理时请填写代理地址，或切回「跟随全局」".into());
                    cx.notify();
                    return;
                }
                custom
            }
        };
        let auto_fetch_raw = self.auto_fetch.read(cx).value().trim().to_string();
        let auto_fetch_interval_mins = if auto_fetch_raw.is_empty() {
            0
        } else {
            match auto_fetch_raw.parse::<u32>() {
                Ok(v) => v,
                Err(_) => {
                    self.error = Some("自动检查频率需要填写非负整数（分钟）".into());
                    cx.notify();
                    return;
                }
            }
        };
        let phrase_raw = self.sync_key_phrase.read(cx).value().trim().to_string();
        let sync_key_phrase = if phrase_raw.is_empty() {
            None
        } else {
            Some(phrase_raw)
        };
        let mut next = self.base.clone();
        let was_empty = next.remote_url.trim().is_empty();
        next.remote_url = remote_url.clone();
        next.branch = branch;
        next.device_name = device_name;
        next.proxy = proxy;
        next.auto_fetch_interval_mins = auto_fetch_interval_mins;
        next.auto_sync = self.auto_sync;
        next.conflict_policy = self.conflict_policy;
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
        let _ = self.tx.send(Command::SyncUpdateConfig(next));
        window.close_sheet(cx);
    }

    fn unlink(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.base.clone();
        next.enabled = false;
        next.remote_url.clear();
        next.sync_key_phrase = None;
        next.generate_sync_key = false;
        let _ = self.tx.send(Command::SyncUpdateConfig(next));
        window.close_sheet(cx);
    }
}

impl Render for SyncConfigSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let has_remote = !self.base.remote_url.trim().is_empty();
        let proxy_labels = ["跟随全局", "直连网络", "自定义代理"];

        div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(
                "仅通过本机 Git 与你自己的私有仓库同步配置，不会上传明文密钥或本机端口状态。",
            ))
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(div().text_sm().text_color(fg).child("私有 Git 仓库地址"))
                    .child(Input::new(&self.remote_url)),
            )
            .child(
                div()
                    .flex()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("分支"))
                            .child(Input::new(&self.branch)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(div().text_sm().text_color(fg).child("本机电脑名称"))
                            .child(Input::new(&self.device_name)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("Git 网络代理"))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .children(proxy_labels.iter().enumerate().map(|(idx, label)| {
                                let active = self.proxy_mode == idx;
                                Button::new(SharedString::from(format!("sync-proxy-mode-{idx}")))
                                    .label(*label)
                                    .compact()
                                    .when(active, |b| b.primary())
                                    .when(!active, |b| b.outline())
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.proxy_mode = idx;
                                        this.error = None;
                                        cx.notify();
                                    }))
                            })),
                    )
                    .when(self.proxy_mode == 2, |d| {
                        d.child(Input::new(&self.proxy_custom))
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("自动检查仓库更新周期（分钟，0 为手动）"),
                    )
                    .child(Input::new(&self.auto_fetch)),
            )
            .child(
                Checkbox::new("sync-sheet-auto-sync")
                    .label("到达周期时自动执行双向同步（关闭时仅只读检查）")
                    .checked(self.auto_sync)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.auto_sync = *checked;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().text_sm().text_color(fg).child("并发冲突处理策略"))
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child({
                                let active =
                                    !matches!(self.conflict_policy, SyncConflictPolicy::Manual);
                                Button::new("sync-sheet-policy-latest")
                                    .label("较新优先（自动）")
                                    .compact()
                                    .when(active, |b| b.primary())
                                    .when(!active, |b| b.outline())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.conflict_policy = SyncConflictPolicy::LatestWins;
                                        cx.notify();
                                    }))
                            })
                            .child({
                                let active =
                                    matches!(self.conflict_policy, SyncConflictPolicy::Manual);
                                Button::new("sync-sheet-policy-manual")
                                    .label("手动裁决（暂停提示）")
                                    .compact()
                                    .when(active, |b| b.primary())
                                    .when(!active, |b| b.outline())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.conflict_policy = SyncConflictPolicy::Manual;
                                        cx.notify();
                                    }))
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("填写同步恢复口令（选填，开启加密同步密钥时使用）"),
                    )
                    .child(Input::new(&self.sync_key_phrase))
                    .child(div().text_xs().text_color(muted).child(
                        if let Some(fp) = &self.base.sync_key_fingerprint {
                            format!("当前已绑定同步恢复口令（指纹 {fp}），留空则保持不变。")
                        } else {
                            "口令仅保存在本机系统钥匙串中，不会上传到 Git 仓库。".into()
                        },
                    )),
            )
            .child(
                div()
                    .pt(px(8.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().when(has_remote, |d| {
                        d.child(
                            Button::new("sync-sheet-unlink")
                                .label("断开同步仓库")
                                .danger()
                                .ghost()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.unlink(window, cx);
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("sync-sheet-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| {
                                        window.close_sheet(cx);
                                    }),
                            )
                            .child(
                                Button::new("sync-sheet-save")
                                    .label("保存配置")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.save(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}

struct SyncSnapshotSheet {
    tx: UnboundedSender<Command>,
    include_secrets: bool,
    payload: Entity<TextareaState>,
    busy: bool,
    status_msg: Option<String>,
    error: Option<String>,
    _task: Option<Task<()>>,
}

pub(super) fn open_sync_snapshot_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
) {
    let payload = cx.new(|cx| {
        TextareaState::new(window, cx).rows(16).placeholder(
            "点击「导出配置」生成 JSON，或粘贴来自其他电脑的配置 JSON 后点击「导入配置」…",
        )
    });
    let view = cx.new(|_| SyncSnapshotSheet {
        tx,
        include_secrets: false,
        payload,
        busy: false,
        status_msg: None,
        error: None,
        _task: None,
    });
    window.open_sheet(cx, move |sheet, _, _| {
        sheet
            .size(px(620.))
            .overlay_closable(false)
            .title("离线配置导入 / 导出")
            .child(view.clone())
    });
}

impl SyncSnapshotSheet {
    fn export_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.busy = true;
        self.error = None;
        self.status_msg = None;
        let tx = self.tx.clone();
        let include_secrets = self.include_secrets;
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            let sent = tx
                .send(Command::SyncExportSnapshot {
                    include_secrets,
                    reply,
                })
                .is_ok();
            let res = if sent {
                rx.await
                    .unwrap_or_else(|_| Err("本地服务连接已关闭".into()))
            } else {
                Err("本地服务连接已关闭".into())
            };
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match res {
                    Ok(json) => {
                        view.payload.update(cx, |state, cx| {
                            state.set_value(json, window, cx);
                        });
                        view.status_msg = Some("已导出当前配置，可复制到另一台电脑导入".into());
                    }
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn import_now(&mut self, window: &Window, cx: &mut Context<Self>) {
        let json = self.payload.read(cx).value().trim().to_string();
        if json.is_empty() {
            self.error = Some("请先粘贴配置 JSON 再执行导入".into());
            cx.notify();
            return;
        }
        self.busy = true;
        self.error = None;
        self.status_msg = None;
        let tx = self.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply, rx) = tokio::sync::oneshot::channel();
            let sent = tx.send(Command::SyncImportSnapshot { json, reply }).is_ok();
            let res = if sent {
                rx.await
                    .unwrap_or_else(|_| Err("本地服务连接已关闭".into()))
            } else {
                Err("本地服务连接已关闭".into())
            };
            let _ = this.update_in(cx, |view, _, cx| {
                view.busy = false;
                match res {
                    Ok(msg) => view.status_msg = Some(msg),
                    Err(e) => view.error = Some(e),
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for SyncSnapshotSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let danger = cx.theme().danger;
        let has_payload = !self.payload.read(cx).value().trim().is_empty();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child("适用于离线电脑间的配置迁移，导入时会自动使用本机密钥重新加密保存。"),
            )
            .child(
                Checkbox::new("sync-snapshot-include-secrets")
                    .label("导出时包含密钥明文（高敏感，请仅通过离线加密方式传输）")
                    .checked(self.include_secrets)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        this.include_secrets = *checked;
                        cx.notify();
                    })),
            )
            .when_some(self.error.clone(), |d, err| {
                d.child(div().text_sm().text_color(danger).child(err))
            })
            .when_some(self.status_msg.clone(), |d, msg| {
                d.child(div().text_sm().text_color(cx.theme().foreground).child(msg))
            })
            .child(Textarea::new(&self.payload).h(px(320.)))
            .child(
                div()
                    .pt(px(4.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new("sync-snapshot-export")
                                    .label(if self.busy {
                                        "处理中…"
                                    } else {
                                        "导出配置"
                                    })
                                    .outline()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.export_now(window, cx);
                                    })),
                            )
                            .when(has_payload, |d| {
                                d.child(
                                    Button::new("sync-snapshot-copy")
                                        .label("复制 JSON")
                                        .icon(IconName::Copy)
                                        .ghost()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let content = this.payload.read(cx).value().to_string();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                content,
                                            ));
                                            this.status_msg = Some("已复制配置内容到剪贴板".into());
                                            cx.notify();
                                        })),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("sync-snapshot-close")
                                    .label("关闭")
                                    .ghost()
                                    .on_click(|_, window, cx| {
                                        window.close_sheet(cx);
                                    }),
                            )
                            .child(
                                Button::new("sync-snapshot-import")
                                    .label("导入配置")
                                    .primary()
                                    .disabled(self.busy || !has_payload)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.import_now(window, cx);
                                    })),
                            ),
                    ),
            )
    }
}
