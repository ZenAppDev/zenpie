//! Right workspace Tab 1 (`密钥与接入`) on `模型供应商`:
//! - Plan/region pills at top (e.g. PAYG / Token Plan / regional endpoints)
//! - OAuth / Device-Code login banner opening `460px` `login_sheet.rs`
//! - Inline API key management (`+ 添加密钥` expands inline `surface_container_low` row)
//! - 1-click connectivity test (`测试连接`) & `轮询 / 顺次优先` strategy toggle
//! - `>= 3` keys reveals `批量选择` toolbar (batch test / reset weights / 2-step delete)
//! - Collapsible secondary/quota secret pools below

use std::collections::BTreeSet;

use cpui::Ui;
use cpui_icons::IconName;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    AddPoolKeyRequest, KeyPoolSpec, PoolKeyStatus, PoolStatus, ProviderModelFetchStatus,
    UpdatePoolKeyRequest,
};

use super::catalog::{
    ProviderBrandGroup, auth_supports_api_key, login_methods, pool_health_status,
};
use super::login_sheet::LoginTargetSpec;
use super::pool_card::PoolCardSpec;
use crate::hub::{Request, Response};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, label, pointer_on_hover, scroll_column, section_heading, state_layer_hover,
    subtle_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{
    PendingHubCall, format_extra_pool_subtitle, format_protocols_line,
    secret_placeholder_for_prefixes, sheet_error_box, sheet_ok_box,
};
use crate::ui::state::LiveMatrix;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum InlineKeyForm {
    Add { pool: String, prefixes: Vec<String> },
    Edit { pool: String, key: PoolKeyStatus },
}

#[derive(Clone, PartialEq)]
pub(super) struct KeysTabSnapshot {
    pub(super) group_key: String,
    pub(super) plugin_id: String,
    pub(super) active_provider_id: String,
    pub(super) variants: Vec<(String, String, Option<String>, Status, usize)>,
    pub(super) active_name: String,
    pub(super) active_protocols: Vec<String>,
    pub(super) active_auth: Vec<String>,
    pub(super) default_base_url: Option<String>,
    pub(super) primary_pool: Option<PoolStatus>,
    pub(super) extra_specs: Vec<KeyPoolSpec>,
    pub(super) extra_pools: Vec<PoolStatus>,
    pub(super) refreshing: bool,
    pub(super) model_status: Option<ProviderModelFetchStatus>,
    pub(super) model_count: usize,
    pub(super) model_error: Option<String>,
    pub(super) hide_accounts: bool,
}

pub(super) enum KeysTabAction {
    SelectPlan {
        group_key: String,
        provider_id: String,
    },
    OpenLogin(LoginTargetSpec),
}

