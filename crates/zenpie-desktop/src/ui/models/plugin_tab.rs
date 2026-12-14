//! Right workspace Tab 3 (`连接设置与诊断`) on `模型供应商`:
//! - Calm diagnostic summary strip (`StatusView`, connectivity check, model sync, custom actions)
//! - Instant-apply upstream protocol preference (`使用协议`, for multi-protocol variants)
//! - Low-density `zenpie-decl 1.1` provider `ConfigSchema` & `AllowHosts` parameters card
//! - Custom endpoints management with dynamic `plugin_id` & 2-step delete confirmation
//! - Quiet component metadata & marketplace jump footer

use std::collections::BTreeMap;
use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{PluginUiDescribe, StatusView};
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, StatusTone};

use super::catalog::{ProviderBrandGroup, custom_std_instances, live_installed_plugins};
use super::plugin_fields::{
    card_chip_bg, format_field_draft_value, render_protocol_card, soft_card,
};
use crate::hub::ProviderStdInstance;
use crate::pages::Status;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, dot, label, mono_text, scroll_column, status_soft_bg, weight};
use crate::ui::key_sheet::{sheet_error_box, sheet_ok_box};
use crate::ui::motion::mount_gated_shimmer;
use crate::ui::plugins::decl_action_form::DeclActionFormState;
use crate::ui::plugins::decl_merge::parse_and_normalize_hosts_text;
use crate::ui::state::LiveMatrix;

pub(super) const SETTINGS_CONTENT_MAX_W: f32 = 880.0;

#[derive(Clone, PartialEq)]
pub(super) struct PluginTabSnapshot {
    pub(super) plugin_id: String,
    pub(super) active_provider_id: String,
    pub(super) active_protocols: Vec<String>,
    pub(super) preferred_protocol: Option<String>,
    pub(super) plugin_version: String,
    pub(super) manifest_allow_hosts: Vec<String>,
    pub(super) supports_custom_instances: bool,
    pub(super) custom_instances: Vec<ProviderStdInstance>,
    pub(super) describe: Option<PluginUiDescribe>,
    pub(super) status_view: Option<StatusView>,
    pub(super) ui_loading: bool,
    pub(super) ui_error: Option<String>,
    pub(super) pending_delete_std: Option<String>,
}

pub(super) enum PluginTabAction {
    SetPreferredProtocol {
        plugin_id: String,
        provider_id: String,
        protocol: Option<String>,
    },
    OpenCustomStd {
        plugin_id: String,
        existing: Option<ProviderStdInstance>,
    },
    SetPendingDeleteStd(Option<String>),
    ConfirmDeleteStd {
        plugin_id: String,
        instance_id: String,
    },
    OpenPlugins(PluginSection, PluginCategory),
}

fn tone_to_status(tone: StatusTone) -> Status {
    match tone {
        StatusTone::Ok => Status::Ok,
        StatusTone::Warn => Status::Warn,
        StatusTone::Error => Status::Error,
        StatusTone::Neutral | _ => Status::Idle,
    }
}

/// Persistent immediate-mode state for Tab 3 (`连接设置与诊断`).
pub(super) struct ProviderPluginTabState {
    loaded_plugin_id: Option<String>,
    loaded_module: Option<String>,
    pending_load: Option<oneshot::Receiver<Result<PluginDrawerResponse, String>>>,
    pending_save: Option<oneshot::Receiver<Result<PluginDrawerResponse, String>>>,
    pub(super) settings_draft: Value,
    pub(super) granted_hosts_text: String,
    pub(super) new_host_input: String,
    pub(super) adding_host: bool,
    pub(super) field_texts: BTreeMap<String, String>,
    inputs_dirty_sync: bool,
    pub(super) show_advanced: bool,
    pending_action: Option<ActionSpec>,
    action_form: DeclActionFormState,
    notice: Option<String>,
    error: Option<String>,
}

