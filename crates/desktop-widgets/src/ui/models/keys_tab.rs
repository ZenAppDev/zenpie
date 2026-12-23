use super::catalog::{auth_supports_api_key, login_methods, pool_health_status};
use super::login_sheet::LoginTargetSpec;
use super::pool_card::PoolCardSpec;
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, label, pointer_on_hover, scroll_column, state_layer_hover, tonal_section, weight,
};
use crate::ui::key_sheet::{
    PendingHubCall, format_extra_pool_subtitle, secret_placeholder_for_prefixes, sheet_error_box,
    sheet_ok_box,
};
use cpui::Ui;
use cpui_icons::IconName;
use std::collections::{BTreeMap, BTreeSet};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPoolKeyRequest, KeyPoolSpec, PoolKeyStatus, PoolStatus, ProviderModelFetchStatus,
    UpdatePoolKeyRequest,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum InlineKeyForm {
    Add { pool: String, prefixes: Vec<String> },
    Edit { pool: String, key: PoolKeyStatus },
}

#[derive(Clone, Default, PartialEq)]
pub struct KeysTabSnapshot {
    pub group_key: String,
    pub plugin_id: String,
    pub active_provider_id: String,
    pub variants: Vec<(String, String, Option<String>, Status, usize)>,
    pub active_name: String,
    pub active_protocols: Vec<String>,
    pub active_auth: Vec<String>,
    pub active_auth_labels: BTreeMap<String, String>,
    pub default_base_url: Option<String>,
    pub primary_pool: Option<PoolStatus>,
    pub extra_specs: Vec<KeyPoolSpec>,
    pub extra_pools: Vec<PoolStatus>,
    pub refreshing: bool,
    pub model_status: Option<ProviderModelFetchStatus>,
    pub model_count: usize,
    pub model_error: Option<String>,
    pub hide_accounts: bool,
}

pub enum KeysTabAction {
    OpenLogin(LoginTargetSpec),
}

#[derive(Debug, Default)]
pub struct ProviderKeysTabState {
    pub last_group_key: String,
    pub last_provider_id: String,
    pub active_form: Option<InlineKeyForm>,
    pub dialog_opened_in_ui: bool,
    pub confirm_delete_in_modal: bool,
    pub show_advanced: bool,
    pub label_text: String,
    pub secret_text: String,
    pub weight_text: String,
    pub priority_text: String,
    pub batch_mode: bool,
    pub batch_selected: BTreeSet<u64>,
    pub batch_confirm_delete: bool,
    pub extra_pools_expanded: bool,
    pub extra_pools_initialized: bool,
    pub probe_requested: bool,
    pub pending_submit: Option<PendingHubCall>,
    pub pending_batch: Vec<PendingHubCall>,
    pub form_error: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

impl ProviderKeysTabState {
    pub fn is_key_dialog_open(&self) -> bool {
        self.active_form.is_some() || self.dialog_opened_in_ui
    }

    pub fn sync_target(&mut self, snap: &KeysTabSnapshot) {
        let switched = self.last_group_key != snap.group_key
            || self.last_provider_id != snap.active_provider_id;
        if switched || !self.extra_pools_initialized {
            self.last_group_key = snap.group_key.clone();
            self.last_provider_id = snap.active_provider_id.clone();
            self.active_form = None;
            self.confirm_delete_in_modal = false;
            self.batch_mode = false;
            self.batch_selected.clear();
            self.batch_confirm_delete = false;
            self.probe_requested = false;
            self.pending_submit = None;
            self.form_error = None;
            self.error = None;
            self.notice = None;
            self.extra_pools_expanded = snap.extra_pools.iter().any(|p| !p.keys.is_empty());
            self.extra_pools_initialized = true;
        }
        if self.probe_requested && !snap.refreshing {
            self.probe_requested = false;
            match snap.model_status {
                Some(ProviderModelFetchStatus::Error) => {
                    self.error = Some(
                        snap.model_error
                            .clone()
                            .unwrap_or_else(|| "连接测试未通过，请检查密钥是否有效".into()),
                    );
                    self.notice = None;
                }
                _ => {
                    self.notice = Some(if snap.model_count > 0 {
                        format!("连接正常（可用模型 {} 个）", snap.model_count)
                    } else {
                        "连接请求已返回正常".into()
                    });
                    self.error = None;
                }
            }
        }
    }

