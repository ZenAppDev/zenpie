use super::catalog::{
    ProviderBrandGroup, auth_supports_api_key, login_methods, pool_health_status,
};
use super::login_sheet::LoginTargetSpec;
use super::pool_card::PoolCardSpec;
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    ContainerDynExt, c, label, pointer_on_hover, scroll_column, state_layer_hover, tonal_section,
    weight,
};
use crate::ui::key_sheet::{
    PendingHubCall, format_extra_pool_subtitle, secret_placeholder_for_prefixes, sheet_error_box,
    sheet_ok_box,
};
use crate::ui::state::LiveMatrix;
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

fn oauth_description(has_local: bool, supports_key: bool) -> &'static str {
    match (has_local, supports_key) {
        (true, true) => {
            "支持从本机客户端直接导入，或通过浏览器/设备码登录复用订阅额度，也可直接使用下方 API 密钥。"
        }
        (true, false) => {
            "支持从本机客户端直接导入，或通过浏览器/设备码授权登录，令牌将自动刷新并在本地加密保存。"
        }
        (false, true) => "支持通过浏览器或设备码登录复用订阅额度，也可直接使用下方 API 密钥。",
        (false, false) => "通过浏览器或设备码授权登录，令牌将自动刷新并在本地加密保存。",
    }
}

impl ProviderKeysTabState {
    pub fn is_key_dialog_open(&self) -> bool {
        self.active_form.is_some() || self.dialog_opened_in_ui
    }

