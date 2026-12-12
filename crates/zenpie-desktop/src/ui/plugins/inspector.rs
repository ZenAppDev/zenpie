//! `520px` 插件详情抽屉状态机、脏检查同步（`#60`）、异步配置读写超时与防覆盖门禁（CPUI 即时模式）。

use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use cpui::Ui;
use serde_json::{Map, Value};
use tokio::sync::{mpsc::UnboundedSender, oneshot};
use zenpie_api::PoolStatus;
use zenpie_decl::{ActionSpec, ConfigSchema, FieldKind, PluginUiDescribe, StatusView};

use super::decl_merge::{merge_schema_values, parse_and_normalize_hosts_text, parse_string_list};
use super::modals::SecretKeyModalState;
use crate::plugins::{
    InstalledPluginRow, PluginDrawerRequest, PluginDrawerResponse, PluginHost,
    PluginUpdateDiagnostic,
};
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::Palette;
use crate::ui::models::RoutingSection;

pub(super) const DETAIL_ACTION_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const LOAD_TIMEOUT_MSG: &str = "读取设置超时，请点右上角的刷新按钮重试。";
pub(super) const SAVE_TIMEOUT_MSG: &str =
    "保存结果未知：等待超时，设置可能已经写入。请点右上角的刷新按钮核对后再修改。";
pub(super) const SAVE_BLOCKED_NOT_LOADED: &str =
    "还没读到当前设置，为避免覆盖已有内容，暂时不能保存。请点右上角的刷新按钮。";
pub(super) const SAVE_BLOCKED_EMPTY: &str =
    "内容为空，不能保存。请点右上角的刷新按钮，读回当前设置。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InspectorSection {
    Status,
    Guide,
    SchemaForm,
    RawJson,
    Actions,
    DeclNodes,
    Permissions,
}

pub(super) const INSPECTOR_SECTION_ORDER: [InspectorSection; 7] = [
    InspectorSection::Status,
    InspectorSection::Guide,
    InspectorSection::SchemaForm,
    InspectorSection::Actions,
    InspectorSection::DeclNodes,
    InspectorSection::Permissions,
    InspectorSection::RawJson,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct NativeSettingsPage {
    pub(super) page: PageId,
    pub(super) routing_section: Option<RoutingSection>,
    pub(super) title: &'static str,
    pub(super) button: &'static str,
}

pub(super) fn native_settings_page(slots: &[String]) -> Option<NativeSettingsPage> {
    slots.iter().find_map(|slot| {
        let (page, routing_section, title, button) = match slot.as_str() {
            "router" => (
                PageId::Routing,
                Some(RoutingSection::Routes),
                "路由与转发",
                "在路由与转发中编辑",
            ),
            "protocol" => (
                PageId::Routing,
                Some(RoutingSection::Protocol),
                "路由与转发",
                "在路由与转发中管理",
            ),
            "middleware" => (
                PageId::Routing,
                Some(RoutingSection::Pipeline),
                "路由与转发",
                "在路由与转发中管理",
            ),
            "observer" => (PageId::Usage, None, "用量与额度", "在用量与额度中管理"),
            "provider" => (PageId::Providers, None, "模型供应商", "在模型供应商中管理"),
            "agent" => (PageId::Agents, None, "AI 工具", "在 AI 工具中管理"),
            "mcp" => (PageId::Mcp, None, "MCP 服务", "在 MCP 服务中管理"),
            "skills" => (PageId::Skills, None, "技能库", "在技能库中管理"),
            _ => return None,
        };
        Some(NativeSettingsPage {
            page,
            routing_section,
            title,
            button,
        })
    })
}

pub(super) struct PendingActionState {
    pub(super) action: ActionSpec,
    pub(super) text_inputs: BTreeMap<String, String>,
    pub(super) bool_inputs: BTreeMap<String, bool>,
    pub(super) select_inputs: BTreeMap<String, String>,
}

/// 表单草稿基线快照（用于精确判定是否存在未保存的修改）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FormDraftSnapshot {
    text_fields: BTreeMap<String, String>,
    multiline_fields: BTreeMap<String, String>,
    bool_fields: BTreeMap<String, bool>,
    select_fields: BTreeMap<String, String>,
    multi_fields: BTreeMap<String, BTreeSet<String>>,
    hosts_input: String,
}

