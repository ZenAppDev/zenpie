use std::path::Path;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    ModelPolicyDto, NetworkConfigDto, NetworkTestRequest, NewKeyRequest, PluginState,
    RouterConfigDto, SearchConfigDto, SyncConfigDto, SyncGatewaySnapshot, SyncResolutionChoice,
    UpdateProviderModelsSelectionRequest, WebSearchPolicyDto,
};

use super::agent_autosync::AutoResyncScope;
use super::models::BUILTIN_MCP_HUB_ID;
use super::types::{Command, IssuedKeyBanner, Update};
use super::views::{
    build_plugin_action_call, fetch_plugin_ui, load_managed_nodes, load_merged_log_files,
    open_directory_in_explorer, push_agents_if_probed, push_global_rules, push_runtime_views,
};
use super::worker::{CommandOutcome, SessionState};

impl SessionState {
    pub(super) async fn cmd_sync_fetch(&self, tx: &UnboundedSender<Update>) {
        match self.admin.sync_fetch().await {
            Ok(st) => {
                let msg = format!(
                    "远端检查完成：待拉取 {} 项，待推送 {} 项，冲突 {} 项",
                    st.remote_ahead.len(),
                    st.local_ahead.len(),
                    st.conflicts.len()
                );
                let _ = tx.send(Update::Sync(st));
                let _ = tx.send(Update::Notice(msg));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_sync_pull(&mut self, apply: bool, tx: &UnboundedSender<Update>) {
        match self.admin.sync_pull(apply).await {
            Ok(res) => {
                let msg = if !res.conflicts.is_empty() {
                    format!(
                        "拉取已暂停：发现 {} 项同步冲突，请逐项选择保留版本",
                        res.conflicts.len()
                    )
                } else if res.applied {
                    format!("已应用 {} 项远端配置变更", res.applied_files.len())
                } else {
                    format!("预览：远端有 {} 项待拉取变更", res.remote_ahead.len())
                };
                let _ = tx.send(Update::Notice(msg));
                if res.applied {
                    match load_managed_nodes(self.data_dir.clone()).await {
                        Ok(nodes) => self.managed_nodes = nodes,
                        Err(e) => {
                            let _ =
                                tx.send(Update::Error(format!("重新加载远程节点列表失败：{e}")));
                        }
                    }
                    push_global_rules(&self.config_dir, tx);
                    push_agents_if_probed(
                        self.current_prefs.agents_probed,
                        &self.host,
                        &self.config_dir,
                        &self.data_dir,
                        tx,
                    );
                    if let Ok(s) = self.take_snapshot().await {
                        let _ = tx.send(s);
                    }
                }
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_sync_push(
        &self,
        message: Option<String>,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.sync_push(message.as_deref()).await {
            Ok(res) => {
                let msg = if !res.conflicts.is_empty() {
                    format!(
                        "推送已暂停：发现 {} 项同步冲突，请逐项选择保留版本",
                        res.conflicts.len()
                    )
                } else if res.pushed {
                    format!("已推送 {} 项本地配置变更", res.pushed_files.len())
                } else {
                    "本地与远端已同步，无需推送".into()
                };
                let _ = tx.send(Update::Notice(msg));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_sync_resolve(
        &self,
        path: String,
        choice: SyncResolutionChoice,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.sync_resolve(&path, choice).await {
            Ok(st) => {
                let _ = tx.send(Update::Sync(st));
                let _ = tx.send(Update::Notice(format!("已解决冲突：{path}")));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_sync_update_config(
        &self,
        cfg: SyncConfigDto,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_sync_config(&cfg).await {
            Ok(resp) => {
                if let Some(phrase) = resp.generated_sync_key {
                    let _ = tx.send(Update::GeneratedSyncKey(phrase));
                }
                let _ = tx.send(Update::Notice("跨设备同步配置已保存".into()));
                if let Ok(st) = self.admin.sync_status().await {
                    let _ = tx.send(Update::Sync(st));
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_sync_export_snapshot(
        &self,
        include_secrets: bool,
        tx: &UnboundedSender<Update>,
    ) {
        let out = self
            .admin
            .sync_export(include_secrets)
            .await
            .map_err(|e| e.to_string())
            .and_then(|snap| serde_json::to_string_pretty(&snap).map_err(|e| e.to_string()));
        let _ = tx.send(Update::SyncSnapshotExported(out));
    }

    pub(super) async fn cmd_sync_import_snapshot(
        &mut self,
        json: String,
        tx: &UnboundedSender<Update>,
    ) {
        let parsed = serde_json::from_str::<SyncGatewaySnapshot>(&json)
            .map_err(|e| format!("快照 JSON 格式无效：{e}"));
        let out = match parsed {
            Ok(snap) => match self.admin.sync_import(&snap).await {
                Ok(res) => {
                    let msg = format!(
                        "已导入 {} 个配置项（重新加密 {} 条凭据）",
                        res.applied_files.len(),
                        res.imported_secrets
                    );
                    match load_managed_nodes(self.data_dir.clone()).await {
                        Ok(nodes) => self.managed_nodes = nodes,
                        Err(e) => {
                            let _ =
                                tx.send(Update::Error(format!("重新加载远程节点列表失败：{e}")));
                        }
                    }
                    push_global_rules(&self.config_dir, tx);
                    push_agents_if_probed(
                        self.current_prefs.agents_probed,
                        &self.host,
                        &self.config_dir,
                        &self.data_dir,
                        tx,
                    );
                    if let Ok(s) = self.take_snapshot().await {
                        let _ = tx.send(s);
                    }
                    push_runtime_views(&self.admin, &self.host, tx).await;
                    Ok(msg)
                }
                Err(e) => Err(e.to_string()),
            },
            Err(e) => Err(e),
        };
        let _ = tx.send(Update::SyncSnapshotImported(out));
    }

    pub(super) async fn cmd_set_mcp_enabled(&self, enabled: bool, tx: &UnboundedSender<Update>) {
        let mut first_err: Option<String> = None;
        match self.admin.plugins().await {
            Ok(gw_plugins) => {
                let mcp_plugins: Vec<_> = gw_plugins
                    .into_iter()
                    .filter(|p| p.slots.iter().any(|s| s.slot == "mcp"))
                    .collect();
                if enabled {
                    let target = mcp_plugins
                        .iter()
                        .find(|p| p.id == BUILTIN_MCP_HUB_ID)
                        .or_else(|| mcp_plugins.first());
                    if let Some(p) = target {
                        if let Err(e) = self.admin.enable(&p.id).await {
                            first_err = Some(e.to_string());
                        }
                    } else {
                        first_err =
                            Some("尚未安装 MCP 核心插件（可在「插件」页安装 mcp-hub）".into());
                    }
                } else {
                    for p in mcp_plugins {
                        let is_active = p.enabled || matches!(p.state, PluginState::Active { .. });
                        if is_active && let Err(e) = self.admin.disable(&p.id).await {
                            first_err = Some(e.to_string());
                            break;
                        }
                    }
                }
            }
            Err(e) => first_err = Some(e.to_string()),
        }
        match first_err {
            None => {
                if let Ok(s) = self.take_snapshot().await {
                    let _ = tx.send(s);
                }
                push_runtime_views(&self.admin, &self.host, tx).await;
                let _ = tx.send(Update::Notice(if enabled {
                    "已启用 MCP 核心插件".into()
                } else {
                    "已停用 MCP 核心插件".into()
                }));
            }
            Some(e) => {
                let _ = tx.send(Update::Error(format!("更新 MCP 开关失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_set_skills_enabled(&self, enabled: bool, tx: &UnboundedSender<Update>) {
        let res: Result<(), String> = if !enabled {
            if let Some(ext_id) = self.host.active_skills_plugin() {
                self.host
                    .set_enabled(&ext_id, false)
                    .await
                    .map_err(|e| e.to_string())
            } else {
                Ok(())
            }
        } else {
            let local_plugins = self.host.plugins();
            let target = local_plugins
                .iter()
                .find(|p| p.id == "skills-hub")
                .or_else(|| {
                    local_plugins
                        .iter()
                        .find(|p| p.slots.iter().any(|s| s == "skills"))
                });
            if let Some(p) = target {
                self.host
                    .set_enabled(&p.id, true)
                    .await
                    .map_err(|e| e.to_string())
            } else {
                Err("尚未安装 Skills 核心插件（可在「插件」页安装 skills-hub）".into())
            }
        };
        match res {
            Ok(()) => {
                let _ = self.host.refresh().await;
                if let Ok(s) = self.take_snapshot().await {
                    let _ = tx.send(s);
                }
                push_runtime_views(&self.admin, &self.host, tx).await;
                let _ = tx.send(Update::Notice(if enabled {
                    "已启用 Skills 核心插件".into()
                } else {
                    "已停用 Skills 核心插件".into()
                }));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("更新 Skills 开关失败：{e}")));
            }
        }
    }

    /// 联网搜索源写进独立的 `tools-web-search` 插件设置顶层 `sources`（上游 0.0.3 起不再放在 `mcp-hub`）。
    pub(super) async fn cmd_save_mcp_search(
        &self,
        cfg: SearchConfigDto,
        tx: &UnboundedSender<Update>,
    ) {
        let plugin_id = crate::matrix::WEB_SEARCH_PLUGIN_ID;
        let active = self.admin.plugins().await.ok().is_some_and(|list| {
            list.iter()
                .any(|p| p.id == plugin_id && matches!(p.state, PluginState::Active { .. }))
        });
        if !active {
            let _ = tx.send(Update::Error(
                "联网搜索插件未启用，请先在「插件」页安装并启用后再配置搜索源".into(),
            ));
            return;
        }
        let custom_hosts = crate::hub::custom_search_dto_hosts(&cfg);
        match crate::hub::ensure_hosts_granted(&self.admin, plugin_id, &custom_hosts).await {
            Ok(()) => {
                let mut next = self
                    .admin
                    .settings(plugin_id, "default")
                    .await
                    .unwrap_or_else(|_| serde_json::json!({}));
                if !next.is_object() {
                    next = serde_json::json!({});
                }
                if let Ok(sources) = serde_json::to_value(&cfg.sources) {
                    next["sources"] = sources;
                }
                if let Some(obj) = next.as_object_mut() {
                    obj.remove("search");
                }
                match self.admin.put_settings(plugin_id, "default", &next).await {
                    Ok(_) => {
                        let _ = tx.send(Update::McpSearch(cfg));
                        push_runtime_views(&self.admin, &self.host, tx).await;
                        let _ = tx.send(Update::Notice("联网搜索源配置已保存".into()));
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(format!("保存联网搜索源失败：{e}")));
                    }
                }
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    pub(super) async fn cmd_save_web_search_policy(
        &self,
        policy: WebSearchPolicyDto,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_web_search_policy(&policy).await {
            Ok(saved) => {
                let _ = tx.send(Update::WebSearchPolicy(saved));
                push_runtime_views(&self.admin, &self.host, tx).await;
                let _ = tx.send(Update::Notice("联网搜索策略已保存".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("保存联网搜索策略失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_save_router_config(
        &self,
        cfg: RouterConfigDto,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_router_config(&cfg).await {
            Ok(_) => {
                push_runtime_views(&self.admin, &self.host, tx).await;
                self.trigger_auto_resync(AutoResyncScope::models(), None, tx);
                let _ = tx.send(Update::Notice("模型路由与默认模型配置已保存".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("保存模型路由配置失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_update_provider_models_selection(
        &self,
        req: UpdateProviderModelsSelectionRequest,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_provider_models_selection(&req).await {
            Ok(resp) => {
                let _ = tx.send(Update::ProviderModels(resp));
                push_runtime_views(&self.admin, &self.host, tx).await;
                self.trigger_auto_resync(AutoResyncScope::models(), None, tx);
                let _ = tx.send(Update::Notice("已更新模型开关".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("更新模型开关失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_save_model_policy(
        &self,
        policy: ModelPolicyDto,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_model_policy(&policy).await {
            Ok(saved) => {
                let _ = tx.send(Update::ModelPolicy(saved));
                if let Ok(s) = self.take_snapshot().await {
                    let _ = tx.send(s);
                }
                push_runtime_views(&self.admin, &self.host, tx).await;
                self.trigger_auto_resync(AutoResyncScope::models(), None, tx);
                let _ = tx.send(Update::Notice("已保存模型与上下文策略".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("保存模型与上下文策略失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_load_network_config(&self, tx: &UnboundedSender<Update>) {
        match self.admin.network_config().await {
            Ok(cfg) => {
                let _ = tx.send(Update::NetworkConfig(cfg));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("读取网络与代理配置失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_save_network_config(
        &mut self,
        cfg: NetworkConfigDto,
        tx: &UnboundedSender<Update>,
    ) {
        match self.admin.put_network_config(&cfg).await {
            Ok(saved) => {
                if let Some(u) = &mut self.updater
                    && let Err(err) = u.refresh_http_client()
                {
                    tracing::warn!("刷新桌面端更新器 HTTP 代理客户端失败：{err}");
                }
                let _ = tx.send(Update::NetworkConfig(saved));
                let _ = tx.send(Update::Notice("已保存网络与代理配置并立即生效".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("保存网络与代理配置失败：{e}")));
            }
        }
    }

    pub(super) fn cmd_test_network_proxy(
        &self,
        config: Option<NetworkConfigDto>,
        test_url: Option<String>,
        tx: &UnboundedSender<Update>,
    ) {
        let _ = tx.send(Update::NetworkTesting(true));
        let t_admin = self.admin.clone();
        let t_tx = tx.clone();
        tokio::spawn(async move {
            let req = NetworkTestRequest { config, test_url };
            match t_admin.test_network_proxy(&req).await {
                Ok(res) => {
                    let msg = format!(
                        "代理连接正常（HTTP {}，{}ms，{}）",
                        res.status, res.latency_ms, res.source
                    );
                    let _ = t_tx.send(Update::NetworkTestResult(Ok(res)));
                    let _ = t_tx.send(Update::Notice(msg));
                }
                Err(e) => {
                    let msg = e.to_string();
                    let _ = t_tx.send(Update::NetworkTestResult(Err(msg.clone())));
                    let _ = t_tx.send(Update::Error(format!("代理连接失败：{msg}")));
                }
            }
            let _ = t_tx.send(Update::NetworkTesting(false));
        });
    }

    pub(super) fn cmd_load_log_files(&self, tx: &UnboundedSender<Update>) {
        let l_admin = self.admin.clone();
        let l_dir = self.dirs.logs.clone();
        let l_tx = tx.clone();
        tokio::spawn(async move {
            let files = load_merged_log_files(&l_admin, &l_dir).await;
            let _ = l_tx.send(Update::LogFiles(files));
        });
    }

    pub(super) fn cmd_load_log_tail(
        &self,
        file: String,
        lines: usize,
        tx: &UnboundedSender<Update>,
    ) {
        let _ = tx.send(Update::LogTailLoading(true));
        let l_admin = self.admin.clone();
        let l_dir = self.dirs.logs.clone();
        let l_tx = tx.clone();
        tokio::spawn(async move {
            let max_lines = if lines == 0 { 200 } else { lines.min(5000) };
            let content_res = match l_admin.log_tail(&file, max_lines).await {
                Ok(resp) => Ok(resp.content),
                Err(gw_err) => {
                    let dir = l_dir.clone();
                    let fname = file.clone();
                    tokio::task::spawn_blocking(move || {
                        zenpie_x::logging::read_log_tail(&dir, Path::new(&fname), max_lines)
                    })
                    .await
                    .map_err(|e| e.to_string())
                    .and_then(|r| r.map_err(|_| gw_err.to_string()))
                }
            };
            match content_res {
                Ok(content) => {
                    let _ = l_tx.send(Update::LogTail { file, content });
                }
                Err(e) => {
                    let _ = l_tx.send(Update::Error(format!("读取日志文件「{file}」失败：{e}")));
                }
            }
            let _ = l_tx.send(Update::LogTailLoading(false));
        });
    }

    pub(super) fn cmd_open_logs_dir(&self, tx: &UnboundedSender<Update>) {
        match open_directory_in_explorer(&self.dirs.logs) {
            Ok(()) => {
                let _ = tx.send(Update::Notice(format!(
                    "已打开日志目录：{}",
                    self.dirs.logs.display()
                )));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e));
            }
        }
    }

    pub(super) fn cmd_load_plugin_ui(&self, plugin_id: String, tx: &UnboundedSender<Update>) {
        let _ = tx.send(Update::PluginUiLoading {
            plugin_id: plugin_id.clone(),
            loading: true,
        });
        let p_admin = self.admin.clone();
        let p_host = self.host.clone();
        let p_tx = tx.clone();
        tokio::spawn(async move {
            let (describe, status_view, error) =
                fetch_plugin_ui(&p_admin, &p_host, &plugin_id).await;
            let _ = p_tx.send(Update::PluginUiLoaded {
                plugin_id: plugin_id.clone(),
                describe,
                status_view,
                error,
            });
            let _ = p_tx.send(Update::PluginUiLoading {
                plugin_id,
                loading: false,
            });
        });
    }

    pub(super) fn cmd_invoke_plugin_action(
        &self,
        plugin_id: String,
        action_id: String,
        payload: serde_json::Value,
        tx: &UnboundedSender<Update>,
    ) {
        let p_admin = self.admin.clone();
        let p_host = self.host.clone();
        let p_tx = tx.clone();
        tokio::spawn(async move {
            let call = build_plugin_action_call(&action_id, payload);
            let is_local = p_host.plugins().iter().any(|p| p.id == plugin_id);
            let invoke_res: Result<serde_json::Value, String> = if is_local {
                match p_host
                    .ui_call(
                        &plugin_id,
                        "invoke-action",
                        serde_json::json!({ "module": "default", "call": call }),
                    )
                    .await
                {
                    Ok(v) => Ok(v),
                    Err(local_err) => p_admin
                        .plugin_ui_invoke_action(&plugin_id, "default", &call)
                        .await
                        .map_err(|_| local_err.to_string()),
                }
            } else {
                match p_admin
                    .plugin_ui_invoke_action(&plugin_id, "default", &call)
                    .await
                {
                    Ok(v) => Ok(v),
                    Err(gw_err) => p_host
                        .ui_call(
                            &plugin_id,
                            "invoke-action",
                            serde_json::json!({
                                "module": "default",
                                "call": call,
                            }),
                        )
                        .await
                        .map_err(|_| gw_err.to_string()),
                }
            };
            match invoke_res {
                Ok(res) => {
                    let failed = res.get("ok").and_then(serde_json::Value::as_bool) == Some(false);
                    let msg = res
                        .get("message")
                        .and_then(serde_json::Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(ToString::to_string)
                        .unwrap_or_else(|| {
                            if failed {
                                format!(
                                    "执行插件 {plugin_id} 操作 {action_id} 失败（插件未返回原因）"
                                )
                            } else {
                                format!("已执行插件 {plugin_id} 操作 {action_id}")
                            }
                        });
                    let (describe, status_view, error) =
                        fetch_plugin_ui(&p_admin, &p_host, &plugin_id).await;
                    let _ = p_tx.send(Update::PluginUiLoaded {
                        plugin_id: plugin_id.clone(),
                        describe,
                        status_view,
                        error,
                    });
                    push_runtime_views(&p_admin, &p_host, &p_tx).await;
                    if failed {
                        let _ = p_tx.send(Update::Error(msg));
                    } else {
                        let _ = p_tx.send(Update::Notice(msg));
                    }
                }
                Err(e) => {
                    let _ = p_tx.send(Update::Error(format!(
                        "执行插件 {plugin_id} 操作 {action_id} 失败：{e}"
                    )));
                }
            }
        });
    }

    pub(super) async fn cmd_recreate_windows_shortcuts(&self, tx: &UnboundedSender<Update>) {
        let s_dirs = self.dirs.clone();
        let res = tokio::task::spawn_blocking(move || {
            crate::win_install::ensure_windows_shortcuts(&s_dirs)
        })
        .await
        .map_err(|e| e.to_string())
        .and_then(|r| r);
        match res {
            Ok(_report) => {
                #[cfg(windows)]
                {
                    let info = crate::win_install::windows_install_info(&self.dirs);
                    let _ = tx.send(Update::InstallInfo(info));
                }
                let _ = tx.send(Update::Notice("已重新创建桌面与开始菜单快捷方式".into()));
            }
            Err(e) => {
                let _ = tx.send(Update::Error(format!("重新创建快捷方式失败：{e}")));
            }
        }
    }

    pub(super) async fn cmd_create_api_key(
        &self,
        req: NewKeyRequest,
        tx: &UnboundedSender<Update>,
    ) {
        let label = req.label.clone();
        match self.admin.add_api_key(&req).await {
            Ok(resp) => {
                let _ = tx.send(Update::IssuedKey(IssuedKeyBanner {
                    kind: "api_key".into(),
                    id: resp.id,
                    label,
                    secret: resp.secret,
                }));
                let _ = tx.send(Update::Notice("已创建新密钥，请及时保存明文".into()));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_remove_api_key(&self, id: String, tx: &UnboundedSender<Update>) {
        match self.admin.remove_api_key(&id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!("已吊销密钥 {id}")));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_create_admin_key(&self, label: String, tx: &UnboundedSender<Update>) {
        match self.admin.add_admin_key(&label).await {
            Ok(resp) => {
                let _ = tx.send(Update::IssuedKey(IssuedKeyBanner {
                    kind: "admin_key".into(),
                    id: resp.id,
                    label,
                    secret: resp.secret,
                }));
                let _ = tx.send(Update::Notice("已创建新管理密钥，请及时保存明文".into()));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_remove_admin_key(&self, id: String, tx: &UnboundedSender<Update>) {
        match self.admin.remove_admin_key(&id).await {
            Ok(_) => {
                let _ = tx.send(Update::Notice(format!("已吊销管理密钥 {id}")));
                push_runtime_views(&self.admin, &self.host, tx).await;
            }
            Err(e) => {
                let _ = tx.send(Update::Error(e.to_string()));
            }
        }
    }

    pub(super) async fn cmd_zone_profile(&self, cmd: Command, tx: &UnboundedSender<Update>) {
        match cmd {
            Command::AddZoneProfile(profile) => match self.admin.add_zone_profile(&profile).await {
                Ok(saved) => {
                    let _ = tx.send(Update::Notice(format!("已新增访问策略 {}", saved.id)));
                    push_runtime_views(&self.admin, &self.host, tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            },
            Command::UpdateZoneProfile(profile) => {
                match self.admin.update_zone_profile(&profile).await {
                    Ok(saved) => {
                        let _ = tx.send(Update::Notice(format!("已更新访问策略 {}", saved.id)));
                        push_runtime_views(&self.admin, &self.host, tx).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Update::Error(e.to_string()));
                    }
                }
            }
            Command::RemoveZoneProfile { id } => match self.admin.remove_zone_profile(&id).await {
                Ok(_) => {
                    let _ = tx.send(Update::Notice(format!("已移除访问策略 {id}")));
                    push_runtime_views(&self.admin, &self.host, tx).await;
                }
                Err(e) => {
                    let _ = tx.send(Update::Error(e.to_string()));
                }
            },
            _ => {}
        }
    }

    pub(super) fn cmd_close_for_tray(&mut self) -> CommandOutcome {
        self.closing_for_tray = true;
        if let Some(u) = &mut self.updater {
            u.cancel_armed_background();
        }
        CommandOutcome::Break
    }
}
