//! Right workspace Tab 3 (`连接设置与诊断`) on `模型供应商`:
//! - Inline `zenpie-decl 1.1` provider `ConfigSchema`, `AllowHosts` runtime domain grants,
//!   `StatusView` (`notices`, `mono`), and `ActionSpec` (`confirm`, `inputs`, `style`)
//! - Custom endpoints management with `#60` dynamic `plugin_id` & 2-step delete confirm
//! - 1-click marketplace jump via `ShellView::open_plugins(PluginSection::Marketplace, PluginCategory::Provider, cx)`

use std::collections::BTreeMap;

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use serde_json::{Map, Value, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{PluginUiDescribe, StatusView};
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, StatusTone};

use super::catalog::{ProviderBrandGroup, custom_std_instances};
use super::plugin_fields::{apply_text_to_draft, format_field_draft_value};
use crate::hub::ProviderStdInstance;
use crate::pages::Status;
use crate::plugins::{PluginDrawerRequest, PluginDrawerResponse, PluginHost};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, mono, scroll_column, section_heading, status_pill, text, tonal_section, weight,
};
use crate::ui::key_sheet::{field_label, sheet_error_box, sheet_ok_box};
use crate::ui::motion::mount_gated_shimmer;
use crate::ui::state::LiveMatrix;

#[derive(Clone, PartialEq)]
pub(super) struct PluginTabSnapshot {
    pub(super) plugin_id: String,
    pub(super) brand_title: String,
    pub(super) supports_custom_instances: bool,
    pub(super) custom_instances: Vec<ProviderStdInstance>,
    pub(super) describe: Option<PluginUiDescribe>,
    pub(super) status_view: Option<StatusView>,
    pub(super) ui_loading: bool,
    pub(super) ui_error: Option<String>,
    pub(super) pending_delete_std: Option<String>,
}

fn tone_to_status(tone: StatusTone) -> Status {
    match tone {
        StatusTone::Ok => Status::Ok,
        StatusTone::Warn => Status::Warn,
        StatusTone::Error => Status::Error,
        StatusTone::Neutral | _ => Status::Idle,
    }
}

/// Strong window-scoped view for Tab 3 (`连接设置与诊断`).
pub(super) struct ProviderPluginTabView {
    pub(super) shell: WeakEntity<ShellView>,
    pub(super) tx: UnboundedSender<Command>,
    pub(super) palette: Palette,
    pub(super) snap: PluginTabSnapshot,
    loaded_plugin_id: Option<String>,
    loading_detail: bool,
    pub(super) settings_draft: Value,
    pub(super) granted_hosts_input: Option<Entity<InputState>>,
    pub(super) field_inputs: BTreeMap<String, Entity<InputState>>,
    _subs: Vec<Subscription>,
    inputs_dirty_sync: bool,
    pub(super) show_advanced: bool,
    pending_action: Option<ActionSpec>,
    action_inputs: BTreeMap<String, Entity<InputState>>,
    pub(super) saving: bool,
    notice: Option<String>,
    error: Option<String>,
    _load_task: Option<Task<()>>,
    _save_task: Option<Task<()>>,
}

impl ProviderPluginTabView {
    pub(super) fn new(
        shell: WeakEntity<ShellView>,
        tx: UnboundedSender<Command>,
        palette: Palette,
        snap: PluginTabSnapshot,
    ) -> Self {
        Self {
            shell,
            tx,
            palette,
            snap,
            loaded_plugin_id: None,
            loading_detail: false,
            settings_draft: json!({}),
            granted_hosts_input: None,
            field_inputs: BTreeMap::new(),
            _subs: Vec::new(),
            inputs_dirty_sync: false,
            show_advanced: false,
            pending_action: None,
            action_inputs: BTreeMap::new(),
            saving: false,
            notice: None,
            error: None,
            _load_task: None,
            _save_task: None,
        }
    }

    pub(super) fn sync(
        &mut self,
        tx: UnboundedSender<Command>,
        palette: Palette,
        next: PluginTabSnapshot,
    ) -> bool {
        self.tx = tx;
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        if self.snap.plugin_id != next.plugin_id {
            self.loaded_plugin_id = None;
            self.field_inputs.clear();
            self.action_inputs.clear();
            self._subs.clear();
            self.pending_action = None;
            self.notice = None;
            self.error = None;
            changed = true;
        }
        if self.snap != next {
            self.snap = next;
            changed = true;
        }
        changed
    }

