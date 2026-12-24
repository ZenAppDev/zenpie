use super::{PendingHubCall, field_label, sheet_cancel_save, sheet_error_box};
use crate::hub;
use crate::session::Command;
use crate::tokens::Palette;
use crate::ui::components::{
    ContainerDynExt, modal_footer_bar, modal_header_bar, modal_window_sized, scroll_column,
};
use crate::ui::motion::entrance;
use cpui::Ui;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{AddPoolKeyRequest, PoolKeyStatus, UpdatePoolKeyRequest};

pub struct PoolKeyModalOutcome {
    pub closed: bool,
    pub notice: Option<String>,
    pub added_pool: Option<String>,
    pub updated_pool: Option<String>,
}

pub struct PoolKeyModalState {
    pub plugin_id: String,
    pub pool: String,
    pub title: String,
    pub description: Option<String>,
    pub secret_placeholder: String,
    pub default_label: &'static str,
    pub edit_key_id: Option<u64>,
    pub label_input: String,
    pub secret_input: String,
    pub error: Option<String>,
    pub inflight: Option<PendingHubCall>,
}

impl PoolKeyModalState {
    pub fn new_add(plugin_id: String, pool: String, title: String) -> Self {
        Self {
            plugin_id,
            pool,
            title,
            description: None,
            secret_placeholder: "粘贴 API 密钥或访问令牌".into(),
            default_label: "默认密钥",
            edit_key_id: None,
            label_input: String::new(),
            secret_input: String::new(),
            error: None,
            inflight: None,
        }
    }

    pub fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub fn with_secret_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.secret_placeholder = placeholder.into();
        self
    }

    pub fn new_edit(plugin_id: String, pool: String, key: &PoolKeyStatus) -> Self {
        let mut s = Self::new_add(plugin_id, pool, "修改密钥".into())
            .with_secret_placeholder("留空则仅修改备注名称");
        s.edit_key_id = Some(key.id);
        s.label_input = key.label.clone();
        s
    }

    pub fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        reduce_motion: bool,
    ) -> PoolKeyModalOutcome {
        if let Some(call) = self.inflight.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.inflight = None;
            match res {
                Ok(_) => {
                    let is_edit = self.edit_key_id.is_some();
                    return PoolKeyModalOutcome {
                        closed: true,
                        notice: Some("密钥已加密保存".into()),
                        added_pool: (!is_edit).then(|| self.pool.clone()),
                        updated_pool: is_edit.then(|| self.pool.clone()),
                    };
                }
                Err(err) => self.error = Some(err),
            }
        }

        let busy = self.inflight.is_some();
        let is_edit = self.edit_key_id.is_some();
        let shown = entrance(ui, "pool-key-modal", reduce_motion, 0.16);
        let (mut close_clicked, mut submit_clicked) = (false, false);

        let modal = modal_window_sized(ui, p, 480.0, 420.0, shown, !busy, |ui| {
            close_clicked |= modal_header_bar(ui, p, &self.title, self.description.as_deref())
                .clicked()
                && !busy;
            scroll_column(ui).px(20.0).py(16.0).gap(12.0).show(|ui| {
                if let Some(err) = &self.error {
                    sheet_error_box(ui, p, err);
                }
                ui.column().w_fill().gap(4.0).show(|ui| {
                    field_label(ui, p, "备注名称（选填）", None);
                    ui.text_input(&mut self.label_input)
                        .placeholder("例如：个人账号 / 团队密钥")
                        .w_fill();
                });
                ui.column().w_fill().gap(4.0).show(|ui| {
                    let title = if is_edit {
                        "新密钥值（留空则仅修改备注）"
                    } else {
                        "密钥值（本地加密保存）"
                    };
                    field_label(ui, p, title, None);
                    let resp = ui
                        .text_input(&mut self.secret_input)
                        .placeholder(&self.secret_placeholder)
                        .password()
                        .revealable()
                        .w_fill()
                        .response();
                    submit_clicked |= resp.submitted();
                });
            });
            modal_footer_bar(ui, p, |ui| {
                let (cancel, save) =
                    sheet_cancel_save(ui, busy, if busy { "保存中…" } else { "保存密钥" });
                close_clicked |= cancel;
                submit_clicked |= save;
            });
        });

        close_clicked |= modal.should_close() && !busy;
        if submit_clicked && !busy {
            let trimmed_label = self.label_input.trim().to_string();
            let trimmed_secret = self.secret_input.trim().to_string();
            let req = match self.edit_key_id {
                Some(key_id) => hub::Request::UpdatePoolKey {
                    plugin: self.plugin_id.clone(),
                    pool: self.pool.clone(),
                    key_id,
                    req: UpdatePoolKeyRequest {
                        label: Some(trimmed_label),
                        secret: (!trimmed_secret.is_empty()).then_some(trimmed_secret),
                        weight: None,
                        priority: None,
                    },
                },
                None if trimmed_secret.is_empty() => {
                    self.error = Some("请填写密钥值".into());
                    return PoolKeyModalOutcome {
                        closed: close_clicked,
                        notice: None,
                        added_pool: None,
                        updated_pool: None,
                    };
                }
                None => hub::Request::AddPoolKey {
                    plugin: self.plugin_id.clone(),
                    pool: self.pool.clone(),
                    req: AddPoolKeyRequest {
                        label: if trimmed_label.is_empty() {
                            self.default_label.into()
                        } else {
                            trimmed_label
                        },
                        secret: trimmed_secret,
                        weight: 1,
                        priority: 0,
                    },
                },
            };
            self.error = None;
            self.inflight = Some(PendingHubCall::start(tx, req));
        }

        PoolKeyModalOutcome {
            closed: close_clicked,
            notice: None,
            added_pool: None,
            updated_pool: None,
        }
    }
}
