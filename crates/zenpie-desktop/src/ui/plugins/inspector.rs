//! `520px` 插件详情抽屉状态机、脏检查同步（`#60`）、异步配置读写超时与防覆盖门禁。

use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use gpui_kit::component::input::{InputState, TextareaState};
use gpui_kit::*;
use serde_json::{Map, Value};
use tokio::sync::{mpsc::UnboundedSender, oneshot};
use zenpie_api::PoolStatus;
use zenpie_decl::{ActionSpec, ConfigSchema, FieldKind, PluginUiDescribe, StatusView};

use super::decl_merge::{merge_schema_values, parse_hosts_text};
use crate::plugins::{
    InstalledPluginRow, PluginDrawerRequest, PluginDrawerResponse, PluginHost,
    PluginUpdateDiagnostic,
};
use crate::session::Command;
use crate::shell::PageId;
use crate::tokens::Palette;
use crate::ui::ShellView;
use crate::ui::models::RoutingSection;

pub(super) const DETAIL_ACTION_TIMEOUT: Duration = Duration::from_secs(15);
pub(super) const LOAD_TIMEOUT_MSG: &str = "读取设置超时，请点右上角的刷新按钮重试。";
pub(super) const SAVE_TIMEOUT_MSG: &str =
    "保存结果未知：等待超时，设置可能已经写入。请点右上角的刷新按钮核对后再修改。";
pub(super) const SAVE_BLOCKED_NOT_LOADED: &str =
    "还没读到当前设置，为避免覆盖已有内容，暂时不能保存。请点右上角的刷新按钮。";
pub(super) const SAVE_BLOCKED_EMPTY: &str =
    "内容为空，不能保存。请点右上角的刷新按钮，读回当前设置。";

async fn await_detail_reply(
    reply_rx: oneshot::Receiver<Result<PluginDrawerResponse, String>>,
    timer: impl std::future::Future<Output = ()>,
) -> Option<Result<PluginDrawerResponse, String>> {
    let mut reply_rx = std::pin::pin!(reply_rx);
    let mut timer = std::pin::pin!(timer);
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(res) = reply_rx.as_mut().poll(cx) {
            return std::task::Poll::Ready(Some(
                res.unwrap_or_else(|_| Err("操作响应中断".into())),
            ));
        }
        if timer.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(None);
        }
        std::task::Poll::Pending
    })
    .await
}

pub(super) fn plugin_inspector_root() -> Div {
    div()
        .flex_1()
        .size_full()
        .min_h_0()
        .overflow_hidden()
        .flex()
        .flex_col()
}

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
                "路由与限制",
                "在路由与限制中编辑",
            ),
            "protocol" => (
                PageId::Routing,
                Some(RoutingSection::Protocol),
                "路由与限制",
                "在路由与限制中管理",
            ),
            "middleware" => (
                PageId::Routing,
                Some(RoutingSection::Pipeline),
                "路由与限制",
                "在路由与限制中管理",
            ),
            "observer" => (PageId::Usage, None, "用量与额度", "在用量与额度中管理"),
            "provider" => (PageId::Providers, None, "模型供应商", "在模型供应商中管理"),
            "agent" => (PageId::Agents, None, "AI 工具", "在 AI 工具中管理"),
            "mcp" => (PageId::Mcp, None, "MCP 工具", "在 MCP 工具中管理"),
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
    pub(super) text_inputs: BTreeMap<String, Entity<InputState>>,
    pub(super) bool_inputs: BTreeMap<String, bool>,
    pub(super) select_inputs: BTreeMap<String, String>,
}

pub(super) struct InspectorSyncInput {
    pub(super) palette: Palette,
    pub(super) hide_accounts: bool,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) shell: WeakEntity<ShellView>,
    pub(super) row: InstalledPluginRow,
    pub(super) description: String,
    pub(super) describe: Option<PluginUiDescribe>,
    pub(super) status_view: Option<StatusView>,
    pub(super) ui_loading: bool,
    pub(super) ui_error: Option<String>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) diagnostic: Option<PluginUpdateDiagnostic>,
    pub(super) test_redact_result: Option<Value>,
}