/// Persistent immediate-mode state for Tab 1 (`密钥与接入`).
#[derive(Debug, Default)]
pub(super) struct ProviderKeysTabState {
    last_group_key: String,
    last_provider_id: String,
    pub(super) active_form: Option<InlineKeyForm>,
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
            self.batch_mode = false;
            self.batch_selected.clear();
            self.batch_confirm_delete = false;
            self.probe_requested = false;
            self.pending_submit = None;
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
                    self.secret_text.clear();
                    self.notice = Some(msg);
                    self.error = None;
                }
                Ok(_) => {
                    self.active_form = None;
                    self.secret_text.clear();
                    self.notice = Some("已保存密钥".into());
                    self.error = None;
                }
                Err(e) => self.error = Some(e),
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
        self.error = None;
        self.notice = None;
        self.show_advanced = false;
        self.label_text = "default".into();
        self.secret_text.clear();
        self.weight_text = "1".into();
        self.priority_text = "0".into();
        self.active_form = Some(InlineKeyForm::Add { pool, prefixes });
    }

    pub(super) fn open_edit_form(&mut self, pool: String, key: PoolKeyStatus) {
        self.error = None;
        self.notice = None;
        self.show_advanced = key.weight != 1 || key.priority != 0;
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
            Some(InlineKeyForm::Edit { .. }) => secret_placeholder_for_prefixes(&[], true),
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
                    self.error = Some("请粘贴 API 密钥".into());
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

        self.error = None;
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
            // 1. Plan / Region selector pills when brand has multiple variants
            if snap.variants.len() > 1 {
                ui.column().w_fill().gap(6.0).children(|ui| {
                    label(ui, type_scale::CAPTION, p.text_secondary, "选择套餐或站点区域")
                        .font_weight(weight(600));
                    ui.flow().w_fill().gap(8.0).children(|ui| {
                        for (prov_id, plan_title, region, st, kcount) in &snap.variants {
                            let active = prov_id == &snap.active_provider_id;
                            let pill_label = match region {
                                Some(reg) => format!("{plan_title} · {reg}"),
                                None => plan_title.clone(),
                            };
                            ui.key(prov_id, |ui| {
                                let (_, resp) = ui
                                    .row()
                                    .px(12.0)
                                    .py(6.0)
                                    .gap(7.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(if active {
                                        p.primary_container
                                    } else {
                                        p.surface_container
                                    }))
                                    .border(
                                        1.0,
                                        c(if active {
                                            p.border_strong
                                        } else {
                                            p.hairline
                                        }),
                                    )
                                    .when(!active, |d| d.hover(|h| h.bg(hover_bg)))
                                    .items_center()
                                    .children_with_response(|ui| {
                                        dot(ui, p, *st);
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            if active {
                                                p.on_primary_container
                                            } else {
                                                p.text_primary
                                            },
                                            &pill_label,
                                        )
                                        .font_weight(weight(if active { 600 } else { 500 }));
                                        if *kcount > 0 {
                                            subtle_pill(ui, p, format!("{kcount} 密钥"));
                                        }
                                    });
                                pointer_on_hover(ui, &resp);
                                if resp.clicked() {
                                    action = Some(KeysTabAction::SelectPlan {
                                        group_key: snap.group_key.clone(),
                                        provider_id: prov_id.clone(),
                                    });
                                }
                            });
                        }
                    });
                });
            }

            // 2. OAuth / Device-Code login banner when supported
            let oauth_methods = login_methods(&snap.active_auth);
            let supports_key = auth_supports_api_key(&snap.active_auth);
            if !oauth_methods.is_empty() {
                tonal_section(ui, p).p(14.0).children(|ui| {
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
                                    if supports_key {
                                        "支持通过浏览器或设备码登录复用订阅额度，也可直接使用下方 API 密钥。"
                                    } else {
                                        "通过浏览器或设备码授权登录，令牌将自动刷新并在本地加密保存。"
                                    },
                                );
                            });
                            if ui.button("账号登录").primary().small().clicked() {
                                action = Some(KeysTabAction::OpenLogin(LoginTargetSpec {
                                    plugin_id: snap.plugin_id.clone(),
                                    provider_id: snap.active_provider_id.clone(),
                                    provider_name: snap.active_name.clone(),
                                    methods: oauth_methods.clone(),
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

            // 3. Primary inline API keys card
            let mut desc_parts = vec![format!(
                "接口格式：{}",
                format_protocols_line(&snap.active_protocols)
            )];
            if let Some(url) = snap
                .default_base_url
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                desc_parts.push(url.to_string());
            }
            let primary_desc = desc_parts.join(" · ");
            self.render_pool_card(
                ui,
                tx,
                snap,
                PoolCardSpec {
                    palette: p,
                    section_idx: 0,
                    pool_name: &snap.active_provider_id,
                    title: "API 密钥".to_string(),
                    subtitle_tag: None,
                    description: Some(&primary_desc),
                    prefixes: &[],
                    console_url: None,
                    pool_status: snap.primary_pool.as_ref(),
                    can_add_key: supports_key,
                    is_primary: true,
                },
            );

            // 4. Collapsible secondary / quota secret pools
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

                ui.column().w_fill().gap(12.0).children(|ui| {
                    let (_, toggle_resp) = ui
                        .row()
                        .w_fill()
                        .px(14.0)
                        .py(11.0)
                        .rounded(size::CARD_RADIUS)
                        .bg(c(p.surface_container))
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
                                section_heading(
                                    ui,
                                    p,
                                    IconName::Settings,
                                    format!(
                                        "附加密钥与额度查询（已配置 {configured_extras} / {}）",
                                        snap.extra_specs.len()
                                    ),
                                    |_| {},
                                );
                            });
                            label(
                                ui,
                                type_scale::SUB,
                                p.accent_text(),
                                if self.extra_pools_expanded {
                                    "收起"
                                } else {
                                    "展开设置"
                                },
                            );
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
                                ui.row().w_fill().gap(12.0).children(|ui| {
                                    ui.column().w(2.0).h_fill().bg(c(p.hairline));
                                    ui.column().w_fill().children(|ui| {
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
                                });
                            });
                        }
                    }
                });
            }
        });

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

    let (active_pid, active_name, active_protocols, active_auth, default_base_url) =
        if let Some(v) = active_var {
            (
                v.cap.provider_id.clone(),
                if v.cap.name.trim().is_empty() {
                    v.cap.provider_id.clone()
                } else {
                    v.cap.name.clone()
                },
                v.cap.protocols.clone(),
                v.cap.auth.clone(),
                v.cap.default_base_url.clone(),
            )
        } else {
            (
                active_provider_id.to_string(),
                group.title.clone(),
                Vec::new(),
                vec!["api_key".into()],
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

    KeysTabSnapshot {
        group_key: group.key.clone(),
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_pid,
        variants,
        active_name,
        active_protocols,
        active_auth,
        default_base_url,
        primary_pool,
        extra_specs: group.extra_pools.clone(),
        extra_pools,
        refreshing: live.provider_models_refreshing,
        model_status: models_entry.map(|e| e.status),
        model_count: models_entry.map_or(0, |e| e.models.len()),
        model_error: models_entry.and_then(|e| e.error.clone()),
        hide_accounts: shell.hide_accounts(),
    }
}
