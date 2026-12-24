use super::decl_action_form::DeclActionFormState;
use super::decl_merge::{merge_schema_values, parse_and_normalize_hosts_text, parse_string_list};
use crate::plugins::{
    InstalledPluginRow, PluginDrawerRequest, PluginDrawerResponse, PluginHost,
    PluginUpdateDiagnostic,
};
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::Palette;
use crate::ui::key_sheet::PoolKeyModalState;
use crate::ui::settings::GatewayTab;
use cpui::Ui;
use serde_json::{Map, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::time::{Duration, Instant};
use tokio::sync::{mpsc::UnboundedSender, oneshot};
use zenpie_api::PoolStatus;
use zenpie_decl::{ActionSpec, ConfigSchema, FieldKind, PluginUiDescribe, StatusView};

const DETAIL_ACTION_TIMEOUT: Duration = Duration::from_secs(15);
const LOAD_TIMEOUT_MSG: &str = "读取设置超时，请点右上角的刷新按钮重试。";
const SAVE_TIMEOUT_MSG: &str =
    "保存结果未知：等待超时，设置可能已经写入。请点右上角的刷新按钮核对后再修改。";
pub const SAVE_BLOCKED_NOT_LOADED: &str =
    "还没读到当前设置，为避免覆盖已有内容，暂时不能保存。请点右上角的刷新按钮。";
const SAVE_BLOCKED_EMPTY: &str = "内容为空，不能保存。请点右上角的刷新按钮，读回当前设置。";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InspectorSection {
    Status,
    Guide,
    SchemaForm,
    RawJson,
    Actions,
    DeclNodes,
    Permissions,
}

pub const INSPECTOR_SECTION_ORDER: [InspectorSection; 7] = [
    InspectorSection::Status,
    InspectorSection::Guide,
    InspectorSection::SchemaForm,
    InspectorSection::Actions,
    InspectorSection::DeclNodes,
    InspectorSection::Permissions,
    InspectorSection::RawJson,
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeSettingsPage {
    pub page: PageId,
    pub gateway_tab: Option<GatewayTab>,
    pub title: &'static str,
    pub button: &'static str,
}

pub fn native_settings_page(slots: &[String]) -> Option<NativeSettingsPage> {
    slots.iter().find_map(|slot| {
        let (page, gateway_tab, title, button) = match slot.as_str() {
            "router" => (PageId::Routing, None, "路由与转发", "在路由与转发中编辑"),
            "protocol" => (
                PageId::Gateway,
                Some(GatewayTab::QuickStart),
                "服务与密钥",
                "在服务与密钥中管理",
            ),
            "middleware" => (
                PageId::Gateway,
                Some(GatewayTab::Pipeline),
                "服务与密钥",
                "在服务与密钥中管理",
            ),
            "observer" => (PageId::Usage, None, "用量与额度", "在用量与额度中管理"),
            "provider" => (PageId::Providers, None, "模型供应商", "在模型供应商中管理"),
            "agent" => (PageId::Agents, None, "AI 工具", "在 AI 工具中管理"),
            "mcp" => (PageId::Mcp, None, "MCPs", "在 MCPs 中管理"),
            "skills" => (PageId::Skills, None, "技能库", "在技能库中管理"),
            _ => return None,
        };
        Some(NativeSettingsPage {
            page,
            gateway_tab,
            title,
            button,
        })
    })
}

pub struct PendingActionState {
    pub action: ActionSpec,
    pub form: DeclActionFormState,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FormDraftSnapshot {
    pub text_fields: BTreeMap<String, String>,
    pub multiline_fields: BTreeMap<String, String>,
    pub bool_fields: BTreeMap<String, bool>,
    pub select_fields: BTreeMap<String, String>,
    pub multi_fields: BTreeMap<String, BTreeSet<String>>,
    pub hosts_input: String,
}

#[derive(Debug, Clone)]
pub struct QueuedPluginAction {
    pub action_id: String,
    pub action_label: String,
    pub payload: Value,
}

pub struct InflightDetailAction {
    pub seq: u64,
    pub saving: bool,
    pub started_at: Instant,
    pub started_offset: Duration,
    pub success_notice: Option<String>,
    pub reply_rx: oneshot::Receiver<Result<PluginDrawerResponse, String>>,
}

pub struct InspectorSyncInput {
    pub palette: Palette,
    pub hide_accounts: bool,
    pub tx: UnboundedSender<Command>,
    pub row: InstalledPluginRow,
    pub description: String,
    pub describe: Option<PluginUiDescribe>,
    pub status_view: Option<StatusView>,
    pub ui_loading: bool,
    pub ui_error: Option<String>,
    pub keypools: Vec<PoolStatus>,
    pub diagnostic: Option<PluginUpdateDiagnostic>,
    pub running_action_id: Option<String>,
    pub latest_action_result: Option<(String, Value)>,
    pub can_report_source_unavailable: bool,
    pub updating: bool,
}

pub struct PluginInspectorState {
    pub palette: Palette,
    pub hide_accounts: bool,
    pub tx: UnboundedSender<Command>,
    pub row: InstalledPluginRow,
    pub description: String,
    pub loaded_plugin_id: String,
    pub describe: Option<PluginUiDescribe>,
    pub status_view: Option<StatusView>,
    pub ui_loading: bool,
    pub ui_error: Option<String>,
    pub keypools: Vec<PoolStatus>,
    pub running_action_id: Option<String>,
    pub local_running_action: Option<(String, String)>,
    pub latest_action_result: Option<(String, Value)>,
    pub dismissed_action_result: Option<(String, Value)>,
    pub can_report_source_unavailable: bool,
    pub updating: bool,
    pub raw_settings: Value,
    pub schema_signature: Option<String>,
    pub schema_populated_for_loaded: bool,
    pub clean_form_baseline: Option<FormDraftSnapshot>,
    pub text_fields: BTreeMap<String, String>,
    pub multiline_fields: BTreeMap<String, String>,
    pub bool_fields: BTreeMap<String, bool>,
    pub select_fields: BTreeMap<String, String>,
    pub multi_fields: BTreeMap<String, BTreeSet<String>>,
    pub show_advanced_fields: bool,
    pub show_raw_json: bool,
    pub show_module_picker: bool,
    pub pending_action: Option<PendingActionState>,
    pub queued_action_after_save: Option<QueuedPluginAction>,
    pub pending_link: Option<(String, String)>,
    pub secret_modal: Option<PoolKeyModalState>,
    pub module_input: String,
    pub hosts_input: String,
    pub settings_input: String,
    pub diagnostic: Option<PluginUpdateDiagnostic>,
    pub loaded_module: Option<String>,
    pub needs_detail_load: bool,
    pub detail_loaded: bool,
    pub busy: bool,
    pub busy_saving: bool,
    pub action_seq: u64,
    pub error: Option<String>,
    pub notice: Option<String>,
    pub pending_toast: Option<(String, bool)>,
    pub inflight: Option<InflightDetailAction>,
}

fn norm_module(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("default")
        .to_string()
}

fn action_display_label(action: &ActionSpec) -> &str {
    if action.label.trim().is_empty() {
        action.id.as_str()
    } else {
        action.label.as_str()
    }
}

impl PluginInspectorState {
    pub fn new(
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
            running_action_id: None,
            local_running_action: None,
            latest_action_result: None,
            dismissed_action_result: None,
            can_report_source_unavailable: false,
            updating: false,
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

    fn clear_form_maps(&mut self) {
        self.text_fields.clear();
        self.multiline_fields.clear();
        self.bool_fields.clear();
        self.select_fields.clear();
        self.multi_fields.clear();
    }

    fn fail_toast(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.error = Some(msg.clone());
        self.pending_toast = Some((msg, true));
    }

    fn set_err(&mut self, saving: bool, msg: impl Into<String>) {
        if saving {
            self.fail_toast(msg);
        } else {
            self.error = Some(msg.into());
        }
    }

    fn finish_busy(&mut self) {
        self.busy = false;
        self.busy_saving = false;
    }

    pub fn sync(&mut self, input: InspectorSyncInput) {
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
        self.running_action_id = input.running_action_id;
        self.latest_action_result = input.latest_action_result;
        self.can_report_source_unavailable = input.can_report_source_unavailable;
        self.updating = input.updating;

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
            self.clear_form_maps();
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
            self.finish_busy();
            self.error = None;
            self.notice = None;
            self.pending_toast = None;
        }
    }

    pub fn target_module(&self) -> String {
        norm_module(
            self.describe
                .as_ref()
                .and_then(|d| d.config_schema.as_ref())
                .and_then(|s| s.module.as_deref()),
        )
    }

    pub fn current_schema(&self) -> Option<ConfigSchema> {
        self.describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .filter(|s| !s.fields.is_empty())
            .cloned()
    }

    pub fn current_form_snapshot(&self) -> FormDraftSnapshot {
        FormDraftSnapshot {
            text_fields: self.text_fields.clone(),
            multiline_fields: self.multiline_fields.clone(),
            bool_fields: self.bool_fields.clone(),
            select_fields: self.select_fields.clone(),
            multi_fields: self.multi_fields.clone(),
            hosts_input: self.hosts_input.clone(),
        }
    }

    pub fn has_unsaved_schema_changes(&self) -> bool {
        self.detail_loaded
            && self.clean_form_baseline.as_ref().is_some_and(|b| {
                (
                    &b.text_fields,
                    &b.multiline_fields,
                    &b.bool_fields,
                    &b.select_fields,
                    &b.multi_fields,
                    &b.hosts_input,
                ) != (
                    &self.text_fields,
                    &self.multiline_fields,
                    &self.bool_fields,
                    &self.select_fields,
                    &self.multi_fields,
                    &self.hosts_input,
                )
            })
    }

    pub fn compute_schema_signature(&self, schema: &ConfigSchema) -> String {
        let mod_name = norm_module(schema.module.as_deref());
        let mut sig =
            String::with_capacity(self.row.id.len() + mod_name.len() + schema.fields.len() * 20);
        let _ = write!(&mut sig, "{}:{mod_name}:", self.row.id);
        for (idx, field) in schema.fields.iter().enumerate() {
            if idx > 0 {
                sig.push(',');
            }
            let _ = write!(&mut sig, "{}:{}", field.key, field.kind.kind_str());
        }
        sig
    }

    pub fn reset_and_populate_schema_fields(&mut self, schema: &ConfigSchema, from_loaded: bool) {
        self.clear_form_maps();
        self.populate_schema_fields(schema);
        self.schema_signature = Some(self.compute_schema_signature(schema));
        self.schema_populated_for_loaded = from_loaded;
        self.clean_form_baseline = from_loaded.then(|| self.current_form_snapshot());
    }

    pub fn ensure_schema_inputs(&mut self) {
        let Some(schema_ref) = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
        else {
            return;
        };
        if self.detail_loaded
            && self.loaded_module.as_deref() != Some(self.target_module().as_str())
        {
            return;
        }
        let sig = self.compute_schema_signature(schema_ref);
        let stale = self.schema_signature.as_deref() != Some(sig.as_str());
        if (self.detail_loaded && !self.schema_populated_for_loaded) || stale {
            let schema = schema_ref.clone();
            self.reset_and_populate_schema_fields(&schema, self.detail_loaded);
        }
    }

    pub fn populate_schema_fields(&mut self, schema: &ConfigSchema) {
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
                            zenpie_x::json::to_string_pretty(v).unwrap_or_else(|_| "{}".into())
                        }
                        (_, Some(Value::String(s))) => s.clone(),
                        _ => String::new(),
                    };
                    self.multiline_fields.insert(field.key.clone(), initial);
                }
                FieldKind::Bool => {
                    self.bool_fields.insert(
                        field.key.clone(),
                        current.and_then(Value::as_bool).unwrap_or(false),
                    );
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
                    let set = current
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

    pub fn load_module(&mut self, module: String, clock_offset: Duration) {
        self.loaded_module = Some(module.clone());
        self.schema_populated_for_loaded = false;
        self.schema_signature = None;
        self.clean_form_baseline = None;
        self.module_input = module.clone();
        let req = PluginDrawerRequest::LoadDetail {
            id: self.row.id.clone(),
            host: self.row.host,
            module,
        };
        self.run_detail_action(req, None, clock_offset);
    }

    pub fn run_detail_action(
        &mut self,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
        clock_offset: Duration,
    ) {
        self.action_seq = self.action_seq.wrapping_add(1);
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
            self.finish_busy();
            self.error = Some("本地服务连接已关闭".into());
            self.inflight = None;
            return;
        }
        self.inflight = Some(InflightDetailAction {
            seq: self.action_seq,
            saving,
            started_at: Instant::now(),
            started_offset: clock_offset,
            success_notice,
            reply_rx,
        });
    }

    pub fn poll_inflight(&mut self, ui: &mut Ui<'_>, clock_offset: Duration) {
        let Some(mut inflight) = self.inflight.take() else {
            return;
        };
        if inflight.seq != self.action_seq {
            return;
        }
        match inflight.reply_rx.try_recv() {
            Ok(Ok(PluginDrawerResponse::Detail(detail))) => {
                self.finish_busy();
                self.detail_loaded = true;
                let returned_mod = norm_module(Some(&detail.module));
                self.loaded_module = Some(returned_mod.clone());
                self.raw_settings = detail.settings.clone();
                self.hosts_input = detail.granted_hosts.join("\n");
                self.settings_input = zenpie_x::json::to_string_pretty(&detail.settings)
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
                        return;
                    }
                }
                self.notice = inflight.success_notice;
            }
            Ok(Ok(_)) => self.finish_busy(),
            Ok(Err(err)) => {
                self.finish_busy();
                let msg = if let Some(queued) = self.queued_action_after_save.take() {
                    format!("执行「{}」前保存设置失败：{err}", queued.action_label)
                } else if inflight.saving {
                    format!("保存设置失败：{err}")
                } else {
                    err
                };
                self.set_err(inflight.saving, msg);
            }
            Err(oneshot::error::TryRecvError::Empty) => {
                let elapsed = inflight.started_at.elapsed()
                    + clock_offset.saturating_sub(inflight.started_offset);
                if elapsed >= DETAIL_ACTION_TIMEOUT {
                    self.finish_busy();
                    self.queued_action_after_save = None;
                    if inflight.saving {
                        self.detail_loaded = false;
                        self.fail_toast(SAVE_TIMEOUT_MSG);
                    } else {
                        self.error = Some(LOAD_TIMEOUT_MSG.into());
                    }
                } else {
                    self.inflight = Some(inflight);
                    ui.request_repaint_after(DETAIL_ACTION_TIMEOUT.saturating_sub(elapsed));
                }
            }
            Err(oneshot::error::TryRecvError::Closed) => {
                self.finish_busy();
                self.queued_action_after_save = None;
                self.set_err(inflight.saving, "操作响应中断");
            }
        }
    }

    pub fn current_draft_preview_map(&self) -> Map<String, Value> {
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
        let fields = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .map_or(&[][..], |s| s.fields.as_slice());
        let kind_of = |k: &str| fields.iter().find(|f| f.key == k).map(|f| &f.kind);
        for (k, v) in &self.text_fields {
            let trimmed = v.trim();
            let val = match kind_of(k) {
                Some(FieldKind::Integer { .. }) => trimmed
                    .parse::<i64>()
                    .map(Value::from)
                    .unwrap_or_else(|_| Value::String(trimmed.into())),
                Some(FieldKind::Number { .. }) => trimmed
                    .parse::<f64>()
                    .ok()
                    .filter(|n| n.is_finite())
                    .map(Value::from)
                    .unwrap_or_else(|| Value::String(trimmed.into())),
                _ => Value::String(trimmed.into()),
            };
            preview.insert(k.clone(), val);
        }
        for (k, v) in &self.multiline_fields {
            match kind_of(k) {
                Some(FieldKind::StringList) => {
                    preview.insert(
                        k.clone(),
                        Value::Array(
                            parse_string_list(v)
                                .into_iter()
                                .map(Value::String)
                                .collect(),
                        ),
                    );
                }
                Some(FieldKind::JsonObject) => {
                    if let Ok(parsed) = zenpie_x::json::from_str::<Value>(v.trim())
                        && parsed.is_object()
                    {
                        preview.insert(k.clone(), parsed);
                    }
                }
                _ => {
                    preview.insert(k.clone(), Value::String(v.trim().into()));
                }
            }
        }
        preview
    }

    pub fn raw_save_blocked(&self) -> Option<&'static str> {
        if !self.detail_loaded {
            Some(SAVE_BLOCKED_NOT_LOADED)
        } else {
            self.settings_input
                .trim()
                .is_empty()
                .then_some(SAVE_BLOCKED_EMPTY)
        }
    }

    fn save_detail(&mut self, module: String, settings: Value, clock_offset: Duration) -> bool {
        let granted_hosts = if self.row.host == PluginHost::Gateway {
            match parse_and_normalize_hosts_text(&self.hosts_input) {
                Ok(hosts) => {
                    self.hosts_input = hosts.join("\n");
                    Some(hosts)
                }
                Err(err) => {
                    self.fail_toast(err);
                    return false;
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
                settings,
            },
            Some("配置已保存并立即生效".into()),
            clock_offset,
        );
        true
    }

    pub fn save_schema_form(&mut self, schema: &ConfigSchema, clock_offset: Duration) -> bool {
        if !self.detail_loaded {
            self.fail_toast(SAVE_BLOCKED_NOT_LOADED);
            return false;
        }
        let text_vals: BTreeMap<String, String> = self
            .text_fields
            .iter()
            .chain(&self.multiline_fields)
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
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
                self.fail_toast(err);
                return false;
            }
        };
        self.save_detail(norm_module(schema.module.as_deref()), merged, clock_offset)
    }

    pub fn save_raw_json(&mut self, clock_offset: Duration) {
        if let Some(reason) = self.raw_save_blocked() {
            self.fail_toast(reason);
            return;
        }
        let parsed: Value = match zenpie_x::json::from_str(self.settings_input.trim()) {
            Ok(v) => v,
            Err(e) => {
                self.fail_toast(format!("原始设置格式有误：{e}"));
                return;
            }
        };
        if !parsed.is_object() {
            self.fail_toast("原始设置最外层必须是 { … } 形式的对象");
            return;
        }
        self.save_detail(norm_module(Some(&self.module_input)), parsed, clock_offset);
    }

    pub fn running_action_display(&self) -> Option<(String, String)> {
        if let Some(q) = &self.queued_action_after_save {
            return Some((
                q.action_id.clone(),
                format!("正在保存草稿并执行「{}」…", q.action_label),
            ));
        }
        if let Some((aid, lbl)) = &self.local_running_action {
            return Some((aid.clone(), format!("正在执行「{lbl}」…")));
        }
        let aid = self.running_action_id.as_ref()?;
        let lbl = self
            .describe
            .as_ref()
            .and_then(|d| {
                d.actions
                    .iter()
                    .chain(d.config_schema.iter().flat_map(|s| s.actions.iter()))
                    .find(|a| &a.id == aid)
                    .map(action_display_label)
            })
            .unwrap_or(aid.as_str());
        Some((aid.clone(), format!("正在执行「{lbl}」…")))
    }

    pub fn dispatch_plugin_action(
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

    pub fn trigger_action_with_autosave(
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

    pub fn start_action_or_invoke(&mut self, action: ActionSpec, clock_offset: Duration) {
        if action.confirm.is_some() || !action.inputs.is_empty() {
            let form = DeclActionFormState::from_inputs(&action.inputs, &Map::new(), Map::new());
            self.pending_action = Some(PendingActionState { action, form });
            return;
        }
        let label = action_display_label(&action).to_string();
        self.trigger_action_with_autosave(action.id, label, serde_json::json!({}), clock_offset);
    }
}