    pub fn poll_pending(&mut self, ui: &mut Ui<'_>) {
        if let Some(call) = self.pending_submit.as_mut()
            && let Some(res) = call.poll(ui)
        {
            self.pending_submit = None;
            match res {
                Ok(Response::Added(msg)) => {
                    self.active_form = None;
                    self.confirm_delete_in_modal = false;
                    self.secret_text.clear();
                    self.notice = Some(msg);
                    self.form_error = None;
                    self.error = None;
                }
                Ok(_) => {
                    self.active_form = None;
                    self.confirm_delete_in_modal = false;
                    self.secret_text.clear();
                    self.notice = Some("已保存密钥".into());
                    self.form_error = None;
                    self.error = None;
                }
                Err(e) => self.form_error = Some(e),
            }
        }
        let mut remaining = Vec::new();
        for mut call in self.pending_batch.drain(..) {
            if let Some(res) = call.poll(ui) {
                if let Err(err) = res {
                    self.error = Some(err);
                }
            } else {
                remaining.push(call);
            }
        }
        self.pending_batch = remaining;
    }

    pub fn is_busy(&self) -> bool {
        self.pending_submit.is_some()
    }

    pub fn open_add_form(&mut self, pool: String, prefixes: Vec<String>) {
        self.form_error = None;
        self.confirm_delete_in_modal = false;
        self.show_advanced = false;
        self.label_text.clear();
        self.secret_text.clear();
        self.weight_text = "1".into();
        self.priority_text = "0".into();
        self.active_form = Some(InlineKeyForm::Add { pool, prefixes });
    }

    pub fn open_edit_form(&mut self, pool: String, key: PoolKeyStatus, pool_key_count: usize) {
        self.form_error = None;
        self.confirm_delete_in_modal = false;
        self.show_advanced = key.weight != 1 || key.priority != 0 || pool_key_count >= 2;
        self.label_text = key.label.clone();
        self.secret_text.clear();
        self.weight_text = key.weight.to_string();
        self.priority_text = key.priority.to_string();
        self.active_form = Some(InlineKeyForm::Edit { pool, key });
    }

    pub fn active_secret_placeholder(&self) -> String {
        match &self.active_form {
            Some(InlineKeyForm::Add { prefixes, .. }) => {
                secret_placeholder_for_prefixes(prefixes, false)
            }
            Some(InlineKeyForm::Edit { .. }) => "留空则保留当前已加密保存的密钥".into(),
            None => secret_placeholder_for_prefixes(&[], false),
        }
    }

    pub fn submit_inline_form(&mut self, tx: &UnboundedSender<Command>, snap: &KeysTabSnapshot) {
        let Some(form) = self.active_form.clone() else {
            return;
        };
        let lbl = self.label_text.trim().to_string();
        let secret = self.secret_text.trim().to_string();
        let w = self.weight_text.trim().parse::<u32>().unwrap_or(1).max(1);
        let prio = self.priority_text.trim().parse::<u32>().unwrap_or(0);

        let request = match form {
            InlineKeyForm::Add { pool, .. } => {
                if secret.is_empty() {
                    self.form_error = Some("请粘贴 API 密钥".into());
                    return;
                }
                Request::AddPoolKey {
                    plugin: snap.plugin_id.clone(),
                    pool,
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
                }
            }
            InlineKeyForm::Edit { pool, key } => Request::UpdatePoolKey {
                plugin: snap.plugin_id.clone(),
                pool,
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if lbl.is_empty() { key.label } else { lbl }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(w),
                    priority: Some(prio),
                },
            },
        };

        self.form_error = None;
        self.notice = None;
        self.pending_submit = Some(PendingHubCall::start(tx, request));
    }

    pub fn trigger_connectivity_test(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &KeysTabSnapshot,
    ) {
        self.probe_requested = true;
        self.error = None;
        self.notice = Some("正在测试接口连通性…".into());
        let _ = tx.send(Command::RefreshProviderModels {
            plugin_id: Some(snap.plugin_id.clone()),
            provider_id: Some(snap.active_provider_id.clone()),
            sync_routes: true,
        });
    }