    pub fn sync_target(&mut self, snap: &KeysTabSnapshot) {
        if self.last_group_key != snap.group_key
            || self.last_provider_id != snap.active_provider_id
            || !self.extra_pools_initialized
        {
            *self = Self {
                last_group_key: snap.group_key.clone(),
                last_provider_id: snap.active_provider_id.clone(),
                extra_pools_expanded: snap.extra_pools.iter().any(|p| !p.keys.is_empty()),
                extra_pools_initialized: true,
                ..Default::default()
            };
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
                Ok(r) => {
                    self.active_form = None;
                    self.confirm_delete_in_modal = false;
                    self.secret_text.clear();
                    self.form_error = None;
                    self.error = None;
                    self.notice = Some(match r {
                        Response::Added(msg) => msg,
                        _ => "已保存密钥".into(),
                    });
                }
                Err(e) => self.form_error = Some(e),
            }
        }
        self.pending_batch.retain_mut(|call| match call.poll(ui) {
            Some(Err(e)) => {
                self.error = Some(e);
                false
            }
            Some(Ok(_)) => false,
            None => true,
        });
    }

    pub fn is_busy(&self) -> bool {
        self.pending_submit.is_some()
    }

    fn reset_form(
        &mut self,
        label: String,
        weight: String,
        prio: String,
        adv: bool,
        form: InlineKeyForm,
    ) {
        self.form_error = None;
        self.confirm_delete_in_modal = false;
        self.show_advanced = adv;
        self.label_text = label;
        self.secret_text.clear();
        self.weight_text = weight;
        self.priority_text = prio;
        self.active_form = Some(form);
    }

    pub fn open_add_form(&mut self, pool: String, prefixes: Vec<String>) {
        self.reset_form(
            String::new(),
            "1".into(),
            "0".into(),
            false,
            InlineKeyForm::Add { pool, prefixes },
        );
    }

    pub fn open_edit_form(&mut self, pool: String, key: PoolKeyStatus, pool_key_count: usize) {
        let adv = key.weight != 1 || key.priority != 0 || pool_key_count >= 2;
        self.reset_form(
            key.label.clone(),
            key.weight.to_string(),
            key.priority.to_string(),
            adv,
            InlineKeyForm::Edit { pool, key },
        );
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
        let weight = self.weight_text.trim().parse::<u32>().unwrap_or(1).max(1);
        let priority = self.priority_text.trim().parse::<u32>().unwrap_or(0);
        let request = match form {
            InlineKeyForm::Add { .. } if secret.is_empty() => {
                self.form_error = Some("请粘贴 API 密钥".into());
                return;
            }
            InlineKeyForm::Add { pool, .. } => Request::AddPoolKey {
                plugin: snap.plugin_id.clone(),
                pool,
                req: AddPoolKeyRequest {
                    label: if lbl.is_empty() {
                        "default".into()
                    } else {
                        lbl
                    },
                    secret,
                    weight,
                    priority,
                },
            },
            InlineKeyForm::Edit { pool, key } => Request::UpdatePoolKey {
                plugin: snap.plugin_id.clone(),
                pool,
                key_id: key.id,
                req: UpdatePoolKeyRequest {
                    label: Some(if lbl.is_empty() { key.label } else { lbl }),
                    secret: (!secret.is_empty()).then_some(secret),
                    weight: Some(weight),
                    priority: Some(priority),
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
        let mut action = None;

        scroll_column(ui).px(24.0).py(18.0).gap(16.0).show(|ui| {
            let oauth_methods = login_methods(&snap.active_auth);
            let supports_key = auth_supports_api_key(&snap.active_auth);
            if !oauth_methods.is_empty() {
                let desc = oauth_description(
                    oauth_methods.iter().any(|m| m == "local_import"),
                    supports_key,
                );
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
                                label(ui, type_scale::SUB, p.text_secondary, desc);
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
            let primary_sub = snap
                .primary_pool
                .as_ref()
                .filter(|kp| !kp.keys.is_empty())
                .map(|kp| {
                    let (_, healthy) = pool_health_status(&kp.keys);
                    format!("{healthy}/{} 把密钥可用", kp.keys.len())
                });
            self.render_pool_card(
                ui,
                tx,
                snap,
                PoolCardSpec {
                    palette: p,
                    section_idx: 0,
                    pool_name: &snap.active_provider_id,
                    title: "API 密钥".into(),
                    subtitle_tag: primary_sub,
                    description: None,
                    prefixes: &[],
                    console_url: None,
                    pool_status: snap.primary_pool.as_ref(),
                    can_add_key: supports_key,
                    is_primary: true,
                },
            );
            if !snap.extra_specs.is_empty() {
                let configured = snap
                    .extra_specs
                    .iter()
                    .filter(|s| {
                        snap.extra_pools
                            .iter()
                            .any(|kp| kp.pool == s.pool && !kp.keys.is_empty())
                    })
                    .count();
                let right = if configured == 0 {
                    "未配置".into()
                } else {
                    format!("已配置 {configured}/{}", snap.extra_specs.len())
                };
                ui.column().w_fill().gap(10.0).show(|ui| {
                    let (_, resp) = tonal_section(ui, p)
                        .px(16.0)
                        .py(12.0)
                        .flex_row()
                        .hover(|h| h.bg(hover_bg))
                        .items_center()
                        .justify_between()
                        .show_with_response(|ui| {
                            ui.row().items_center().gap(8.0).show(|ui| {
                                let icon = if self.extra_pools_expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                };
                                ui.icon(icon).size(14.0).text_color(c(p.text_secondary));
                                label(
                                    ui,
                                    type_scale::BODY,
                                    p.text_primary,
                                    "扩展密钥（余额查询专用，可选）",
                                )
                                .font_weight(weight(600));
                            });
                            label(ui, type_scale::SUB, p.text_secondary, &right);
                        });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        self.extra_pools_expanded = !self.extra_pools_expanded;
                    }
                    if self.extra_pools_expanded {
                        for (idx, spec) in snap.extra_specs.iter().enumerate() {
                            let pool_st = snap.extra_pools.iter().find(|kp| kp.pool == spec.pool);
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
                                        subtitle_tag: format_extra_pool_subtitle(spec),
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

pub fn build_keys_tab_snapshot(
    shell: &ShellView,
    live: &LiveMatrix,
    group: &ProviderBrandGroup,
    active_provider_id: &str,
) -> KeysTabSnapshot {
    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == active_provider_id)
        .or_else(|| group.variants.first());
    let variants = group
        .variants
        .iter()
        .map(|v| {
            let keys = live
                .keypools
                .iter()
                .find(|kp| kp.plugin == v.cap.plugin_id && kp.pool == v.cap.provider_id)
                .map_or(&[][..], |kp| kp.keys.as_slice());
            (
                v.cap.provider_id.clone(),
                v.plan_title.clone(),
                v.region_badge.clone(),
                pool_health_status(keys).0,
                keys.len(),
            )
        })
        .collect();
    let (
        active_pid,
        active_name,
        active_protocols,
        active_auth,
        active_auth_labels,
        default_base_url,
    ) = match active_var {
        Some(v) => {
            let labels = v
                .cap
                .auth_methods
                .iter()
                .filter(|m| !m.id.trim().is_empty() && !m.label.trim().is_empty())
                .map(|m| (m.id.trim().into(), m.label.trim().into()))
                .collect();
            let name = if v.cap.name.trim().is_empty() {
                v.cap.provider_id.clone()
            } else {
                v.cap.name.clone()
            };
            (
                v.cap.provider_id.clone(),
                name,
                v.cap.protocols.clone(),
                v.cap.auth.clone(),
                labels,
                v.cap.default_base_url.clone(),
            )
        }
        None => (
            active_provider_id.into(),
            group.title.clone(),
            Vec::new(),
            vec!["api_key".into()],
            BTreeMap::new(),
            None,
        ),
    };
    let primary_pool = live
        .keypools
        .iter()
        .find(|kp| kp.plugin == group.plugin_id && kp.pool == active_pid)
        .cloned();
    let extra_pools = live
        .keypools
        .iter()
        .filter(|kp| {
            kp.plugin == group.plugin_id && group.extra_pools.iter().any(|s| s.pool == kp.pool)
        })
        .cloned()
        .collect();
    let entry = live
        .provider_models
        .providers
        .iter()
        .find(|e| e.plugin_id == group.plugin_id && e.provider_id == active_pid);

    KeysTabSnapshot {
        group_key: group.key.clone(),
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_pid,
        variants,
        active_name,
        active_protocols,
        active_auth,
        active_auth_labels,
        default_base_url,
        primary_pool,
        extra_specs: group.extra_pools.clone(),
        extra_pools,
        refreshing: live.provider_models_refreshing,
        model_status: entry.map(|e| e.status),
        model_count: entry.map_or(0, |e| e.models.len()),
        model_error: entry.and_then(|e| e.error.clone()),
        hide_accounts: shell.hide_accounts(),
    }
}