pub(in crate::ui) struct PluginInspectorView {
    pub(super) palette: Palette,
    pub(super) hide_accounts: bool,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) shell: WeakEntity<ShellView>,
    pub(super) row: InstalledPluginRow,
    pub(super) description: String,
    pub(super) loaded_plugin_id: String,
    pub(super) describe: Option<PluginUiDescribe>,
    pub(super) status_view: Option<StatusView>,
    pub(super) ui_loading: bool,
    pub(super) ui_error: Option<String>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) test_redact_result: Option<Value>,
    pub(super) raw_settings: Value,
    pub(super) schema_signature: Option<String>,
    pub(super) text_fields: BTreeMap<String, Entity<InputState>>,
    pub(super) multiline_fields: BTreeMap<String, Entity<TextareaState>>,
    pub(super) bool_fields: BTreeMap<String, bool>,
    pub(super) select_fields: BTreeMap<String, String>,
    pub(super) multi_fields: BTreeMap<String, BTreeSet<String>>,
    pub(super) show_advanced_fields: bool,
    pub(super) show_raw_json: bool,
    pub(super) show_module_picker: bool,
    pub(super) pending_action: Option<PendingActionState>,
    pub(super) pending_link: Option<(String, String)>,
    pub(super) module_input: Option<Entity<InputState>>,
    pub(super) hosts_input: Option<Entity<TextareaState>>,
    pub(super) settings_input: Option<Entity<TextareaState>>,
    pub(super) diagnostic: Option<PluginUpdateDiagnostic>,
    pub(super) loaded_module: Option<String>,
    pub(super) needs_detail_load: bool,
    pub(super) detail_loaded: bool,
    pub(super) busy: bool,
    pub(super) busy_saving: bool,
    pub(super) action_seq: u64,
    pub(super) error: Option<String>,
    pub(super) notice: Option<String>,
    _task: Option<Task<()>>,
}

impl PluginInspectorView {
    pub(super) fn new(
        palette: Palette,
        hide_accounts: bool,
        tx: UnboundedSender<Command>,
        shell: WeakEntity<ShellView>,
        row: InstalledPluginRow,
        description: String,
    ) -> Self {
        let loaded_plugin_id = row.id.clone();
        Self {
            palette,
            hide_accounts,
            tx,
            shell,
            row,
            description,
            loaded_plugin_id,
            describe: None,
            status_view: None,
            ui_loading: false,
            ui_error: None,
            keypools: Vec::new(),
            test_redact_result: None,
            raw_settings: Value::Object(Map::new()),
            schema_signature: None,
            text_fields: BTreeMap::new(),
            multiline_fields: BTreeMap::new(),
            bool_fields: BTreeMap::new(),
            select_fields: BTreeMap::new(),
            multi_fields: BTreeMap::new(),
            show_advanced_fields: false,
            show_raw_json: false,
            show_module_picker: false,
            pending_action: None,
            pending_link: None,
            module_input: None,
            hosts_input: None,
            settings_input: None,
            diagnostic: None,
            loaded_module: None,
            needs_detail_load: true,
            detail_loaded: false,
            busy: false,
            busy_saving: false,
            action_seq: 0,
            error: None,
            notice: None,
            _task: None,
        }
    }