impl std::fmt::Debug for ProviderPluginTabState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderPluginTabState")
            .field("loaded_plugin_id", &self.loaded_plugin_id)
            .finish_non_exhaustive()
    }
}

impl Default for ProviderPluginTabState {
    fn default() -> Self {
        Self {
            loaded_plugin_id: None,
            loaded_module: None,
            pending_load: None,
            pending_save: None,
            settings_draft: json!({}),
            granted_hosts_text: String::new(),
            new_host_input: String::new(),
            adding_host: false,
            field_texts: BTreeMap::new(),
            inputs_dirty_sync: false,
            show_advanced: false,
            pending_action: None,
            action_form: DeclActionFormState::default(),
            notice: None,
            error: None,
        }
    }
}

impl ProviderPluginTabState {
    pub(super) fn is_saving(&self) -> bool {
        self.pending_save.is_some()
    }

    pub(super) fn reset_draft_to_defaults(&mut self, snap: &PluginTabSnapshot) {
        self.settings_draft = json!({});
        self.field_texts.clear();
        self.new_host_input.clear();
        self.adding_host = false;
        self.error = None;
        if let Some(schema) = snap
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
        {
            for field in &schema.fields {
                let text = format_field_draft_value(&self.settings_draft, field);
                self.field_texts.insert(field.key.clone(), text);
            }
        }
        self.notice = Some("已恢复默认参数（点击「保存设置」生效）".into());
    }

