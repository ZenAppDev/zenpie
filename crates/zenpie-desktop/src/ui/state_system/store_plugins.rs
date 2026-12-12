//! 系统抽屉插件管理、Stage 0 权限审批、声明式 UI、中间件管线与协议转换的 `DesktopStore` 命令闭环。

use gpui_kit::Context;
use serde_json::Value;
use zenpie_api::{
    MiddlewareBinding, MiddlewareRuntimeStatus, ObserverBinding, ObserverRuntimeStatus,
    PipelineConfig, PluginUpdateStatus, ProtocolConfig, SourceInfo,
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
            self.dispatch_preview_install(id, source, host);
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

    /// 确认应用 Stage 0 权限 Diff 审批面板（默认首次安装后启用；Demo 立即落盘，Live 发送 `Command::ConfirmApply`）。
    pub fn apply_plugin_approval_flow(&mut self, cx: &mut Context<Self>) {
        self.apply_plugin_approval_with_enable_flow(true, cx);
    }

    /// 确认应用 Stage 0 权限 Diff 审批面板，显式指定首次安装后是否启用（`enable_after_install`）。
    pub fn apply_plugin_approval_with_enable_flow(
        &mut self,
        enable_after_install: bool,
        cx: &mut Context<Self>,
    ) {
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
                    enabled: enable_after_install,
                    active: enable_after_install,
                    state_label: if enable_after_install {
                        "运行中".into()
                    } else {
                        "未启用".into()
                    },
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
            let toast_msg = if dialog.from_version.is_none() && !enable_after_install {
                format!("已安装插件 {plugin_id} v{}（未启用）", dialog.to_version)
            } else {
                format!("已完成插件 {plugin_id} v{}", dialog.to_version)
            };
            self.emit_toast(toast_msg, StatusTone::Live, cx);
        } else {
            self.send_command(Command::ConfirmApply {
                dialog,
                confirmed_sha256,
                enable_after_install,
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
    ///
    /// 配置项是设置行，改动即生效，不弹成功提示。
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

    /// 打开插件页「订阅源管理」右侧抽屉（Live 发送 `Command::LoadPluginSources`）。
    pub fn open_plugin_sources_drawer(&mut self, cx: &mut Context<Self>) {
        self.model.open_plugin_sources_drawer();
        if !self.model.is_demo() {
            self.send_command(Command::LoadPluginSources);
        }
        cx.notify();
    }

    /// 打开插件页「官方目录」右侧抽屉。
    pub fn open_plugin_catalog_drawer(&mut self, cx: &mut Context<Self>) {
        self.model.open_plugin_catalog_drawer();
        if !self.model.is_demo() && self.model.remote_catalog.catalog.is_empty() {
            self.send_command(Command::SyncPlugins {
                force: false,
                mark_seen: true,
            });
        }
        cx.notify();
    }

    /// 跳转到插件页并打开目标插件详情（若未安装则打开官方目录抽屉便于直接安装）。
    pub fn open_plugin_in_plugins(&mut self, plugin_id: Option<&str>, cx: &mut Context<Self>) {
        self.set_active_tab(crate::ui::shell::NavTab::Plugins, cx);
        if let Some(pid) = plugin_id
            && self
                .model
                .local_plugins
                .installed
                .iter()
                .any(|p| p.id.eq_ignore_ascii_case(pid))
        {
            if self.model.plugins_drawer_id() != Some(pid) {
                self.model.click_plugin_row(pid);
            }
            if !self.model.is_demo() {
                self.send_command(Command::LoadPluginUi(pid.to_string()));
            }
            cx.notify();
        } else {
            self.open_plugin_catalog_drawer(cx);
        }
    }

    /// 添加自定义插件索引订阅源并触发目录同步。
    pub fn add_plugin_source_flow(
        &mut self,
        id: String,
        raw_repo: String,
        index_url: Option<String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let clean_id = id.trim().to_ascii_lowercase();
        if clean_id.is_empty()
            || !clean_id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        {
            return Err("订阅源标识仅支持小写字母、数字、连字符和下划线".into());
        }
        if matches!(clean_id.as_str(), "official" | "local" | "builtin") {
            return Err(format!("订阅源标识「{clean_id}」为系统保留名称"));
        }
        if self.model.plugin_sources.iter().any(|s| s.id == clean_id) {
            return Err(format!("订阅源「{clean_id}」已存在"));
        }
        let repository = normalize_plugin_repo_url(&raw_repo)?;
        let resolved_index = index_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|url| {
                if url.starts_with("https://") && !url.chars().any(char::is_whitespace) {
                    Ok(url.to_string())
                } else {
                    Err("自定义 registry.json 地址必须以 https:// 开头且不含空白字符".to_string())
                }
            })
            .transpose()?;

        if self.model.is_demo() {
            let demo_index = resolved_index.unwrap_or_else(|| {
                format!(
                    "{}/raw/main/registry.json",
                    repository.trim_end_matches('/')
                )
            });
            self.model.plugin_sources.push(SourceInfo {
                id: clean_id.clone(),
                name: clean_id.clone(),
                repository,
                index_url: demo_index,
                enabled: true,
            });
            self.emit_toast(format!("已添加插件订阅源 {clean_id}"), StatusTone::Live, cx);
        } else {
            self.send_command(Command::AddPluginSource {
                id: clean_id.clone(),
                repository,
                index_url: resolved_index,
            });
            self.emit_toast(
                format!("正在添加并同步订阅源 {clean_id}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    /// 移除非官方内置的插件索引订阅源（已安装插件不受影响）。
    pub fn remove_plugin_source_flow(
        &mut self,
        id: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let clean_id = id.trim().to_string();
        if clean_id == "official" {
            return Err("官方内置订阅源不可移除".into());
        }
        if self.model.is_demo() {
            let before = self.model.plugin_sources.len();
            self.model.plugin_sources.retain(|s| s.id != clean_id);
            if self.model.plugin_sources.len() == before {
                return Err(format!("未找到订阅源 {clean_id}"));
            }
            self.emit_toast(
                format!("已移除插件订阅源 {clean_id}"),
                StatusTone::Neutral,
                cx,
            );
        } else {
            self.send_command(Command::RemovePluginSource {
                id: clean_id.clone(),
            });
            self.emit_toast(
                format!("正在移除插件订阅源 {clean_id}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    /// 从 GitHub 单插件仓库暂存预览权限与校验值（Stage 0）。
    pub fn preview_install_repo_flow(
        &mut self,
        raw_repo: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let repository = normalize_plugin_repo_url(&raw_repo)?;
        if self.model.is_demo() {
            let slug = repository
                .trim_end_matches('/')
                .rsplit('/')
                .next()
                .unwrap_or("custom-plugin")
                .trim_end_matches(".git")
                .to_ascii_lowercase();
            let plugin_id = if slug.is_empty() {
                "custom-plugin".to_string()
            } else {
                slug
            };
            self.model.pending_approval = Some(ApprovalDialogModel {
                plugin_id,
                host: PluginHost::Gateway,
                repository,
                from_version: None,
                to_version: "0.1.0".into(),
                old_combined_sha256: None,
                new_combined_sha256: "8f4e2d1c0b9a7f6e5d4c3b2a19080706".into(),
                package_sha256: "1a2b3c4d5e6f708192a3b4c5d6e7f809".into(),
                kind: "wasm".into(),
                kind_escalated: false,
                high_risk_amber: true,
                no_new_permissions: false,
                permission_diffs: vec![PermissionDiffLine {
                    category: "单仓库直装",
                    value: "未经过官方索引收录，请核对仓库来源与 SHA-256 摘要".into(),
                }],
                primary_action: "确认并安装",
            });
        } else {
            self.send_command(Command::PreviewInstallPluginRepo { repository });
            self.emit_toast("正在拉取仓库清单与权限预览…", StatusTone::Neutral, cx);
        }
        cx.notify();
        Ok(())
    }

    /// 批量安全更新所有「无权限扩张且未升格原生架构」的已装插件。
    pub fn batch_safe_update_plugins_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let mut applied = 0usize;
            for row in &mut self.model.local_plugins.installed {
                if row.pinned {
                    continue;
                }
                if let Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) = &row.update {
                    row.version = latest.clone();
                    row.update = None;
                    row.can_rollback = true;
                    row.state_label = "运行中".into();
                    applied += 1;
                }
            }
            self.model.local_plugins.update_count = self
                .model
                .local_plugins
                .installed
                .iter()
                .filter(|p| matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. })))
                .count();
            if applied > 0 {
                self.emit_toast(
                    format!("已安全更新 {applied} 个无权限变更插件"),
                    StatusTone::Live,
                    cx,
                );
            } else {
                self.emit_toast("当前没有可用的安全插件更新", StatusTone::Neutral, cx);
            }
        } else {
            self.send_command(Command::BatchSafeUpdatePlugins);
            self.emit_toast("正在检查并执行安全更新…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }
}

fn normalize_plugin_repo_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_whitespace) {
        return Err("请输入合法的 GitHub 仓库地址（如 https://github.com/owner/repo）".into());
    }
    if let Some(rest) = trimmed.strip_prefix("https://") {
        let host = rest.split('/').next().unwrap_or("");
        if host.is_empty() || !host.contains('.') || !rest.contains('/') {
            return Err("仓库地址需包含完整域名与 owner/repo 路径".into());
        }
        return Ok(trimmed.trim_end_matches('/').to_string());
    }
    if let Some((owner, repo)) = trimmed.split_once('/')
        && !trimmed.contains("://")
        && !repo.contains('/')
        && !owner.is_empty()
        && !repo.is_empty()
    {
        return Ok(format!(
            "https://github.com/{}/{}",
            owner,
            repo.trim_end_matches(".git")
        ));
    }
    Err("仅支持 https:// 开头的仓库链接或 owner/repo 短格式".into())
}