    pub(super) fn sync(&mut self, input: InspectorSyncInput) -> bool {
        let switched = self.loaded_plugin_id != input.row.id;
        let changed = switched
            || self.palette != input.palette
            || self.hide_accounts != input.hide_accounts
            || self.row != input.row
            || self.description != input.description
            || self.describe != input.describe
            || self.status_view != input.status_view
            || self.ui_loading != input.ui_loading
            || self.ui_error != input.ui_error
            || self.keypools != input.keypools
            || self.diagnostic != input.diagnostic
            || self.test_redact_result != input.test_redact_result;

        self.palette = input.palette;
        self.hide_accounts = input.hide_accounts;
        self.tx = input.tx;
        self.shell = input.shell;
        self.row = input.row;
        self.description = input.description;
        self.describe = input.describe;
        self.status_view = input.status_view;
        self.ui_loading = input.ui_loading;
        self.ui_error = input.ui_error;
        self.keypools = input.keypools;
        self.diagnostic = input.diagnostic;
        self.test_redact_result = input.test_redact_result;

        if switched {
            self.action_seq = self.action_seq.wrapping_add(1);
            self._task = None;
            self.loaded_plugin_id = self.row.id.clone();
            self.raw_settings = Value::Object(Map::new());
            self.schema_signature = None;
            self.text_fields.clear();
            self.multiline_fields.clear();
            self.bool_fields.clear();
            self.select_fields.clear();
            self.multi_fields.clear();
            self.show_advanced_fields = false;
            self.show_raw_json = false;
            self.show_module_picker = false;
            self.pending_action = None;
            self.pending_link = None;
            self.module_input = None;
            self.hosts_input = None;
            self.settings_input = None;
            self.loaded_module = None;
            self.needs_detail_load = true;
            self.detail_loaded = false;
            self.busy = false;
            self.busy_saving = false;
            self.error = None;
            self.notice = None;
        }
        changed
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

    pub(super) fn ensure_base_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.module_input.is_none() {
            let default_mod = self.target_module();
            self.module_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(default_mod)
                    .placeholder("default")
            }));
        }
        if self.hosts_input.is_none() {
            self.hosts_input = Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(4)
                    .placeholder("每行填写一个允许访问的域名，例如：\napi.example.com")
            }));
        }
        if self.settings_input.is_none() {
            self.settings_input = Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(9)
                    .placeholder("还没有读到当前设置，请点右上角的刷新按钮")
            }));
        }
    }

    pub(super) fn ensure_schema_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(schema) = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .cloned()
        else {
            return;
        };
        let sig = format!(
            "{}:{}",
            self.row.id,
            schema
                .fields
                .iter()
                .map(|f| format!("{}:{}", f.key, f.kind.kind_str()))
                .collect::<Vec<_>>()
                .join(",")
        );
        if self.schema_signature.as_deref() == Some(sig.as_str()) {
            return;
        }
        self.schema_signature = Some(sig);
        self.text_fields.clear();
        self.multiline_fields.clear();
        self.bool_fields.clear();
        self.select_fields.clear();
        self.multi_fields.clear();
        self.populate_schema_fields(&schema, window, cx);
    }

    fn populate_schema_fields(
        &mut self,
        schema: &ConfigSchema,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let obj = self.raw_settings.as_object();
        for field in &schema.fields {
            let current = obj
                .and_then(|m| m.get(&field.key))
                .or(field.default.as_ref());
            let placeholder = field.placeholder.clone().unwrap_or_default();

            match &field.kind {
                FieldKind::Text | FieldKind::Integer { .. } | FieldKind::Number { .. } => {
                    let initial = match current {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Number(n)) => n.to_string(),
                        Some(Value::Bool(b)) => b.to_string(),
                        _ => String::new(),
                    };
                    if let Some(existing) = self.text_fields.get(&field.key) {
                        existing.update(cx, |s, cx| s.set_value(initial, window, cx));
                    } else {
                        let ent = cx.new(|cx| {
                            InputState::new(window, cx)
                                .default_value(initial)
                                .placeholder(placeholder)
                        });
                        self.text_fields.insert(field.key.clone(), ent);
                    }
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
                    if let Some(existing) = self.multiline_fields.get(&field.key) {
                        existing.update(cx, |s, cx| s.set_value(initial, window, cx));
                    } else {
                        let ph = if matches!(field.kind, FieldKind::StringList)
                            && placeholder.is_empty()
                        {
                            "每行填写一项".to_string()
                        } else {
                            placeholder
                        };
                        let ent = cx.new(|cx| {
                            TextareaState::new(window, cx)
                                .rows(4)
                                .default_value(initial)
                                .placeholder(ph)
                        });
                        self.multiline_fields.insert(field.key.clone(), ent);
                    }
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

    pub(super) fn load_module(
        &mut self,
        module: String,
        notify_immediately: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loaded_module = Some(module.clone());
        if let Some(mod_in) = &self.module_input {
            let cur = mod_in.read(cx).value().to_string();
            if cur != module {
                mod_in.update(cx, |s, cx| s.set_value(module.clone(), window, cx));
            }
        }
        let req = PluginDrawerRequest::LoadDetail {
            id: self.row.id.clone(),
            host: self.row.host,
            module,
        };
        self.run_detail_action(req, None, notify_immediately, window, cx);
    }

    fn run_detail_action(
        &mut self,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
        notify_immediately: bool,
        window: &Window,
        cx: &mut Context<Self>,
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
        let tx = self.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(Command::PluginAction {
                    request: Box::new(request),
                    reply: reply_tx,
                })
                .is_err()
            {
                let _ = this.update_in(cx, |view, _, cx| {
                    if view.action_seq != seq {
                        return;
                    }
                    view.busy = false;
                    view.busy_saving = false;
                    view.error = Some("本地服务连接已关闭".into());
                    cx.notify();
                });
                return;
            }
            let res = await_detail_reply(
                reply_rx,
                cx.background_executor().timer(DETAIL_ACTION_TIMEOUT),
            )
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.action_seq != seq {
                    return;
                }
                view.busy = false;
                view.busy_saving = false;
                match res {
                    Some(Ok(PluginDrawerResponse::Detail(detail))) => {
                        view.detail_loaded = true;
                        view.raw_settings = detail.settings.clone();
                        let hosts_text = detail.granted_hosts.join("\n");
                        let settings_text = serde_json::to_string_pretty(&detail.settings)
                            .unwrap_or_else(|_| "{}".into());
                        if let Some(h) = &view.hosts_input {
                            h.update(cx, |s, cx| s.set_value(hosts_text, window, cx));
                        }
                        if let Some(s_in) = &view.settings_input {
                            s_in.update(cx, |s, cx| s.set_value(settings_text, window, cx));
                        }
                        if let Some(schema) = view
                            .describe
                            .as_ref()
                            .and_then(|d| d.config_schema.as_ref())
                            .cloned()
                        {
                            view.populate_schema_fields(&schema, window, cx);
                        }
                        view.notice = success_notice;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        view.error = Some(err);
                    }
                    None if saving => {
                        view.detail_loaded = false;
                        view.error = Some(SAVE_TIMEOUT_MSG.into());
                    }
                    None => {
                        view.error = Some(LOAD_TIMEOUT_MSG.into());
                    }
                }
                cx.notify();
            });
        }));
        if notify_immediately {
            cx.notify();
        }
    }

    pub(super) fn close_inspector(&self, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell.upgrade() {
            shell.update(cx, |shell, cx| {
                shell.clear_plugin_inspector();
                cx.notify();
            });
        }
    }

    pub(super) fn current_draft_preview_map(&self, cx: &App) -> Map<String, Value> {
        let mut preview = self.raw_settings.as_object().cloned().unwrap_or_default();
        for (k, &v) in &self.bool_fields {
            preview.insert(k.clone(), Value::Bool(v));
        }
        for (k, v) in &self.select_fields {
            preview.insert(k.clone(), Value::String(v.clone()));
        }
        for (k, ent) in &self.text_fields {
            preview.insert(k.clone(), Value::String(ent.read(cx).value().to_string()));
        }
        preview
    }

    pub(super) fn raw_save_blocked(&self, cx: &App) -> Option<&'static str> {
        if !self.detail_loaded {
            return Some(SAVE_BLOCKED_NOT_LOADED);
        }
        let empty = self
            .settings_input
            .as_ref()
            .is_none_or(|s| s.read(cx).value().trim().is_empty());
        empty.then_some(SAVE_BLOCKED_EMPTY)
    }

    pub(super) fn save_schema_form(
        &mut self,
        schema: &ConfigSchema,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.detail_loaded {
            self.error = Some(SAVE_BLOCKED_NOT_LOADED.into());
            cx.notify();
            return;
        }
        let mut text_vals = BTreeMap::new();
        for (k, ent) in &self.text_fields {
            text_vals.insert(k.clone(), ent.read(cx).value().to_string());
        }
        for (k, ent) in &self.multiline_fields {
            text_vals.insert(k.clone(), ent.read(cx).value().to_string());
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
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let granted_hosts = if self.row.host == PluginHost::Gateway {
            self.hosts_input
                .as_ref()
                .map(|h| parse_hosts_text(&h.read(cx).value()))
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
            true,
            window,
            cx,
        );
    }

    pub(super) fn save_raw_json(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.raw_save_blocked(cx) {
            self.error = Some(reason.into());
            cx.notify();
            return;
        }
        let module = self
            .module_input
            .as_ref()
            .map(|m| m.read(cx).value().trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "default".to_string());
        let raw_json = self
            .settings_input
            .as_ref()
            .map(|s| s.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let parsed: Value = match serde_json::from_str(&raw_json) {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(format!("原始设置格式有误：{e}"));
                cx.notify();
                return;
            }
        };
        if !parsed.is_object() {
            self.error = Some("原始设置最外层必须是 { … } 形式的对象".into());
            cx.notify();
            return;
        }
        let granted_hosts = if self.row.host == PluginHost::Gateway {
            self.hosts_input
                .as_ref()
                .map(|h| parse_hosts_text(&h.read(cx).value()))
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
            true,
            window,
            cx,
        );
    }

    pub(super) fn start_action_or_invoke(
        &mut self,
        action: ActionSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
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
                            _ => String::new(),
                        };
                        let ph = f.placeholder.clone().unwrap_or_default();
                        let ent = cx.new(|cx| {
                            InputState::new(window, cx)
                                .default_value(def)
                                .placeholder(ph)
                        });
                        text_inputs.insert(f.key.clone(), ent);
                    }
                }
            }
            self.pending_action = Some(PendingActionState {
                action,
                text_inputs,
                bool_inputs,
                select_inputs,
            });
            cx.notify();
            return;
        }
        let _ = self.tx.send(Command::InvokePluginAction {
            plugin_id: self.row.id.clone(),
            action_id: action.id,
            payload: serde_json::json!({}),
        });
        self.notice = Some(format!(
            "已执行「{}」",
            if action.label.trim().is_empty() {
                "操作"
            } else {
                action.label.as_str()
            }
        ));
        cx.notify();
    }
}
