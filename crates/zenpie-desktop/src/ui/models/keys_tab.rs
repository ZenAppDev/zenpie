//! Right workspace Tab 1 (`密钥与接入`) on `模型供应商`:
//! - Plan/region pills at top (e.g. PAYG / Token Plan / regional endpoints)
//! - OAuth / Device-Code login banner opening `460px` `login_sheet.rs`
//! - API key management (`+ 添加密钥` & row edit open centered `provider-key-editor-modal`)
//! - `轮询 / 顺次优先` strategy dropdown & `>= 3` keys `批量管理` toolbar
//! - Collapsible secondary/quota secret pools below

use std::collections::{BTreeMap, BTreeSet};

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPoolKeyRequest, KeyPoolSpec, PoolKeyStatus, PoolStatus, ProviderModelFetchStatus,
    ProviderQuotaEntry, UpdatePoolKeyRequest,
};

use super::catalog::{
    ProviderBrandGroup, auth_supports_api_key, login_methods, pool_health_status,
};
use super::login_sheet::LoginTargetSpec;
use super::pool_card::PoolCardSpec;
use super::quota_card::{
    ProviderQuotaCardAction, render_provider_quota_card, resolve_provider_quota_entry,
};
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, label, pointer_on_hover, scroll_column, state_layer_hover, tonal_section, weight,
};
use crate::ui::key_sheet::{
    PendingHubCall, format_extra_pool_subtitle, secret_placeholder_for_prefixes, sheet_error_box,
    sheet_ok_box,
};
use crate::ui::state::LiveMatrix;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InlineKeyForm {
    Add { pool: String, prefixes: Vec<String> },
    Edit { pool: String, key: PoolKeyStatus },
}

#[derive(Clone, Default, PartialEq)]
pub(super) struct KeysTabSnapshot {
    pub(super) group_key: String,
    pub(super) plugin_id: String,
    pub(super) active_provider_id: String,
    pub(super) variants: Vec<(String, String, Option<String>, Status, usize)>,
    pub(super) active_name: String,
    pub(super) active_protocols: Vec<String>,
    pub(super) active_auth: Vec<String>,
    pub(super) active_auth_labels: BTreeMap<String, String>,
    pub(super) default_base_url: Option<String>,
    pub(super) primary_pool: Option<PoolStatus>,
    pub(super) extra_specs: Vec<KeyPoolSpec>,
    pub(super) extra_pools: Vec<PoolStatus>,
    pub(super) refreshing: bool,
    pub(super) model_status: Option<ProviderModelFetchStatus>,
    pub(super) model_count: usize,
    pub(super) model_error: Option<String>,
    pub(super) quota_supported: bool,
    pub(super) quota_entry: Option<ProviderQuotaEntry>,
    pub(super) quota_fetched_at: Option<u64>,
    pub(super) quotas_loading: bool,
    pub(super) hide_accounts: bool,
}

pub(super) enum KeysTabAction {
    OpenLogin(LoginTargetSpec),
    RefreshQuotas,
}

/// Persistent immediate-mode state for Tab 1 (`密钥与接入`).
#[derive(Debug, Default)]
pub(super) struct ProviderKeysTabState {
    last_group_key: String,
    last_provider_id: String,
    pub(super) active_form: Option<InlineKeyForm>,
    pub(super) dialog_opened_in_ui: bool,
    pub(super) confirm_delete_in_modal: bool,
    pub(super) show_advanced: bool,
    pub(super) label_text: String,
    pub(super) secret_text: String,
    pub(super) weight_text: String,
    pub(super) priority_text: String,
    pub(super) batch_mode: bool,
    pub(super) batch_selected: BTreeSet<u64>,
    pub(super) batch_confirm_delete: bool,
    pub(super) extra_pools_expanded: bool,
    extra_pools_initialized: bool,
    pub(super) probe_requested: bool,
    pub(super) pending_submit: Option<PendingHubCall>,
    pub(super) pending_batch: Vec<PendingHubCall>,
    pub(super) form_error: Option<String>,
    pub(super) error: Option<String>,
    pub(super) notice: Option<String>,
}

