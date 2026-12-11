//! 工作台视图专属状态扩展（`DesktopModel` / `DesktopStore`）。
//!
//! 负责本机 Agent 显式探测（`ProbeLocalAgents`）、请求追踪抽屉与筛选（`TraceFilter`）、
//! Agent 主备模型路由组编译及工作台侧的离线演示交互扩展；与 `state.rs` 主体解耦。

use gpui_kit::Context;
use zenpie_api::{RouterCandidateDto, RouterConfigDto, RouterRouteDto};

use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::demo::{DemoMode, normalize_agent_id};
use crate::federation::TraceRow;
use crate::session::Command;
use crate::ui::components::{StatusTone, compact_tps_label, format_local_hms};
use crate::ui::state::{DesktopModel, DesktopStore, StoreEvent, TraceFilter};

/// 由工作台「主模型 + 备用模型」自动编译维护的托管路由组名前缀。
pub const MANAGED_AGENT_ROUTE_PREFIX: &str = "zenpie-agent-";

type CandidateDedupKey<'a> = (
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    Option<&'a str>,
    &'a str,
);

/// 按候选标识去重比较键。
fn candidate_dedup_key(c: &RouterCandidateDto) -> CandidateDedupKey<'_> {
    (
        c.target.as_deref(),
        c.plugin.as_deref(),
        c.provider.as_deref(),
        c.pool.as_deref(),
        c.peer_id.as_deref(),
        c.model.as_str(),
    )
}

impl DesktopModel {
    /// 返回指定 Agent 对应的托管主备路由组名称（避免与 `<peer_id>/<model>` 语法混淆）。
    pub fn managed_agent_route_name(agent_id: &str) -> String {
        format!(
            "{MANAGED_AGENT_ROUTE_PREFIX}{}",
            normalize_agent_id(agent_id)
        )
    }

    /// 判断路由组名是否属于工作台自动维护的 Agent 主备托管路由组。
    pub fn is_managed_agent_route_name(route_name: &str) -> bool {
        route_name.starts_with(MANAGED_AGENT_ROUTE_PREFIX)
    }

    /// 返回当前已配置的全部模型供应商密钥总数（用于冷启动空态引导）。
    pub fn total_configured_key_count(&self) -> usize {
        self.keypools.iter().map(|kp| kp.keys.len()).sum()
    }