/// 等待草稿自动保存完成后紧接着派发的插件快捷操作。
#[derive(Debug, Clone)]
pub(super) struct QueuedPluginAction {
    pub(super) action_id: String,
    pub(super) action_label: String,
    pub(super) payload: Value,
}

struct InflightDetailAction {
    seq: u64,
    saving: bool,
    started_at: Instant,
    started_offset: Duration,
    success_notice: Option<String>,
    reply_rx: oneshot::Receiver<Result<PluginDrawerResponse, String>>,
}

pub(super) struct InspectorSyncInput {
    pub(super) palette: Palette,
    pub(super) hide_accounts: bool,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) row: InstalledPluginRow,
    pub(super) description: String,
    pub(super) describe: Option<PluginUiDescribe>,
    pub(super) status_view: Option<StatusView>,
    pub(super) ui_loading: bool,
    pub(super) ui_error: Option<String>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) diagnostic: Option<PluginUpdateDiagnostic>,
    pub(super) test_redact_result: Option<Value>,
    pub(super) running_action_id: Option<String>,
    pub(super) latest_action_result: Option<(String, Value)>,
    pub(super) can_report_source_unavailable: bool,
}

pub(super) struct PluginInspectorState {
    pub(super) palette: Palette,
    pub(super) hide_accounts: bool,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) row: InstalledPluginRow,
    pub(super) description: String,
    pub(super) loaded_plugin_id: String,
    pub(super) describe: Option<PluginUiDescribe>,
    pub(super) status_view: Option<StatusView>,
    pub(super) ui_loading: bool,
    pub(super) ui_error: Option<String>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) test_redact_result: Option<Value>,
    pub(super) running_action_id: Option<String>,
    pub(super) local_running_action: Option<(String, String)>,
    pub(super) latest_action_result: Option<(String, Value)>,
    pub(super) dismissed_action_result: Option<(String, Value)>,
    pub(super) can_report_source_unavailable: bool,
    pub(super) raw_settings: Value,
    pub(super) schema_signature: Option<String>,
    pub(super) schema_populated_for_loaded: bool,
    pub(super) clean_form_baseline: Option<FormDraftSnapshot>,
    pub(super) text_fields: BTreeMap<String, String>,
    pub(super) multiline_fields: BTreeMap<String, String>,
    pub(super) bool_fields: BTreeMap<String, bool>,
    pub(super) select_fields: BTreeMap<String, String>,
    pub(super) multi_fields: BTreeMap<String, BTreeSet<String>>,
    pub(super) show_advanced_fields: bool,
    pub(super) show_raw_json: bool,
    pub(super) show_module_picker: bool,
    pub(super) pending_action: Option<PendingActionState>,
    pub(super) queued_action_after_save: Option<QueuedPluginAction>,
    pub(super) pending_link: Option<(String, String)>,
    pub(super) secret_modal: Option<SecretKeyModalState>,
    pub(super) module_input: String,
    pub(super) hosts_input: String,
    pub(super) settings_input: String,
    pub(super) diagnostic: Option<PluginUpdateDiagnostic>,
    pub(super) loaded_module: Option<String>,
    pub(super) needs_detail_load: bool,
    pub(super) detail_loaded: bool,
    pub(super) busy: bool,
    pub(super) busy_saving: bool,
    pub(super) action_seq: u64,
    pub(super) error: Option<String>,
    pub(super) notice: Option<String>,
    pub(super) pending_toast: Option<(String, bool)>,
    inflight: Option<InflightDetailAction>,
}

impl PluginInspectorState {
    pub(super) fn new(
        palette: Palette,
        hide_accounts: bool,
        tx: UnboundedSender<Command>,
        row: InstalledPluginRow,
        description: String,
    ) -> Self {
        let loaded_plugin_id = row.id.clone();
        Self {
            palette,
            hide_accounts,
            tx,
            row,
            description,
            loaded_plugin_id,
            describe: None,
            status_view: None,
            ui_loading: false,
            ui_error: None,
            keypools: Vec::new(),
            test_redact_result: None,
            running_action_id: None,
            local_running_action: None,
            latest_action_result: None,
            dismissed_action_result: None,
            can_report_source_unavailable: false,
            raw_settings: Value::Object(Map::new()),
            schema_signature: None,
            schema_populated_for_loaded: false,
            clean_form_baseline: None,
            text_fields: BTreeMap::new(),
            multiline_fields: BTreeMap::new(),
            bool_fields: BTreeMap::new(),
            select_fields: BTreeMap::new(),
            multi_fields: BTreeMap::new(),
            show_advanced_fields: false,
            show_raw_json: false,
            show_module_picker: false,
            pending_action: None,
            queued_action_after_save: None,
            pending_link: None,
            secret_modal: None,
            module_input: "default".into(),
            hosts_input: String::new(),
            settings_input: String::new(),
            diagnostic: None,
            loaded_module: None,
            needs_detail_load: true,
            detail_loaded: false,
            busy: false,
            busy_saving: false,
            action_seq: 0,
            error: None,
            notice: None,
            pending_toast: None,
            inflight: None,
        }
    }