    fn current_module(&self) -> String {
        self.snap
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .and_then(|s| s.module.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string()
    }

    fn ensure_detail_loaded(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.granted_hosts_input.is_none() {
            self.granted_hosts_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("允许访问的域名（逗号分隔，例如 api.openai.com, 192.168.1.50）")
            }));
        }

        let target_pid = self.snap.plugin_id.clone();
        if self.loaded_plugin_id.as_deref() != Some(target_pid.as_str()) && !self.loading_detail {
            self.loaded_plugin_id = Some(target_pid.clone());
            self.loading_detail = true;
            let _ = self.tx.send(Command::LoadPluginUi(target_pid.clone()));
            let module = self.current_module();
            let (reply, rx) = tokio::sync::oneshot::channel();
            let _ = self.tx.send(Command::PluginAction {
                request: Box::new(PluginDrawerRequest::LoadDetail {
                    id: target_pid,
                    host: PluginHost::Gateway,
                    module,
                }),
                reply,
            });
            self._load_task = Some(cx.spawn_in(window, async move |this, cx| {
                if let Ok(res) = rx.await {
                    let _ = this.update_in(cx, |view, window, cx| {
                        view.loading_detail = false;
                        match res {
                            Ok(PluginDrawerResponse::Detail(detail)) => {
                                view.settings_draft = if detail.settings.is_object() {
                                    detail.settings
                                } else {
                                    json!({})
                                };
                                if let Some(h_in) = &view.granted_hosts_input {
                                    h_in.update(cx, |s, cx| {
                                        s.set_value(detail.granted_hosts.join(", "), window, cx);
                                    });
                                }
                                view.inputs_dirty_sync = true;
                            }
                            Ok(_) => {}
                            Err(e) => view.error = Some(e),
                        }
                        cx.notify();
                    });
                }
            }));
        }

        if let Some(schema) = self
            .snap
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
        {
            for field in &schema.fields {
                let needs_text_input = matches!(
                    field.kind,
                    FieldKind::Text
                        | FieldKind::MultilineText
                        | FieldKind::Integer { .. }
                        | FieldKind::Number { .. }
                        | FieldKind::StringList
                        | FieldKind::JsonObject
                );
                if !needs_text_input {
                    continue;
                }
                let formatted = format_field_draft_value(&self.settings_draft, field);
                if let Some(existing) = self.field_inputs.get(&field.key) {
                    if self.inputs_dirty_sync {
                        existing.update(cx, |s, cx| s.set_value(formatted, window, cx));
                    }
                } else {
                    let placeholder = field.placeholder.clone().unwrap_or_default();
                    let key_for_sub = field.key.clone();
                    let kind_for_sub = field.kind.clone();
                    let inp = cx.new(|cx| {
                        InputState::new(window, cx)
                            .placeholder(placeholder)
                            .default_value(formatted)
                    });
                    let sub = cx.subscribe_in(
                        &inp,
                        window,
                        move |this, state, ev: &InputEvent, _, cx| {
                            if matches!(ev, InputEvent::Change) {
                                let raw = state.read(cx).value().to_string();
                                apply_text_to_draft(
                                    &mut this.settings_draft,
                                    &key_for_sub,
                                    &kind_for_sub,
                                    &raw,
                                );
                                cx.notify();
                            }
                        },
                    );
                    self._subs.push(sub);
                    self.field_inputs.insert(field.key.clone(), inp);
                }
            }
        }
        self.inputs_dirty_sync = false;
    }

    pub(super) fn save_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let hosts: Vec<String> = self
            .granted_hosts_input
            .as_ref()
            .map(|i| {
                i.read(cx)
                    .value()
                    .split([',', '\n'])
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        let module = self.current_module();
        let plugin_id = self.snap.plugin_id.clone();
        let settings = self.settings_draft.clone();
        let (reply, rx) = tokio::sync::oneshot::channel();
        self.saving = true;
        self.error = None;
        self.notice = None;
        let _ = self.tx.send(Command::PluginAction {
            request: Box::new(PluginDrawerRequest::SaveDetail {
                id: plugin_id.clone(),
                host: PluginHost::Gateway,
                module,
                granted_hosts: Some(hosts),
                settings,
            }),
            reply,
        });
        let tx_reload = self.tx.clone();
        self._save_task = Some(cx.spawn_in(window, async move |this, cx| {
            if let Ok(res) = rx.await {
                let _ = this.update_in(cx, |view, _, cx| {
                    view.saving = false;
                    match res {
                        Ok(_) => {
                            view.notice = Some("连接设置与允许访问域名已保存".into());
                            let _ = tx_reload.send(Command::LoadPluginUi(plugin_id));
                        }
                        Err(e) => view.error = Some(e),
                    }
                    cx.notify();
                });
            }
        }));
        cx.notify();
    }

    fn invoke_action(&mut self, action: &ActionSpec, cx: &mut Context<Self>) {
        let mut payload = Map::new();
        for field in &action.inputs {
            if let Some(inp) = self.action_inputs.get(&field.key) {
                let val = inp.read(cx).value().trim().to_string();
                if field.required && val.is_empty() {
                    self.error = Some(format!("请先填写「{}」", field.label));
                    cx.notify();
                    return;
                }
                payload.insert(field.key.clone(), json!(val));
            }
        }
        self.error = None;
        self.notice = Some(format!("已触发「{}」…", action.label));
        let _ = self.tx.send(Command::InvokePluginAction {
            plugin_id: self.snap.plugin_id.clone(),
            action_id: action.id.clone(),
            payload: Value::Object(payload),
        });
        self.pending_action = None;
        self.action_inputs.clear();
        cx.notify();
    }
}