    /// 判断模型标识是否来自远程节点（`<peer_id>/<model>`），若是则返回远程节点标识 `peer_id`。
    pub fn remote_node_for_model(&self, slug: &str) -> Option<String> {
        let trimmed = slug.trim();
        if trimmed.is_empty() {
            return None;
        }
        // 1. 优先查路由组候选（含显式 `target == "peer"` 或 `peer_id`）
        for route in &self.router_config.routes {
            if route.name == trimmed
                && let Some(peer_id) = route.candidates.iter().find_map(|c| {
                    if c.target.as_deref() == Some("peer") || c.peer_id.is_some() {
                        c.peer_id
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                    } else {
                        None
                    }
                })
            {
                return Some(peer_id.to_string());
            }
        }
        // 2. 查详细推理模型列表中的 `owned_by == "peer:<id>"`
        for item in &self.detailed_models {
            if item.id == trimmed
                && let Some(peer_id) = item
                    .owned_by
                    .strip_prefix("peer:")
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return Some(peer_id.to_string());
            }
        }
        // 3. 按 `<peer_id>/<model>` 前缀匹配已知远程节点列表
        if let Some((prefix, rest)) = trimmed.split_once('/') {
            let prefix = prefix.trim();
            if !prefix.is_empty()
                && !rest.trim().is_empty()
                && self.peers.iter().any(|p| p.id == prefix)
            {
                return Some(prefix.to_string());
            }
        }
        None
    }

    /// 解析单个模型标识对应的有序路由候选列表（保留供应商、密钥池、协议与远程节点元数据）。
    pub fn resolve_model_candidates(&self, slug: &str) -> Vec<RouterCandidateDto> {
        let trimmed = slug.trim();
        if trimmed.is_empty() {
            return Vec::new();
        }
        let resolved = self
            .router_config
            .aliases
            .get(trimmed)
            .map_or(trimmed, String::as_str);

        // 1. 优先复用已有非托管路由组的完整候选定义
        if let Some(route) = self.router_config.routes.iter().find(|r| {
            !Self::is_managed_agent_route_name(&r.name)
                && (r.name == resolved || r.name == trimmed)
                && !r.candidates.is_empty()
        }) {
            return route.candidates.clone();
        }

        // 2. 若属于远程节点模型（`<peer_id>/<model>`），构造 `target = "peer"` 候选
        if let Some(peer_id) = self.remote_node_for_model(trimmed) {
            let inner_model = trimmed
                .strip_prefix(&format!("{peer_id}/"))
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(trimmed);
            return vec![RouterCandidateDto {
                id: Some(format!("peer-{peer_id}-{inner_model}")),
                target: Some("peer".to_string()),
                peer_id: Some(peer_id),
                model: inner_model.to_string(),
                ..RouterCandidateDto::default()
            }];
        }

        // 3. 从供应商模型目录解析所有已启用的候选供应商
        let mut from_catalog = Vec::new();
        for entry in &self.provider_models.providers {
            if entry.models.iter().any(|m| m.id == trimmed && m.enabled) {
                let pool = if entry.pool.trim().is_empty() {
                    entry.provider_id.clone()
                } else {
                    entry.pool.clone()
                };
                from_catalog.push(RouterCandidateDto {
                    id: Some(format!("{}-{trimmed}", entry.provider_id)),
                    target: Some("provider".to_string()),
                    plugin: (!entry.plugin_id.trim().is_empty()).then(|| entry.plugin_id.clone()),
                    provider: (!entry.provider_id.trim().is_empty())
                        .then(|| entry.provider_id.clone()),
                    pool: (!pool.trim().is_empty()).then_some(pool),
                    model: trimmed.to_string(),
                    ..RouterCandidateDto::default()
                });
            }
        }
        if !from_catalog.is_empty() {
            return from_catalog;
        }

        // 4. 兜底构造单模型候选
        vec![RouterCandidateDto {
            model: trimmed.to_string(),
            ..RouterCandidateDto::default()
        }]
    }

    /// 根据 Agent 的主模型与显式备用模型编译维护 `RouterConfigDto` 中的托管路由组：
    /// - 启用显式备用模型且与主模型不同时：生成/更新 `zenpie-agent-<id>` 路由组，
    ///   开启 `allow_protocol_translation: true` 与 `strategy: "failover"`，候选按 `[主模型..., 备用模型...]` 排序去重；
    /// - 切回「自动（同名跨供应商）」（`backup_model == None`）或主备相同时：清理该托管路由组，不污染原有路由。
    pub fn compile_agent_backup_route_config(
        &self,
        agent_id: &str,
        primary_model: Option<&str>,
        backup_model: Option<&str>,
    ) -> RouterConfigDto {
        let mut next = self.router_config.clone();
        let route_name = Self::managed_agent_route_name(agent_id);

        let eff_primary = primary_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.router_config
                    .default_route
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            });
        let eff_backup = backup_model
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter(|b| Some(*b) != eff_primary);

        match (eff_primary, eff_backup) {
            (Some(primary), Some(backup)) => {
                let mut candidates = Vec::new();
                for cand in self
                    .resolve_model_candidates(primary)
                    .into_iter()
                    .chain(self.resolve_model_candidates(backup))
                {
                    let dup = candidates.iter().any(|existing| {
                        candidate_dedup_key(existing) == candidate_dedup_key(&cand)
                    });
                    if !dup {
                        candidates.push(cand);
                    }
                }
                let managed_route = RouterRouteDto {
                    name: route_name.clone(),
                    strategy: "failover".to_string(),
                    allow_cross_zone_fallback: false,
                    allow_protocol_translation: true,
                    auto_discovered: false,
                    decision: None,
                    candidates,
                };
                if let Some(existing) = next.routes.iter_mut().find(|r| r.name == route_name) {
                    *existing = managed_route;
                } else {
                    next.routes.push(managed_route);
                }
            }
            _ => {
                next.routes.retain(|r| r.name != route_name);
            }
        }
        next
    }

    /// 更新指定 Agent 的主模型与备用模型策略，并同步编译维护 `RouterConfigDto` 托管路由组。
    ///
    /// 返回 `Some((plugin_id, updated_policy, changed_router_config))` 供 `DesktopStore` 发送命令。
    pub fn save_agent_primary_and_backup_models(
        &mut self,
        plugin_or_agent_id: &str,
        primary_model: Option<String>,
        backup_model: Option<String>,
    ) -> Option<(String, AgentSyncPolicy, Option<RouterConfigDto>)> {
        let current = self.find_agent(plugin_or_agent_id)?.clone();
        let plugin_id = current.plugin_id.clone();
        let agent_id = current.agent_id.clone();

        let norm_primary = primary_model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let eff_primary = norm_primary
            .as_deref()
            .or(self.router_config.default_route.as_deref());
        let norm_backup = backup_model
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .filter(|b| Some(b.as_str()) != eff_primary);

        let mut next_policy = current.policy.clone();
        next_policy.default_model = norm_primary;
        next_policy.backup_model = norm_backup;

        let next_router = self.compile_agent_backup_route_config(
            &agent_id,
            next_policy.default_model.as_deref(),
            next_policy.backup_model.as_deref(),
        );
        let router_changed = next_router != self.router_config;

        if !self.save_agent_sync_policy(&plugin_id, next_policy.clone()) {
            return None;
        }
        let router_to_send = if router_changed {
            self.router_config = next_router.clone();
            self.mark_event_lit("router");
            Some(next_router)
        } else {
            None
        };
        Some((plugin_id, next_policy, router_to_send))
    }

    /// 离线演示模式下执行首次本机 Agent 只读探测：
    /// 检出全部本机 Agent 并严格默认初始化为「不接管」（`AgentOwnershipMode::Private`）。
    pub fn probe_local_agents_demo(&mut self) -> usize {
        self.prefs.agents_probed = true;
        self.agents_probed_override = Some(true);

        if self.agents.is_empty() && !self.demo_unprobed_agents.is_empty() {
            let mut probed = std::mem::take(&mut self.demo_unprobed_agents);
            for agent in &mut probed {
                agent.policy.mode = AgentOwnershipMode::Private;
                agent.pending_sync = false;
                agent.last_snapshot = None;
                self.synced_policies
                    .insert(agent.agent_id.clone(), agent.policy.clone());
            }
            self.local_agent_ids = probed.iter().map(|a| a.agent_id.clone()).collect();
            self.agents = probed;
        }
        if self.selected_agent_id.is_none() {
            self.selected_agent_id = self.agents.first().map(|a| a.agent_id.clone());
        }
        self.recompute_pending_assignments();
        let count = self.agents.len();
        self.show_toast(
            format!("已探测到 {count} 个本机 Agent（新发现项默认不接管）"),
            StatusTone::Live,
        );
        count
    }

    // ---------------------------------------------------------------- 请求记录抽屉与过滤

    /// 判断一条追踪记录是否最终失败（返回给调用方的不是 2xx，或带错误摘要）。
    /// 中途有跳失败但最终由备用路线完成的请求不算失败，归入故障转移。
    pub fn trace_is_error(row: &TraceRow) -> bool {
        !(200..300).contains(&row.status)
            || row
                .error_summary
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
    }

    /// 判断一条追踪记录是否属于「触发备用」分类（多跳故障转移或跨安全域回退）。
    pub fn trace_triggered_fallback(row: &TraceRow) -> bool {
        row.hops.len() > 1 || row.cross_zone_fallback
    }

    /// 判定单条追踪记录的最终展示状态色调（遵循 `The Status-Only Color Rule`）：
    /// - 最终失败 → `StatusTone::Err`（红）
    /// - 最终成功，但经备用跳、失败重试或跨安全域回退 → `StatusTone::Warn`（琥珀）
    /// - 正常成功 → `StatusTone::Neutral`（不滥用绿色噪声）
    pub fn trace_final_status_tone(row: &TraceRow) -> StatusTone {
        let hop_failed = row.hops.iter().any(|h| {
            matches!(h.outcome.as_str(), "failed" | "blocked")
                || h.status.is_some_and(|code| code >= 400)
        });
        if Self::trace_is_error(row) {
            StatusTone::Err
        } else if Self::trace_triggered_fallback(row) || hop_failed {
            StatusTone::Warn
        } else {
            StatusTone::Neutral
        }
    }

    /// 计算单条推理追踪的生成速率（`tok/s`，无真实输出 Token 或耗时为 0 时返回 `None`）。
    pub fn trace_tokens_per_sec(row: &TraceRow) -> Option<f64> {
        let output = row.output_tokens.filter(|&v| v > 0)?;
        let decode_ms = match row.ttft_ms {
            Some(ttft) if row.total_ms > ttft => row.total_ms - ttft,
            _ => row.total_ms,
        };
        if decode_ms == 0 {
            return None;
        }
        Some((output as f64) * 1000.0 / (decode_ms as f64))
    }

    /// 将 Unix 毫秒时间戳格式化为本地时区 `HH:MM:SS`（`0` 返回 `"—"`，零 unsafe）。
    pub fn format_trace_hms(epoch_ms: u64) -> String {
        format_local_hms(epoch_ms)
    }

    /// 统计全部追踪记录在三个筛选维度的数量：`(全部, 异常, 触发备用)`。
    pub fn trace_counts(&self) -> (usize, usize, usize) {
        let mut errors = 0usize;
        let mut fallback = 0usize;
        for row in &self.trace_rows {
            if Self::trace_is_error(row) {
                errors += 1;
            }
            if Self::trace_triggered_fallback(row) {
                fallback += 1;
            }
        }
        (self.trace_rows.len(), errors, fallback)
    }

    /// 按当前 [`TraceFilter`] 与搜索词筛选请求记录，并按开始时间倒序返回。
    pub fn filtered_trace_rows(&self, query: &str) -> Vec<&TraceRow> {
        let needle = query.trim().to_ascii_lowercase();
        let mut rows: Vec<&TraceRow> = self
            .trace_rows
            .iter()
            .filter(|row| match self.trace_filter {
                TraceFilter::All => true,
                TraceFilter::Errors => Self::trace_is_error(row),
                TraceFilter::Fallback => Self::trace_triggered_fallback(row),
            })
            .filter(|row| {
                if needle.is_empty() {
                    return true;
                }
                row.request_id.to_ascii_lowercase().contains(&needle)
                    || row.agent.to_ascii_lowercase().contains(&needle)
                    || row.target.to_ascii_lowercase().contains(&needle)
                    || row.provider.to_ascii_lowercase().contains(&needle)
                    || row.chain.to_ascii_lowercase().contains(&needle)
                    || row
                        .actual_model
                        .as_deref()
                        .is_some_and(|m| m.to_ascii_lowercase().contains(&needle))
                    || row
                        .served_model
                        .as_deref()
                        .is_some_and(|m| m.to_ascii_lowercase().contains(&needle))
                    || row
                        .error_summary
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase().contains(&needle))
                    || row.hops.iter().any(|h| {
                        h.provider
                            .as_deref()
                            .is_some_and(|p| p.to_ascii_lowercase().contains(&needle))
                            || h.peer_id
                                .as_deref()
                                .is_some_and(|p| p.to_ascii_lowercase().contains(&needle))
                            || h.model
                                .as_deref()
                                .is_some_and(|m| m.to_ascii_lowercase().contains(&needle))
                            || h.detail
                                .as_deref()
                                .is_some_and(|d| d.to_ascii_lowercase().contains(&needle))
                    })
            })
            .collect();
        rows.sort_by(|a, b| {
            b.started_at_ms
                .cmp(&a.started_at_ms)
                .then_with(|| a.request_id.cmp(&b.request_id))
        });
        rows
    }

    /// 打开工作台「请求记录」抽屉（先关闭所有其他右侧抽屉确保单抽屉互斥），可选聚焦并展开指定 `request_id`。
    pub fn open_trace_drawer(&mut self, focus_request_id: Option<String>) {
        self.close_all_right_drawers();
        self.trace_drawer_open = true;
        if let Some(req_id) = focus_request_id {
            if let Some(row) = self.trace_rows.iter().find(|r| r.request_id == req_id) {
                let hidden_by_filter = match self.trace_filter {
                    TraceFilter::All => false,
                    TraceFilter::Errors => !Self::trace_is_error(row),
                    TraceFilter::Fallback => !Self::trace_triggered_fallback(row),
                };
                if hidden_by_filter {
                    self.trace_filter = TraceFilter::All;
                }
            }
            self.expanded_trace_id = Some(req_id);
        }
    }

    /// 关闭工作台「请求记录」抽屉。
    pub fn close_trace_drawer(&mut self) {
        self.trace_drawer_open = false;
    }

    /// 切换「请求记录」抽屉的筛选维度。
    pub fn set_trace_filter(&mut self, filter: TraceFilter) {
        self.trace_filter = filter;
    }

    /// 展开或收起指定 `request_id` 的完整路由跳链详情。
    pub fn toggle_expanded_trace(&mut self, request_id: &str) {
        if self.expanded_trace_id.as_deref() == Some(request_id) {
            self.expanded_trace_id = None;
        } else {
            self.expanded_trace_id = Some(request_id.to_string());
        }
    }

    /// 生成单条请求记录的纯文本结构化摘要（供一键复制到剪贴板排查或分享）。
    pub fn format_trace_summary(row: &TraceRow) -> String {
        let mut lines = Vec::with_capacity(12);
        lines.push(format!("Request ID: {}", row.request_id));
        lines.push(format!(
            "Time: {}",
            Self::format_trace_hms(row.started_at_ms)
        ));
        lines.push(format!("Agent: {}", row.agent));
        let actual = row.actual_model.as_deref().unwrap_or(row.target.as_str());
        if actual != row.target {
            lines.push(format!("Model: {} -> {}", row.target, actual));
        } else {
            lines.push(format!("Model: {}", row.target));
        }
        lines.push(format!("Status: HTTP {}", row.status));
        let ttft_str = row
            .ttft_ms
            .map_or_else(|| "—".to_string(), |ms| format!("{ms}ms"));
        let tps_str = Self::trace_tokens_per_sec(row).map_or_else(
            || "—".to_string(),
            |tps| format!("{} tok/s", compact_tps_label(tps)),
        );
        lines.push(format!(
            "Timing: total {}ms | TTFT {ttft_str} | speed {tps_str}",
            row.total_ms
        ));
        if row.input_tokens.is_some() || row.output_tokens.is_some() {
            lines.push(format!(
                "Tokens: in {} / out {}",
                row.input_tokens
                    .map_or_else(|| "—".to_string(), |v| v.to_string()),
                row.output_tokens
                    .map_or_else(|| "—".to_string(), |v| v.to_string()),
            ));
        }
        if let Some(err) = row
            .error_summary
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            lines.push(format!("Error: {err}"));
        }
        if !row.hops.is_empty() {
            lines.push("Hops:".to_string());
            for (ix, hop) in row.hops.iter().enumerate() {
                let target_desc = if hop.target == "peer" {
                    format!("remote:{}", hop.peer_id.as_deref().unwrap_or("unknown"))
                } else {
                    hop.provider
                        .as_deref()
                        .or(hop.plugin.as_deref())
                        .unwrap_or(hop.target.as_str())
                        .to_string()
                };
                let model_part = hop
                    .model
                    .as_deref()
                    .map(|m| format!(" ({m})"))
                    .unwrap_or_default();
                let status_part = hop
                    .status
                    .map(|code| format!(" HTTP {code}"))
                    .unwrap_or_default();
                let detail_part = hop
                    .detail
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|d| format!(" — {d}"))
                    .unwrap_or_default();
                lines.push(format!(
                    "  {}. {target_desc}{model_part} -> {}{status_part} ({}ms){detail_part}",
                    ix + 1,
                    hop.outcome,
                    hop.latency_ms
                ));
            }
        }
        lines.join("\n")
    }
}