    pub fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &KeysTabSnapshot,
    ) -> Option<KeysTabAction> {
        self.sync_target(snap);
        self.poll_pending(ui);

        let hover_bg = state_layer_hover(p, false);
        let mut action: Option<KeysTabAction> = None;

        scroll_column(ui).px(24.0).py(18.0).gap(16.0).show(|ui| {

            let oauth_methods = login_methods(&snap.active_auth);
            let supports_key = auth_supports_api_key(&snap.active_auth);
            if !oauth_methods.is_empty() {
                tonal_section(ui, p).p(16.0).show(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(12.0)
                        .show(|ui| {
                            ui.column().w_fill().gap(2.0).show(|ui| {
                                label(ui, type_scale::BODY, p.text_primary, "账号授权登录")
                                    .font_weight(weight(600));
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_secondary,
                                    if oauth_methods.iter().any(|m| m == "local_import") {
                                        if supports_key {
                                            "支持从本机客户端直接导入，或通过浏览器/设备码登录复用订阅额度，也可直接使用下方 API 密钥。"
                                        } else {
                                            "支持从本机客户端直接导入，或通过浏览器/设备码授权登录，令牌将自动刷新并在本地加密保存。"
                                        }
                                    } else if supports_key {
                                        "支持通过浏览器或设备码登录复用订阅额度，也可直接使用下方 API 密钥。"
                                    } else {
                                        "通过浏览器或设备码授权登录，令牌将自动刷新并在本地加密保存。"
                                    },
                                );
                            });
                            if ui.button("账号登录").primary().clicked() {
                                action = Some(KeysTabAction::OpenLogin(LoginTargetSpec {
                                    plugin_id: snap.plugin_id.clone(),
                                    provider_id: snap.active_provider_id.clone(),
                                    provider_name: snap.active_name.clone(),
                                    methods: oauth_methods.clone(),
                                    method_labels: snap.active_auth_labels.clone(),
                                }));
                            }
                        });
                });
            }

            if let Some(err) = &self.error {
                sheet_error_box(ui, p, err);
            }
            if let Some(ok) = &self.notice {
                sheet_ok_box(ui, p, ok);
            }


            let primary_key_summary = snap.primary_pool.as_ref().and_then(|kp| {
                let total = kp.keys.len();
                if total == 0 {
                    None
                } else {
                    let (_, healthy) = pool_health_status(&kp.keys);
                    Some(format!("{healthy}/{total} 把密钥可用"))
                }
            });
            self.render_pool_card(
                ui,
                tx,
                snap,
                PoolCardSpec {
                    palette: p,
                    section_idx: 0,
                    pool_name: &snap.active_provider_id,
                    title: "API 密钥".to_string(),
                    subtitle_tag: primary_key_summary,
                    description: None,
                    prefixes: &[],
                    console_url: None,
                    pool_status: snap.primary_pool.as_ref(),
                    can_add_key: supports_key,
                    is_primary: true,
                },
            );


            if !snap.extra_specs.is_empty() {
                let configured_extras = snap
                    .extra_specs
                    .iter()
                    .filter(|spec| {
                        snap.extra_pools
                            .iter()
                            .any(|kp| kp.pool == spec.pool && !kp.keys.is_empty())
                    })
                    .count();
                let summary_right = if configured_extras == 0 {
                    "未配置".to_string()
                } else {
                    format!("已配置 {configured_extras}/{}", snap.extra_specs.len())
                };

                ui.column().w_fill().gap(10.0).show(|ui| {
                    let (_, toggle_resp) = tonal_section(ui, p)
                        .px(16.0)
                        .py(12.0)
                        .flex_row()
                        .hover(|h| h.bg(hover_bg))
                        .items_center()
                        .justify_between()
                        .show_with_response(|ui| {
                            ui.row().items_center().gap(8.0).show(|ui| {
                                ui.icon(if self.extra_pools_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .size(14.0)
                                .text_color(c(p.text_secondary));
                                label(
                                    ui,
                                    type_scale::BODY,
                                    p.text_primary,
                                    "扩展密钥（余额查询专用，可选）",
                                )
                                .font_weight(weight(600));
                            });
                            label(ui, type_scale::SUB, p.text_secondary, &summary_right);
                        });
                    pointer_on_hover(ui, &toggle_resp);
                    if toggle_resp.clicked() {
                        self.extra_pools_expanded = !self.extra_pools_expanded;
                    }

                    if self.extra_pools_expanded {
                        for (idx, spec) in snap.extra_specs.iter().enumerate() {
                            let pool_st = snap.extra_pools.iter().find(|kp| kp.pool == spec.pool);
                            let sub_tag = format_extra_pool_subtitle(spec);
                            ui.key(&spec.pool, |ui| {
                                self.render_pool_card(
                                    ui,
                                    tx,
                                    snap,
                                    PoolCardSpec {
                                        palette: p,
                                        section_idx: idx + 1,
                                        pool_name: &spec.pool,
                                        title: spec.label.clone(),
                                        subtitle_tag: sub_tag,
                                        description: spec.description.as_deref(),
                                        prefixes: &spec.prefixes,
                                        console_url: spec.console_url.as_deref(),
                                        pool_status: pool_st,
                                        can_add_key: true,
                                        is_primary: false,
                                    },
                                );
                            });
                        }
                    }
                });
            }
        });

        self.render_key_editor_dialog(ui, p, tx, snap);

        action
    }
}
