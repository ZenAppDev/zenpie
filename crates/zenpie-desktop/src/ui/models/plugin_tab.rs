//! Right workspace Tab 3 (`连接设置与诊断`) on `模型供应商`:
//! - Inline `zenpie-decl 1.1` provider `ConfigSchema`, `AllowHosts` runtime domain grants,
//!   `StatusView` (`summary`, `items`, `notices`, `mono`), and `ActionSpec` (`confirm`, `inputs`, `style`)
//! - Custom endpoints management with dynamic `plugin_id` & 2-step delete confirmation
//! - 1-click marketplace jump

use std::collections::BTreeMap;
use std::time::Duration;

use cpui::Ui;
use cpui_icons::IconName;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{PluginUiDescribe, StatusView};
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, StatusTone};

use super::catalog::{ProviderBrandGroup, custom_std_instances};
use super::plugin_fields::format_field_draft_value;
use crate::hub::ProviderStdInstance;
use crate::pages::Status;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, label, mono_text, scroll_column, section_heading, status_pill, tonal_section, weight,
};
use crate::ui::key_sheet::{field_label, sheet_error_box, sheet_ok_box};
use crate::ui::motion::mount_gated_shimmer;
use crate::ui::plugins::decl_merge::parse_and_normalize_hosts_text;
use crate::ui::state::LiveMatrix;

#[derive(Clone, PartialEq)]
pub(super) struct PluginTabSnapshot {
    pub(super) plugin_id: String,
    pub(super) supports_custom_instances: bool,
    pub(super) custom_instances: Vec<ProviderStdInstance>,
    pub(super) describe: Option<PluginUiDescribe>,
    pub(super) status_view: Option<StatusView>,
    pub(super) ui_loading: bool,
    pub(super) ui_error: Option<String>,
    pub(super) pending_delete_std: Option<String>,
}

pub(super) enum PluginTabAction {
    GotoKeysTab,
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
    pub(super) field_texts: BTreeMap<String, String>,
    inputs_dirty_sync: bool,
    pub(super) show_advanced: bool,
    pending_action: Option<ActionSpec>,
    action_inputs: BTreeMap<String, String>,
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
            field_texts: BTreeMap::new(),
            inputs_dirty_sync: false,
            show_advanced: false,
            pending_action: None,
            action_inputs: BTreeMap::new(),
            notice: None,
            error: None,
        }
    }
}