impl DesktopStore {
    /// 启动首次尚未探测本机 Agent 的离线演示仓库（用于验收与测试首屏隐私门禁流程）。
    pub fn new_demo_unprobed(mode: DemoMode, _cx: &mut Context<Self>) -> Self {
        Self {
            model: DesktopModel::new_demo_unprobed(mode),
            command_tx: None,
            _drain_task: None,
        }
    }

    /// 由用户显式确认后触发本机 Agent 目录只读探测。
    pub fn probe_local_agents(&mut self, cx: &mut Context<Self>) {
        if self.model.is_demo() {
            let _ = self.model.probe_local_agents_demo();
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
            return;
        }
        self.model.prefs.agents_probed = true;
        self.model.agents_probed_override = None;
        self.send_command(Command::ProbeLocalAgents);
        cx.notify();
    }

    /// 保存 Agent 的主模型与备用模型，并在需要时同步提交托管主备路由组至网关路由器。
    pub fn save_agent_primary_and_backup_models(
        &mut self,
        plugin_or_agent_id: &str,
        primary_model: Option<String>,
        backup_model: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some((plugin_id, policy, maybe_router)) = self
            .model
            .save_agent_primary_and_backup_models(plugin_or_agent_id, primary_model, backup_model)
        {
            if !self.model.is_demo() {
                self.send_command(Command::SaveAgentSyncPolicy { plugin_id, policy });
                if let Some(router_cfg) = maybe_router {
                    self.send_command(Command::SaveRouterConfig(router_cfg));
                }
            }
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
    }

    /// 打开工作台「请求记录」抽屉（可选聚焦并展开目标请求）。
    pub fn open_trace_drawer(&mut self, focus_request_id: Option<String>, cx: &mut Context<Self>) {
        self.model.open_trace_drawer(focus_request_id);
        cx.notify();
    }

    /// 关闭工作台「请求记录」抽屉。
    pub fn close_trace_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.is_trace_drawer_open() {
            self.model.close_trace_drawer();
            cx.notify();
        }
    }