impl ProviderKeysTabState {
    pub(super) fn sync_target(&mut self, snap: &KeysTabSnapshot) {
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

    pub(super) fn poll_pending(&mut self, ui: &mut Ui<'_>) {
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

    pub(super) fn is_busy(&self) -> bool {
        self.pending_submit.is_some()
    }

    pub(super) fn open_add_form(&mut self, pool: String, prefixes: Vec<String>) {
        self.form_error = None;
        self.confirm_delete_in_modal = false;
        self.show_advanced = false;
        self.label_text.clear();
        self.secret_text.clear();
        self.weight_text = "1".into();
        self.priority_text = "0".into();
        self.active_form = Some(InlineKeyForm::Add { pool, prefixes });
    }

    pub(super) fn open_edit_form(
        &mut self,
        pool: String,
        key: PoolKeyStatus,
        pool_key_count: usize,
    ) {
        self.form_error = None;
        self.confirm_delete_in_modal = false;
        self.show_advanced = key.weight != 1 || key.priority != 0 || pool_key_count >= 2;
        self.label_text = key.label.clone();
        self.secret_text.clear();
        self.weight_text = key.weight.to_string();
        self.priority_text = key.priority.to_string();
        self.active_form = Some(InlineKeyForm::Edit { pool, key });
    }

    pub(super) fn active_secret_placeholder(&self) -> String {
        match &self.active_form {
            Some(InlineKeyForm::Add { prefixes, .. }) => {
                secret_placeholder_for_prefixes(prefixes, false)
            }
            Some(InlineKeyForm::Edit { .. }) => "留空则保留当前已加密保存的密钥".into(),
            None => secret_placeholder_for_prefixes(&[], false),
        }
    }

    pub(super) fn submit_inline_form(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &KeysTabSnapshot,
    ) {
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

    pub(super) fn trigger_connectivity_test(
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

    pub(super) fn render(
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

        scroll_column(ui).px(24.0).py(18.0).gap(16.0).children(|ui| {
            // 1. OAuth / Device-Code login banner when supported
            let oauth_methods = login_methods(&snap.active_auth);
            let supports_key = auth_supports_api_key(&snap.active_auth);
            if !oauth_methods.is_empty() {
                tonal_section(ui, p).p(16.0).children(|ui| {
                    ui.row()
                        .w_fill()
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(12.0)
                        .children(|ui| {
                            ui.column().w_fill().gap(2.0).children(|ui| {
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

            // 2. Primary inline API keys card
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

            // 2b. Live provider quota & account balance card (`套餐额度与账户余额`)
            if let Some(q_act) = render_provider_quota_card(ui, p, snap) {
                match q_act {
                    ProviderQuotaCardAction::RefreshQuotas => {
                        action = Some(KeysTabAction::RefreshQuotas);
                    }
                    ProviderQuotaCardAction::OpenQuotaPoolAdd { pool, prefixes } => {
                        self.extra_pools_expanded = true;
                        self.open_add_form(pool, prefixes);
                    }
                }
            }

            // 3. Collapsible secondary / quota secret pools (quiet single-line expandable strip)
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

                ui.column().w_fill().gap(10.0).children(|ui| {
                    let (_, toggle_resp) = tonal_section(ui, p)
                        .px(16.0)
                        .py(12.0)
                        .flex_row()
                        .hover(|h| h.bg(hover_bg))
                        .items_center()
                        .justify_between()
                        .children_with_response(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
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

pub(super) fn build_keys_tab_snapshot(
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

    let variants: Vec<(String, String, Option<String>, Status, usize)> = group
        .variants
        .iter()
        .map(|v| {
            let keys: &[PoolKeyStatus] = live
                .keypools
                .iter()
                .find(|kp| kp.plugin == v.cap.plugin_id && kp.pool == v.cap.provider_id)
                .map_or(&[], |kp| kp.keys.as_slice());
            let (st, _) = pool_health_status(keys);
            (
                v.cap.provider_id.clone(),
                v.plan_title.clone(),
                v.region_badge.clone(),
                st,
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
    ) = if let Some(v) = active_var {
        let auth_labels: BTreeMap<String, String> = v
            .cap
            .auth_methods
            .iter()
            .filter(|m| !m.id.trim().is_empty() && !m.label.trim().is_empty())
            .map(|m| (m.id.trim().to_string(), m.label.trim().to_string()))
            .collect();
        (
            v.cap.provider_id.clone(),
            if v.cap.name.trim().is_empty() {
                v.cap.provider_id.clone()
            } else {
                v.cap.name.clone()
            },
            v.cap.protocols.clone(),
            v.cap.auth.clone(),
            auth_labels,
            v.cap.default_base_url.clone(),
        )
    } else {
        (
            active_provider_id.to_string(),
            group.title.clone(),
            Vec::new(),
            vec!["api_key".into()],
            BTreeMap::new(),
            None,
        )
    };

    let primary_pool = live
        .keypools
        .iter()
        .find(|kp| kp.plugin == group.plugin_id && kp.pool == active_pid)
        .cloned();
    let extra_pools: Vec<PoolStatus> = live
        .keypools
        .iter()
        .filter(|kp| {
            kp.plugin == group.plugin_id
                && group.extra_pools.iter().any(|spec| spec.pool == kp.pool)
        })
        .cloned()
        .collect();
    let models_entry = live
        .provider_models
        .providers
        .iter()
        .find(|e| e.plugin_id == group.plugin_id && e.provider_id == active_pid);

    let sibling_pids: Vec<String> = group
        .variants
        .iter()
        .map(|v| v.cap.provider_id.clone())
        .collect();
    let quota_entry = live.provider_quotas.as_ref().and_then(|resp| {
        resolve_provider_quota_entry(resp, &group.plugin_id, &active_pid, &sibling_pids).cloned()
    });
    let quota_supported = active_var
        .and_then(|v| v.cap.quota_supported)
        .unwrap_or(false)
        || group
            .extra_pools
            .iter()
            .any(|spec| spec.purpose.as_deref() == Some("quota"))
        || quota_entry
            .as_ref()
            .is_some_and(|e| !matches!(e.status, zenpie_api::ProviderQuotaStatus::Unsupported));
    let quota_fetched_at = live
        .provider_quotas
        .as_ref()
        .map(|r| r.fetched_at)
        .or(live.provider_quotas_fetched_at);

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
        model_status: models_entry.map(|e| e.status),
        model_count: models_entry.map_or(0, |e| e.models.len()),
        model_error: models_entry.and_then(|e| e.error.clone()),
        quota_supported,
        quota_entry,
        quota_fetched_at,
        quotas_loading: live.provider_quotas_loading,
        hide_accounts: shell.hide_accounts(),
    }
}
