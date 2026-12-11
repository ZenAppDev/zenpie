//! Phase 0 CPUI compile stub for the Remote Server Pairing sheet (`添加远程服务器`).
//!
//! Phase 1 (`cpui-settings-remote`) will restore the full 1:1 pairing workflow from
//! `git show main:crates/zenpie-desktop/src/ui/remote_sheet.rs`.

use cpui::Ui;
use cpui_icons::IconName;

use crate::session::Command;
use crate::tokens::type_scale;
use crate::ui::ShellView;
use crate::ui::components::label;

const REMOTE_DIALOG_KEY: &str = "remote-pairing-sheet";

/// Persistent state for the remote server pairing modal.
#[derive(Debug, Default)]
pub(super) struct RemotePairingSheetState {
    pub(super) admin_url: String,
    pub(super) admin_key: String,
    pub(super) custom_name: String,
    pub(super) opened_in_ui: bool,
}

impl ShellView {
    /// Open the remote server pairing modal, optionally prefilling a pasted `zenpie://connect` URI.
    pub(super) fn open_remote_pairing_sheet(&mut self, prefill: Option<String>) {
        self.remote_sheet_open = true;
        let state = self.remote_sheet.get_or_insert_with(Default::default);
        state.opened_in_ui = false;
        if let Some(link) = prefill {
            state.admin_url = link;
        }
    }

    /// Render the remote server pairing modal overlay when open.
    pub(super) fn remote_pairing_sheet_overlay(&mut self, ui: &mut Ui<'_>) {
        if !self.remote_sheet_open {
            return;
        }
        let p = self.palette;
        let probe_testing = self.live.as_ref().is_some_and(|l| l.remote_probe_testing);
        let connect_busy = self.live.as_ref().is_some_and(|l| l.remote_connect_busy);
        let probe_status = self.live.as_ref().and_then(|l| {
            l.remote_probe_result.as_ref().map(|res| match res {
                Ok(report) => format!("探测成功：{} ({})", report.admin_url, report.version),
                Err(err) => format!("探测失败：{err}"),
            })
        });
        let connect_status = self.live.as_ref().and_then(|l| {
            l.remote_connect_result.as_ref().map(|res| match res {
                Ok(msg) => msg.clone(),
                Err(err) => format!("连接失败：{err}"),
            })
        });

        let state = self.remote_sheet.get_or_insert_with(Default::default);
        if !state.opened_in_ui {
            ui.open_dialog(REMOTE_DIALOG_KEY);
            state.opened_in_ui = true;
        }

        let mut submit_probe = false;
        let mut close_clicked = false;

        ui.dialog(REMOTE_DIALOG_KEY)
            .title("添加远程服务器")
            .children(|ui| {
                ui.column().w(440.0).gap(10.0).children(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        p.text_secondary,
                        "输入远程服务器管理地址或粘贴 zenpie://connect 配对码，即可安全切换节点。",
                    );
                    ui.text_input(&mut state.admin_url)
                        .placeholder("https://host:3626 或 zenpie://connect?...");
                    ui.text_input(&mut state.admin_key)
                        .placeholder("管理密钥（Admin Key）");
                    ui.text_input(&mut state.custom_name)
                        .placeholder("显示名称（可选）");

                    if let Some(msg) = &probe_status {
                        label(ui, type_scale::CAPTION, p.text_secondary, msg);
                    }
                    if let Some(msg) = &connect_status {
                        label(ui, type_scale::CAPTION, p.text_secondary, msg);
                    }

                    ui.row().gap(8.0).items_center().children(|ui| {
                        if ui
                            .button(if probe_testing {
                                "测试中…"
                            } else {
                                "测试连接"
                            })
                            .icon(IconName::Check)
                            .disabled(
                                probe_testing || connect_busy || state.admin_url.trim().is_empty(),
                            )
                            .clicked()
                        {
                            submit_probe = true;
                        }
                        if ui.button("取消").ghost().clicked() {
                            close_clicked = true;
                        }
                    });
                });
            });

        if close_clicked || ui.dialog_dismissed(REMOTE_DIALOG_KEY) {
            ui.close_dialog(REMOTE_DIALOG_KEY);
            self.remote_sheet_open = false;
            if let Some(st) = self.remote_sheet.as_mut() {
                st.opened_in_ui = false;
            }
        }

        if submit_probe
            && let Some(st) = self.remote_sheet.as_ref()
            && let Some(live) = &self.live
        {
            let _ = live.tx.send(Command::ProbeRemoteServer {
                admin_url: st.admin_url.trim().to_string(),
                admin_key: st.admin_key.trim().to_string(),
            });
        }
    }
}