    /// 切换「请求记录」抽屉的筛选维度。
    pub fn set_trace_filter(&mut self, filter: TraceFilter, cx: &mut Context<Self>) {
        if self.model.trace_filter() != filter {
            self.model.set_trace_filter(filter);
            cx.notify();
        }
    }

    /// 展开或收起指定请求记录详情。
    pub fn toggle_expanded_trace(&mut self, request_id: &str, cx: &mut Context<Self>) {
        self.model.toggle_expanded_trace(request_id);
        cx.notify();
    }

    /// 记录用户已复制请求摘要并发出提示条。
    pub fn notify_trace_copied(&mut self, request_id: &str, cx: &mut Context<Self>) {
        let _ = self.emit_toast(
            format!("已复制请求 {request_id} 摘要"),
            StatusTone::Neutral,
            cx,
        );
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::shell::NavTab;

    #[test]
    fn unprobed_privacy_gate_probes_into_private_agents() {
        let mut model = DesktopModel::new_demo_unprobed(DemoMode::Normal);
        assert!(!model.is_agents_probed());
        assert!(model.agents().is_empty());
        assert!(model.selected_agent().is_none());

        let count = model.probe_local_agents_demo();
        assert!(count >= 4);
        assert!(model.is_agents_probed());
        assert_eq!(model.agents().len(), count);
        assert!(
            model
                .agents()
                .iter()
                .all(|a| a.policy.mode == AgentOwnershipMode::Private),
            "首次探测到的全部本机 Agent 必须默认保持「不接管」"
        );
        assert_eq!(model.managed_agent_count().0, 0);
        assert!(model.selected_agent().is_some());
    }

    #[test]
    fn primary_and_backup_model_compiles_managed_route_group_with_translation() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);

