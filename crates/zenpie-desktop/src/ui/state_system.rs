//! 系统抽屉视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责全部 6 个低频系统分区的完整读写闭环（同时支持 Live 实时双宿主与 Demo 离线模式）：
//! - 远程节点：节点增删改与连通探测、本地推理/管理密钥签发、一次性明文横幅关闭、安全域策略增删改；
//! - 网络代理：模式/自定义代理/绕过规则保存、自定义目标 URL 连通性探测；
//! - 跨设备同步：Git 远端配置更新、检查/拉取/推送、逐文件冲突裁决、JSON 快照导出与校验导入；
//! - 插件管理：已装插件启停/锁定版本/重载/回退/信任确认、独占槽位切换、索引搜索刷新、
//!   Stage 0 权限 Diff 审批、`zenpie-decl 1.1` 声明式设置与状态、中间件管线与协议转换控制；
//! - 应用更新：更新偏好开关、OTA 状态流转、开机自启、存储占用统计与清理缓存、Windows 快捷方式修复；
//! - 运行日志：持久化日志切换、级别与关键词过滤、一键生成排障摘要。

use gpui_kit::Context;
use serde_json::Value;
use zenpie_api::{
    AddPeerRequest, KeySummary, MiddlewareBinding, MiddlewareErrorPolicy, MiddlewareRuntimeStatus,
    NetworkConfigDto, NetworkTestResultDto, NetworkZone, NewKeyRequest, ObserverBinding,
    ObserverCircuitState, ObserverRuntimeStatus, PeerHealth, PeerInfo, PipelineConfig,
    PipelineStatus, PipelineSurface, PluginUpdateStatus, ProtocolConfig, SyncConfigDto,
    SyncResolutionChoice, UpdatePeerRequest, ZoneProfile,
};
use zenpie_x::ota::{PreparedUpdate, ReleaseOffer, UpdateState};

use crate::plugins::{
    ApprovalDialogModel, InstalledPluginRow, PermissionDiffLine, PluginDrawerRequest, PluginHost,
};
use crate::session::{Command, IssuedKeyBanner, OtaSnapshot};
use crate::ui::components::{StatusTone, format_storage_bytes};
use crate::ui::state::{DesktopModel, DesktopStore, StoreEvent};
use crate::updater::UpdatePreferences;

/// 过滤后的一条日志展示行（附带识别出的日志级别以便按状态色渲染）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FilteredLogLine {
    /// 原始日志文本行。
    pub text: String,
    /// 识别出的规范化级别（`"INFO"` / `"WARN"` / `"ERROR"` / `""`）。
    pub level: &'static str,
}

/// 识别日志行的规范化级别，仅对 `WARN` / `ERROR` 施加语义状态色。
pub fn detect_log_level(line: &str) -> &'static str {
    let upper = line.to_ascii_uppercase();
    if upper.contains(" ERROR ")
        || upper.contains("[ERROR]")
        || upper.starts_with("ERROR ")
        || upper.contains("FATAL")
    {
        "ERROR"
    } else if upper.contains(" WARN ")
        || upper.contains("[WARN]")
        || upper.starts_with("WARN ")
        || upper.contains("WARNING")
    {
        "WARN"
    } else if upper.contains(" INFO ") || upper.contains("[INFO]") || upper.starts_with("INFO ") {
        "INFO"
    } else {
        ""
    }
}

/// 将任意名称规范化为小写 slug（用于新增远程节点或安全域策略缺省 ID）。
pub fn slugify_identifier(raw: &str, fallback_prefix: &str, seq: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in raw.trim().chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if (lower == '-' || lower == '_' || lower.is_whitespace())
            && !out.is_empty()
            && !prev_dash
        {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        format!("{fallback_prefix}-{seq}")
    } else {
        trimmed
    }
}

impl DesktopModel {
    // ---------------------------------------------------------------- 日志过滤与排障摘要

    /// 设置日志级别筛选（`None` 表示全部；支持 `"INFO"` / `"WARN"` / `"ERROR"`）。
    pub fn set_log_level_filter(&mut self, level: Option<String>) {
        self.selected_log_level = level
            .map(|s| s.trim().to_ascii_uppercase())
            .filter(|s| !s.is_empty() && s != "ALL");
    }

    /// 设置日志关键词搜索文本。
    pub fn set_log_search_query(&mut self, query: String) {
        self.log_search_query = query;
    }

    /// 返回当前生效日志源（持久化文件尾部或实时网关日志）经级别与关键词过滤后的行列表及总行数。
    pub fn filtered_log_lines(&self) -> (Vec<FilteredLogLine>, usize) {
        let raw_lines: Vec<String> = if let Some((_, content)) = &self.log_tail {
            content.lines().map(ToString::to_string).collect()
        } else {
            self.logs
                .iter()
                .map(|entry| {
                    format!(
                        "[{}] {} {}: {}",
                        entry.level.to_uppercase(),
                        entry.plugin,
                        entry.target,
                        entry.message
                    )
                })
                .collect()
        };

        let total = raw_lines.len();
        let level_filter = self.selected_log_level.as_deref();
        let query = self.log_search_query.trim().to_ascii_lowercase();

        let filtered = raw_lines
            .into_iter()
            .filter_map(|text| {
                let level = detect_log_level(&text);
                if let Some(expected) = level_filter
                    && level != expected
                {
                    return None;
                }
                if !query.is_empty() && !text.to_ascii_lowercase().contains(&query) {
                    return None;
                }
                Some(FilteredLogLine { text, level })
            })
            .collect();

        (filtered, total)
    }

    /// 生成脱敏后的文本排障摘要（供“复制排障摘要”直接写入剪贴板，不含任何明文密钥）。
    pub fn build_diagnostic_summary(&self) -> String {
        let mut lines = Vec::new();
        let version = self
            .gateway_status
            .as_ref()
            .map(|s| s.version.as_str())
            .unwrap_or(env!("CARGO_PKG_VERSION"));
        let addr = self
            .gateway_status
            .as_ref()
            .map(|s| s.inference_addr.as_str())
            .unwrap_or("127.0.0.1:3625");
        let (managed, total_agents) = self.managed_agent_count();

        lines.push(format!("ZenPie 排障摘要（v{version}）"));
        lines.push(format!("网关地址：{addr}"));
        lines.push(format!(
            "运行模式：{}",
            if self.is_demo() { "演示" } else { "实时" }
        ));
        lines.push(format!("接管 Agent：{managed} / {total_agents}"));
        lines.push(format!("密钥池数量：{}", self.keypools.len()));
        lines.push(format!("远程节点数：{}", self.peers.len()));
        lines.push(format!(
            "已装插件数：{}",
            self.local_plugins.installed.len()
        ));
        lines.push(format!("代理模式：{}", self.network_config.mode));
        if let Some(storage) = &self.storage {
            lines.push(format!(
                "存储占用：数据 {} / 缓存 {} / 日志 {}",
                format_storage_bytes(storage.source_bytes),
                format_storage_bytes(storage.cache_bytes),
                format_storage_bytes(storage.logs_bytes)
            ));
        }
        let (filtered, total) = self.filtered_log_lines();
        lines.push(format!(
            "日志样本（展示 {} / {} 行）：",
            filtered.len().min(10),
            total
        ));
        for entry in filtered.iter().rev().take(10).rev() {
            lines.push(format!("  {}", entry.text));
        }
        lines.join("\n")
    }