impl Render for ProviderPluginTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_detail_loaded(window, cx);
        let p = self.palette;

        let mut col = scroll_column("provider-plugin-tab-scroll")
            .px(px(24.))
            .py(px(18.))
            .gap(px(18.));

        if let Some(err) = &self.error {
            col = col.child(sheet_error_box(err, cx));
        }
        if let Some(ok) = &self.notice {
            col = col.child(sheet_ok_box(ok, cx));
        }
        if let Some(ui_err) = &self.snap.ui_error {
            col = col.child(sheet_error_box(ui_err, cx));
        }

        // 1. Connection Diagnostics & Actions Card
        let status_view = self
            .snap
            .status_view
            .as_ref()
            .or_else(|| self.snap.describe.as_ref().and_then(|d| d.status.as_ref()));
        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = &self.snap.describe {
            all_actions.extend(desc.actions.clone());
            if let Some(schema) = &desc.config_schema {
                for a in &schema.actions {
                    if !all_actions.iter().any(|existing| existing.id == a.id) {
                        all_actions.push(a.clone());
                    }
                }
            }
        }

        let pid_probe = self.snap.plugin_id.clone();
        let mut action_btns = div().flex().items_center().flex_wrap().gap(px(8.)).child(
            Button::new("plugin-tab-probe-models")
                .label("同步并测试模型列表")
                .icon(IconName::RefreshCw)
                .outline()
                .compact()
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.notice = Some("已发起模型列表同步与连接检查…".into());
                    let _ = this.tx.send(Command::RefreshProviderModels {
                        plugin_id: Some(pid_probe.clone()),
                        provider_id: None,
                        sync_routes: true,
                    });
                    cx.notify();
                })),
        );

        for (a_idx, action) in all_actions.iter().enumerate() {
            let act_clone = action.clone();
            let lbl = if action.label.trim().is_empty() {
                action.id.clone()
            } else {
                action.label.clone()
            };
            action_btns = action_btns.child(
                Button::new(SharedString::from(format!("pt-act-{a_idx}")))
                    .label(lbl)
                    .when(action.style == ActionStyle::Primary, |b| b.primary())
                    .when(action.style == ActionStyle::Danger, |b| b.danger())
                    .when(
                        !matches!(action.style, ActionStyle::Primary | ActionStyle::Danger),
                        |b| b.outline(),
                    )
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if act_clone.confirm.is_some() || !act_clone.inputs.is_empty() {
                            this.action_inputs.clear();
                            for f in &act_clone.inputs {
                                let ph = f.placeholder.clone().unwrap_or_default();
                                let inp = cx.new(|cx| InputState::new(window, cx).placeholder(ph));
                                this.action_inputs.insert(f.key.clone(), inp);
                            }
                            this.pending_action = Some(act_clone.clone());
                            cx.notify();
                        } else {
                            this.invoke_action(&act_clone, cx);
                        }
                    })),
            );
        }

        let mut diag_card = tonal_section(&p).p(px(16.)).gap(px(12.));
        if let Some(shimmer) = mount_gated_shimmer(
            &p,
            "plugin-tab-status-shimmer",
            "正在读取组件诊断信息…",
            self.snap.ui_loading,
            status_view.is_none(),
        ) {
            diag_card = diag_card.child(shimmer);
        } else if let Some(sv) = status_view {
            let st = tone_to_status(sv.tone);
            if let Some(summary) = &sv.summary {
                diag_card =
                    diag_card.child(div().flex().items_center().gap(px(8.)).child(status_pill(
                        &p,
                        st,
                        summary.clone(),
                    )));
            }
            for item in &sv.items {
                let item_st = tone_to_status(item.tone);
                let val_el: AnyElement = if item.mono {
                    mono(p.text_primary, item.value.clone(), cx).into_any_element()
                } else {
                    text(type_scale::BODY, p.text_primary, item.value.clone())
                        .font_weight(weight(500))
                        .into_any_element()
                };
                diag_card = diag_card.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(12.))
                        .child(text(type_scale::SUB, p.text_secondary, item.label.clone()))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .when(item.tone != StatusTone::Neutral, |d| {
                                    d.child(dot(&p, item_st))
                                })
                                .child(val_el),
                        ),
                );
            }
            for notice in &sv.notices {
                diag_card = diag_card.child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(size::COMPACT_TRACK_RADIUS))
                        .bg(c(p.info_soft))
                        .child(text(type_scale::SUB, p.text_primary, notice.clone())),
                );
            }
        } else {
            diag_card = diag_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                format!("组件标识：{} · 运行于后台服务", self.snap.plugin_id),
            ));
        }
        diag_card = diag_card.child(action_btns);

        if let Some(pending) = self.pending_action.clone() {
            let act_run = pending.clone();
            let mut prompt_box = div()
                .p(px(14.))
                .rounded(px(size::CARD_RADIUS))
                .bg(c(p.surface_container_low))
                .border_1()
                .border_color(c(p.border_strong))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(
                    text(
                        type_scale::BODY,
                        p.text_primary,
                        pending
                            .confirm
                            .clone()
                            .unwrap_or_else(|| format!("执行操作：{}", pending.label)),
                    )
                    .font_weight(weight(600)),
                );
            for f in &pending.inputs {
                if let Some(inp) = self.action_inputs.get(&f.key) {
                    prompt_box = prompt_box
                        .child(field_label(f.label.clone(), f.description.as_deref(), cx))
                        .child(Input::new(inp));
                }
            }
            prompt_box = prompt_box.child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("pt-act-cancel")
                            .label("取消")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.pending_action = None;
                                this.action_inputs.clear();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pt-act-confirm")
                            .label("确认执行")
                            .primary()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.invoke_action(&act_run, cx);
                            })),
                    ),
            );
            diag_card = diag_card.child(prompt_box);
        }

        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(section_heading(&p, IconName::Cpu, "连接状态与诊断", None))
                .child(diag_card),
        );

        // 2. Inline `zenpie-decl 1.1` ConfigSchema + Allowed Domains form
        col = col.child(
            div()
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(section_heading(
                    &p,
                    IconName::Settings2,
                    "连接参数与网络权限",
                    None,
                ))
                .child(self.render_schema_form_card(&p, cx)),
        );

        // 3. Custom Endpoints management table (when `supports_custom_instances`)
        if self.snap.supports_custom_instances {
            col = col.child(self.render_custom_instances_section(&p, cx));
        }

        // 4. Footer marketplace jump
        let shell_market = self.shell.clone();
        let shell_installed = self.shell.clone();
        col.child(
            div()
                .pt(px(4.))
                .flex()
                .items_center()
                .justify_between()
                .flex_wrap()
                .gap(px(8.))
                .child(
                    Button::new("pt-goto-provider-installed")
                        .label("在插件管理中查看组件详情")
                        .ghost()
                        .compact()
                        .on_click(move |_, _, cx| {
                            if let Some(shell) = shell_installed.upgrade() {
                                shell.update(cx, |this, cx| {
                                    this.open_plugins(
                                        PluginSection::Installed,
                                        PluginCategory::Provider,
                                        cx,
                                    );
                                });
                            }
                        }),
                )
                .child(
                    Button::new("pt-goto-provider-marketplace")
                        .label("去插件市场浏览更多模型供应商")
                        .outline()
                        .compact()
                        .on_click(move |_, _, cx| {
                            if let Some(shell) = shell_market.upgrade() {
                                shell.update(cx, |this, cx| {
                                    this.open_plugins(
                                        PluginSection::Marketplace,
                                        PluginCategory::Provider,
                                        cx,
                                    );
                                });
                            }
                        }),
                ),
        )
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
        brand_title: group.title.clone(),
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
        pending_delete_std: shell.models_ui.borrow().pending_delete_std_instance.clone(),
    }
}