impl ProviderPluginTabState {
    pub(super) fn is_saving(&self) -> bool {
        self.pending_save.is_some()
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
            self.action_inputs.clear();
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
        let mut payload = Map::new();
        for field in &action.inputs {
            let val = self
                .action_inputs
                .get(&field.key)
                .map(|s| s.trim().to_string())
                .unwrap_or_default();
            if field.required && val.is_empty() {
                self.error = Some(format!("请先填写「{}」", field.label));
                return;
            }
            match &field.kind {
                FieldKind::Integer { .. } if !val.is_empty() => match val.parse::<i64>() {
                    Ok(n) => {
                        payload.insert(field.key.clone(), json!(n));
                    }
                    Err(_) => {
                        self.error = Some(format!("「{}」需要填写整数", field.label));
                        return;
                    }
                },
                FieldKind::Number { .. } if !val.is_empty() => match val.parse::<f64>() {
                    Ok(n) if n.is_finite() => {
                        payload.insert(field.key.clone(), json!(n));
                    }
                    _ => {
                        self.error = Some(format!("「{}」需要填写数字", field.label));
                        return;
                    }
                },
                FieldKind::Bool if !val.is_empty() => {
                    payload.insert(
                        field.key.clone(),
                        json!(matches!(
                            val.to_ascii_lowercase().as_str(),
                            "true" | "1" | "yes"
                        )),
                    );
                }
                _ => {
                    payload.insert(field.key.clone(), json!(val));
                }
            }
        }
        self.error = None;
        self.notice = Some(format!("正在执行「{}」…", action.label));
        let _ = tx.send(Command::InvokePluginAction {
            plugin_id: snap.plugin_id.clone(),
            action_id: action.id.clone(),
            payload: Value::Object(payload),
        });
        self.pending_action = None;
        self.action_inputs.clear();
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

        let mut tab_action: Option<PluginTabAction> = None;
        let mut trigger_action: Option<ActionSpec> = None;
        let mut prompt_action: Option<ActionSpec> = None;
        let mut confirm_pending = false;
        let mut cancel_pending = false;

        scroll_column(ui)
            .px(24.0)
            .py(18.0)
            .gap(18.0)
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

                // 1. Connection Diagnostics & Actions Card (renders StatusView & MiMo/billing views)
                ui.column().w_fill().gap(8.0).children(|ui| {
                    section_heading(ui, p, IconName::Cpu, "连接状态与诊断", |_| {});

                    tonal_section(ui, p).p(16.0).gap(12.0).children(|ui| {
                        if snap.ui_loading && status_view.is_none() {
                            mount_gated_shimmer(ui, p, "正在读取组件诊断信息…", true, true);
                        } else if let Some(sv) = status_view {
                            let st = tone_to_status(sv.tone);
                            if let Some(summary) = &sv.summary {
                                ui.row().items_center().gap(8.0).children(|ui| {
                                    status_pill(ui, p, st, summary);
                                });
                            }
                            for item in &sv.items {
                                let item_st = tone_to_status(item.tone);
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        label(ui, type_scale::SUB, p.text_secondary, &item.label);
                                        ui.row().items_center().gap(6.0).children(|ui| {
                                            if item.tone != StatusTone::Neutral {
                                                dot(ui, p, item_st);
                                            }
                                            if item.mono {
                                                mono_text(ui, p.text_primary, &item.value);
                                            } else {
                                                label(
                                                    ui,
                                                    type_scale::BODY,
                                                    p.text_primary,
                                                    &item.value,
                                                )
                                                .font_weight(weight(500));
                                            }
                                        });
                                    });
                            }
                            for n in &sv.notices {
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
                        } else {
                            label(
                                ui,
                                type_scale::SUB,
                                p.text_secondary,
                                format!("组件标识：{} · 运行于后台服务", snap.plugin_id),
                            );
                        }

                        // Action buttons strip
                        ui.row()
                            .w_fill()
                            .items_center()
                            .flex_wrap()
                            .gap(8.0)
                            .children(|ui| {
                                if ui
                                    .button("同步并测试模型列表")
                                    .icon(IconName::Refresh)
                                    .outline()
                                    .small()
                                    .clicked()
                                {
                                    self.notice = Some("已发起模型列表同步与连接检查…".into());
                                    let _ = tx.send(Command::RefreshProviderModels {
                                        plugin_id: Some(snap.plugin_id.clone()),
                                        provider_id: None,
                                        sync_routes: true,
                                    });
                                }
                                for act in &all_actions {
                                    let lbl = if act.label.trim().is_empty() {
                                        act.id.as_str()
                                    } else {
                                        act.label.as_str()
                                    };
                                    let btn = ui.button(lbl).small();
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

                        // Inline confirmation / action input box
                        if let Some(pending) = self.pending_action.clone() {
                            ui.column()
                                .w_fill()
                                .p(14.0)
                                .gap(10.0)
                                .rounded(size::CARD_RADIUS)
                                .bg(c(p.surface_container_low))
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
                                    for f in &pending.inputs {
                                        let val =
                                            self.action_inputs.entry(f.key.clone()).or_default();
                                        field_label(ui, p, &f.label, f.description.as_deref());
                                        ui.text_input(val)
                                            .placeholder(
                                                f.placeholder.as_deref().unwrap_or_default(),
                                            )
                                            .w_fill();
                                    }
                                    ui.row().w_fill().justify_end().gap(8.0).children(|ui| {
                                        if ui.button("取消").ghost().small().clicked() {
                                            cancel_pending = true;
                                        }
                                        if ui.button("确认执行").primary().small().clicked() {
                                            confirm_pending = true;
                                        }
                                    });
                                });
                        }
                    });
                });

                // 2. Inline `zenpie-decl 1.1` ConfigSchema + Allowed Domains form
                ui.column().w_fill().gap(8.0).children(|ui| {
                    section_heading(ui, p, IconName::Settings, "连接参数与网络权限", |_| {});
                    if let Some(act) = self.render_schema_form_card(ui, p, tx, snap) {
                        tab_action = Some(act);
                    }
                });

                // 3. Custom Endpoints management table
                if snap.supports_custom_instances
                    && let Some(act) = self.render_custom_instances_section(ui, p, snap)
                {
                    tab_action = Some(act);
                }

                // 4. Footer marketplace jump
                ui.row()
                    .w_fill()
                    .pt(4.0)
                    .items_center()
                    .justify_between()
                    .flex_wrap()
                    .gap(8.0)
                    .children(|ui| {
                        if ui
                            .button("在插件管理中查看组件详情")
                            .ghost()
                            .small()
                            .clicked()
                        {
                            tab_action = Some(PluginTabAction::OpenPlugins(
                                PluginSection::Installed,
                                PluginCategory::Provider,
                            ));
                        }
                        if ui
                            .button("去插件市场浏览更多模型供应商")
                            .outline()
                            .small()
                            .clicked()
                        {
                            tab_action = Some(PluginTabAction::OpenPlugins(
                                PluginSection::Marketplace,
                                PluginCategory::Provider,
                            ));
                        }
                    });
            });

        if let Some(act) = prompt_action {
            self.action_inputs.clear();
            for f in &act.inputs {
                self.action_inputs.insert(f.key.clone(), String::new());
            }
            self.pending_action = Some(act);
        } else if let Some(act) = trigger_action {
            self.invoke_action(tx, snap, &act);
        } else if cancel_pending {
            self.pending_action = None;
            self.action_inputs.clear();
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
) -> PluginTabSnapshot {
    let supports_custom_instances = group
        .variants
        .iter()
        .any(|v| v.cap.supports_custom_instances)
        || group.plugin_id == "provider-std";
    PluginTabSnapshot {
        plugin_id: group.plugin_id.clone(),
        supports_custom_instances,
        custom_instances: if supports_custom_instances {
            custom_std_instances(&live.provider_std_settings)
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
