//! 系统抽屉插件管理、Stage 0 权限审批、声明式 UI、中间件管线与协议转换的 `DesktopStore` 命令闭环。

use gpui_kit::Context;
use serde_json::Value;
use zenpie_api::{
    MiddlewareBinding, MiddlewareRuntimeStatus, ObserverBinding, ObserverRuntimeStatus,
    PipelineConfig, PluginUpdateStatus, ProtocolConfig,
};

use crate::plugins::{
    ApprovalDialogModel, InstalledPluginRow, PermissionDiffLine, PluginDrawerRequest, PluginHost,
};
use crate::session::Command;
use crate::ui::components::StatusTone;
use crate::ui::state::{DesktopStore, StoreEvent};

impl DesktopStore {
    // ========================================================================
    // 4. 插件管理（SystemSection::Plugins）完整读写闭环
    // ========================================================================

    /// 切换插件启用/停用态并在 Demo 同步更新状态文案。
    pub fn set_plugin_enabled_flow(
        &mut self,
        id: String,
        host: PluginHost,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self
            .model
            .local_plugins
            .installed
            .iter_mut()
            .find(|p| p.id == id && p.host == host)
        {
            p.enabled = enabled;
            p.active = enabled;
            p.state_label = if enabled {
                "运行中".into()
            } else {
                "未启用".into()
            };
        }
        if !self.model.is_demo() {
            self.send_command(Command::SetPluginEnabled {
                id: id.clone(),
                host,
                enabled,
            });
        }
        let verb = if enabled {
            "已启用插件"
        } else {
            "已停用插件"
        };
        self.emit_toast(format!("{verb} {id}"), StatusTone::Neutral, cx);
        cx.notify();
    }

    /// 锁定或解除已装插件版本固定。
    pub fn set_plugin_pinned_flow(
        &mut self,
        id: String,
        host: PluginHost,
        pinned: bool,
        cx: &mut Context<Self>,
    ) {
        if let Some(p) = self
            .model
            .local_plugins
            .installed
            .iter_mut()
            .find(|p| p.id == id && p.host == host)
        {
            p.pinned = pinned;
        }
        if !self.model.is_demo() {
            self.send_command(Command::SetPluginPinned {
                id: id.clone(),
                host,
                pinned,
            });
        }
        let verb = if pinned {
            "已锁定版本"
        } else {
            "已解除版本锁定"
        };
        self.emit_toast(format!("{id} {verb}"), StatusTone::Neutral, cx);
        cx.notify();
    }

    /// 热重载插件实例。
    pub fn reload_plugin_flow(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if !self.model.is_demo() {
            self.send_command(Command::ReloadPlugin {
                id: id.clone(),
                host,
            });
        }
        self.emit_toast(format!("已重载插件 {id}"), StatusTone::Neutral, cx);
        cx.notify();
    }