        // 1. 为 Claude 设置跨供应商主备模型：主 claude-opus-4-6 + 备 gpt-5.4
        let res = model.save_agent_primary_and_backup_models(
            "agent-claude",
            Some("claude-opus-4-6".into()),
            Some("gpt-5.4".into()),
        );
        assert!(res.is_some());
        let (_, policy, router_opt) = res.expect("saved");
        assert_eq!(policy.default_model.as_deref(), Some("claude-opus-4-6"));
        assert_eq!(policy.backup_model.as_deref(), Some("gpt-5.4"));
        let router = router_opt.expect("compiled managed route group");

        let managed_name = DesktopModel::managed_agent_route_name("claude");
        let route = router
            .routes
            .iter()
            .find(|r| r.name == managed_name)
            .expect("managed route exists");
        assert!(route.allow_protocol_translation);
        assert_eq!(route.strategy, "failover");
        assert!(route.candidates.len() >= 2);
        assert_eq!(route.candidates[0].model, "claude-opus-4-6");
        assert_eq!(
            route.candidates.last().map(|c| c.model.as_str()),
            Some("gpt-5.4")
        );

        // 2. 支持远程节点模型作为备用模型，保留 target = "peer" 与 peer_id
        let res_remote = model.save_agent_primary_and_backup_models(
            "agent-claude",
            Some("claude-opus-4-6".into()),
            Some("hk-gpu/deepseek-r1".into()),
        );
        let (_, policy_remote, router_remote) = res_remote.expect("saved remote backup");
        assert_eq!(
            policy_remote.backup_model.as_deref(),
            Some("hk-gpu/deepseek-r1")
        );
        assert_eq!(
            model.remote_node_for_model("hk-gpu/deepseek-r1").as_deref(),
            Some("hk-gpu")
        );
        let remote_route = router_remote
            .expect("router updated for remote backup")
            .routes
            .into_iter()
            .find(|r| r.name == managed_name)
            .expect("managed route exists");
        let last = remote_route.candidates.last().expect("remote candidate");
        assert_eq!(last.target.as_deref(), Some("peer"));
        assert_eq!(last.peer_id.as_deref(), Some("hk-gpu"));
        assert_eq!(last.model, "deepseek-r1");