    // ---------------------------------------------------------------- 中间件与观察者有效快照

    /// 返回当前展示与编辑使用的中间件管线快照（若网关尚未推送，则从已安装中间件插件派生基线）。
    pub fn effective_pipeline_status(&self) -> PipelineStatus {
        if let Some(status) = &self.pipeline_status {
            return status.clone();
        }
        let middlewares = self
            .local_plugins
            .installed
            .iter()
            .filter(|p| p.slots.iter().any(|s| s == "middleware"))
            .map(|p| MiddlewareRuntimeStatus {
                plugin_id: p.id.clone(),
                active: p.active,
                enabled: p.enabled,
                surfaces: vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                on_error: MiddlewareErrorPolicy::FailOpen,
                timeout_ms: 2_000,
                requests_processed: 0,
                short_circuited: 0,
                error_count: 0,
                last_error: None,
            })
            .collect();
        let observers = self
            .local_plugins
            .installed
            .iter()
            .filter(|p| p.slots.iter().any(|s| s == "observer"))
            .map(|p| ObserverRuntimeStatus {
                plugin_id: p.id.clone(),
                active: p.active,
                enabled: p.enabled,
                events: vec!["request.completed".into(), "request.failed".into()],
                queue_capacity: 1_024,
                flush_interval_secs: 30,
                timeout_ms: 3_000,
                queued: 0,
                delivered_events: 0,
                dropped_events: 0,
                error_count: 0,
                circuit_state: ObserverCircuitState::Closed,
                circuit_open_drops: 0,
                last_error: None,
                last_flushed_ms: None,
            })
            .collect();
        PipelineStatus {
            middlewares,
            observers,
            live_body_handles: 0,
        }
    }

    /// 返回当前 OTA 偏好设置（未加载时回退默认值）。
    pub fn effective_update_prefs(&self) -> UpdatePreferences {
        self.ota
            .as_ref()
            .map(|o| o.prefs.clone())
            .unwrap_or_default()
    }

    /// 关闭已展示的一次性签发密钥横幅。
    pub fn dismiss_issued_key_banner(&mut self) {
        self.issued_key_banner = None;
    }

    /// 选中或关闭声明式插件设置面板。
    pub fn set_selected_plugin_ui(&mut self, plugin_id: Option<String>) {
        self.selected_plugin_ui_id = plugin_id;
    }

    /// 在演示模式下按文件名构造持久化日志样本。
    pub(super) fn demo_log_tail_for(&self, file: &str) -> String {
        let mut lines = Vec::new();
        if file.contains("desktop") {
            lines.push(
                "2026-12-09T10:12:01Z INFO zenpie_desktop::app 工作台初始化完成（GPUI）"
                    .to_string(),
            );
            lines.push(
                "2026-12-09T10:12:04Z INFO zenpie_desktop::session 已建立本机双宿主实时事件流"
                    .to_string(),
            );
            lines.push(
                "2026-12-09T10:14:22Z WARN zenpie_desktop::updater 开发环境跳过后台自动检查更新"
                    .to_string(),
            );
            lines.push("2026-12-09T10:16:08Z ERROR zenpie_desktop::peer 远程节点 hk-gpu 探测超时（5004ms）".to_string());
        } else {
            lines.push(
                "2026-12-09T10:10:00Z INFO zenpied::gateway 网关监听 127.0.0.1:3625 已就绪"
                    .to_string(),
            );
            for entry in &self.logs {
                lines.push(format!(
                    "2026-12-09T10:15:00Z {} {} {}: {}",
                    entry.level.to_ascii_uppercase(),
                    entry.plugin,
                    entry.target,
                    entry.message
                ));
            }
        }
        lines.join("\n")
    }
}

impl DesktopStore {
    // ========================================================================
    // 1. 远程节点（SystemSection::Federation）完整读写闭环
    // ========================================================================