    pub(super) fn sync(&mut self, input: InspectorSyncInput) {
        let switched = self.loaded_plugin_id != input.row.id;
        let result_updated = self.latest_action_result != input.latest_action_result;
        let prev_running = self.running_action_id.is_some();

        self.palette = input.palette;
        self.hide_accounts = input.hide_accounts;
        self.tx = input.tx;
        self.row = input.row;
        self.description = input.description;
        self.describe = input.describe;
        self.status_view = input.status_view;
        self.ui_loading = input.ui_loading;
        self.ui_error = input.ui_error;
        self.keypools = input.keypools;
        self.diagnostic = input.diagnostic;
        self.test_redact_result = input.test_redact_result;
        self.running_action_id = input.running_action_id;
        self.latest_action_result = input.latest_action_result;
        self.can_report_source_unavailable = input.can_report_source_unavailable;

        if result_updated {
            self.dismissed_action_result = None;
            if self.latest_action_result.is_some() {
                self.local_running_action = None;
            }
        }
        if prev_running && self.running_action_id.is_none() {
            self.local_running_action = None;
        }

        if switched {
            self.action_seq = self.action_seq.wrapping_add(1);
            self.inflight = None;
            self.loaded_plugin_id = self.row.id.clone();
            self.raw_settings = Value::Object(Map::new());
            self.schema_signature = None;
            self.schema_populated_for_loaded = false;
            self.clean_form_baseline = None;
            self.text_fields.clear();
            self.multiline_fields.clear();
            self.bool_fields.clear();
            self.select_fields.clear();
            self.multi_fields.clear();
            self.show_advanced_fields = false;
            self.show_raw_json = false;
            self.show_module_picker = false;
            self.pending_action = None;
            self.queued_action_after_save = None;
            self.local_running_action = None;
            self.dismissed_action_result = None;
            self.pending_link = None;
            self.secret_modal = None;
            self.module_input = self.target_module();
            self.hosts_input.clear();
            self.settings_input.clear();
            self.loaded_module = None;
            self.needs_detail_load = true;
            self.detail_loaded = false;
            self.busy = false;
            self.busy_saving = false;
            self.error = None;
            self.notice = None;
            self.pending_toast = None;
        }
    }