        // 3. 切回「自动（同名跨供应商）」时自动移除托管路由组
        let res_auto = model.save_agent_primary_and_backup_models(
            "agent-claude",
            Some("claude-opus-4-6".into()),
            None,
        );
        let (_, policy_auto, router_auto) = res_auto.expect("cleared backup");
        assert_eq!(policy_auto.backup_model, None);
        let cleaned = router_auto.expect("router cleaned");
        assert!(
            !cleaned.routes.iter().any(|r| r.name == managed_name),
            "切回自动同名跨供应商时应清理托管路由组"
        );
    }

    #[test]
    fn trace_filtering_focus_and_summary_formatting_cover_all_cases() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let (all_n, err_n, fb_n) = model.trace_counts();
        assert!(all_n >= 3);
        assert!(err_n >= 1, "Normal 演示集应包含错误追踪");
        assert!(fb_n >= 1, "Normal 演示集应包含触发备用的多跳追踪");

        model.set_trace_filter(TraceFilter::Errors);
        let errs = model.filtered_trace_rows("");
        assert_eq!(errs.len(), err_n);
        assert!(errs.iter().all(|r| DesktopModel::trace_is_error(r)));

        model.set_trace_filter(TraceFilter::Fallback);
        let fbs = model.filtered_trace_rows("");
        assert_eq!(fbs.len(), fb_n);
        assert!(
            fbs.iter()
                .all(|r| DesktopModel::trace_triggered_fallback(r))
        );

        // 若聚焦目标被当前筛选隐藏，open_trace_drawer 应自动切回 All 并展开该条
        model.open_trace_drawer(Some("req_demo_error_09".into()));
        assert!(model.is_trace_drawer_open());
        assert_eq!(model.trace_filter(), TraceFilter::All);
        assert_eq!(model.expanded_trace_id(), Some("req_demo_error_09"));

        // 关键词搜索命中错误与远程节点
        let matched = model.filtered_trace_rows("hk-gpu");
        assert!(!matched.is_empty());
        let summary = DesktopModel::format_trace_summary(matched[0]);
        assert!(summary.contains("Request ID:"));
        assert!(summary.contains("Hops:"));

        // Esc 遵循 Topmost First Rule 关闭请求记录抽屉
        assert!(model.handle_escape());
        assert!(!model.is_trace_drawer_open());

        // 最终状态语义校验：备用恢复的 HTTP 200 用 Warn，最终失败用 Err，历史正常 200 用 Neutral
        let fallback_row = model
            .trace_rows()
            .iter()
            .find(|r| r.request_id == "req_demo_fallback_08")
            .expect("fallback trace exists");
        assert_eq!(
            DesktopModel::trace_final_status_tone(fallback_row),
            StatusTone::Warn
        );
        let err_row = model
            .trace_rows()
            .iter()
            .find(|r| r.request_id == "req_demo_error_09")
            .expect("error trace exists");
        assert_eq!(
            DesktopModel::trace_final_status_tone(err_row),
            StatusTone::Err
        );
        let ok_row = model
            .trace_rows()
            .iter()
            .find(|r| {
                r.status == 200
                    && !DesktopModel::trace_triggered_fallback(r)
                    && !DesktopModel::trace_is_error(r)
            })
            .expect("normal 200 trace exists");
        assert_eq!(
            DesktopModel::trace_final_status_tone(ok_row),
            StatusTone::Neutral
        );

        // 单抽屉互斥：打开请求记录抽屉必须先关闭系统抽屉
        model.open_system_drawer(crate::ui::state::SystemSection::Network);
        assert!(model.system_drawer.is_some());
        model.open_trace_drawer(None);
        assert!(model.system_drawer.is_none());
        assert!(model.is_trace_drawer_open());
    }

    #[test]
    fn trace_recovered_by_fallback_counts_as_fallback_not_error() {
        let mut model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let mut row = model
            .trace_rows()
            .iter()
            .find(|r| r.status == 200 && !DesktopModel::trace_is_error(r))
            .expect("demo has a 200 trace")
            .clone();
        row.request_id = "req_recovered".into();
        row.status = 200;
        row.error_summary = None;
        row.cross_zone_fallback = false;
        row.hops = vec![
            zenpie_api::TraceHop {
                target: "provider".into(),
                provider: Some("anthropic".into()),
                status: Some(429),
                outcome: "failed".into(),
                ..Default::default()
            },
            zenpie_api::TraceHop {
                target: "provider".into(),
                provider: Some("openai".into()),
                status: Some(200),
                outcome: "ok".into(),
                ..Default::default()
            },
        ];
        let mut inline_retry = row.clone();
        inline_retry.request_id = "req_inline_retry".into();
        inline_retry.hops.truncate(1);
        model.trace_rows = vec![row.clone(), inline_retry.clone()];

        assert!(!DesktopModel::trace_is_error(&row));
        assert_eq!(
            DesktopModel::trace_final_status_tone(&row),
            StatusTone::Warn
        );
        assert!(!DesktopModel::trace_is_error(&inline_retry));
        assert_eq!(
            DesktopModel::trace_final_status_tone(&inline_retry),
            StatusTone::Warn
        );
        let (all_n, err_n, _) = model.trace_counts();
        assert_eq!((all_n, err_n), (2, 0));
        model.set_trace_filter(TraceFilter::Errors);
        assert!(model.filtered_trace_rows("").is_empty());
    }
}