    fn current_module(snap: &PluginTabSnapshot) -> String {
        snap.describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .and_then(|s| s.module.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string()
    }

    fn ensure_detail_loaded(
        &mut self,
        ui: &mut Ui<'_>,
        tx: &UnboundedSender<Command>,
        snap: &PluginTabSnapshot,
    ) {
        let target_module = Self::current_module(snap);
        let plugin_changed = self.loaded_plugin_id.as_deref() != Some(snap.plugin_id.as_str());
        let module_changed = self.loaded_module.as_deref() != Some(target_module.as_str());
        if plugin_changed {
            self.loaded_plugin_id = Some(snap.plugin_id.clone());
            self.loaded_module = None;
            self.field_texts.clear();
            self.new_host_input.clear();
            self.adding_host = false;
            self.action_form = DeclActionFormState::default();
            self.pending_action = None;
            self.notice = None;
            self.error = None;
            self.settings_draft = json!({});
            self.granted_hosts_text.clear();
            let _ = tx.send(Command::LoadPluginUi(snap.plugin_id.clone()));
        }
        if plugin_changed || (module_changed && self.pending_save.is_none()) {
            self.loaded_module = Some(target_module.clone());
            let (reply, rx) = oneshot::channel();
            let _ = tx.send(Command::PluginAction {
                request: Box::new(PluginDrawerRequest::LoadDetail {
                    id: snap.plugin_id.clone(),
                    host: PluginHost::Gateway,
                    module: target_module,
                }),
                reply,
            });
            self.pending_load = Some(rx);
        }

        // Poll in-flight LoadDetail
        if let Some(rx) = self.pending_load.as_mut() {
            match rx.try_recv() {
                Ok(res) => {
                    self.pending_load = None;
                    match res {
                        Ok(PluginDrawerResponse::Detail(detail)) => {
                            let returned_mod = if detail.module.trim().is_empty() {
                                "default".to_string()
                            } else {
                                detail.module.trim().to_string()
                            };
                            self.loaded_module = Some(returned_mod);
                            self.settings_draft = if detail.settings.is_object() {
                                detail.settings
                            } else {
                                json!({})
                            };
                            self.granted_hosts_text = detail.granted_hosts.join(", ");
                            self.inputs_dirty_sync = true;
                        }
                        Ok(_) => {}
                        Err(e) => self.error = Some(e),
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    ui.request_repaint_after(Duration::from_millis(60));
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending_load = None;
                }
            }
        }

        // Poll in-flight SaveDetail
        if let Some(rx) = self.pending_save.as_mut() {
            match rx.try_recv() {
                Ok(res) => {
                    self.pending_save = None;
                    match res {
                        Ok(PluginDrawerResponse::Detail(detail)) => {
                            self.settings_draft = if detail.settings.is_object() {
                                detail.settings
                            } else {
                                json!({})
                            };
                            self.granted_hosts_text = detail.granted_hosts.join(", ");
                            self.inputs_dirty_sync = true;
                            self.notice = Some("连接设置与允许访问域名已保存".into());
                            let _ = tx.send(Command::LoadPluginUi(snap.plugin_id.clone()));
                        }
                        Ok(_) => {
                            self.notice = Some("连接设置与允许访问域名已保存".into());
                            let _ = tx.send(Command::LoadPluginUi(snap.plugin_id.clone()));
                        }
                        Err(e) => self.error = Some(e),
                    }
                }
                Err(oneshot::error::TryRecvError::Empty) => {
                    ui.request_repaint_after(Duration::from_millis(60));
                }
                Err(oneshot::error::TryRecvError::Closed) => {
                    self.pending_save = None;
                }
            }
        }

        // Sync text field buffers from schema + loaded draft (only clear dirty flag after schema exists)
        if let Some(schema) = snap
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
        {
            for field in &schema.fields {
                let needs_text = matches!(
                    field.kind,
                    FieldKind::Text
                        | FieldKind::MultilineText
                        | FieldKind::Integer { .. }
                        | FieldKind::Number { .. }
                        | FieldKind::StringList
                        | FieldKind::JsonObject
                );
                if !needs_text {
                    continue;
                }
                if self.inputs_dirty_sync || !self.field_texts.contains_key(&field.key) {
                    let formatted = format_field_draft_value(&self.settings_draft, field);
                    self.field_texts.insert(field.key.clone(), formatted);
                }
            }
            self.inputs_dirty_sync = false;
        }
    }

    pub(super) fn save_detail(&mut self, tx: &UnboundedSender<Command>, snap: &PluginTabSnapshot) {
        let hosts = match parse_and_normalize_hosts_text(&self.granted_hosts_text) {
            Ok(hosts) => {
                self.granted_hosts_text = hosts.join(", ");
                hosts
            }
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };
        let module = Self::current_module(snap);
        let (reply, rx) = oneshot::channel();
        self.error = None;
        self.notice = None;
        let _ = tx.send(Command::PluginAction {
            request: Box::new(PluginDrawerRequest::SaveDetail {
                id: snap.plugin_id.clone(),
                host: PluginHost::Gateway,
                module,
                granted_hosts: Some(hosts),
                settings: self.settings_draft.clone(),
            }),
            reply,
        });
        self.pending_save = Some(rx);
    }

    fn invoke_action(
        &mut self,
        tx: &UnboundedSender<Command>,
        snap: &PluginTabSnapshot,
        action: &ActionSpec,
    ) {
        let payload = if action.inputs.is_empty() {
            Map::new()
        } else {
            match self.action_form.build_values(&action.inputs) {
                Ok(map) => map,
                Err(err) => {
                    self.error = Some(err);
                    return;
                }
            }
        };
        self.error = None;
        self.notice = Some(format!("正在执行「{}」…", action.label));
        let _ = tx.send(Command::InvokePluginAction {
            plugin_id: snap.plugin_id.clone(),
            action_id: action.id.clone(),
            payload: Value::Object(payload),
        });
        self.pending_action = None;
        self.action_form = DeclActionFormState::default();
    }

    pub(super) fn render(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        tx: &UnboundedSender<Command>,
        snap: &PluginTabSnapshot,
    ) -> Option<PluginTabAction> {
        self.ensure_detail_loaded(ui, tx, snap);

        let status_view = snap
            .status_view
            .as_ref()
            .or_else(|| snap.describe.as_ref().and_then(|d| d.status.as_ref()));
        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = &snap.describe {
            all_actions.extend(desc.actions.clone());
            if let Some(schema) = &desc.config_schema {
                for a in &schema.actions {
                    if !all_actions.iter().any(|existing| existing.id == a.id) {
                        all_actions.push(a.clone());
                    }
                }
            }
        }
        all_actions.retain(|a| a.id != "list_presets");
        let test_conn_action = all_actions
            .iter()
            .position(|a| a.id == "test_connection")
            .map(|idx| all_actions.remove(idx));

        let mut tab_action: Option<PluginTabAction> = None;
        let mut trigger_action: Option<ActionSpec> = None;
        let mut prompt_action: Option<ActionSpec> = None;
        let mut confirm_pending = false;
        let mut cancel_pending = false;
        let chip_bg = card_chip_bg(p);

        scroll_column(ui).px(24.0).py(20.0).children(|ui| {
            ui.column()
                .w_fill()
                .max_w(SETTINGS_CONTENT_MAX_W)
                .gap(16.0)
                .children(|ui| {
                    if let Some(err) = &self.error {
                        sheet_error_box(ui, p, err);
                    }
                    if let Some(ok) = &self.notice {
                        sheet_ok_box(ui, p, ok);
                    }
                    if let Some(ui_err) = &snap.ui_error {
                        sheet_error_box(ui, p, ui_err);
                    }

                    // 1. Calm Diagnostic Status Strip
                    soft_card(ui, p).px(20.0).py(16.0).gap(12.0).children(|ui| {
                        if snap.ui_loading && status_view.is_none() {
                            mount_gated_shimmer(ui, p, "正在读取组件诊断信息…", true, true);
                        } else {
                            let (st, headline, meta_parts, notices) = if let Some(sv) = status_view
                            {
                                let st = tone_to_status(sv.tone);
                                let raw_summary = sv
                                    .summary
                                    .as_deref()
                                    .filter(|s| !s.trim().is_empty())
                                    .map(crate::ui::protocol::normalize_status_summary)
                                    .unwrap_or_else(|| "连通性正常".into());
                                // Strip redundant `· 支持 ...` clause already shown in the shared header.
                                let headline = raw_summary
                                    .split(" · ")
                                    .filter(|part| !part.trim_start().starts_with("支持 "))
                                    .collect::<Vec<_>>()
                                    .join(" · ");
                                let headline = if headline.is_empty() {
                                    raw_summary
                                } else {
                                    headline
                                };
                                let mut parts: Vec<String> = Vec::new();
                                for item in &sv.items {
                                    let norm_lbl = crate::ui::protocol::normalize_status_item_label(
                                        &item.label,
                                    );
                                    // Skip protocol list (in shared header) and internal keypool identifier.
                                    if norm_lbl == "支持协议" || norm_lbl == "密钥标识" {
                                        continue;
                                    }
                                    let norm_val = crate::ui::protocol::normalize_status_item_value(
                                        &item.label,
                                        &item.value,
                                    );
                                    if !norm_val.trim().is_empty() {
                                        parts.push(format!("{norm_lbl} {norm_val}"));
                                    }
                                }
                                (st, headline, parts, sv.notices.as_slice())
                            } else {
                                (Status::Ok, "连通性正常".into(), Vec::new(), &[][..])
                            };

                            ui.row()
                                .w_fill()
                                .items_center()
                                .justify_between()
                                .flex_wrap()
                                .gap(12.0)
                                .children(|ui| {
                                    ui.row().min_w(0.0).items_center().gap(12.0).children(|ui| {
                                        if st == Status::Ok {
                                            ui.row()
                                                .size(22.0, 22.0)
                                                .rounded_full()
                                                .bg(c(p.ok))
                                                .center()
                                                .children(|ui| {
                                                    ui.icon(IconName::Check)
                                                        .size(12.0)
                                                        .text_color(c(p.on_primary));
                                                });
                                        } else {
                                            ui.row()
                                                .size(22.0, 22.0)
                                                .rounded_full()
                                                .bg(c(status_soft_bg(p, st)))
                                                .center()
                                                .children(|ui| {
                                                    dot(ui, p, st);
                                                });
                                        }
                                        ui.column().min_w(0.0).gap(2.0).children(|ui| {
                                            label(ui, type_scale::BODY, p.text_primary, &headline)
                                                .font_weight(weight(600));
                                            if !meta_parts.is_empty() {
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    p.text_secondary,
                                                    meta_parts.join(" · "),
                                                );
                                            }
                                        });
                                    });

                                    ui.row().items_center().flex_wrap().gap(8.0).children(|ui| {
                                        if ui.button("诊断连通性").outline().clicked() {
                                            if let Some(act) = &test_conn_action {
                                                if act.confirm.is_some() {
                                                    prompt_action = Some(act.clone());
                                                } else {
                                                    trigger_action = Some(act.clone());
                                                }
                                            } else {
                                                self.notice = Some("正在诊断接口连通性…".into());
                                                let _ = tx.send(Command::RefreshProviderModels {
                                                    plugin_id: Some(snap.plugin_id.clone()),
                                                    provider_id: Some(
                                                        snap.active_provider_id.clone(),
                                                    ),
                                                    sync_routes: true,
                                                });
                                            }
                                        }
                                        if ui.button("同步模型").outline().clicked() {
                                            self.notice = Some("已发起模型列表同步…".into());
                                            let _ = tx.send(Command::RefreshProviderModels {
                                                plugin_id: Some(snap.plugin_id.clone()),
                                                provider_id: Some(snap.active_provider_id.clone()),
                                                sync_routes: true,
                                            });
                                        }
                                        for act in &all_actions {
                                            let lbl = if act.label.trim().is_empty() {
                                                act.id.as_str()
                                            } else {
                                                act.label.as_str()
                                            };
                                            let btn = ui.button(lbl);
                                            let resp = match act.style {
                                                ActionStyle::Primary => btn.primary(),
                                                ActionStyle::Danger => btn.danger(),
                                                _ => btn.outline(),
                                            };
                                            if resp.clicked() {
                                                if act.confirm.is_some() || !act.inputs.is_empty() {
                                                    prompt_action = Some(act.clone());
                                                } else {
                                                    trigger_action = Some(act.clone());
                                                }
                                            }
                                        }
                                    });
                                });

                            for n in notices {
                                ui.row()
                                    .w_fill()
                                    .px(12.0)
                                    .py(8.0)
                                    .rounded(size::COMPACT_TRACK_RADIUS)
                                    .bg(c(p.info_soft))
                                    .children(|ui| {
                                        label(ui, type_scale::SUB, p.text_primary, n);
                                    });
                            }
                        }

                        // Inline confirmation / action input box
                        if let Some(pending) = self.pending_action.clone() {
                            ui.column()
                                .w_fill()
                                .p(14.0)
                                .gap(10.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(c(chip_bg))
                                .border(1.0, c(p.border_strong))
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::BODY,
                                        p.text_primary,
                                        pending
                                            .confirm
                                            .as_deref()
                                            .map(str::to_string)
                                            .unwrap_or_else(|| {
                                                format!("执行操作：{}", pending.label)
                                            }),
                                    )
                                    .font_weight(weight(600));
                                    self.action_form.render(
                                        ui,
                                        p,
                                        "prov-act",
                                        &pending.inputs,
                                        false,
                                    );
                                    ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                                        if ui.button("取消").ghost().clicked() {
                                            cancel_pending = true;
                                        }
                                        if ui.button("确认执行").primary().clicked() {
                                            confirm_pending = true;
                                        }
                                    });
                                });
                        }
                    });

                    // 2. Upstream Protocol Selector Card (multi-protocol variants only; instant-apply)
                    if let Some(act) = render_protocol_card(ui, p, snap) {
                        tab_action = Some(act);
                    }

                    // 3. Connection Parameters Card (`连接参数`)
                    self.render_schema_form_card(ui, p, tx, snap);

                    // 4. Custom Endpoints management table (only when custom-instance provider)
                    if snap.supports_custom_instances
                        && let Some(act) = self.render_custom_instances_section(ui, p, snap)
                    {
                        tab_action = Some(act);
                    }

                    // 5. Quiet component metadata & marketplace link footer
                    let comp_meta = if snap.plugin_version.trim().is_empty() {
                        snap.plugin_id.clone()
                    } else {
                        format!("{} · v{}", snap.plugin_id, snap.plugin_version)
                    };
                    ui.row()
                        .w_fill()
                        .pt(2.0)
                        .items_center()
                        .justify_between()
                        .flex_wrap()
                        .gap(10.0)
                        .children(|ui| {
                            mono_text(ui, p.text_tertiary, &comp_meta);
                            if ui
                                .rich_text(|t| {
                                    t.link("在插件管理中查看组件详情 ↗", ())
                                        .text_color(c(p.accent_text))
                                        .font_weight(weight(500));
                                })
                                .text_size(type_scale::CAPTION.0)
                                .line_height(type_scale::CAPTION.2)
                                .clicked_key()
                                .is_some()
                            {
                                tab_action = Some(PluginTabAction::OpenPlugins(
                                    PluginSection::Installed,
                                    PluginCategory::Provider,
                                ));
                            }
                        });
                });
        });

        if let Some(act) = prompt_action {
            self.action_form =
                DeclActionFormState::from_inputs(&act.inputs, &Map::new(), Map::new());
            self.pending_action = Some(act);
        } else if let Some(act) = trigger_action {
            self.invoke_action(tx, snap, &act);
        } else if cancel_pending {
            self.pending_action = None;
            self.action_form = DeclActionFormState::default();
        } else if confirm_pending && let Some(pending) = self.pending_action.clone() {
            self.invoke_action(tx, snap, &pending);
        }

        tab_action
    }
}