    pub(super) fn target_module(&self) -> String {
        self.describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .and_then(|s| s.module.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string()
    }

    pub(super) fn current_schema(&self) -> Option<ConfigSchema> {
        self.describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .filter(|s| !s.fields.is_empty())
            .cloned()
    }

    pub(super) fn current_form_snapshot(&self) -> FormDraftSnapshot {
        FormDraftSnapshot {
            text_fields: self.text_fields.clone(),
            multiline_fields: self.multiline_fields.clone(),
            bool_fields: self.bool_fields.clone(),
            select_fields: self.select_fields.clone(),
            multi_fields: self.multi_fields.clone(),
            hosts_input: self.hosts_input.clone(),
        }
    }

    pub(super) fn has_unsaved_schema_changes(&self) -> bool {
        self.detail_loaded
            && self
                .clean_form_baseline
                .as_ref()
                .is_some_and(|base| *base != self.current_form_snapshot())
    }

    fn compute_schema_signature(&self, schema: &ConfigSchema) -> String {
        let mod_name = schema
            .module
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default");
        format!(
            "{}:{mod_name}:{}",
            self.row.id,
            schema
                .fields
                .iter()
                .map(|f| format!("{}:{}", f.key, f.kind.kind_str()))
                .collect::<Vec<_>>()
                .join(",")
        )
    }

    fn reset_and_populate_schema_fields(&mut self, schema: &ConfigSchema, from_loaded: bool) {
        self.text_fields.clear();
        self.multiline_fields.clear();
        self.bool_fields.clear();
        self.select_fields.clear();
        self.multi_fields.clear();
        self.populate_schema_fields(schema);
        self.schema_signature = Some(self.compute_schema_signature(schema));
        self.schema_populated_for_loaded = from_loaded;
        self.clean_form_baseline = from_loaded.then(|| self.current_form_snapshot());
    }

    pub(super) fn ensure_schema_inputs(&mut self) {
        let Some(schema) = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .cloned()
        else {
            return;
        };
        let sig = self.compute_schema_signature(&schema);
        if self.detail_loaded {
            let target_mod = self.target_module();
            if self.loaded_module.as_deref() != Some(target_mod.as_str()) {
                return;
            }
            // Persisted settings are now loaded: ALWAYS re-populate once from `raw_settings`
            // (never allow a first-frame empty `{}` signature to lock defaults over saved data).
            if !self.schema_populated_for_loaded
                || self.schema_signature.as_deref() != Some(sig.as_str())
            {
                self.reset_and_populate_schema_fields(&schema, true);
            }
            return;
        }
        // Before initial LoadDetail finishes, initialize default buffers for display only
        // without marking `schema_populated_for_loaded = true`.
        if self.schema_signature.as_deref() != Some(sig.as_str()) {
            self.reset_and_populate_schema_fields(&schema, false);
        }
    }

    fn populate_schema_fields(&mut self, schema: &ConfigSchema) {
        let obj = self.raw_settings.as_object();
        for field in &schema.fields {
            let current = obj
                .and_then(|m| m.get(&field.key))
                .or(field.default.as_ref());

            match &field.kind {
                FieldKind::Text | FieldKind::Integer { .. } | FieldKind::Number { .. } => {
                    let initial = match current {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Number(n)) => n.to_string(),
                        Some(Value::Bool(b)) => b.to_string(),
                        _ => String::new(),
                    };
                    self.text_fields.insert(field.key.clone(), initial);
                }
                FieldKind::MultilineText | FieldKind::StringList | FieldKind::JsonObject => {
                    let initial = match (&field.kind, current) {
                        (FieldKind::StringList, Some(Value::Array(arr))) => arr
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n"),
                        (FieldKind::JsonObject, Some(v)) if v.is_object() => {
                            serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".into())
                        }
                        (_, Some(Value::String(s))) => s.clone(),
                        _ => String::new(),
                    };
                    self.multiline_fields.insert(field.key.clone(), initial);
                }
                FieldKind::Bool => {
                    let v = current.and_then(Value::as_bool).unwrap_or(false);
                    self.bool_fields.insert(field.key.clone(), v);
                }
                FieldKind::Select { options } => {
                    let v = current
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| options.first().map(|o| o.value.clone()))
                        .unwrap_or_default();
                    self.select_fields.insert(field.key.clone(), v);
                }
                FieldKind::MultiSelect { .. } => {
                    let set: BTreeSet<String> = current
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    self.multi_fields.insert(field.key.clone(), set);
                }
                _ => {}
            }
        }
    }

    pub(super) fn load_module(&mut self, module: String, clock_offset: Duration) {
        self.loaded_module = Some(module.clone());
        self.schema_populated_for_loaded = false;
        self.schema_signature = None;
        self.clean_form_baseline = None;
        if self.module_input != module {
            self.module_input = module.clone();
        }
        let req = PluginDrawerRequest::LoadDetail {
            id: self.row.id.clone(),
            host: self.row.host,
            module,
        };
        self.run_detail_action(req, None, clock_offset);
    }

    fn run_detail_action(
        &mut self,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
        clock_offset: Duration,
    ) {
        self.action_seq = self.action_seq.wrapping_add(1);
        let seq = self.action_seq;
        let saving = matches!(request, PluginDrawerRequest::SaveDetail { .. });
        self.busy = true;
        self.busy_saving = saving;
        if !saving {
            self.detail_loaded = false;
        }
        self.error = None;
        self.notice = None;
        let (reply_tx, reply_rx) = oneshot::channel();
        if self
            .tx
            .send(Command::PluginAction {
                request: Box::new(request),
                reply: reply_tx,
            })
            .is_err()
        {
            self.busy = false;
            self.busy_saving = false;
            self.error = Some("本地服务连接已关闭".into());
            self.inflight = None;
            return;
        }
        self.inflight = Some(InflightDetailAction {
            seq,
            saving,
            started_at: Instant::now(),
            started_offset: clock_offset,
            success_notice,
            reply_rx,
        });
    }

    pub(super) fn poll_inflight(&mut self, ui: &mut Ui<'_>, clock_offset: Duration) {
        let Some(mut inflight) = self.inflight.take() else {
            return;
        };
        if inflight.seq != self.action_seq {
            return;
        }
        match inflight.reply_rx.try_recv() {
            Ok(res) => {
                self.busy = false;
                self.busy_saving = false;
                match res {
                    Ok(PluginDrawerResponse::Detail(detail)) => {
                        self.detail_loaded = true;
                        let returned_mod = if detail.module.trim().is_empty() {
                            "default".to_string()
                        } else {
                            detail.module.trim().to_string()
                        };
                        self.loaded_module = Some(returned_mod.clone());
                        self.raw_settings = detail.settings.clone();
                        self.hosts_input = detail.granted_hosts.join("\n");
                        self.settings_input = serde_json::to_string_pretty(&detail.settings)
                            .unwrap_or_else(|_| "{}".into());
                        self.schema_populated_for_loaded = false;
                        self.schema_signature = None;
                        if let Some(schema) = self
                            .describe
                            .as_ref()
                            .and_then(|d| d.config_schema.as_ref())
                            .cloned()
                            && self.target_module() == returned_mod
                        {
                            self.reset_and_populate_schema_fields(&schema, true);
                        }
                        if inflight.saving {
                            let _ = self.tx.send(Command::LoadPluginUi(self.row.id.clone()));
                            if let Some(queued) = self.queued_action_after_save.take() {
                                self.dispatch_plugin_action(
                                    queued.action_id,
                                    queued.action_label,
                                    queued.payload,
                                );
                            } else {
                                self.notice = inflight.success_notice;
                            }
                        } else {
                            self.notice = inflight.success_notice;
                        }
                    }
                    Ok(_) => {}
                    Err(err) => {
                        let msg = if let Some(queued) = self.queued_action_after_save.take() {
                            format!("执行「{}」前保存设置失败：{err}", queued.action_label)
                        } else if inflight.saving {
                            format!("保存设置失败：{err}")
                        } else {
                            err
                        };
                        self.error = Some(msg.clone());
                        if inflight.saving {
                            self.pending_toast = Some((msg, true));
                        }
                    }
                }
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                let elapsed = inflight.started_at.elapsed()
                    + clock_offset.saturating_sub(inflight.started_offset);
                if elapsed >= DETAIL_ACTION_TIMEOUT {
                    self.busy = false;
                    self.busy_saving = false;
                    self.queued_action_after_save = None;
                    if inflight.saving {
                        self.detail_loaded = false;
                        self.error = Some(SAVE_TIMEOUT_MSG.into());
                        self.pending_toast = Some((SAVE_TIMEOUT_MSG.into(), true));
                    } else {
                        self.error = Some(LOAD_TIMEOUT_MSG.into());
                    }
                } else {
                    self.inflight = Some(inflight);
                    ui.request_repaint_after(Duration::from_millis(50));
                }
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                self.busy = false;
                self.busy_saving = false;
                self.queued_action_after_save = None;
                let msg = "操作响应中断".to_string();
                self.error = Some(msg.clone());
                if inflight.saving {
                    self.pending_toast = Some((msg, true));
                }
            }
        }
    }

    pub(super) fn current_draft_preview_map(&self) -> Map<String, Value> {
        let mut preview = self.raw_settings.as_object().cloned().unwrap_or_default();
        for (k, &v) in &self.bool_fields {
            preview.insert(k.clone(), Value::Bool(v));
        }
        for (k, v) in &self.select_fields {
            preview.insert(k.clone(), Value::String(v.trim().to_string()));
        }
        for (k, set) in &self.multi_fields {
            preview.insert(
                k.clone(),
                Value::Array(set.iter().cloned().map(Value::String).collect()),
            );
        }
        let schema_fields = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .map(|s| s.fields.as_slice())
            .unwrap_or(&[]);
        for (k, v) in &self.text_fields {
            let trimmed = v.trim();
            let kind = schema_fields.iter().find(|f| &f.key == k).map(|f| &f.kind);
            match kind {
                Some(FieldKind::Integer { .. }) => {
                    if let Ok(n) = trimmed.parse::<i64>() {
                        preview.insert(k.clone(), Value::from(n));
                    } else {
                        preview.insert(k.clone(), Value::String(trimmed.to_string()));
                    }
                }
                Some(FieldKind::Number { .. }) => {
                    if let Ok(n) = trimmed.parse::<f64>()
                        && n.is_finite()
                    {
                        preview.insert(k.clone(), Value::from(n));
                    } else {
                        preview.insert(k.clone(), Value::String(trimmed.to_string()));
                    }
                }
                _ => {
                    preview.insert(k.clone(), Value::String(trimmed.to_string()));
                }
            }
        }
        for (k, v) in &self.multiline_fields {
            let kind = schema_fields.iter().find(|f| &f.key == k).map(|f| &f.kind);
            match kind {
                Some(FieldKind::StringList) => {
                    let items = parse_string_list(v);
                    preview.insert(
                        k.clone(),
                        Value::Array(items.into_iter().map(Value::String).collect()),
                    );
                }
                Some(FieldKind::JsonObject) => {
                    if let Ok(parsed) = serde_json::from_str::<Value>(v.trim())
                        && parsed.is_object()
                    {
                        preview.insert(k.clone(), parsed);
                    }
                }
                _ => {
                    preview.insert(k.clone(), Value::String(v.trim().to_string()));
                }
            }
        }
        preview
    }

    pub(super) fn raw_save_blocked(&self) -> Option<&'static str> {
        if !self.detail_loaded {
            return Some(SAVE_BLOCKED_NOT_LOADED);
        }
        self.settings_input
            .trim()
            .is_empty()
            .then_some(SAVE_BLOCKED_EMPTY)
    }

    pub(super) fn save_schema_form(
        &mut self,
        schema: &ConfigSchema,
        clock_offset: Duration,
    ) -> bool {
        if !self.detail_loaded {
            self.error = Some(SAVE_BLOCKED_NOT_LOADED.into());
            self.pending_toast = Some((SAVE_BLOCKED_NOT_LOADED.into(), true));
            return false;
        }
        let mut text_vals = BTreeMap::new();
        for (k, v) in &self.text_fields {
            text_vals.insert(k.clone(), v.clone());
        }
        for (k, v) in &self.multiline_fields {
            text_vals.insert(k.clone(), v.clone());
        }
        let merged = match merge_schema_values(
            &self.raw_settings,
            schema,
            &self.bool_fields,
            &self.select_fields,
            &self.multi_fields,
            &text_vals,
        ) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err.clone());
                self.pending_toast = Some((err, true));
                return false;
            }
        };
        let granted_hosts = if self.row.host == PluginHost::Gateway {
            match parse_and_normalize_hosts_text(&self.hosts_input) {
                Ok(hosts) => {
                    self.hosts_input = hosts.join("\n");
                    Some(hosts)
                }
                Err(err) => {
                    self.error = Some(err.clone());
                    self.pending_toast = Some((err, true));
                    return false;
                }
            }
        } else {
            None
        };
        let module = schema
            .module
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();
        self.run_detail_action(
            PluginDrawerRequest::SaveDetail {
                id: self.row.id.clone(),
                host: self.row.host,
                module,
                granted_hosts,
                settings: merged,
            },
            Some("配置已保存并立即生效".into()),
            clock_offset,
        );
        true
    }

    pub(super) fn save_raw_json(&mut self, clock_offset: Duration) {
        if let Some(reason) = self.raw_save_blocked() {
            self.error = Some(reason.into());
            self.pending_toast = Some((reason.into(), true));
            return;
        }
        let module = {
            let trimmed = self.module_input.trim();
            if trimmed.is_empty() {
                "default".to_string()
            } else {
                trimmed.to_string()
            }
        };
        let raw_json = self.settings_input.trim();
        let parsed: Value = match serde_json::from_str(raw_json) {
            Ok(v) => v,
            Err(e) => {
                let err = format!("原始设置格式有误：{e}");
                self.error = Some(err.clone());
                self.pending_toast = Some((err, true));
                return;
            }
        };
        if !parsed.is_object() {
            let err = "原始设置最外层必须是 { … } 形式的对象".to_string();
            self.error = Some(err.clone());
            self.pending_toast = Some((err, true));
            return;
        }
        let granted_hosts = if self.row.host == PluginHost::Gateway {
            match parse_and_normalize_hosts_text(&self.hosts_input) {
                Ok(hosts) => {
                    self.hosts_input = hosts.join("\n");
                    Some(hosts)
                }
                Err(err) => {
                    self.error = Some(err.clone());
                    self.pending_toast = Some((err, true));
                    return;
                }
            }
        } else {
            None
        };
        self.run_detail_action(
            PluginDrawerRequest::SaveDetail {
                id: self.row.id.clone(),
                host: self.row.host,
                module,
                granted_hosts,
                settings: parsed,
            },
            Some("配置已保存并立即生效".into()),
            clock_offset,
        );
    }

    pub(super) fn running_action_display(&self) -> Option<(String, String)> {
        if let Some(queued) = &self.queued_action_after_save {
            return Some((
                queued.action_id.clone(),
                format!("正在保存草稿并执行「{}」…", queued.action_label),
            ));
        }
        if let Some((aid, lbl)) = &self.local_running_action {
            return Some((aid.clone(), format!("正在执行「{lbl}」…")));
        }
        if let Some(aid) = &self.running_action_id {
            let lbl = self
                .describe
                .as_ref()
                .and_then(|d| {
                    d.actions
                        .iter()
                        .chain(d.config_schema.iter().flat_map(|s| s.actions.iter()))
                        .find(|a| &a.id == aid)
                        .map(|a| {
                            if a.label.trim().is_empty() {
                                a.id.as_str()
                            } else {
                                a.label.as_str()
                            }
                        })
                })
                .unwrap_or(aid.as_str());
            return Some((aid.clone(), format!("正在执行「{lbl}」…")));
        }
        None
    }

    pub(super) fn dispatch_plugin_action(
        &mut self,
        action_id: String,
        action_label: String,
        payload: Value,
    ) {
        self.error = None;
        self.notice = None;
        self.dismissed_action_result = None;
        self.local_running_action = Some((action_id.clone(), action_label));
        let _ = self.tx.send(Command::InvokePluginAction {
            plugin_id: self.row.id.clone(),
            action_id,
            payload,
        });
    }

    pub(super) fn trigger_action_with_autosave(
        &mut self,
        action_id: String,
        action_label: String,
        payload: Value,
        clock_offset: Duration,
    ) {
        if let Some(schema) = self.current_schema()
            && self.has_unsaved_schema_changes()
        {
            self.queued_action_after_save = Some(QueuedPluginAction {
                action_id,
                action_label,
                payload,
            });
            if !self.save_schema_form(&schema, clock_offset) {
                self.queued_action_after_save = None;
            }
            return;
        }
        self.dispatch_plugin_action(action_id, action_label, payload);
    }

    pub(super) fn start_action_or_invoke(&mut self, action: ActionSpec, clock_offset: Duration) {
        if action.confirm.is_some() || !action.inputs.is_empty() {
            let mut text_inputs = BTreeMap::new();
            let mut bool_inputs = BTreeMap::new();
            let mut select_inputs = BTreeMap::new();
            for f in &action.inputs {
                match &f.kind {
                    FieldKind::Bool => {
                        let def = f.default.as_ref().and_then(Value::as_bool).unwrap_or(false);
                        bool_inputs.insert(f.key.clone(), def);
                    }
                    FieldKind::Select { options } => {
                        let def = f
                            .default
                            .as_ref()
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| options.first().map(|o| o.value.clone()))
                            .unwrap_or_default();
                        select_inputs.insert(f.key.clone(), def);
                    }
                    _ => {
                        let def = match f.default.as_ref() {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Number(n)) => n.to_string(),
                            Some(Value::Bool(b)) => b.to_string(),
                            Some(Value::Array(arr)) => arr
                                .iter()
                                .filter_map(Value::as_str)
                                .collect::<Vec<_>>()
                                .join("\n"),
                            Some(v) if v.is_object() => {
                                serde_json::to_string_pretty(v).unwrap_or_default()
                            }
                            _ => String::new(),
                        };
                        text_inputs.insert(f.key.clone(), def);
                    }
                }
            }
            self.pending_action = Some(PendingActionState {
                action,
                text_inputs,
                bool_inputs,
                select_inputs,
            });
            return;
        }
        let action_label = if action.label.trim().is_empty() {
            action.id.clone()
        } else {
            action.label.clone()
        };
        self.trigger_action_with_autosave(
            action.id,
            action_label,
            serde_json::json!({}),
            clock_offset,
        );
    }
}
