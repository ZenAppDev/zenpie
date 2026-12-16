//! Shared centered modal for adding or editing a single encrypted KeyPool entry
//! (reused by declarative `FieldKind::Secret` forms and Usage quota management-key setup).

use cpui::{Color, Place, Ui};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{AddPoolKeyRequest, PoolKeyStatus, UpdatePoolKeyRequest};

use super::PendingHubCall;
use crate::hub;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, hairline_h, label};
use crate::ui::motion::overlay_shadow;

/// Single-frame outcome returned by [`PoolKeyModalState::render`].
pub(in crate::ui) struct PoolKeyModalOutcome {
    pub(in crate::ui) closed: bool,
    pub(in crate::ui) notice: Option<String>,
    /// Populated when a new key was added successfully.
    pub(in crate::ui) added_pool: Option<String>,
    /// Populated when an existing key was updated successfully.
    pub(in crate::ui) updated_pool: Option<String>,
}

/// Reusable modal state for adding/updating a single key in a plugin KeyPool.
pub(in crate::ui) struct PoolKeyModalState {
    pub(in crate::ui) plugin_id: String,
    pub(in crate::ui) pool: String,
    pub(in crate::ui) title: String,
    pub(in crate::ui) description: Option<String>,
    pub(in crate::ui) secret_placeholder: String,
    pub(in crate::ui) default_label: &'static str,
    pub(in crate::ui) edit_key_id: Option<u64>,
    pub(in crate::ui) label_input: String,
    pub(in crate::ui) secret_input: String,
    pub(in crate::ui) error: Option<String>,
    inflight: Option<PendingHubCall>,
}

impl PoolKeyModalState {
    pub(in crate::ui) fn new_add(plugin_id: String, pool: String, title: String) -> Self {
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

    pub(in crate::ui) fn with_description(mut self, desc: impl Into<String>) -> Self {
        self.description = Some(desc.into());
        self
    }

    pub(in crate::ui) fn with_secret_placeholder(mut self, placeholder: impl Into<String>) -> Self {
        self.secret_placeholder = placeholder.into();
        self
    }

    pub(in crate::ui) fn new_edit(plugin_id: String, pool: String, key: &PoolKeyStatus) -> Self {
        Self {
            plugin_id,
            pool,
            title: "修改密钥".into(),
            description: None,
            secret_placeholder: "留空则仅修改备注名称".into(),
            default_label: "默认密钥",
            edit_key_id: Some(key.id),
            label_input: key.label.clone(),
            secret_input: String::new(),
            error: None,
            inflight: None,
        }
    }

    pub(in crate::ui) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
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
                Err(err) => {
                    self.error = Some(err);
                }
            }
        }

        let busy = self.inflight.is_some();
        let is_edit = self.edit_key_id.is_some();
        let scrim = Color::hex(0x000000).alpha(if p.is_dark() { 0.56 } else { 0.35 });
        let (blur, oy, shadow_col) = overlay_shadow(p);
        let mut close_clicked = false;
        let mut submit_clicked = false;

        ui.overlay(Place::Fill)
            .center()
            .p(24.0)
            .bg(scrim)
            .children(|ui| {
                ui.column()
                    .w(440.0)
                    .max_w(480.0)
                    .p(22.0)
                    .gap(12.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c(p.elevated))
                    .border(1.0, c(p.border_strong))
                    .shadow(blur, oy, shadow_col)
                    .children(|ui| {
                        label(ui, type_scale::H1, p.text_primary, &self.title).w_fill();
                        if let Some(desc) = &self.description {
                            label(ui, type_scale::SUB, p.text_secondary, desc).w_fill();
                        }
                        if let Some(err) = &self.error {
                            ui.column()
                                .w_fill()
                                .p(10.0)
                                .rounded(8.0)
                                .bg(c(p.error_soft))
                                .children(|ui| {
                                    label(ui, type_scale::SUB, p.error, err).w_fill();
                                });
                        }
                        label(ui, type_scale::SUB, p.text_secondary, "备注名称（选填）");
                        ui.text_input(&mut self.label_input)
                            .placeholder("例如：个人账号 / 团队密钥")
                            .w_fill();
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_secondary,
                            if is_edit {
                                "新密钥值（留空则仅修改备注）"
                            } else {
                                "密钥值（本地加密保存）"
                            },
                        );
                        let secret_resp = ui
                            .text_input(&mut self.secret_input)
                            .placeholder(&self.secret_placeholder)
                            .password()
                            .revealable()
                            .w_fill()
                            .response();
                        if secret_resp.submitted() {
                            submit_clicked = true;
                        }

                        hairline_h(ui, p);
                        ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                            if ui.button("取消").ghost().disabled(busy).clicked() {
                                close_clicked = true;
                            }
                            if ui
                                .button(if busy { "保存中…" } else { "保存密钥" })
                                .primary()
                                .disabled(busy)
                                .clicked()
                            {
                                submit_clicked = true;
                            }
                        });
                    });
            });

        if ui.take_key(cpui::Key::Escape) && !busy {
            close_clicked = true;
        }

        if submit_clicked && !busy {
            let trimmed_label = self.label_input.trim().to_string();
            let trimmed_secret = self.secret_input.trim().to_string();
            if let Some(key_id) = self.edit_key_id {
                let req = hub::Request::UpdatePoolKey {
                    plugin: self.plugin_id.clone(),
                    pool: self.pool.clone(),
                    key_id,
                    req: UpdatePoolKeyRequest {
                        label: Some(trimmed_label),
                        secret: (!trimmed_secret.is_empty()).then_some(trimmed_secret),
                        weight: None,
                        priority: None,
                    },
                };
                self.error = None;
                self.inflight = Some(PendingHubCall::start(tx, req));
            } else if trimmed_secret.is_empty() {
                self.error = Some("请填写密钥值".into());
            } else {
                let req = hub::Request::AddPoolKey {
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
                };
                self.error = None;
                self.inflight = Some(PendingHubCall::start(tx, req));
            }
        }

        PoolKeyModalOutcome {
            closed: close_clicked,
            notice: None,
            added_pool: None,
            updated_pool: None,
        }
    }
}