pub(super) fn build_plugin_tab_snapshot(
    shell: &ShellView,
    live: &LiveMatrix,
    group: &ProviderBrandGroup,
    active_provider_id: &str,
) -> PluginTabSnapshot {
    let installed_row = live_installed_plugins(live)
        .iter()
        .find(|pl| pl.id == group.plugin_id);
    let plugin_version = installed_row
        .map(|pl| pl.version.clone())
        .unwrap_or_default();
    let manifest_allow_hosts = installed_row
        .and_then(|pl| pl.capabilities.get("http_allow_hosts"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == active_provider_id)
        .or_else(|| group.variants.first());
    let supports_custom_instances = group
        .variants
        .iter()
        .any(|v| v.cap.supports_custom_instances);
    PluginTabSnapshot {
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_provider_id.to_string(),
        active_protocols: active_var
            .map(|v| v.cap.protocols.clone())
            .unwrap_or_default(),
        preferred_protocol: active_var.and_then(|v| v.cap.preferred_protocol.clone()),
        plugin_version,
        manifest_allow_hosts,
        supports_custom_instances,
        custom_instances: if supports_custom_instances {
            custom_std_instances(
                &live.provider_std_settings,
                &live.provider_capabilities,
                live.custom_provider_presets.as_ref(),
            )
        } else {
            Vec::new()
        },
        describe: live.plugin_ui_cache.get(&group.plugin_id).cloned(),
        status_view: live.plugin_status_views.get(&group.plugin_id).cloned(),
        ui_loading: live.plugin_ui_loading.contains(&group.plugin_id),
        ui_error: live.plugin_ui_errors.get(&group.plugin_id).cloned(),
        pending_delete_std: shell.models_ui.pending_delete_std_instance.clone(),
    }
}
