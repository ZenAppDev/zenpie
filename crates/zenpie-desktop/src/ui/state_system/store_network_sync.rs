//! 系统抽屉远程节点、网络代理与跨设备同步的 `DesktopStore` 命令闭环。

use gpui_kit::Context;
use serde_json::Value;
use zenpie_api::{
    AddPeerRequest, KeySummary, NetworkConfigDto, NetworkTestResultDto, NetworkZone, NewKeyRequest,
    PeerHealth, PeerInfo, SyncConfigDto, SyncResolutionChoice, UpdatePeerRequest, ZoneProfile,
};

use super::slugify_identifier;
use crate::session::{Command, IssuedKeyBanner};
use crate::ui::components::StatusTone;
use crate::ui::state::DesktopStore;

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

    /// 粘贴 `zenpie://connect?...` 一键配对远程 Docker 服务器并纳入「远程节点」做模型与 MCP 转发（ADR-0016 方案 A）。
    pub fn pair_remote_uri_flow(
        &mut self,
        raw_uri: String,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let parsed = match crate::federation::uri::parse_pairing_uri(&raw_uri) {
            Ok(p) => p,
            Err(e) => {
                let msg = e.to_string();
                self.emit_toast(msg.clone(), StatusTone::Err, cx);
                cx.notify();
                return Err(msg);
            }
        };

        if self.model.is_demo() {
            let mut peer = PeerInfo {
                id: parsed.id.clone(),
                name: parsed.name.clone(),
                zone: parsed.zone,
                env: None,
                inference_url: parsed.inference_url.clone(),
                admin_url: Some(parsed.admin_url.clone()),
                enabled: true,
                health: PeerHealth::Online,
                latency_ms: Some(26),
                model_count: 2,
                mcp_tool_count: 2,
                ..PeerInfo::default()
            };
            if let Some(existing) = self.model.peers.iter_mut().find(|p| p.id == parsed.id) {
                peer.env = existing.env.clone();
                *existing = peer;
            } else {
                self.model.peers.push(peer);
            }
            self.model.mark_event_lit(format!("peer:{}", parsed.id));
            self.emit_toast(
                format!("已配对远程节点 {}", parsed.name),
                StatusTone::Live,
                cx,
            );
        } else {
            self.send_command(Command::PairRemoteUri(raw_uri));
            self.emit_toast(
                format!("正在连接并配对远程节点 {}…", parsed.name),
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

    /// 立即同步：先拉取并应用远端改动，再推送本机改动。
    ///
    /// 会话 worker 按顺序逐条执行命令，推送一定发生在拉取之后；拉取产生冲突时，
    /// 冲突列表出现在同步分区顶部等待裁决。
    pub fn sync_now_flow(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            self.model.sync_status.remote_ahead.clear();
            self.model.sync_status.local_ahead.clear();
            if let Some(remote_head) = self.model.sync_status.last_remote_commit.clone() {
                self.model.sync_status.last_synced_commit = Some(remote_head);
            }
            self.model.sync_status.last_synced_at = Some(self.model.now_ms() / 1_000);
        } else {
            self.send_command(Command::SyncPull { apply: true });
            self.send_command(Command::SyncPush { message: None });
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
}