    /// 添加远程节点（Live 发送 `Command::AddPeer`，Demo 立即写入并触发 1.4s 亮起）。
    pub fn add_peer_flow(
        &mut self,
        req: AddPeerRequest,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let name = req.name.trim().to_string();
        let url = req.inference_url.trim().to_string();
        if url.is_empty() {
            let err = "请输入远程节点推理地址".to_string();
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }
        let id = if req.id.trim().is_empty() {
            slugify_identifier(&name, "node", self.model.peers.len() + 1)
        } else {
            slugify_identifier(&req.id, "node", self.model.peers.len() + 1)
        };
        if self.model.peers.iter().any(|p| p.id == id) {
            let err = format!("远程节点标识 {id} 已存在");
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }

        let display_name = if name.is_empty() { id.clone() } else { name };
        let zone = req.zone.unwrap_or(NetworkZone::External);
        let mut normalized = req;
        normalized.id = id.clone();
        normalized.name = display_name.clone();
        normalized.inference_url = url.clone();
        normalized.zone = Some(zone);

        if self.model.is_demo() {
            self.model.peers.push(PeerInfo {
                id: id.clone(),
                name: display_name.clone(),
                zone,
                env: normalized.env.clone(),
                inference_url: url,
                admin_url: normalized.admin_url.clone(),
                enabled: normalized.enabled,
                health: PeerHealth::Online,
                latency_ms: Some(42),
                model_count: 2,
                mcp_tool_count: 1,
                ..PeerInfo::default()
            });
            self.model.mark_event_lit(format!("peer:{id}"));
            self.emit_toast(
                format!("已添加远程节点 {display_name}"),
                StatusTone::Live,
                cx,
            );
        } else {
            self.send_command(Command::AddPeer(normalized));
            self.emit_toast(
                format!("正在添加远程节点 {display_name}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    /// 编辑远程节点（Live 发送 `Command::UpdatePeer`，Demo 立即落盘）。
    pub fn update_peer_flow(
        &mut self,
        id: String,
        req: UpdatePeerRequest,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(ref url) = req.inference_url
            && url.trim().is_empty()
        {
            let err = "远程节点推理地址不能为空".to_string();
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }

        if self.model.is_demo() {
            let Some(peer) = self.model.peers.iter_mut().find(|p| p.id == id) else {
                let err = format!("未找到远程节点 {id}");
                self.emit_toast(err.clone(), StatusTone::Err, cx);
                cx.notify();
                return Err(err);
            };
            if let Some(name) = req.name.filter(|s| !s.trim().is_empty()) {
                peer.name = name.trim().to_string();
            }
            if let Some(zone) = req.zone {
                peer.zone = zone;
            }
            if let Some(env) = req.env {
                peer.env = if env.trim().is_empty() {
                    None
                } else {
                    Some(env.trim().to_string())
                };
            }
            if let Some(url) = req.inference_url {
                peer.inference_url = url.trim().to_string();
            }
            if let Some(admin_url) = req.admin_url {
                peer.admin_url = if admin_url.trim().is_empty() {
                    None
                } else {
                    Some(admin_url.trim().to_string())
                };
            }
            if let Some(enabled) = req.enabled {
                peer.enabled = enabled;
            }
            let name = peer.name.clone();
            self.model.mark_event_lit(format!("peer:{id}"));
            self.emit_toast(format!("已更新远程节点 {name}"), StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::UpdatePeer {
                id: id.clone(),
                req,
            });
            self.emit_toast(format!("正在更新远程节点 {id}…"), StatusTone::Neutral, cx);
        }
        cx.notify();
        Ok(())
    }

    /// 探测远程节点连通性（Live 发送 `Command::ProbePeer`，Demo 刷新延迟并触发 1.4s 亮起）。
    pub fn probe_peer_flow(&mut self, id: String, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            if let Some(peer) = self.model.peers.iter_mut().find(|p| p.id == id) {
                let next_latency = match peer.latency_ms {
                    Some(ms) if ms > 60 => 36,
                    Some(ms) => ms.saturating_add(4),
                    None => 34,
                };
                peer.health = PeerHealth::Online;
                peer.latency_ms = Some(next_latency);
                peer.last_error = None;
                let name = if peer.name.is_empty() {
                    peer.id.clone()
                } else {
                    peer.name.clone()
                };
                self.model.mark_event_lit(format!("peer:{id}"));
                self.emit_toast(
                    format!("远程节点 {name} 连通正常（{next_latency}ms）"),
                    StatusTone::Live,
                    cx,
                );
            }
        } else {
            self.send_command(Command::ProbePeer { id: id.clone() });
            self.emit_toast(format!("正在探测远程节点 {id}…"), StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 创建本机推理 API Key（Demo 立即签发并弹出一次性 `IssuedKeyBanner`，Live 发送 `Command::CreateApiKey`）。
    pub fn create_api_key_flow(
        &mut self,
        mut req: NewKeyRequest,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        req.label = req.label.trim().to_string();
        if req.label.is_empty() {
            let err = "请输入推理密钥备注名".to_string();
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }

        if self.model.is_demo() {
            let seq = self.model.api_keys.len() + 1;
            let id = format!("key_{}", slugify_identifier(&req.label, "api", seq));
            let secret = format!("zp_live_demo_{id}_{seq:04}a9f2");
            let summary = KeySummary {
                id: id.clone(),
                label: req.label.clone(),
                agent: req.agent.clone(),
                allowed_zones: req.allowed_zones.clone(),
                allowed_envs: req.allowed_envs.clone(),
                profile: req.profile.clone(),
                created_at: self.model.now_ms() / 1_000,
            };
            self.model.api_keys.push(summary);
            self.model.issued_key_banner = Some(IssuedKeyBanner {
                kind: "api_key".into(),
                id,
                label: req.label.clone(),
                secret,
            });
            self.emit_toast(
                format!("已创建推理密钥 {}", req.label),
                StatusTone::Live,
                cx,
            );
        } else {
            let label = req.label.clone();
            self.send_command(Command::CreateApiKey(req));
            self.emit_toast(
                format!("正在创建推理密钥 {label}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    /// 创建本机管理 Admin Key（Demo 立即签发并弹出一次性 `IssuedKeyBanner`，Live 发送 `Command::CreateAdminKey`）。
    pub fn create_admin_key_flow(
        &mut self,
        label: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let label = label.trim().to_string();
        if label.is_empty() {
            let err = "请输入管理密钥备注名".to_string();
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }

        if self.model.is_demo() {
            let seq = self.model.admin_keys.len() + 1;
            let id = format!("adm_{}", slugify_identifier(&label, "admin", seq));
            let secret = format!("zp_adm_demo_{id}_{seq:04}c7e1");
            self.model.admin_keys.push(KeySummary {
                id: id.clone(),
                label: label.clone(),
                agent: None,
                allowed_zones: Vec::new(),
                allowed_envs: Vec::new(),
                profile: None,
                created_at: self.model.now_ms() / 1_000,
            });
            self.model.issued_key_banner = Some(IssuedKeyBanner {
                kind: "admin_key".into(),
                id,
                label: label.clone(),
                secret,
            });
            self.emit_toast(format!("已创建管理密钥 {label}"), StatusTone::Live, cx);
        } else {
            self.send_command(Command::CreateAdminKey {
                label: label.clone(),
            });
            self.emit_toast(
                format!("正在创建管理密钥 {label}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    /// 关闭一次性签发密钥横幅（明文仅展示一次）。
    pub fn dismiss_issued_key_banner(&mut self, cx: &mut Context<Self>) {
        if self.model.issued_key_banner.is_some() {
            self.model.dismiss_issued_key_banner();
            cx.notify();
        }
    }

    /// 新增或更新安全域策略（`is_edit = false` 走 `AddZoneProfile`，`true` 走 `UpdateZoneProfile`）。
    pub fn save_zone_profile_flow(
        &mut self,
        is_edit: bool,
        mut profile: ZoneProfile,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        profile.label = profile.label.trim().to_string();
        if profile.label.is_empty() && profile.id.trim().is_empty() {
            let err = "请输入安全域策略名称".to_string();
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }
        if profile.id.trim().is_empty() {
            profile.id =
                slugify_identifier(&profile.label, "zone", self.model.zone_profiles.len() + 1);
        } else {
            profile.id =
                slugify_identifier(&profile.id, "zone", self.model.zone_profiles.len() + 1);
        }
        if profile.label.is_empty() {
            profile.label = profile.id.clone();
        }

        if self.model.is_demo() {
            if is_edit {
                if let Some(existing) = self
                    .model
                    .zone_profiles
                    .iter_mut()
                    .find(|z| z.id == profile.id)
                {
                    *existing = profile.clone();
                } else {
                    self.model.zone_profiles.push(profile.clone());
                }
                self.emit_toast(
                    format!("已更新安全域策略 {}", profile.label),
                    StatusTone::Neutral,
                    cx,
                );
            } else {
                if self.model.zone_profiles.iter().any(|z| z.id == profile.id) {
                    let err = format!("安全域策略 {} 已存在", profile.id);
                    self.emit_toast(err.clone(), StatusTone::Err, cx);
                    cx.notify();
                    return Err(err);
                }
                self.model.zone_profiles.push(profile.clone());
                self.emit_toast(
                    format!("已新增安全域策略 {}", profile.label),
                    StatusTone::Live,
                    cx,
                );
            }
        } else if is_edit {
            let label = profile.label.clone();
            self.send_command(Command::UpdateZoneProfile(profile));
            self.emit_toast(
                format!("正在更新安全域策略 {label}…"),
                StatusTone::Neutral,
                cx,
            );
        } else {
            let label = profile.label.clone();
            self.send_command(Command::AddZoneProfile(profile));
            self.emit_toast(
                format!("正在新增安全域策略 {label}…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
        Ok(())
    }

    // ========================================================================
    // 2. 网络代理（SystemSection::Network）完整读写闭环
    // ========================================================================

    /// 保存网络代理配置并在演示模式下同步计算生效代理摘要。
    pub fn save_network_config_flow(
        &mut self,
        mut config: NetworkConfigDto,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        config.mode = match config.mode.trim() {
            "custom" => "custom".to_string(),
            "direct" => "direct".to_string(),
            _ => "system".to_string(),
        };
        config.http_proxy = config
            .http_proxy
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        config.https_proxy = config
            .https_proxy
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        config.all_proxy = config
            .all_proxy
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        config.no_proxy = config.no_proxy.trim().to_string();

        if config.mode == "custom"
            && config.all_proxy.is_none()
            && config.https_proxy.is_none()
            && config.http_proxy.is_none()
        {
            let err = "自定义代理模式下请填写代理地址".to_string();
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }

        if self.model.is_demo() {
            match config.mode.as_str() {
                "direct" => {
                    config.effective_source = Some("direct".into());
                    config.effective_proxy = None;
                }
                "custom" => {
                    config.effective_source = Some("custom".into());
                    config.effective_proxy = config
                        .all_proxy
                        .clone()
                        .or_else(|| config.https_proxy.clone())
                        .or_else(|| config.http_proxy.clone());
                }
                _ => {
                    config.effective_source = Some("system".into());
                    config.effective_proxy = None;
                }
            }
            self.model.network_config = config;
            self.emit_toast("已保存网络代理配置", StatusTone::Neutral, cx);
        } else {
            self.model.network_config = config.clone();
            self.send_command(Command::SaveNetworkConfig(config));
            self.emit_toast("已保存网络代理配置", StatusTone::Neutral, cx);
        }
        cx.notify();
        Ok(())
    }

    /// 按自定义目标 URL 与可选草稿代理配置执行连通性探测。
    pub fn test_network_proxy_flow(
        &mut self,
        draft_config: Option<NetworkConfigDto>,
        target_url: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let cleaned_url = target_url
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        if self.model.is_demo() {
            let cfg = draft_config.unwrap_or_else(|| self.model.network_config.clone());
            let test_url = cleaned_url.unwrap_or_else(|| "https://api.github.com".into());
            let is_bad_url = !test_url.starts_with("http://") && !test_url.starts_with("https://");
            if is_bad_url {
                let err = format!("目标地址格式无效：{test_url}");
                self.model.network_test_result = Some(Err(err.clone()));
                self.emit_toast(err, StatusTone::Err, cx);
            } else {
                let source = match cfg.mode.as_str() {
                    "custom" => "custom",
                    "direct" => "direct",
                    _ => "system",
                };
                let effective_proxy = if cfg.mode == "custom" {
                    cfg.all_proxy
                        .clone()
                        .or_else(|| cfg.https_proxy.clone())
                        .or_else(|| cfg.http_proxy.clone())
                } else {
                    cfg.effective_proxy.clone()
                };
                let result = NetworkTestResultDto {
                    test_url,
                    status: 200,
                    latency_ms: if cfg.mode == "custom" { 96 } else { 124 },
                    mode: cfg.mode,
                    source: source.into(),
                    effective_proxy,
                };
                let latency = result.latency_ms;
                self.model.network_test_result = Some(Ok(result));
                self.model.mark_event_lit("network:proxy");
                self.emit_toast(
                    format!("代理连通正常（HTTP 200，{latency}ms）"),
                    StatusTone::Live,
                    cx,
                );
            }
        } else {
            self.model.network_testing = true;
            self.send_command(Command::TestNetworkProxy {
                config: draft_config,
                test_url: cleaned_url,
            });
        }
        cx.notify();
    }

    // ========================================================================
    // 3. 跨设备同步（SystemSection::Sync）完整读写闭环
    // ========================================================================

    /// 更新跨设备同步配置（Live 发送 `Command::SyncUpdateConfig`，Demo 立即同步状态）。
    pub fn save_sync_config_flow(
        &mut self,
        mut cfg: SyncConfigDto,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        cfg.remote_url = cfg.remote_url.trim().to_string();
        cfg.branch = cfg.branch.trim().to_string();
        if cfg.branch.is_empty() {
            cfg.branch = "main".to_string();
        }
        cfg.device_name = cfg.device_name.trim().to_string();

        if cfg.enabled && cfg.remote_url.is_empty() {
            let err = "启用跨设备同步前请填写私有 Git 仓库地址".to_string();
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }

        self.model.sync_status.enabled = cfg.enabled;
        self.model.sync_status.config = cfg.clone();
        if !self.model.is_demo() {
            self.send_command(Command::SyncUpdateConfig(cfg));
        }
        self.emit_toast("已保存跨设备同步配置", StatusTone::Neutral, cx);
        cx.notify();
        Ok(())
    }

    /// 检查远端 Git 同步状态（Demo 与 Live 均提供反馈）。
    pub fn sync_fetch_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model.sync_status.last_synced_at = Some(self.model.now_ms() / 1_000);
            self.emit_toast("已检查远端同步状态", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::SyncFetch);
            self.emit_toast("正在检查远端同步仓库…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 拉取远端配置并按需应用（Demo 立即清理 `remote_ahead`）。
    pub fn sync_pull_flow(&mut self, apply: bool, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let pulled = self.model.sync_status.remote_ahead.len();
            self.model.sync_status.remote_ahead.clear();
            if let Some(remote_head) = self.model.sync_status.last_remote_commit.clone() {
                self.model.sync_status.last_synced_commit = Some(remote_head);
            }
            self.model.sync_status.last_synced_at = Some(self.model.now_ms() / 1_000);
            self.emit_toast(
                format!("已拉取并应用远端变更（{pulled} 个文件）"),
                StatusTone::Live,
                cx,
            );
        } else {
            self.send_command(Command::SyncPull { apply });
            self.emit_toast("正在拉取远端配置…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 推送本地配置至远端仓库（Demo 立即清理 `local_ahead`）。
    pub fn sync_push_flow(&mut self, message: Option<String>, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let pushed = self.model.sync_status.local_ahead.len();
            self.model.sync_status.local_ahead.clear();
            self.model.sync_status.last_synced_commit = Some("f9c4e2a1".into());
            self.model.sync_status.last_synced_at = Some(self.model.now_ms() / 1_000);
            self.emit_toast(
                format!("已推送本地配置（{pushed} 个文件）"),
                StatusTone::Live,
                cx,
            );
        } else {
            self.send_command(Command::SyncPush { message });
            self.emit_toast("正在推送本地配置…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 裁决单个跨设备同步冲突文件（`保留本机` / `采用远端`）。
    pub fn sync_resolve_flow(
        &mut self,
        path: String,
        choice: SyncResolutionChoice,
        cx: &mut Context<Self>,
    ) {
        let choice_label = match choice {
            SyncResolutionChoice::KeepLocal => "保留本机",
            SyncResolutionChoice::AcceptRemote | _ => "采用远端",
        };
        if self.model.is_demo() {
            self.model.sync_status.conflicts.retain(|c| c.path != path);
            self.emit_toast(
                format!("已裁决冲突 {path}（{choice_label}）"),
                StatusTone::Live,
                cx,
            );
        } else {
            self.send_command(Command::SyncResolve {
                path: path.clone(),
                choice,
            });
            self.emit_toast(
                format!("正在处理冲突 {path}（{choice_label}）…"),
                StatusTone::Neutral,
                cx,
            );
        }
        cx.notify();
    }

    /// 导出跨设备配置 JSON 快照（Live 发送 `Command::SyncExportSnapshotAsync`，Demo 输出确定性 JSON）。
    pub fn export_sync_snapshot(&mut self, include_secrets: bool, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let json = if !self.model.demo_sync_snapshot_json.trim().is_empty() {
                self.model.demo_sync_snapshot_json.clone()
            } else {
                serde_json::to_string_pretty(&serde_json::json!({
                    "include_secrets": include_secrets,
                    "files": {
                        "gateway/router.json": "{\"default_route\":\"claude-sonnet-4-6\"}",
                        "config/AGENTS.md": "# ZenPie Global Rules\n"
                    }
                }))
                .unwrap_or_else(|_| "{}".into())
            };
            self.model.sync_snapshot_export = Some(json);
            self.emit_toast("已导出跨设备配置快照", StatusTone::Live, cx);
        } else {
            self.send_command(Command::SyncExportSnapshotAsync { include_secrets });
            self.emit_toast("正在导出跨设备配置快照…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 校验并导入跨设备配置 JSON 快照（Live 发送 `Command::SyncImportSnapshotAsync`）。
    pub fn import_sync_snapshot(
        &mut self,
        json: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let trimmed = json.trim();
        if trimmed.is_empty() {
            let err = "请先粘贴要导入的 JSON 快照内容".to_string();
            self.model.sync_snapshot_import_status = Some(Err(err.clone()));
            self.emit_toast(err.clone(), StatusTone::Err, cx);
            cx.notify();
            return Err(err);
        }
        let parsed: Value = match serde_json::from_str::<Value>(trimmed) {
            Ok(v) if v.is_object() => v,
            Ok(_) => {
                let err = "配置快照根结构必须为 JSON 对象".to_string();
                self.model.sync_snapshot_import_status = Some(Err(err.clone()));
                self.emit_toast(err.clone(), StatusTone::Err, cx);
                cx.notify();
                return Err(err);
            }
            Err(e) => {
                let err = format!("JSON 语法无效：{e}");
                self.model.sync_snapshot_import_status = Some(Err(err.clone()));
                self.emit_toast(err.clone(), StatusTone::Err, cx);
                cx.notify();
                return Err(err);
            }
        };

        if self.model.is_demo() {
            let file_count = parsed
                .get("files")
                .and_then(Value::as_object)
                .map_or(1, serde_json::Map::len);
            self.model.demo_sync_snapshot_json = trimmed.to_string();
            let msg = format!("已导入跨设备配置快照（{file_count} 项配置）");
            self.model.sync_snapshot_import_status = Some(Ok(msg.clone()));
            self.emit_toast(msg, StatusTone::Live, cx);
        } else {
            self.send_command(Command::SyncImportSnapshotAsync {
                json: trimmed.to_string(),
            });
            self.emit_toast("正在导入跨设备配置快照…", StatusTone::Neutral, cx);
        }
        cx.notify();
        Ok(())
    }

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

    // ========================================================================
    // 5. 应用更新（SystemSection::Updates）完整读写闭环
    // ========================================================================

    /// 更新 OTA 自动检查 / 自动下载偏好（Live 发送 `Command::SetUpdatePrefs`，Demo 立即更新快照）。
    pub fn set_update_prefs_flow(&mut self, prefs: UpdatePreferences, cx: &mut Context<Self>) {
        if let Some(ota) = self.model.ota.as_mut() {
            ota.prefs = prefs.clone();
        } else {
            self.model.ota = Some(OtaSnapshot {
                prefs: prefs.clone(),
                state: UpdateState::Idle,
                topbar_hint: None,
                auto_disabled: false,
            });
        }
        if !self.model.is_demo() {
            self.send_command(Command::SetUpdatePrefs(prefs));
        }
        self.emit_toast("已保存更新偏好设置", StatusTone::Neutral, cx);
        cx.notify();
    }

    /// 检查更新（Demo 支持切换到 `UpToDate`，Live 发送 `Command::OtaCheck`）。
    pub fn ota_check_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let prefs = self.model.effective_update_prefs();
            self.model.ota = Some(OtaSnapshot {
                prefs,
                state: UpdateState::UpToDate,
                topbar_hint: None,
                auto_disabled: false,
            });
            self.emit_toast("当前已是最新演示版本", StatusTone::Neutral, cx);
        } else {
            if let Some(ota) = self.model.ota.as_mut() {
                ota.state = UpdateState::Checking;
            }
            self.send_command(Command::OtaCheck);
        }
        cx.notify();
    }

    /// 下载 OTA 更新包（Demo 模拟直接就绪，Live 发送 `Command::OtaDownload`）。
    pub fn ota_download_flow(&mut self, offer: ReleaseOffer, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let prefs = self.model.effective_update_prefs();
            let ver = offer.version.clone();
            self.model.ota = Some(OtaSnapshot {
                prefs,
                state: UpdateState::Ready(PreparedUpdate {
                    version: ver.clone(),
                    manifest_path: std::path::PathBuf::from("~/.zenpie/data/update/manifest.json"),
                    manifest: zenpie_x::ota::PendingManifest {
                        version: ver.clone(),
                        family: zenpie_x::ota::AssetFamily::Zenpie,
                        entries: Vec::new(),
                        relaunch_target: None,
                        relaunch_args: Vec::new(),
                    },
                }),
                topbar_hint: Some("重启以更新".into()),
                auto_disabled: false,
            });
            self.emit_toast(format!("已下载 v{ver}，重启后生效"), StatusTone::Live, cx);
        } else {
            self.send_command(Command::OtaDownload(offer));
        }
        cx.notify();
    }

    /// 重启并应用已下载的 OTA 更新。
    pub fn ota_restart_and_apply_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.emit_toast("演示模式下已模拟重启应用更新", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::OtaRestartAndApply);
        }
        cx.notify();
    }

    /// 清理可重建缓存（Demo 清零 `storage.cache_bytes` 并展示释放大小，Live 发送 `Command::ClearCache`）。
    pub fn clear_cache_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let freed = self
                .model
                .storage
                .as_mut()
                .map(|s| std::mem::replace(&mut s.cache_bytes, 0))
                .unwrap_or(0);
            let msg = if freed > 0 {
                format!("已清理本地缓存（释放 {}）", format_storage_bytes(freed))
            } else {
                "本地缓存已为空".to_string()
            };
            self.emit_toast(msg, StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::ClearCache);
            self.emit_toast("正在清理本地缓存…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    /// 修复 Windows 桌面与开始菜单快捷方式（仅当 `install_info` 存在时调用）。
    pub fn recreate_windows_shortcuts_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            if let Some(info) = self.model.install_info.as_mut() {
                info.desktop_shortcut_exists = true;
                info.start_menu_shortcut_exists = true;
            }
            self.emit_toast("已重新创建桌面与开始菜单快捷方式", StatusTone::Live, cx);
        } else {
            self.send_command(Command::RecreateWindowsShortcuts);
            self.emit_toast("正在修复桌面与开始菜单快捷方式…", StatusTone::Neutral, cx);
        }
        cx.notify();
    }

    // ========================================================================
    // 6. 运行日志（SystemSection::Logs）完整读写闭环
    // ========================================================================

    /// 切换并读取持久化日志文件尾部（Live 发送 `Command::LoadLogTail`，Demo 生成确定性多级样本）。
    pub fn load_log_tail_flow(&mut self, file: String, lines: usize, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let content = self.model.demo_log_tail_for(&file);
            self.model.log_tail = Some((file, content));
            self.model.log_tail_loading = false;
        } else {
            self.model.log_tail_loading = true;
            self.send_command(Command::LoadLogTail { file, lines });
        }
        cx.notify();
    }

    /// 刷新持久化日志文件列表与当前选中日志尾部。
    pub fn refresh_logs_flow(&mut self, current_file: Option<String>, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            if let Some(file) = current_file {
                let content = self.model.demo_log_tail_for(&file);
                self.model.log_tail = Some((file, content));
            }
            self.emit_toast("已刷新运行日志", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::LoadLogFiles);
            if let Some(file) = current_file {
                self.model.log_tail_loading = true;
                self.send_command(Command::LoadLogTail { file, lines: 200 });
            }
        }
        cx.notify();
    }

    /// 打开本机日志目录（Live 发送 `Command::OpenLogsDir`，Demo 给出提示）。
    pub fn open_logs_dir_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.emit_toast("演示日志目录：~/.zenpie/logs/", StatusTone::Neutral, cx);
        } else {
            self.send_command(Command::OpenLogsDir);
        }
        cx.notify();
    }

    /// 更新日志级别筛选（`None` 表示全部）。
    pub fn set_log_level_filter(&mut self, level: Option<String>, cx: &mut Context<Self>) {
        self.model.set_log_level_filter(level);
        cx.notify();
    }

    /// 更新日志关键词搜索。
    pub fn set_log_search_query(&mut self, query: String, cx: &mut Context<Self>) {
        if self.model.log_search_query != query {
            self.model.set_log_search_query(query);
            cx.notify();
        }
    }

    /// 发出中性/成功提示条（供视图层剪贴板复制等本地动作复用）。
    pub fn notify_system_toast(
        &mut self,
        message: impl Into<String>,
        tone: StatusTone,
        cx: &mut Context<Self>,
    ) {
        self.emit_toast(message, tone, cx);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::AppContext as _;
    use tokio::sync::mpsc::unbounded_channel;
    use zenpie_api::ProtocolLossyMode;

    use super::*;
    use crate::demo::DemoMode;
    use crate::session::Update;
    use crate::ui::shell::NavTab;
    use crate::ui::state::{DangerAction, DangerClickOutcome};
    use crate::win_install::InstallInfo;

    #[test]
    fn log_level_detection_and_filtering_work_accurately() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let (all_lines, total) = model.filtered_log_lines();
        assert_eq!(all_lines.len(), total);
        assert!(total >= 3);

        model.set_log_level_filter(Some("ERROR".into()));
        let (err_lines, _) = model.filtered_log_lines();
        assert_eq!(err_lines.len(), 1);
        assert_eq!(err_lines[0].level, "ERROR");

        model.set_log_level_filter(None);
        model.set_log_search_query("429".into());
        let (kw_lines, _) = model.filtered_log_lines();
        assert_eq!(kw_lines.len(), 1);
        assert!(kw_lines[0].text.contains("429"));

        let summary = model.build_diagnostic_summary();
        assert!(summary.contains("ZenPie 排障摘要"));
        assert!(!summary.contains("联邦"));
        assert!(!summary.contains("对等节点"));
    }

    #[gpui_kit::test]
    fn demo_system_state_roundtrips_all_six_sections(cx: &mut gpui_kit::TestAppContext) {
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));

        cx.update(|cx| {
            // 1. 远程节点 + 密钥签发 + 一次性横幅 + 安全域策略 + 二次确认删除
            store.update(cx, |s, cx| {
                s.add_peer_flow(
                    AddPeerRequest {
                        id: String::new(),
                        name: "东京 GPU".into(),
                        zone: Some(NetworkZone::External),
                        inference_url: "https://tokyo.example.com:3625".into(),
                        api_key: "zp_test_secret".into(),
                        enabled: true,
                        ..AddPeerRequest::default()
                    },
                    cx,
                )
                .expect("add peer");
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .peers()
                    .iter()
                    .any(|p| p.name == "东京 GPU")
            );

            let added_id = store
                .read(cx)
                .model()
                .peers()
                .iter()
                .find(|p| p.name == "东京 GPU")
                .map(|p| p.id.clone())
                .expect("added peer id");
            store.update(cx, |s, cx| {
                s.update_peer_flow(
                    added_id.clone(),
                    UpdatePeerRequest {
                        name: Some("东京推理节点".into()),
                        ..UpdatePeerRequest::default()
                    },
                    cx,
                )
                .expect("update peer");
                s.probe_peer_flow(added_id.clone(), cx);
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .peers()
                    .iter()
                    .any(|p| p.id == added_id && p.name == "东京推理节点")
            );

            // 两段点击移除远程节点
            store.update(cx, |s, cx| {
                let act = DangerAction::RemovePeer {
                    id: added_id.clone(),
                };
                assert!(matches!(
                    s.trigger_danger_action(act.clone(), cx),
                    DangerClickOutcome::Armed(_)
                ));
                assert!(matches!(
                    s.trigger_danger_action(act, cx),
                    DangerClickOutcome::Confirmed(_)
                ));
            });
            assert!(
                !store
                    .read(cx)
                    .model()
                    .peers()
                    .iter()
                    .any(|p| p.id == added_id)
            );

            // API Key & Admin Key 签发与横幅关闭
            store.update(cx, |s, cx| {
                s.create_api_key_flow(
                    NewKeyRequest {
                        label: "CI Runner".into(),
                        ..NewKeyRequest::default()
                    },
                    cx,
                )
                .expect("create api key");
            });
            assert!(store.read(cx).model().issued_key_banner().is_some());
            store.update(cx, |s, cx| s.dismiss_issued_key_banner(cx));
            assert!(store.read(cx).model().issued_key_banner().is_none());

            store.update(cx, |s, cx| {
                s.create_admin_key_flow("自动化运维".into(), cx)
                    .expect("create admin key");
            });
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .issued_key_banner()
                    .map(|b| b.kind.as_str()),
                Some("admin_key")
            );

            // 安全域策略新增 / 更新 / 两段删除
            store.update(cx, |s, cx| {
                s.save_zone_profile_flow(
                    false,
                    ZoneProfile {
                        id: "strict-local".into(),
                        label: "仅本机".into(),
                        allowed_zones: vec![NetworkZone::Local],
                        allowed_envs: Vec::new(),
                    },
                    cx,
                )
                .expect("add zone profile");
                s.save_zone_profile_flow(
                    true,
                    ZoneProfile {
                        id: "strict-local".into(),
                        label: "仅本机执行".into(),
                        allowed_zones: vec![NetworkZone::Local],
                        allowed_envs: vec!["实验室".into()],
                    },
                    cx,
                )
                .expect("update zone profile");
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .zone_profiles()
                    .iter()
                    .any(|z| z.id == "strict-local" && z.label == "仅本机执行")
            );

            // 2. 网络代理保存与自定义目标探测
            store.update(cx, |s, cx| {
                s.save_network_config_flow(
                    NetworkConfigDto {
                        mode: "custom".into(),
                        all_proxy: Some("http://127.0.0.1:7897".into()),
                        no_proxy: "localhost,127.0.0.1".into(),
                        ..NetworkConfigDto::default()
                    },
                    cx,
                )
                .expect("save network");
                s.test_network_proxy_flow(None, Some("https://api.openai.com".into()), cx);
            });
            assert_eq!(store.read(cx).model().network_config().mode, "custom");
            assert!(
                store
                    .read(cx)
                    .model()
                    .network_test_result()
                    .is_some_and(Result::is_ok)
            );

            // 3. 跨设备同步配置 / 冲突裁决 / 快照导出与导入
            store.update(cx, |s, cx| {
                s.save_sync_config_flow(
                    SyncConfigDto {
                        enabled: true,
                        remote_url: "git@github.com:demo/new-sync.git".into(),
                        branch: "sync-main".into(),
                        device_name: "Studio".into(),
                        ..SyncConfigDto::default()
                    },
                    cx,
                )
                .expect("save sync");
                s.sync_resolve_flow(
                    "gateway/router.json".into(),
                    SyncResolutionChoice::AcceptRemote,
                    cx,
                );
                s.export_sync_snapshot(false, cx);
            });
            assert!(store.read(cx).model().sync_status().conflicts.is_empty());
            let exported = store
                .read(cx)
                .model()
                .sync_snapshot_export()
                .expect("exported snapshot")
                .to_string();
            store.update(cx, |s, cx| {
                assert!(s.import_sync_snapshot("{bad".into(), cx).is_err());
                assert!(s.import_sync_snapshot(exported, cx).is_ok());
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .sync_snapshot_import_status()
                    .is_some_and(Result::is_ok)
            );

            // 4. 插件管理：预览安装 -> Stage 0 确认 -> 声明式设置与动作 -> 中间件/协议配置
            store.update(cx, |s, cx| {
                s.preview_plugin_install_flow(
                    "observer-otlp".into(),
                    Some("official".into()),
                    PluginHost::Gateway,
                    cx,
                );
            });
            assert!(store.read(cx).model().pending_approval().is_some());
            store.update(cx, |s, cx| {
                s.apply_plugin_approval_flow(cx);
                s.set_plugin_pinned_flow("provider-std".into(), PluginHost::Gateway, true, cx);
                s.open_plugin_ui_panel("middleware-redact".into(), cx);
                s.invoke_plugin_ui_action(
                    "middleware-redact".into(),
                    "test_redact".into(),
                    serde_json::json!({}),
                    cx,
                );
                s.save_protocol_flow(
                    ProtocolConfig {
                        lossy_mode: ProtocolLossyMode::Strict,
                        expose_warning_header: false,
                        max_instances: 32,
                    },
                    cx,
                );
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .local_plugins()
                    .installed
                    .iter()
                    .any(|p| p.id == "observer-otlp")
            );
            assert_eq!(
                store.read(cx).model().protocol_status().config.lossy_mode,
                ProtocolLossyMode::Strict
            );

            // 5. 应用更新：偏好、清缓存、Windows 快捷方式修复
            store.update(cx, |s, cx| {
                s.set_update_prefs_flow(
                    UpdatePreferences {
                        auto_check: false,
                        auto_download: true,
                        ..UpdatePreferences::default()
                    },
                    cx,
                );
                s.clear_cache_flow(cx);
            });
            assert_eq!(
                store.read(cx).model().storage().map(|st| st.cache_bytes),
                Some(0)
            );
            assert!(!store.read(cx).model().effective_update_prefs().auto_check);

            // 6. 日志切换
            store.update(cx, |s, cx| {
                s.load_log_tail_flow("zenpie-desktop.2026-12-09.log".into(), 200, cx);
            });
            assert_eq!(
                store.read(cx).model().log_tail().map(|(f, _)| f),
                Some("zenpie-desktop.2026-12-09.log")
            );
        });
    }

    #[gpui_kit::test]
    fn live_system_commands_dispatch_expected_variants(cx: &mut gpui_kit::TestAppContext) {
        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        upd_tx
            .send(Update::InstallInfo(InstallInfo {
                bin_dir: std::path::PathBuf::from("C:/Users/demo/.zenpie/bin"),
                installed_exe: std::path::PathBuf::from(
                    "C:/Users/demo/.zenpie/bin/zenpie-desktop.exe",
                ),
                current_exe: None,
                running_from_install_dir: true,
                installed_exe_exists: true,
                desktop_shortcut: None,
                desktop_shortcut_exists: false,
                start_menu_shortcut: None,
                start_menu_shortcut_exists: false,
                portable_override: false,
            }))
            .expect("send install info");
        cx.run_until_parked();

        store.update(cx, |s, cx| {
            s.export_sync_snapshot(false, cx);
            let _ = s.import_sync_snapshot(r#"{"files":{}}"#.into(), cx);
            s.confirm_pending_plugin_flow(
                "plugin-x".into(),
                PluginHost::Gateway,
                "abc123".into(),
                cx,
            );
            s.flush_observer_flow("observer-otlp".into(), cx);
            s.recreate_windows_shortcuts_flow(cx);
        });

        let mut saw_export = false;
        let mut saw_import = false;
        let mut saw_confirm_plugin = false;
        let mut saw_flush = false;
        let mut saw_shortcuts = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            match cmd {
                Command::SyncExportSnapshotAsync { .. } => saw_export = true,
                Command::SyncImportSnapshotAsync { .. } => saw_import = true,
                Command::ConfirmPlugin { .. } => saw_confirm_plugin = true,
                Command::FlushObserver { .. } => saw_flush = true,
                Command::RecreateWindowsShortcuts => saw_shortcuts = true,
                _ => {}
            }
        }
        assert!(saw_export);
        assert!(saw_import);
        assert!(saw_confirm_plugin);
        assert!(saw_flush);
        assert!(saw_shortcuts);
    }

    #[test]
    fn state_system_source_contains_zero_forbidden_terminology() {
        let src = include_str!("state_system.rs");
        let prod = src.split("#[cfg(test)]").next().unwrap_or(src);
        for forbidden in ["节点联邦", "对等节点", "联邦", "备援"] {
            assert!(
                !prod.contains(forbidden),
                "state_system.rs 生产代码禁止出现旧术语：{forbidden}"
            );
        }
    }

    #[gpui_kit::test]
    fn two_click_revocations_pipeline_order_and_exclusive_slots_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));

        cx.update(|cx| {
            // 1. 两段点击吊销推理密钥、管理密钥、安全域策略、插件
            let api_id = store.read(cx).model().api_keys()[0].id.clone();
            let admin_id = store.read(cx).model().admin_keys()[0].id.clone();
            let zone_id = store.read(cx).model().zone_profiles()[0].id.clone();

            store.update(cx, |s, cx| {
                for act in [
                    DangerAction::RemoveApiKey { id: api_id.clone() },
                    DangerAction::RemoveAdminKey {
                        id: admin_id.clone(),
                    },
                    DangerAction::RemoveZoneProfile {
                        id: zone_id.clone(),
                    },
                    DangerAction::RemovePlugin {
                        id: "provider-zenmux".into(),
                        host: PluginHost::Gateway,
                    },
                ] {
                    assert!(matches!(
                        s.trigger_danger_action(act.clone(), cx),
                        DangerClickOutcome::Armed(_)
                    ));
                    assert!(matches!(
                        s.trigger_danger_action(act, cx),
                        DangerClickOutcome::Confirmed(_)
                    ));
                }
            });

            assert!(
                !store
                    .read(cx)
                    .model()
                    .api_keys()
                    .iter()
                    .any(|k| k.id == api_id)
            );
            assert!(
                !store
                    .read(cx)
                    .model()
                    .admin_keys()
                    .iter()
                    .any(|k| k.id == admin_id)
            );
            assert!(
                !store
                    .read(cx)
                    .model()
                    .zone_profiles()
                    .iter()
                    .any(|z| z.id == zone_id)
            );
            assert!(
                !store
                    .read(cx)
                    .model()
                    .local_plugins()
                    .installed
                    .iter()
                    .any(|p| p.id == "provider-zenmux")
            );

            // 2. 独占槽位切换、回退版本、重载、声明式插件配置保存、中间件启停与排序
            store.update(cx, |s, cx| {
                s.switch_exclusive_slot_flow(
                    "router-alt".into(),
                    "router".into(),
                    PluginHost::Gateway,
                    cx,
                );
                s.rollback_plugin_flow("provider-std".into(), PluginHost::Gateway, cx);
                s.reload_plugin_flow("provider-std".into(), PluginHost::Gateway, cx);
                s.save_plugin_ui_settings(
                    "middleware-redact".into(),
                    PluginHost::Gateway,
                    "default".into(),
                    serde_json::json!({ "restore_response": false, "mode": "strict" }),
                    cx,
                );
                s.mutate_pipeline_flow(
                    |cfg| {
                        cfg.middlewares.push(MiddlewareBinding {
                            plugin_id: "middleware-audit".into(),
                            enabled: true,
                            ..MiddlewareBinding::default()
                        });
                        if cfg.middlewares.len() >= 2 {
                            cfg.middlewares.swap(0, 1);
                            cfg.middlewares[0].enabled = false;
                        }
                    },
                    cx,
                );
            });

            let router_active = store
                .read(cx)
                .model()
                .local_plugins()
                .exclusive_slots
                .iter()
                .find(|s| s.slot == "router")
                .and_then(|s| s.active_id.as_deref());
            assert_eq!(router_active, Some("router-alt"));

            let pipe = store.read(cx).model().effective_pipeline_status();
            assert_eq!(pipe.middlewares.len(), 2);
            assert_eq!(pipe.middlewares[0].plugin_id, "middleware-audit");
            assert!(!pipe.middlewares[0].enabled);

            // 3. OTA 检查 -> 下载 -> 重启应用
            store.update(cx, |s, cx| {
                s.ota_check_flow(cx);
                s.ota_download_flow(
                    ReleaseOffer {
                        version: "0.9.0".into(),
                        tag: "v0.9.0".into(),
                        asset_name: "zenpie.zip".into(),
                        download_url: "https://example.com/zenpie.zip".into(),
                        checksum_url: "https://example.com/zenpie.zip.sha256".into(),
                        notes_url: None,
                        is_zip: true,
                    },
                    cx,
                );
                s.ota_restart_and_apply_flow(cx);
            });
            assert!(matches!(
                store.read(cx).model().ota().map(|o| &o.state),
                Some(UpdateState::Ready(_))
            ));
        });
    }

    #[test]
    fn effective_pipeline_status_does_not_fabricate_request_counts() {
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let pipe = model.effective_pipeline_status();
        assert!(!pipe.middlewares.is_empty());
        for mw in &pipe.middlewares {
            assert_eq!(
                mw.requests_processed, 0,
                "未收到真实网关计数前不得伪造 requests_processed（插件 {}）",
                mw.plugin_id
            );
        }
    }
}