    /// 回退插件至本地上一版本快照。
    pub fn rollback_plugin_flow(&mut self, id: String, host: PluginHost, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            if let Some(p) = self
                .model
                .local_plugins
                .installed
                .iter_mut()
                .find(|p| p.id == id && p.host == host)
            {
                p.can_rollback = false;
                p.state_label = "已回退".into();
            }
            self.emit_toast(
                format!("已回退插件 {id} 至上一版本"),
                StatusTone::Neutral,
                cx,
            );
        } else {
            self.send_command(Command::Rollback {
                id: id.clone(),
                host,
            });
            self.emit_toast(format!("正在回退插件 {id}…"), StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 确认信任处于待确认态（`PendingConfirmation`）的插件（发送 `Command::ConfirmPlugin`）。
    pub fn confirm_pending_plugin_flow(
        &mut self,
        id: String,
        host: PluginHost,
        expected_sha256: String,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            if let Some(p) = self
                .model
                .local_plugins
                .installed
                .iter_mut()
                .find(|p| p.id == id && p.host == host)
            {
                p.pending_reasons.clear();
                p.enabled = true;
                p.active = true;
                p.state_label = "运行中".into();
            }
            self.emit_toast(format!("已确认信任插件 {id}"), StatusTone::Live, cx);
        } else {
            self.send_command(Command::ConfirmPlugin {
                id: id.clone(),
                host,
                expected_sha256,
            });
            self.emit_toast(format!("正在确认信任插件 {id}…"), StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 切换独占能力槽位的激活插件（`router` / `protocol` / `mcp` / `skills`）。
    pub fn switch_exclusive_slot_flow(
        &mut self,
        id: String,
        slot: String,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) {
        if let Some(row) = self
            .model
            .local_plugins
            .exclusive_slots
            .iter_mut()
            .find(|s| s.slot == slot && s.host == host)
        {
            row.active_id = Some(id.clone());
        }
        if !self.model.is_demo() {
            self.send_command(Command::SwitchExclusive {
                id: id.clone(),
                slot: slot.clone(),
                host,
            });
        }
        self.emit_toast(
            format!("已将 {slot} 槽位切换为 {id}"),
            StatusTone::Neutral,
            cx,
        );
        cx.notify();
    }

    /// 预览安装远端目录插件并弹出 Stage 0 权限 Diff 审批面板。
    pub fn preview_plugin_install_flow(
        &mut self,
        id: String,
        source: Option<String>,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            let dialog = if let Some(sample) = self
                .model
                .demo_sample_approval
                .as_ref()
                .filter(|d| d.plugin_id == id)
            {
                sample.clone()
            } else if let Some(entry) = self
                .model
                .remote_catalog
                .catalog
                .iter()
                .find(|c| c.entry.id == id)
            {
                let slot_names: Vec<String> =
                    entry.entry.slots.iter().map(|s| s.slot.clone()).collect();
                let permission_diffs: Vec<PermissionDiffLine> = slot_names
                    .into_iter()
                    .map(|slot| PermissionDiffLine {
                        category: "接入能力",
                        value: slot,
                    })
                    .collect();
                ApprovalDialogModel {
                    plugin_id: entry.entry.id.clone(),
                    host: entry.host,
                    repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
                    from_version: None,
                    to_version: entry.entry.version.clone(),
                    old_combined_sha256: None,
                    new_combined_sha256: entry.entry.sha256.clone(),
                    package_sha256: entry.entry.sha256.clone(),
                    kind: entry.entry.kind.clone(),
                    kind_escalated: false,
                    high_risk_amber: !permission_diffs.is_empty(),
                    no_new_permissions: permission_diffs.is_empty(),
                    permission_diffs,
                    primary_action: "确认并安装",
                }
            } else {
                ApprovalDialogModel {
                    plugin_id: id.clone(),
                    host,
                    repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
                    from_version: None,
                    to_version: "1.0.0".into(),
                    old_combined_sha256: None,
                    new_combined_sha256: "e3b0c44298fc1c149afbf4c8996fb924".into(),
                    package_sha256: "e3b0c44298fc1c149afbf4c8996fb924".into(),
                    kind: "wasm".into(),
                    kind_escalated: false,
                    high_risk_amber: false,
                    no_new_permissions: true,
                    permission_diffs: Vec::new(),
                    primary_action: "确认并安装",
                }
            };
            self.model.pending_approval = Some(dialog);
        } else {
            self.send_command(Command::PreviewInstall { id, source, host });
        }
        cx.notify();
    }

    /// 预览升级已装插件并弹出 Stage 0 权限 Diff 审批面板。
    pub fn preview_plugin_update_flow(
        &mut self,
        id: String,
        host: PluginHost,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            let (from_ver, to_ver, kind) = self
                .model
                .local_plugins
                .installed
                .iter()
                .find(|p| p.id == id && p.host == host)
                .map(|p| {
                    let target = match &p.update {
                        Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) => latest.clone(),
                        _ => format!("{}.1", p.version),
                    };
                    (p.version.clone(), target, p.kind.clone())
                })
                .unwrap_or_else(|| ("1.0.0".into(), "1.1.0".into(), "wasm".into()));
            self.model.pending_approval = Some(ApprovalDialogModel {
                plugin_id: id,
                host,
                repository: "https://github.com/ZenAppDev/zenpie-plugins".into(),
                from_version: Some(from_ver),
                to_version: to_ver,
                old_combined_sha256: Some("111122223333444455556666".into()),
                new_combined_sha256: "999988887777666655554444".into(),
                package_sha256: "aaaa77776666555544443333".into(),
                kind,
                kind_escalated: false,
                high_risk_amber: false,
                no_new_permissions: true,
                permission_diffs: Vec::new(),
                primary_action: "确认并更新",
            });
        } else {
            self.send_command(Command::PreviewUpdate { id, host });
        }
        cx.notify();
    }

    /// 确认应用 Stage 0 权限 Diff 审批面板（Demo 立即落盘到已装清单，Live 发送 `Command::ConfirmApply`）。
    pub fn apply_plugin_approval_flow(&mut self, cx: &mut Context<Self>) {
        let Some(dialog) = self.model.pending_approval.take() else {
            return;
        };
        let confirmed_sha256 = dialog.new_combined_sha256.clone();
        let plugin_id = dialog.plugin_id.clone();

        if self.model.is_demo() {
            if let Some(existing) = self
                .model
                .local_plugins
                .installed
                .iter_mut()
                .find(|p| p.id == plugin_id && p.host == dialog.host)
            {
                existing.version = dialog.to_version.clone();
                existing.sha256 = Some(confirmed_sha256);
                existing.update = None;
                existing.can_rollback = true;
                existing.state_label = "运行中".into();
            } else {
                let (name, slots) = self
                    .model
                    .remote_catalog
                    .catalog
                    .iter()
                    .find(|c| c.entry.id == plugin_id)
                    .map(|c| {
                        (
                            c.entry.name.clone(),
                            c.entry.slots.iter().map(|s| s.slot.clone()).collect(),
                        )
                    })
                    .unwrap_or_else(|| (plugin_id.clone(), vec!["provider".into()]));
                self.model.local_plugins.installed.push(InstalledPluginRow {
                    id: plugin_id.clone(),
                    name,
                    version: dialog.to_version.clone(),
                    kind: dialog.kind.clone(),
                    slots,
                    host: dialog.host,
                    source: "official".into(),
                    enabled: true,
                    active: true,
                    state_label: "运行中".into(),
                    sha256: Some(confirmed_sha256),
                    update: None,
                    can_rollback: false,
                    pinned: false,
                    pending_reasons: Vec::new(),
                    capabilities: Value::Null,
                });
            }
            for item in &mut self.model.remote_catalog.catalog {
                if item.entry.id == plugin_id {
                    item.installed = true;
                    item.new_in_registry = false;
                }
            }
            self.model.remote_catalog.new_count = self
                .model
                .remote_catalog
                .catalog
                .iter()
                .filter(|c| c.new_in_registry)
                .count();
            self.model.local_plugins.update_count = self
                .model
                .local_plugins
                .installed
                .iter()
                .filter(|p| matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. })))
                .count();
            self.emit_toast(
                format!("已完成插件 {plugin_id} v{}", dialog.to_version),
                StatusTone::Live,
                cx,
            );
        } else {
            self.send_command(Command::ConfirmApply {
                dialog,
                confirmed_sha256,
            });
            self.emit_toast(
                format!("正在应用插件 {plugin_id}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
    }

    /// 打开指定插件的 `zenpie-decl 1.1` 声明式设置与状态面板。
    pub fn open_plugin_ui_panel(&mut self, plugin_id: String, cx: &mut Context<Self>) {
        self.model.set_selected_plugin_ui(Some(plugin_id.clone()));
        if !self.model.is_demo() {
            let entry = self
                .model
                .plugin_ui_cache
                .entry(plugin_id.clone())
                .or_default();
            entry.loading = true;
            self.send_command(Command::LoadPluginUi(plugin_id));
        }
        cx.notify();
    }

    /// 收起插件声明式设置与状态面板。
    pub fn close_plugin_ui_panel(&mut self, cx: &mut Context<Self>) {
        if self.model.selected_plugin_ui_id.is_some() {
            self.model.set_selected_plugin_ui(None);
            cx.notify();
        }
    }

    /// 保存 `zenpie-decl 1.1` 声明式插件配置字段（Live 通过 `Command::PluginAction(SaveDetail)` 持久化）。
    pub fn save_plugin_ui_settings(
        &mut self,
        plugin_id: String,
        host: PluginHost,
        module: String,
        settings: Value,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            if let Some(entry) = self.model.plugin_ui_cache.get_mut(&plugin_id)
                && let Some(describe) = entry.describe.as_mut()
                && let Some(schema) = describe.config_schema.as_mut()
                && let Some(obj) = settings.as_object()
            {
                for field in &mut schema.fields {
                    if let Some(val) = obj.get(&field.key) {
                        field.default = Some(val.clone());
                    }
                }
            }
            self.emit_toast(format!("已保存插件 {plugin_id} 设置"), StatusTone::Live, cx);
        } else {
            let (reply_tx, _reply_rx) = tokio::sync::oneshot::channel();
            self.send_command(Command::PluginAction {
                request: Box::new(PluginDrawerRequest::SaveDetail {
                    id: plugin_id.clone(),
                    host,
                    module,
                    granted_hosts: None,
                    settings,
                }),
                reply: reply_tx,
            });
            self.emit_toast(
                format!("正在保存插件 {plugin_id} 设置…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
    }

    /// 调用插件声明式动作（Live 发送 `Command::InvokePluginAction`，Demo 回写状态与提示）。
    pub fn invoke_plugin_ui_action(
        &mut self,
        plugin_id: String,
        action_id: String,
        payload: Value,
        cx: &mut Context<Self>,
    ) {
        if self.model.is_demo() {
            if let Some(entry) = self.model.plugin_ui_cache.get_mut(&plugin_id)
                && let Some(status) = entry.status_view.as_mut()
            {
                status.summary = Some(format!("已完成操作 {action_id}（校验通过）"));
            }
            self.emit_toast(
                format!("已执行插件 {plugin_id} 操作 {action_id}"),
                StatusTone::Live,
                cx,
            );
        } else {
            self.send_command(Command::InvokePluginAction {
                plugin_id: plugin_id.clone(),
                action_id: action_id.clone(),
                payload,
            });
            self.emit_toast(
                format!("正在执行插件 {plugin_id} 操作 {action_id}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
    }

    /// 保存中间件与观察者管线编排（更新启用态与执行顺序，发送 `Command::SavePipeline`）。
    pub fn save_pipeline_flow(&mut self, config: PipelineConfig, cx: &mut Context<Self>) {
        let mut status = self.model.effective_pipeline_status();
        let prev_mw = status.middlewares;
        status.middlewares = config
            .middlewares
            .iter()
            .map(|b| {
                if let Some(mut old) = prev_mw.iter().find(|m| m.plugin_id == b.plugin_id).cloned()
                {
                    old.enabled = b.enabled;
                    old.surfaces = b.surfaces.clone();
                    old.on_error = b.on_error;
                    old.timeout_ms = b.timeout_ms;
                    old
                } else {
                    MiddlewareRuntimeStatus {
                        plugin_id: b.plugin_id.clone(),
                        active: b.enabled,
                        enabled: b.enabled,
                        surfaces: b.surfaces.clone(),
                        on_error: b.on_error,
                        timeout_ms: b.timeout_ms,
                        ..MiddlewareRuntimeStatus::default()
                    }
                }
            })
            .collect();
        let prev_obs = status.observers;
        status.observers = config
            .observers
            .iter()
            .map(|b| {
                if let Some(mut old) = prev_obs
                    .iter()
                    .find(|o| o.plugin_id == b.plugin_id)
                    .cloned()
                {
                    old.enabled = b.enabled;
                    old.events = b.events.clone();
                    old.queue_capacity = b.queue_capacity;
                    old.flush_interval_secs = b.flush_interval_secs;
                    old.timeout_ms = b.timeout_ms;
                    old
                } else {
                    ObserverRuntimeStatus {
                        plugin_id: b.plugin_id.clone(),
                        active: b.enabled,
                        enabled: b.enabled,
                        events: b.events.clone(),
                        queue_capacity: b.queue_capacity,
                        flush_interval_secs: b.flush_interval_secs,
                        timeout_ms: b.timeout_ms,
                        ..ObserverRuntimeStatus::default()
                    }
                }
            })
            .collect();
        self.model.pipeline_status = Some(status);

        if !self.model.is_demo() {
            self.send_command(Command::SavePipeline(config));
        }
        self.emit_toast("已保存中间件管线配置", StatusTone::Neutral, cx);
        cx.notify();
    }

    /// 将当前管线状态转为可提交的 `PipelineConfig` 并应用变更闭包。
    pub fn mutate_pipeline_flow(
        &mut self,
        mutate: impl FnOnce(&mut PipelineConfig),
        cx: &mut Context<Self>,
    ) {
        let status = self.model.effective_pipeline_status();
        let mut config = PipelineConfig {
            middlewares: status
                .middlewares
                .into_iter()
                .map(|m| MiddlewareBinding {
                    plugin_id: m.plugin_id,
                    enabled: m.enabled,
                    surfaces: m.surfaces,
                    on_error: m.on_error,
                    timeout_ms: m.timeout_ms,
                })
                .collect(),
            observers: status
                .observers
                .into_iter()
                .map(|o| ObserverBinding {
                    plugin_id: o.plugin_id,
                    enabled: o.enabled,
                    events: o.events,
                    queue_capacity: o.queue_capacity,
                    flush_interval_secs: o.flush_interval_secs,
                    timeout_ms: o.timeout_ms,
                })
                .collect(),
        };
        mutate(&mut config);
        self.save_pipeline_flow(config, cx);
    }

    /// 立即刷盘指定观察者队列（Live 发送 `Command::FlushObserver`）。
    pub fn flush_observer_flow(&mut self, id: String, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let mut status = self.model.effective_pipeline_status();
            let now_ms = self.model.now_ms();
            if let Some(obs) = status.observers.iter_mut().find(|o| o.plugin_id == id) {
                obs.delivered_events = obs.delivered_events.saturating_add(obs.queued as u64);
                obs.queued = 0;
                obs.last_flushed_ms = Some(now_ms);
            }
            self.model.pipeline_status = Some(status);
            self.emit_toast(format!("已刷盘观察者 {id}"), StatusTone::Live, cx);
        } else {
            self.send_command(Command::FlushObserver { id: id.clone() });
            self.emit_toast(format!("正在刷盘观察者 {id}…"), StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 保存协议转换配置（Live 发送 `Command::SaveProtocol`，Demo 立即落盘）。
    pub fn save_protocol_flow(&mut self, config: ProtocolConfig, cx: &mut Context<Self>) {
        self.model.save_protocol(config.clone());
        if !self.model.is_demo() {
            self.send_command(Command::SaveProtocol(config));
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
    }
}
