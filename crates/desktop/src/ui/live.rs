use std::collections::BTreeMap;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{
    LogEntry, MiddlewareBinding, MiddlewareErrorPolicy, NetworkZone, ObserverBinding,
    ObserverCircuitState, PeerHealth, PeerInfo, PipelineConfig, PipelineStatus, PipelineSurface,
    PluginUpdateStatus, PoolStatus, ProtocolLossyMode, ProtocolStatus, ProviderQuotaEntry,
    ProviderQuotaResponse, ProviderQuotaSnapshot, ProviderQuotaStatus, ProviderQuotaWindow,
    StorageStats, SyncResolutionChoice, SyncStatus,
};
use zenpie_decl::Targets;
use zenpie_x::ota::UpdateState;

use super::*;
use crate::federation::TraceRow;
use crate::matrix::{Capability, MatrixRow};
use crate::plugins::{
    ApprovalDialogModel, LocalPluginsSnapshot, PluginHost, RemoteCatalogSnapshot,
};
use crate::prefs::DesktopPrefs;
use crate::session::{self, Command, LiveAgentRow, LiveOverview, OtaSnapshot, Update};
use crate::updater::UpdatePreferences;
use zenpie_agent::Preview;

/// 逐行 Diff 的行类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum DiffKind {
    Context,
    Removed,
    Added,
}

/// 逐行 Diff 的一行结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct DiffLine {
    pub(super) kind: DiffKind,
    pub(super) text: String,
}

/// 基于 LCS 计算 `before` 与 `after` 的真实逐行增删对比（超出行数保护上限时回退为整块替换）。
pub(super) fn unified_diff_lines(before: Option<&str>, after: Option<&str>) -> Vec<DiffLine> {
    let old: Vec<&str> = before.map(|s| s.lines().collect()).unwrap_or_default();
    let new: Vec<&str> = after.map(|s| s.lines().collect()).unwrap_or_default();
    if old == new {
        return Vec::new();
    }
    const MAX_LCS_LINES: usize = 400;
    if old.len() > MAX_LCS_LINES || new.len() > MAX_LCS_LINES {
        let mut out = Vec::with_capacity(old.len() + new.len());
        for l in old {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: l.to_string(),
            });
        }
        for l in new {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: l.to_string(),
            });
        }
        return out;
    }
    let m = old.len();
    let n = new.len();
    let mut dp = vec![vec![0usize; n + 1]; m + 1];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            dp[i][j] = if old[i] == new[j] {
                dp[i + 1][j + 1] + 1
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < m && j < n {
        if old[i] == new[j] {
            out.push(DiffLine {
                kind: DiffKind::Context,
                text: old[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(DiffLine {
                kind: DiffKind::Removed,
                text: old[i].to_string(),
            });
            i += 1;
        } else {
            out.push(DiffLine {
                kind: DiffKind::Added,
                text: new[j].to_string(),
            });
            j += 1;
        }
    }
    while i < m {
        out.push(DiffLine {
            kind: DiffKind::Removed,
            text: old[i].to_string(),
        });
        i += 1;
    }
    while j < n {
        out.push(DiffLine {
            kind: DiffKind::Added,
            text: new[j].to_string(),
        });
        j += 1;
    }
    out
}

/// 命令面板动作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum PaletteAction {
    Goto(PageId),
    ToggleTheme,
    RefreshPlugins,
    CheckUpdates,
    RefreshAll,
}

/// 命令面板候选项。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct PaletteItem {
    pub(super) title: String,
    pub(super) subtitle: String,
    pub(super) keywords: String,
    pub(super) action: PaletteAction,
}

/// 按关键词（不区分大小写、多词 AND 匹配）过滤命令面板条目。
pub(super) fn filter_palette_items(query: &str, items: &[PaletteItem]) -> Vec<PaletteItem> {
    let terms: Vec<String> = query
        .split_whitespace()
        .map(str::to_lowercase)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        return items.to_vec();
    }
    items
        .iter()
        .filter(|item| {
            let hay = format!(
                "{} {} {}",
                item.title.to_lowercase(),
                item.subtitle.to_lowercase(),
                item.keywords.to_lowercase()
            );
            terms.iter().all(|t| hay.contains(t))
        })
        .cloned()
        .collect()
}

type RowKey = (String, String);
fn key(row: &MatrixRow) -> RowKey {
    (row.plugin_id.clone(), row.assignment.id.clone())
}

fn pipeline_status_to_config(status: &PipelineStatus) -> PipelineConfig {
    PipelineConfig {
        middlewares: status
            .middlewares
            .iter()
            .map(|m| MiddlewareBinding {
                plugin_id: m.plugin_id.clone(),
                enabled: m.enabled,
                surfaces: m.surfaces.clone(),
                on_error: m.on_error,
                timeout_ms: m.timeout_ms,
            })
            .collect(),
        observers: status
            .observers
            .iter()
            .map(|o| ObserverBinding {
                plugin_id: o.plugin_id.clone(),
                enabled: o.enabled,
                events: o.events.clone(),
                queue_capacity: o.queue_capacity,
                flush_interval_secs: o.flush_interval_secs,
                timeout_ms: o.timeout_ms,
            })
            .collect(),
    }
}

#[derive(Debug)]
pub(super) struct LiveMatrix {
    pub(super) tx: UnboundedSender<Command>,
    rows: Vec<MatrixRow>,
    agents: Vec<String>,
    selected: BTreeMap<String, String>,
    drafts: BTreeMap<RowKey, MatrixRow>,
    pub(super) overview: Option<LiveOverview>,
    pub(super) keypools: Vec<PoolStatus>,
    pub(super) peers: Vec<PeerInfo>,
    pub(super) logs: Vec<LogEntry>,
    pub(super) traces: Vec<TraceRow>,
    /// 供应商配额与余额快照（仅按需查询，绝不随 SSE 周期自动轮询）。
    pub(super) provider_quotas: Option<ProviderQuotaResponse>,
    /// 是否正在拉取供应商配额（刷新期间保留旧快照不闪空）。
    pub(super) provider_quotas_loading: bool,
    pub(super) pipeline: PipelineStatus,
    pub(super) protocol: ProtocolStatus,
    pub(super) log_filter: usize,
    pub(super) autostart: bool,
    pub(super) ota: Option<OtaSnapshot>,
    /// 本机已安装插件与独占槽位（瞬时就绪，永不被远端拉取阻塞，11 规范 §4.3）。
    pub(super) local_plugins: Option<LocalPluginsSnapshot>,
    /// 远端仓库目录缓存（独立状态槽，后台 SWR 增量更新）。
    pub(super) remote_catalog: Option<RemoteCatalogSnapshot>,
    /// 远端索引是否正在后台同步中（仅切换按钮轻文案，不清空列表）。
    pub(super) catalog_syncing: bool,
    /// `~/.zenpie/` 存储与缓存空间占用统计。
    pub(super) storage: Option<StorageStats>,
    /// 跨设备同步状态（13 规范 §8.3）。
    pub(super) sync: Option<SyncStatus>,
    /// 刚生成的一次性 `SyncKey` 恢复口令（仅本地展示，点击隐藏即清除）。
    pub(super) generated_sync_key: Option<String>,
    /// 桌面端 UI 持久化偏好（`config/desktop.json`）。
    pub(super) prefs: DesktopPrefs,
    pub(super) plugin_tab: usize,
    pub(super) approval: Option<ApprovalDialogModel>,
    pub(super) agent_rows: Vec<LiveAgentRow>,
    pub(super) agent_preview: Option<(String, Preview)>,
    pub(super) status: Status,
    pub(super) message: Option<String>,
}

impl LiveMatrix {
    fn current(&self, plugin: &str) -> Option<&MatrixRow> {
        let mut rows = self.rows.iter().filter(|r| r.plugin_id == plugin);
        self.selected
            .get(plugin)
            .and_then(|id| rows.clone().find(|r| &r.assignment.id == id))
            .or_else(|| rows.next())
    }
    fn edit(&mut self, plugin: &str, change: impl FnOnce(&mut MatrixRow)) {
        if let Some(current) = self.current(plugin).cloned() {
            let draft = self.drafts.entry(key(&current)).or_insert(current);
            change(draft);
        }
    }
    pub(super) fn plugin_update_count(&self) -> usize {
        self.local_plugins.as_ref().map_or(0, |s| s.update_count)
    }
}

fn format_bytes(bytes: u64) -> String {
    const KIB: u64 = 1024;
    const MIB: u64 = 1024 * 1024;
    const GIB: u64 = 1024 * 1024 * 1024;
    if bytes >= GIB {
        format!("{:.2} GiB", bytes as f64 / GIB as f64)
    } else if bytes >= MIB {
        format!("{:.1} MiB", bytes as f64 / MIB as f64)
    } else if bytes >= KIB {
        format!("{:.1} KiB", bytes as f64 / KIB as f64)
    } else {
        format!("{bytes} B")
    }
}

pub(super) fn format_synced_ago(ts: Option<u64>) -> String {
    let Some(ts) = ts else {
        return "尚未同步".into();
    };
    let elapsed = zenpie_x::now_unix_secs().saturating_sub(ts);
    if elapsed < 60 {
        "刚刚同步".into()
    } else if elapsed < 3600 {
        format!("上次同步：{} 分钟前", elapsed / 60)
    } else if elapsed < 86_400 {
        format!("上次同步：{} 小时前", elapsed / 3600)
    } else {
        format!("上次同步：{} 天前", elapsed / 86_400)
    }
}

fn visible_quota_entries(resp: &ProviderQuotaResponse) -> Vec<&ProviderQuotaEntry> {
    resp.entries
        .iter()
        .filter(|e| e.status != ProviderQuotaStatus::Unsupported)
        .collect()
}

fn quota_window_ratio(win: &ProviderQuotaWindow) -> Option<f32> {
    if let Some(pct) = win.usage_percent
        && pct.is_finite()
    {
        return Some((pct / 100.0).clamp(0.0, 1.0) as f32);
    }
    if let (Some(used), Some(limit)) = (win.used, win.limit)
        && used.is_finite()
        && limit.is_finite()
        && limit > 0.0
    {
        return Some((used / limit).clamp(0.0, 1.0) as f32);
    }
    None
}

fn primary_quota_max_ratio(snap: &ProviderQuotaSnapshot) -> f32 {
    snap.windows
        .iter()
        .filter(|w| !w.aside)
        .filter_map(quota_window_ratio)
        .fold(0.0_f32, f32::max)
}

fn format_quota_number(v: f64) -> String {
    if !v.is_finite() {
        return "-".into();
    }
    if (v - v.round()).abs() < 1e-6 {
        return format!("{}", v.round() as i64);
    }
    let abs = v.abs();
    let s = if abs >= 100.0 {
        format!("{v:.1}")
    } else if abs >= 1.0 {
        format!("{v:.2}")
    } else {
        format!("{v:.4}")
    };
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}

fn format_quota_money(amount: f64, currency: Option<&str>) -> String {
    let cur = currency.unwrap_or("").trim();
    if cur.eq_ignore_ascii_case("usd") || cur == "$" {
        let sign = if amount < 0.0 { "-" } else { "" };
        format!("{sign}${:.4}", amount.abs())
    } else if cur.eq_ignore_ascii_case("cny") || cur.eq_ignore_ascii_case("rmb") || cur == "¥" {
        let sign = if amount < 0.0 { "-" } else { "" };
        format!("{sign}¥{:.2}", amount.abs())
    } else if !cur.is_empty() {
        format!("{} {}", format_quota_number(amount), cur.to_uppercase())
    } else {
        format_quota_number(amount)
    }
}

fn format_quota_balance(snap: &ProviderQuotaSnapshot) -> Option<String> {
    if let Some(display) = snap
        .display
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Some(display.to_string());
    }
    snap.balance
        .map(|b| format_quota_money(b, snap.currency.as_deref().or(snap.unit.as_deref())))
}

fn format_quota_window_detail(win: &ProviderQuotaWindow, unit: Option<&str>) -> String {
    let unit_suffix = win
        .unit
        .as_deref()
        .or(unit)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|u| format!(" {u}"))
        .unwrap_or_default();
    let pct_str = win
        .usage_percent
        .filter(|p| p.is_finite())
        .or_else(|| {
            let (Some(u), Some(l)) = (win.used, win.limit) else {
                return None;
            };
            (u.is_finite() && l.is_finite() && l > 0.0).then_some(u / l * 100.0)
        })
        .map(|p| format!("{}%", format_quota_number(p)));

    match (win.used, win.limit) {
        (Some(u), Some(l)) => {
            let base = format!(
                "{} / {}{}",
                format_quota_number(u),
                format_quota_number(l),
                unit_suffix
            );
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (None, Some(l)) => {
            let base = format!("上限 {}{}", format_quota_number(l), unit_suffix);
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (Some(u), None) => {
            let base = format!("已用 {}{}", format_quota_number(u), unit_suffix);
            match pct_str {
                Some(p) => format!("{base} · {p}"),
                None => base,
            }
        }
        (None, None) => pct_str.unwrap_or_else(|| "—".into()),
    }
}

fn format_quota_reset(win: &ProviderQuotaWindow) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    if let Some(ts) = win
        .resets_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let compact = ts
            .strip_suffix('Z')
            .map(|s| format!("{} UTC", s.replace('T', " ")))
            .unwrap_or_else(|| ts.replace('T', " "));
        parts.push(format!("重置 {compact}"));
    }
    if let Some(rem) = win.remaining_resets {
        parts.push(format!("剩余 {rem} 次重置"));
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

impl ShellView {
    /// 连接本机网关，订阅能力分配、插件中心与插件状态变更。
    pub fn connect_local(&mut self, cx: &mut Context<Self>) {
        let (tx, mut updates) = session::connect();
        let start_on_usage = self.page == PageId::Usage;
        if start_on_usage {
            let _ = tx.send(Command::RefreshProviderQuotas);
        }
        self.capabilities.clear();
        self.nav = NavModel::build(&[]);
        self.live = Some(LiveMatrix {
            tx,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            overview: None,
            keypools: vec![],
            peers: vec![],
            logs: vec![],
            traces: vec![],
            provider_quotas: None,
            provider_quotas_loading: start_on_usage,
            pipeline: PipelineStatus::default(),
            protocol: ProtocolStatus::default(),
            log_filter: 0,
            autostart: false,
            ota: None,
            local_plugins: None,
            remote_catalog: None,
            catalog_syncing: false,
            storage: None,
            sync: None,
            generated_sync_key: None,
            prefs: DesktopPrefs::default(),
            plugin_tab: 1,
            approval: None,
            agent_rows: vec![],
            agent_preview: None,
            status: Status::Idle,
            message: Some("正在连接网关…".into()),
        });
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.recv().await {
                if this
                    .update(cx, |this, cx| {
                        let Some(live) = &mut this.live else { return };
                        match update {
                            Update::Snapshot(caps, rows, agents) => {
                                this.nav = NavModel::build(&caps);
                                this.capabilities = caps;
                                live.rows = rows;
                                live.agents = agents;
                                if live.status != Status::Ok {
                                    live.message = None;
                                }
                                live.status = Status::Ok;
                            }
                            Update::Overview(ov) => {
                                live.overview = Some(ov);
                            }
                            Update::KeyPools(pools) => {
                                live.keypools = pools;
                            }
                            Update::Peers(peers) => {
                                live.peers = peers;
                            }
                            Update::Logs(logs) => {
                                live.logs = logs;
                            }
                            Update::Traces(traces) => {
                                live.traces = traces;
                            }
                            Update::ProviderQuotas(quotas) => {
                                live.provider_quotas = Some(quotas);
                            }
                            Update::ProviderQuotasLoading(loading) => {
                                live.provider_quotas_loading = loading;
                            }
                            Update::Pipeline(pipeline) => {
                                live.pipeline = pipeline;
                            }
                            Update::Protocol(protocol) => {
                                live.protocol = protocol;
                            }
                            Update::Autostart(enabled) => {
                                live.autostart = enabled;
                            }
                            Update::Ota(ota) => {
                                if ota.topbar_hint.is_some() {
                                    this.ota_hint = ota.topbar_hint.clone();
                                }
                                live.ota = Some(ota);
                            }
                            Update::QuitApp => {
                                cx.quit();
                                return;
                            }
                            Update::Saved(row) => {
                                let id = key(&row);
                                if live.drafts.get(&id) == Some(&row) {
                                    live.drafts.remove(&id);
                                }
                                if let Some(saved) = live.rows.iter_mut().find(|r| key(r) == id) {
                                    *saved = row;
                                }
                                live.message = Some("分配已保存".into());
                            }
                            Update::LocalPlugins(local) => {
                                live.local_plugins = Some(local);
                            }
                            Update::RemoteCatalog(remote) => {
                                live.remote_catalog = Some(remote);
                            }
                            Update::CatalogSyncing(syncing) => {
                                live.catalog_syncing = syncing;
                            }
                            Update::Storage(stats) => {
                                live.storage = Some(stats);
                            }
                            Update::Sync(sync) => {
                                live.sync = Some(sync);
                            }
                            Update::GeneratedSyncKey(phrase) => {
                                live.generated_sync_key = Some(phrase);
                            }
                            Update::DesktopPrefs(prefs) => {
                                live.plugin_tab = prefs.plugin_center_tab.min(2);
                                live.selected = prefs.selections.clone();
                                live.prefs = prefs;
                            }
                            Update::Approval(dialog) => {
                                live.approval = Some(dialog);
                            }
                            Update::Agents(rows) => {
                                // 优先保留从 state/agent-sync-state.json 恢复的快照 ID，兼容内存态兜底
                                let snaps: BTreeMap<String, String> = live
                                    .agent_rows
                                    .iter()
                                    .filter_map(|r| {
                                        r.last_snapshot
                                            .as_ref()
                                            .map(|s| (r.plugin_id.clone(), s.clone()))
                                    })
                                    .collect();
                                live.agent_rows = rows
                                    .into_iter()
                                    .map(|mut r| {
                                        if r.last_snapshot.is_none() {
                                            r.last_snapshot = snaps.get(&r.plugin_id).cloned();
                                        }
                                        r
                                    })
                                    .collect();
                            }
                            Update::AgentPreview { plugin_id, preview } => {
                                live.agent_preview = Some((plugin_id, preview));
                            }
                            Update::AgentSynced {
                                plugin_id,
                                snapshot,
                            } => {
                                live.agent_preview = None;
                                if let Some(r) = live
                                    .agent_rows
                                    .iter_mut()
                                    .find(|r| r.plugin_id == plugin_id)
                                {
                                    r.last_snapshot = Some(snapshot);
                                }
                            }
                            Update::Notice(msg) => {
                                live.approval = None;
                                live.message = Some(msg);
                            }
                            Update::Error(message) => {
                                live.status = Status::Error;
                                live.message = Some(message);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn live_matrix(
        &self,
        live: &LiveMatrix,
        plugin: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let capability = self
            .capabilities
            .iter()
            .find(|entry| entry.plugin_id == plugin)
            .and_then(|entry| match entry.slot.as_str() {
                "mcp" => Some(Capability::Mcp),
                "skills" => Some(Capability::Skills),
                _ => None,
            });
        let add = capability.map(|capability| {
            let pid = plugin.to_owned();
            let tx = live.tx.clone();
            let agents = live.agents.clone();
            Button::new("add-hub-entry")
                .label(match capability {
                    Capability::Mcp => "从黄页添加 MCP",
                    Capability::Skills => "添加技能",
                })
                .primary()
                .on_click(move |_, window, cx| {
                    super::hub_drawer::open(
                        window,
                        cx,
                        capability,
                        pid.clone(),
                        tx.clone(),
                        agents.clone(),
                    );
                })
        });
        let Some(saved) = live.current(plugin) else {
            return self
                .padded()
                .gap(px(12.))
                .child(text(type_scale::BODY, p.text_secondary, "暂无可分配条目"))
                .children(add)
                .into_any_element();
        };
        let current = live.drafts.get(&key(saved)).unwrap_or(saved);
        let a = &current.assignment;
        let mut list = div()
            .w(px(size::MASTER_LIST_W))
            .h_full()
            .bg(c(p.sidebar))
            .border_r_1()
            .border_color(c(p.hairline))
            .p(px(8.))
            .gap(px(6.))
            .flex()
            .flex_col()
            .children(add);
        let mut entries = div()
            .id("hub-matrix-list")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll();
        for row in live.rows.iter().filter(|r| r.plugin_id == plugin) {
            let (pid, id) = key(row);
            let label = if row.assignment.label.is_empty() {
                id.clone()
            } else {
                row.assignment.label.clone()
            };
            entries = entries.child(
                Button::new(SharedString::from(format!("entry-{id}")))
                    .label(label)
                    .ghost()
                    .w_full()
                    .justify_start()
                    .when(id == a.id, |button| button.bg(c(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.selected.insert(pid.clone(), id.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        list = list.child(entries);
        let pid = plugin.to_owned();
        let mut body = self
            .padded()
            .flex_1()
            .gap(px(12.))
            .child(self.page_header(if a.label.is_empty() { &a.id } else { &a.label }))
            .child(
                Switch::new("enabled")
                    .label("启用")
                    .checked(a.enabled)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.edit(&pid, |r| r.assignment.enabled = *checked);
                        }
                        cx.notify();
                    })),
            );
        let specific = matches!(a.targets, Targets::Specific { .. });
        let pid = plugin.to_owned();
        body = body
            .child(text(type_scale::GROUP, p.text_primary, "分发给哪些 Agent"))
            .child(self.segmented(
                "scope",
                &["全局默认".into(), "指定 Agent".into()],
                usize::from(specific),
                move |this, i| {
                    if let Some(live) = &mut this.live {
                        live.edit(&pid, |r| match (i, &r.assignment.targets) {
                            (0, _) => r.assignment.targets = Targets::Global,
                            (_, Targets::Global) => {
                                r.assignment.targets = Targets::Specific { agents: vec![] }
                            }
                            _ => (),
                        });
                    }
                },
                cx,
            ));
        if let Targets::Specific { agents } = &a.targets {
            let mut available = live.agents.clone();
            available.extend(agents.iter().cloned());
            available.sort();
            available.dedup();
            for name in available {
                let pid = plugin.to_owned();
                body = body.child(
                    Checkbox::new(SharedString::from(format!("target-{name}")))
                        .label(name.clone())
                        .checked(agents.contains(&name))
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.edit(&pid, |r| {
                                    if let Targets::Specific { agents } = &mut r.assignment.targets
                                    {
                                        agents.retain(|x| x != &name);
                                        if *checked {
                                            agents.push(name.clone());
                                        }
                                    }
                                });
                            }
                            cx.notify();
                        })),
                );
            }
        }
        let pid = plugin.to_owned();
        body = body
            .child(text(type_scale::GROUP, p.text_primary, "加载模式"))
            .child(self.segmented(
                "load-mode",
                &["静态常驻".into(), "动态渐进".into()],
                usize::from(a.load_mode == LoadMode::Dynamic),
                move |this, i| {
                    if let Some(live) = &mut this.live {
                        live.edit(&pid, |r| {
                            r.assignment.load_mode = if i == 0 {
                                LoadMode::Static
                            } else {
                                LoadMode::Dynamic
                            }
                        });
                    }
                },
                cx,
            ));
        let id = key(saved);
        let save = current.clone();
        body = body.child(
            div()
                .flex()
                .gap(px(8.))
                .child(
                    Button::new("cancel")
                        .label("取消")
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.drafts.remove(&id);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("save")
                        .label("保存变更")
                        .primary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.message = Some(
                                    if live.tx.send(Command::SaveMatrix(save.clone())).is_ok() {
                                        "正在保存…"
                                    } else {
                                        "连接已关闭，分配尚未保存"
                                    }
                                    .into(),
                                );
                            }
                            cx.notify();
                        })),
                ),
        );
        div()
            .size_full()
            .flex()
            .child(list)
            .child(body)
            .into_any_element()
    }

    /// 将当前主题、页面、插件中心页签与选中态异步写入 `config/desktop.json`（不阻塞渲染帧，11 规范 §3.1）。
    pub(super) fn persist_prefs(&mut self) {
        let mode = self.mode;
        let page = self.page.clone();
        if let Some(live) = &mut self.live {
            live.prefs.set_theme_mode(mode);
            live.prefs.set_last_page(&page);
            live.prefs.plugin_center_tab = live.plugin_tab.min(2);
            live.prefs.selections = live.selected.clone();
            let _ = live.tx.send(Command::SaveDesktopPrefs(live.prefs.clone()));
        }
    }

    /// 实时「插件中心」（本地优先 + SWR，11-persistence-and-caching.md §4.1 / §5、05 规范 §6.3）。
    pub(super) fn live_plugins(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tabs = self.segmented(
            "plugin-center-tabs",
            &[
                "独占能力槽位".to_string(),
                "全部已安装".to_string(),
                "官方与社区仓库".to_string(),
            ],
            live.plugin_tab,
            |this, i| {
                if let Some(live) = &mut this.live {
                    live.plugin_tab = i;
                    if i == 2 {
                        // 切到仓库页签仅走非阻塞 SWR（Fresh TTL 内零网络，不清空已缓存列表）
                        let _ = live.tx.send(Command::SyncPlugins {
                            force: false,
                            mark_seen: true,
                        });
                    }
                }
                this.persist_prefs();
            },
            cx,
        );
        let sync_status = if live.catalog_syncing {
            "刷新中…".to_string()
        } else if let Some(remote) = &live.remote_catalog {
            let offline = remote.sources.iter().any(|s| s.outcome == "offline");
            if offline {
                format!("离线缓存 · {}", format_synced_ago(remote.last_synced_at))
            } else {
                format_synced_ago(remote.last_synced_at)
            }
        } else {
            "本地优先".to_string()
        };
        let header = div()
            .flex()
            .justify_between()
            .items_center()
            .child(self.page_header("插件中心"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(text(type_scale::SUB, p.text_secondary, sync_status))
                    .child(
                        Button::new("refresh-plugins")
                            .label(if live.catalog_syncing {
                                "刷新中…"
                            } else {
                                "刷新"
                            })
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SyncPlugins {
                                        force: true,
                                        mark_seen: live.plugin_tab == 2,
                                    });
                                }
                                cx.notify();
                            })),
                    ),
            );

        let mut col = self.padded().gap(px(14.)).child(header).child(tabs);

        if let Some(local) = &live.local_plugins
            && local.update_count > 0
        {
            col = col.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::SUB,
                        p.text_primary,
                        format!(
                            "检测到 {} 个已装插件有新版本，点击逐项审阅权限后更新",
                            local.update_count
                        ),
                    )),
            );
        }

        let mut list = div()
            .id("live-plugins-scroll")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.));

        match live.plugin_tab {
            0 => {
                if let Some(local) = &live.local_plugins {
                    for slot in &local.exclusive_slots {
                        list = list.child(
                            div()
                                .px(px(16.))
                                .py(px(12.))
                                .rounded(px(size::CARD_RADIUS))
                                .bg(c(p.elevated))
                                .border_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(text(
                                            type_scale::GROUP,
                                            p.text_primary,
                                            format!("{} · {}", slot.slot, slot.host.label()),
                                        ))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            format!(
                                                "候选：{}",
                                                if slot.candidates.is_empty() {
                                                    "未安装".to_string()
                                                } else {
                                                    slot.candidates.join(" / ")
                                                }
                                            ),
                                        )),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    if slot.active_id.is_some() {
                                        p.ok
                                    } else {
                                        p.text_secondary
                                    },
                                    slot.active_id.as_deref().unwrap_or("未激活").to_string(),
                                )),
                        );
                    }
                } else {
                    list = list.child(text(
                        type_scale::BODY,
                        p.text_secondary,
                        "正在读取本机独占槽位…",
                    ));
                }
            }
            1 => {
                if let Some(local) = &live.local_plugins {
                    if local.installed.is_empty() {
                        list = list.child(text(
                            type_scale::BODY,
                            p.text_secondary,
                            "当前尚未安装任何插件，可切换到「官方与社区仓库」安装。",
                        ));
                    }
                    for row in &local.installed {
                        let id_upd = row.id.clone();
                        let id_rb = row.id.clone();
                        let id_rm = row.id.clone();
                        let id_sw = row.id.clone();
                        let host = row.host;
                        let can_remove = host == PluginHost::Gateway;
                        let can_switch_exclusive = host == PluginHost::Gateway
                            && row
                                .slots
                                .iter()
                                .any(|s| matches!(s.as_str(), "router" | "mcp" | "skills"))
                            && !row.active;
                        let avail_ver = match &row.update {
                            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) => {
                                Some(latest.clone())
                            }
                            _ => None,
                        };
                        list = list.child(
                            div()
                                .px(px(16.))
                                .py(px(12.))
                                .rounded(px(size::CARD_RADIUS))
                                .bg(c(p.elevated))
                                .border_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(text(
                                            type_scale::GROUP,
                                            p.text_primary,
                                            format!("{}  v{}", row.id, row.version),
                                        ))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            format!(
                                                "{} · {} · {} · {}",
                                                row.host.label(),
                                                row.kind,
                                                row.slots.join(","),
                                                row.state_label
                                            ),
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .when(row.can_rollback, |d| {
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "rb-{}",
                                                    row.id
                                                )))
                                                .label("回退")
                                                .ghost()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(live) = &mut this.live {
                                                        let _ = live.tx.send(Command::Rollback {
                                                            id: id_rb.clone(),
                                                            host,
                                                        });
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when_some(avail_ver, |d, latest| {
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "upd-{}",
                                                    row.id
                                                )))
                                                .label(format!("更新至 v{latest}"))
                                                .primary()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(live) = &mut this.live {
                                                        let _ =
                                                            live.tx.send(Command::PreviewUpdate {
                                                                id: id_upd.clone(),
                                                                host,
                                                            });
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when(can_switch_exclusive, |d| {
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "sw-{}",
                                                    row.id
                                                )))
                                                .label("切换激活")
                                                .outline()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(live) = &mut this.live {
                                                        let _ = live.tx.send(
                                                            Command::SwitchExclusive {
                                                                id: id_sw.clone(),
                                                            },
                                                        );
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                        })
                                        .when(can_remove, |d| {
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "rm-{}",
                                                    row.id
                                                )))
                                                .label("卸载")
                                                .ghost()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(live) = &mut this.live {
                                                        let _ =
                                                            live.tx.send(Command::RemovePlugin {
                                                                id: id_rm.clone(),
                                                            });
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                        }),
                                ),
                        );
                    }
                } else {
                    list = list.child(text(
                        type_scale::BODY,
                        p.text_secondary,
                        "正在读取本机已安装插件…",
                    ));
                }
            }
            _ => {
                if let Some(remote) = &live.remote_catalog
                    && !remote.catalog.is_empty()
                {
                    for item in &remote.catalog {
                        let id = item.entry.id.clone();
                        let src = item.source_id.clone();
                        let host = item.host;
                        // 素净文字标注 `新上架`（05 规范 §6.3，禁用彩色营销角标）
                        let title = if item.new_in_registry {
                            format!("{} · 新上架", item.entry.id)
                        } else {
                            item.entry.id.clone()
                        };
                        list = list.child(
                            div()
                                .px(px(16.))
                                .py(px(12.))
                                .rounded(px(size::CARD_RADIUS))
                                .bg(c(p.elevated))
                                .border_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(text(type_scale::GROUP, p.text_primary, title))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            format!(
                                                "v{} · {} · {}",
                                                item.entry.version,
                                                item.host.label(),
                                                item.entry.description
                                            ),
                                        )),
                                )
                                .child(if item.installed {
                                    text(type_scale::SUB, p.text_secondary, "已安装")
                                        .into_any_element()
                                } else if let Some(reason) = &item.incompatible {
                                    text(type_scale::SUB, p.warn, reason.clone()).into_any_element()
                                } else {
                                    Button::new(SharedString::from(format!("inst-{id}")))
                                        .label("查看并安装")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            if let Some(live) = &mut this.live {
                                                let _ = live.tx.send(Command::PreviewInstall {
                                                    id: id.clone(),
                                                    source: Some(src.clone()),
                                                    host,
                                                });
                                            }
                                            cx.notify();
                                        }))
                                        .into_any_element()
                                }),
                        );
                    }
                } else {
                    let hint = if live.catalog_syncing {
                        "正在后台同步官方与社区仓库目录，本机已安装插件可正常使用…"
                    } else {
                        "本地尚无仓库索引缓存，点击右上角「刷新」拉取目录。"
                    };
                    list = list.child(text(type_scale::BODY, p.text_secondary, hint));
                }
            }
        }
        col = col.child(list);

        // 原生权限 Diff 审批确认框（系统级模态，插件不可伪造，05 规范 §6.3）
        let modal = live
            .approval
            .as_ref()
            .map(|dialog| self.approval_modal(dialog, cx));

        div()
            .relative()
            .size_full()
            .child(col)
            .when_some(modal, |wrap, m| wrap.child(m))
            .into_any_element()
    }

    fn approval_modal(
        &self,
        dialog: &ApprovalDialogModel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let ver_text = match &dialog.from_version {
            Some(from) => format!("v{from} → v{}", dialog.to_version),
            None => format!("首次安装 v{}", dialog.to_version),
        };
        let dialog_clone = dialog.clone();
        let sha_clone = dialog.new_combined_sha256.clone();

        let mut card = div()
            .w(px(540.))
            .p(px(20.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(if dialog.high_risk_amber {
                p.warn
            } else {
                p.hairline
            }))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(text(
                type_scale::H1,
                p.text_primary,
                format!("{} · {}", dialog.plugin_id, ver_text),
            ))
            .child(mono(
                p.text_secondary,
                format!("来源：{}", dialog.repository),
            ))
            .child(mono(
                p.text_secondary,
                format!("归档 SHA-256：{}", dialog.package_sha256),
            ))
            .child(mono(
                p.text_secondary,
                format!("联合 SHA-256：{}", dialog.new_combined_sha256),
            ))
            .child(hairline_h(p))
            .child(text(
                type_scale::BODY,
                if dialog.high_risk_amber {
                    p.warn
                } else {
                    p.text_primary
                },
                dialog.permission_summary(),
            ));

        for line in &dialog.permission_diffs {
            card = card.child(mono(
                p.warn,
                format!("+ [{}] {}", line.category, line.value),
            ));
        }

        card = card.child(
            div()
                .pt(px(8.))
                .flex()
                .justify_end()
                .gap(px(8.))
                .child(
                    Button::new("approval-cancel")
                        .label("取消")
                        .ghost()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.approval = None;
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("approval-confirm")
                        .label(dialog.primary_action)
                        .primary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::ConfirmApply {
                                    dialog: dialog_clone.clone(),
                                    confirmed_sha256: sha_clone.clone(),
                                });
                                live.approval = None;
                                live.message = Some("正在应用并热重载…".into());
                            }
                            cx.notify();
                        })),
                ),
        );

        div()
            .absolute()
            .inset_0()
            .bg(Hsla::black().opacity(0.35))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }

    /// 实时「Agent 接入」页与 `Plan-Only` Diff 审批抽屉（02-layout.md §4.2、01-architecture.md §5）。
    pub(super) fn live_agents(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let remote_scoped = matches!(&self.scope, InstanceScope::Node(id) if id != "local");
        let mut list = div()
            .id("live-agents-scroll")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.));

        if remote_scoped {
            list = list.child(
                div()
                    .p(px(12.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "D5 边界提示：当前视图已聚焦到远端无头节点，本机 Agent 配置文件同步仅适用于本机或联邦视图。",
                    )),
            );
        }

        if live.agent_rows.is_empty() {
            list = list.child(text(
                type_scale::BODY,
                p.text_secondary,
                "尚未安装本机 agent.* 插件，请前往「插件中心」安装 opencode / claude / codex / pi / dsh / zed。",
            ));
        } else {
            for row in &live.agent_rows {
                let pid_plan = row.plugin_id.clone();
                let pid_rb = row.plugin_id.clone();
                let snap = row.last_snapshot.clone();
                list = list.child(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .rounded(px(size::CARD_RADIUS))
                        .bg(c(p.elevated))
                        .border_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(text(
                                    type_scale::GROUP,
                                    p.text_primary,
                                    format!("{} · {}", row.plugin_id, row.name),
                                ))
                                .child(text(
                                    type_scale::SUB,
                                    if row.active { p.ok } else { p.text_secondary },
                                    format!(
                                        "v{} · {}",
                                        row.version,
                                        if row.active { "已激活" } else { "未启用" }
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .when_some(snap, |d, snap_id| {
                                    d.child(
                                        Button::new(SharedString::from(format!(
                                            "agent-rb-{}",
                                            row.plugin_id
                                        )))
                                        .label("一键回滚")
                                        .ghost()
                                        .compact()
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(live) = &mut this.live {
                                                    let _ =
                                                        live.tx.send(Command::RollbackAgentSync {
                                                            plugin_id: pid_rb.clone(),
                                                            snapshot: snap_id.clone(),
                                                        });
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "agent-plan-{}",
                                        row.plugin_id
                                    )))
                                    .label("预览 Diff")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::PlanAgentSync {
                                                plugin_id: pid_plan.clone(),
                                            });
                                            live.message = Some("正在生成 SyncPlan 预览…".into());
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            }
        }

        let main = self
            .padded()
            .flex_1()
            .gap(px(12.))
            .child(self.page_header("Agent 接入"))
            .child(list);

        let drawer = live.agent_preview.as_ref().map(|(pid, preview)| {
            let pid_apply = pid.clone();
            let preview_apply = preview.clone();
            let mut diff_box = div()
                .id("live-agent-diff")
                .flex_1()
                .overflow_y_scroll()
                .p(px(20.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    format!(
                        "变更预览（{} 个文件 · 自动创建还原快照）",
                        preview.changes.len()
                    ),
                ));
            for ch in &preview.changes {
                diff_box = diff_box.child(mono(p.text_primary, format!("▸ {}", ch.path)));
                let diff_lines = unified_diff_lines(ch.before.as_deref(), ch.after.as_deref());
                if diff_lines.is_empty() {
                    diff_box = diff_box.child(mono(p.text_secondary, "  （无内容变更）"));
                } else {
                    for dl in diff_lines.iter().take(48) {
                        let (color, prefix) = match dl.kind {
                            DiffKind::Context => (p.text_secondary, "  "),
                            DiffKind::Removed => (p.error, "- "),
                            DiffKind::Added => (p.ok, "+ "),
                        };
                        diff_box = diff_box.child(mono(color, format!("{prefix}{}", dl.text)));
                    }
                    if diff_lines.len() > 48 {
                        diff_box = diff_box.child(mono(
                            p.text_secondary,
                            format!("… 其余 {} 行已省略", diff_lines.len() - 48),
                        ));
                    }
                }
            }
            div()
                .w(px(size::DRAWER_W))
                .h_full()
                .flex()
                .flex_col()
                .bg(c(p.elevated))
                .border_l_1()
                .border_color(c(p.hairline))
                .child(
                    div()
                        .p(px(20.))
                        .flex()
                        .justify_between()
                        .border_b_1()
                        .border_color(c(p.hairline))
                        .child(text(type_scale::GROUP, p.text_primary, pid.clone()))
                        .child(
                            div()
                                .id("close-agent-preview")
                                .cursor_pointer()
                                .child(text(type_scale::SUB, p.text_secondary, "✕ 关闭"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        live.agent_preview = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(diff_box)
                .child(
                    div()
                        .p(px(16.))
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .child(Button::new("agent-cancel").label("取消").ghost().on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.agent_preview = None;
                                }
                                cx.notify();
                            }),
                        ))
                        .child(
                            Button::new("agent-apply")
                                .label("应用同步")
                                .primary()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::ApplyAgentSync {
                                            plugin_id: pid_apply.clone(),
                                            preview: preview_apply.clone(),
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        });

        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(drawer, |wrap, d| wrap.child(d))
            .into_any_element()
    }

    /// 实时「总览」页（02-layout.md §4.1）：网关状态、插件/Agent 计数、KeyPool 健康度与最近日志。
    pub(super) fn live_overview(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let header = div()
            .flex()
            .justify_between()
            .items_center()
            .child(self.page_header("总览"))
            .child(
                Button::new("overview-refresh")
                    .label("刷新状态")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RefreshAll);
                            live.message = Some("正在刷新运行状态…".into());
                        }
                        cx.notify();
                    })),
            );

        let (
            gw_val,
            gw_note,
            gw_status,
            inf_endpoint,
            adm_endpoint,
            plugins_val,
            agents_val,
            keys_val,
        ) = match &live.overview {
            Some(ov) => (
                if ov.status.safe_mode {
                    "安全模式".to_string()
                } else {
                    "运行中".to_string()
                },
                format!("v{} · 已运行 {}s", ov.status.version, ov.status.uptime_secs),
                if ov.status.safe_mode {
                    Status::Warn
                } else {
                    Status::Ok
                },
                format!("http://{}", ov.status.inference_addr),
                format!("http://{}", ov.status.admin_addr),
                format!("{} / {}", ov.active_plugins, ov.total_plugins),
                format!("{} 个", ov.agent_count),
                format!("{} / {}", ov.healthy_keys, ov.key_count),
            ),
            None if live.status == Status::Error => (
                "连接失败".to_string(),
                live.message
                    .clone()
                    .unwrap_or_else(|| "无法连接本机 zenpied".to_string()),
                Status::Error,
                "未连接".to_string(),
                "未连接".to_string(),
                "-".to_string(),
                "-".to_string(),
                "-".to_string(),
            ),
            None => (
                "连接中".to_string(),
                "等待本机 zenpied 响应".to_string(),
                Status::Idle,
                "连接中…".to_string(),
                "连接中…".to_string(),
                "-".to_string(),
                "-".to_string(),
                "-".to_string(),
            ),
        };

        let pool_count = live
            .overview
            .as_ref()
            .map_or(live.keypools.len(), |ov| ov.pool_count);
        let metrics_data = [
            ("网关状态", gw_val, gw_note, gw_status),
            (
                "已激活插件",
                plugins_val,
                format!("{} 个独占能力页", self.capabilities.len()),
                Status::Ok,
            ),
            (
                "本机 Agent",
                agents_val,
                "支持 Plan-Only 原子同步".to_string(),
                Status::Ok,
            ),
            (
                "健康凭据",
                keys_val,
                format!("{pool_count} 个 KeyPool"),
                if pool_count == 0 {
                    Status::Idle
                } else {
                    Status::Ok
                },
            ),
        ];

        let mut metrics = div()
            .flex()
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline));
        for (i, (label, val, note, st)) in metrics_data.into_iter().enumerate() {
            metrics = metrics.child(
                div()
                    .flex_1()
                    .p(px(16.))
                    .when(i > 0, |x| x.border_l_1().border_color(c(p.hairline)))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(text(type_scale::SUB, p.text_secondary, label))
                    .child(text(type_scale::METRIC, p.text_primary, val))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(p, st))
                            .child(text(type_scale::SUB, p.text_secondary, note)),
                    ),
            );
        }

        let endpoints = div()
            .p(px(16.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(text(type_scale::GROUP, p.text_primary, "本机网关端点"))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "推理面（OpenAI / Anthropic / Gemini / MCP）",
                    ))
                    .child(mono(p.text_primary, inf_endpoint)),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "管理面（Admin API / SSE）",
                    ))
                    .child(mono(p.text_primary, adm_endpoint)),
            );

        let quick = div()
            .flex()
            .gap(px(8.))
            .child(
                Button::new("ov-go-models")
                    .label("管理模型与 KeyPool")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Models);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("ov-go-agents")
                    .label("同步 Agent 配置")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Agents);
                        cx.notify();
                    })),
            )
            .child(
                Button::new("ov-go-plugins")
                    .label("浏览插件中心")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Plugins);
                        cx.notify();
                    })),
            );

        let mut recent = div().flex().flex_col().gap(px(6.)).child(text(
            type_scale::GROUP,
            p.text_primary,
            "最近网关日志",
        ));
        if live.logs.is_empty() {
            recent = recent.child(text(
                type_scale::SUB,
                p.text_secondary,
                "暂无日志记录，发起推理或插件调用后将实时更新。",
            ));
        } else {
            let rows: Vec<Vec<String>> = live
                .logs
                .iter()
                .take(8)
                .map(|l| vec![l.plugin.clone(), l.level.to_uppercase(), l.message.clone()])
                .collect();
            recent =
                recent.child(self.table(&["插件".into(), "级别".into(), "内容".into()], &rows));
        }

        let peer_section = if live.peers.is_empty() {
            None
        } else {
            let mut card = div()
                .p(px(16.))
                .rounded(px(size::CARD_RADIUS))
                .bg(c(p.elevated))
                .border_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    format!("对等联邦节点（{}）", live.peers.len()),
                ));
            for peer in &live.peers {
                let peer_status = match peer.health {
                    PeerHealth::Online => Status::Ok,
                    PeerHealth::Degraded => Status::Warn,
                    PeerHealth::Unreachable | _ => Status::Error,
                };
                let health_str = match peer.health {
                    PeerHealth::Online => "在线",
                    PeerHealth::Degraded => "降级",
                    PeerHealth::Unreachable | _ => "离线",
                };
                let lat = peer
                    .latency_ms
                    .map(|ms| format!("{ms}ms"))
                    .unwrap_or_else(|| "-".into());
                let pid_probe = peer.id.clone();
                card = card.child(
                    div()
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(p, peer_status))
                                .child(text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    format!("{} ({})", peer.name, peer.id),
                                ))
                                .child(text(
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "{} · {} · {} · {} 模型 · {} MCP",
                                        zone_label(peer.zone),
                                        health_str,
                                        lat,
                                        peer.model_count,
                                        peer.mcp_tool_count
                                    ),
                                )),
                        )
                        .child(
                            Button::new(SharedString::from(format!("ov-probe-{}", peer.id)))
                                .label("探活")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::ProbePeer {
                                            id: pid_probe.clone(),
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                );
            }
            Some(card)
        };

        self.padded()
            .id("live-overview-scroll")
            .overflow_y_scroll()
            .gap(px(16.))
            .child(header)
            .child(metrics)
            .child(endpoints)
            .when_some(peer_section, |d, sec| d.child(sec))
            .child(quick)
            .child(recent)
            .into_any_element()
    }

    /// 实时「模型与 KeyPool」页（02-layout.md §4.1 `KeyPoolEditor`）。
    pub(super) fn live_models(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let zone_tabs = vec![
            "全部".to_string(),
            "本机".to_string(),
            "内网".to_string(),
            "远端".to_string(),
        ];
        let zone_ctrl = self.segmented(
            "models-zone-filter",
            &zone_tabs,
            self.zone_filter,
            |this, idx| {
                this.zone_filter = idx;
            },
            cx,
        );
        let selected_zone = match self.zone_filter {
            1 => Some(NetworkZone::Local),
            2 => Some(NetworkZone::Intranet),
            3 => Some(NetworkZone::External),
            _ => None,
        };
        let header = div()
            .flex()
            .justify_between()
            .items_center()
            .child(self.page_header("模型与 KeyPool"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(zone_ctrl)
                    .child(
                        Button::new("models-refresh")
                            .label("刷新 KeyPool")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RefreshAll);
                                }
                                cx.notify();
                            })),
                    ),
            );

        let mut list = div()
            .id("live-models-scroll")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(12.));

        let show_local_pools = selected_zone.is_none() || selected_zone == Some(NetworkZone::Local);
        // 14 规范 §7.3：零插件极简态下折叠静默；仅当存在激活的独占 protocol 插件时在「模型与路由」内呈现协议转换控制区
        if live.protocol.active_plugin.is_some() {
            list = list.child(self.protocol_translation_card(live, cx));
        }
        // 12 规范 §5.3：零插件极简态下保持静默；仅当存在已注册中间件时在「模型与路由」内展示管线编排区
        if !live.pipeline.middlewares.is_empty() {
            list = list.child(self.pipeline_middleware_card(live, cx));
        }
        if !live.peers.is_empty() {
            let matching_peers: Vec<&PeerInfo> = live
                .peers
                .iter()
                .filter(|pr| selected_zone.is_none() || selected_zone == Some(pr.zone))
                .collect();
            if !matching_peers.is_empty() {
                let mut peer_models_card = div()
                    .p(px(14.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "对等节点远端模型目录（单跳汇聚）",
                    ));
                for pr in matching_peers {
                    let st = match pr.health {
                        PeerHealth::Online => Status::Ok,
                        PeerHealth::Degraded => Status::Warn,
                        PeerHealth::Unreachable | _ => Status::Error,
                    };
                    peer_models_card = peer_models_card.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(dot(p, st))
                                    .child(text(
                                        type_scale::BODY,
                                        p.text_primary,
                                        format!("{}（{}）", pr.name, zone_label(pr.zone)),
                                    )),
                            )
                            .child(mono(
                                p.text_secondary,
                                format!("{}/* · {} 个模型", pr.id, pr.model_count),
                            )),
                    );
                }
                list = list.child(peer_models_card);
            }
        }

        if !show_local_pools {
            if live.peers.iter().all(|pr| selected_zone != Some(pr.zone)) {
                list = list.child(
                    div()
                        .p(px(16.))
                        .rounded(px(size::CARD_RADIUS))
                        .bg(c(p.elevated))
                        .border_1()
                        .border_color(c(p.hairline))
                        .child(text(
                            type_scale::BODY,
                            p.text_secondary,
                            "当前安全域下暂无关联节点或 KeyPool。",
                        )),
                );
            }
        } else if live.keypools.is_empty() {
            let providers: Vec<String> = live
                .local_plugins
                .as_ref()
                .map(|s| {
                    s.installed
                        .iter()
                        .filter(|pl| pl.slots.iter().any(|sl| sl == "provider"))
                        .map(|pl| format!("{} (v{})", pl.id, pl.version))
                        .collect()
                })
                .unwrap_or_default();
            let note = if providers.is_empty() {
                "当前尚未配置任何 KeyPool，请先在「插件中心」安装 provider.* 插件并通过管理 API 或 CLI 添加凭据。"
                    .to_string()
            } else {
                format!(
                    "已检测到供应商插件：{}。当前尚无已配置的 KeyPool，可通过管理 API（POST /api/v1/keypools/{{plugin}}/{{pool}}/keys）添加凭据。",
                    providers.join("、")
                )
            };
            list = list.child(
                div()
                    .p(px(16.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .child(text(type_scale::BODY, p.text_secondary, note)),
            );
        } else {
            let strategies = ["random", "round_robin", "failover"];
            let strategy_labels = vec![
                "随机 (random)".to_string(),
                "轮询 (round_robin)".to_string(),
                "故障转移 (failover)".to_string(),
            ];
            for pool in &live.keypools {
                let selected_idx = strategies
                    .iter()
                    .position(|s| *s == pool.strategy)
                    .unwrap_or(0);
                let plugin_for_strat = pool.plugin.clone();
                let pool_for_strat = pool.pool.clone();
                let strat_ctrl = self.segmented(
                    &format!("kp-strat-{}-{}", pool.plugin, pool.pool),
                    &strategy_labels,
                    selected_idx,
                    move |this, idx| {
                        if let Some(live) = &mut this.live {
                            let chosen = strategies.get(idx).copied().unwrap_or("round_robin");
                            let _ = live.tx.send(Command::SetPoolStrategy {
                                plugin: plugin_for_strat.clone(),
                                pool: pool_for_strat.clone(),
                                strategy: chosen.to_string(),
                            });
                        }
                    },
                    cx,
                );

                let mut card = div()
                    .p(px(16.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(text(
                                        type_scale::GROUP,
                                        p.text_primary,
                                        format!("{} / {}", pool.plugin, pool.pool),
                                    ))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "共 {} 把 Key · 当前策略 {}",
                                            pool.keys.len(),
                                            pool.strategy
                                        ),
                                    )),
                            )
                            .child(strat_ctrl),
                    );

                for k in &pool.keys {
                    let st = match k.health.as_str() {
                        "healthy" => Status::Ok,
                        "cooldown" | "half_open" => Status::Warn,
                        _ => Status::Error,
                    };
                    let health_desc = match (k.health.as_str(), k.cooldown_secs) {
                        ("healthy", _) => "健康".to_string(),
                        ("cooldown", Some(sec)) => format!("冷却中 ({sec}s)"),
                        ("cooldown", None) => "冷却中".to_string(),
                        ("half_open", _) => "半开试探".to_string(),
                        _ => "鉴权失效 (401)".to_string(),
                    };
                    let plugin_rm = pool.plugin.clone();
                    let pool_rm = pool.pool.clone();
                    let key_id = k.id;
                    card = card.child(
                        div()
                            .pt(px(8.))
                            .border_t_1()
                            .border_color(c(p.hairline))
                            .flex()
                            .justify_between()
                            .items_center()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(10.))
                                    .child(dot(p, st))
                                    .child(text(type_scale::BODY, p.text_primary, k.label.clone()))
                                    .child(mono(p.text_secondary, k.masked.clone()))
                                    .child(text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "{health_desc} · 权重 {} · 优先级 {}",
                                            k.weight, k.priority
                                        ),
                                    )),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "kp-del-{}-{}-{key_id}",
                                    pool.plugin, pool.pool
                                )))
                                .label("删除")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RemovePoolKey {
                                                plugin: plugin_rm.clone(),
                                                pool: pool_rm.clone(),
                                                key_id,
                                            });
                                        }
                                        cx.notify();
                                    },
                                )),
                            ),
                    );
                }
                list = list.child(card);
            }
        }

        self.padded()
            .gap(px(12.))
            .child(header)
            .child(list)
            .into_any_element()
    }

    /// 实时「用量与日志」页（02-layout.md §4.4）：读取 `GET /api/v1/logs`（已打码）并支持按级别筛选。
    pub(super) fn live_usage(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let total = live.logs.len();
        let warns = live
            .logs
            .iter()
            .filter(|l| l.level.eq_ignore_ascii_case("warn"))
            .count();
        let errs = live
            .logs
            .iter()
            .filter(|l| l.level.eq_ignore_ascii_case("error"))
            .count();
        let plugins_seen: std::collections::BTreeSet<&str> =
            live.logs.iter().map(|l| l.plugin.as_str()).collect();

        let header = div()
            .flex()
            .justify_between()
            .items_center()
            .child(self.page_header("用量与日志"))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("usage-quota-refresh")
                            .label(if live.provider_quotas_loading {
                                "刷新配额中…"
                            } else {
                                "刷新配额"
                            })
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.provider_quotas_loading = true;
                                    let _ = live.tx.send(Command::RefreshProviderQuotas);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("usage-refresh")
                            .label("刷新日志")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RefreshAll);
                                }
                                cx.notify();
                            })),
                    ),
            );

        let filters = self.segmented(
            "usage-log-level",
            &[
                "全部".to_string(),
                "INFO".to_string(),
                "WARN".to_string(),
                "ERROR".to_string(),
            ],
            live.log_filter,
            |this, i| {
                if let Some(live) = &mut this.live {
                    live.log_filter = i;
                }
            },
            cx,
        );

        let filtered: Vec<Vec<String>> = live
            .logs
            .iter()
            .filter(|l| match live.log_filter {
                1 => l.level.eq_ignore_ascii_case("info"),
                2 => l.level.eq_ignore_ascii_case("warn"),
                3 => l.level.eq_ignore_ascii_case("error"),
                _ => true,
            })
            .take(120)
            .map(|l| {
                vec![
                    l.plugin.clone(),
                    l.level.to_uppercase(),
                    l.target.clone(),
                    l.message.clone(),
                ]
            })
            .collect();

        let summary = div()
            .flex()
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .flex_1()
                    .p(px(14.))
                    .flex()
                    .flex_col()
                    .child(text(type_scale::SUB, p.text_secondary, "缓冲日志"))
                    .child(text(type_scale::METRIC, p.text_primary, total.to_string())),
            )
            .child(
                div()
                    .flex_1()
                    .p(px(14.))
                    .border_l_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .child(text(type_scale::SUB, p.text_secondary, "涉及插件"))
                    .child(text(
                        type_scale::METRIC,
                        p.text_primary,
                        plugins_seen.len().to_string(),
                    )),
            )
            .child(
                div()
                    .flex_1()
                    .p(px(14.))
                    .border_l_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .child(text(type_scale::SUB, p.text_secondary, "告警 (WARN)"))
                    .child(text(type_scale::METRIC, p.warn, warns.to_string())),
            )
            .child(
                div()
                    .flex_1()
                    .p(px(14.))
                    .border_l_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .child(text(type_scale::SUB, p.text_secondary, "错误 (ERROR)"))
                    .child(text(type_scale::METRIC, p.error, errs.to_string())),
            );

        // 联邦请求追踪（08 规范 §6.2）：按 X-Zenpie-Request-Id 串起入口节点与对端节点的每一跳
        let trace_rows: Vec<Vec<String>> = live
            .traces
            .iter()
            .take(40)
            .map(|t| {
                let mut chain = t.chain.clone();
                if t.cross_zone_fallback {
                    chain.push_str("  ⚠ 跨安全域回退");
                }
                vec![
                    t.request_id.clone(),
                    if t.kind == "mcp" {
                        "MCP".into()
                    } else {
                        "推理".into()
                    },
                    t.target.clone(),
                    format!("{} · {}ms", t.status, t.total_ms),
                    chain,
                ]
            })
            .collect();
        let traces = div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "跨节点请求追踪（按 X-Zenpie-Request-Id 关联；对端节点需纳入「节点与联邦」直管才会展开其内部各跳）",
            ))
            .child(if trace_rows.is_empty() {
                text(
                    type_scale::BODY,
                    p.text_secondary,
                    "暂无请求记录，发起推理或 MCP 工具调用后点「刷新日志」。",
                )
                .into_any_element()
            } else {
                self.table(
                    &[
                        "请求 ID".into(),
                        "类型".into(),
                        "模型 / 工具".into(),
                        "状态 · 耗时".into(),
                        "调用链（每跳状态 · 延迟）".into(),
                    ],
                    &trace_rows,
                )
                .into_any_element()
            });

        let mut page = self
            .padded()
            .id("live-usage-scroll")
            .overflow_y_scroll()
            .gap(px(14.))
            .child(header)
            .child(summary)
            .when_some(self.provider_quota_card(live), |d, card| d.child(card));
        // 12 规范 §5.3：零插件极简态下静默；存在观察者插件时在「用量与日志」内展示观测器健康度与刷盘面板
        if !live.pipeline.observers.is_empty() {
            page = page.child(self.pipeline_observer_card(live, cx));
        }
        page.child(traces)
            .child(filters)
            .child(if filtered.is_empty() {
                text(
                    type_scale::BODY,
                    p.text_secondary,
                    "当前筛选条件下暂无日志。",
                )
                .into_any_element()
            } else {
                self.table(
                    &[
                        "插件".into(),
                        "级别".into(),
                        "目标".into(),
                        "消息（已脱敏）".into(),
                    ],
                    &filtered,
                )
                .into_any_element()
            })
            .into_any_element()
    }

    /// 供应商配额与余额卡片（02-layout.md §4.6）：过滤掉 `unsupported` 条目，零可见供应商时自动隐藏。
    fn provider_quota_card(&self, live: &LiveMatrix) -> Option<AnyElement> {
        let p = self.palette();
        let Some(resp) = &live.provider_quotas else {
            if !live.provider_quotas_loading {
                return None;
            }
            return Some(
                div()
                    .p(px(14.))
                    .rounded(px(size::CARD_RADIUS))
                    .bg(c(p.elevated))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(type_scale::GROUP, p.text_primary, "供应商配额与余额"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "正在查询供应商配额与余额…",
                    ))
                    .into_any_element(),
            );
        };

        let visible = visible_quota_entries(resp);
        if visible.is_empty() {
            return None;
        }

        let sync_note = if live.provider_quotas_loading {
            format!("{} · 刷新中…", format_synced_ago(Some(resp.fetched_at)))
        } else {
            format_synced_ago(Some(resp.fetched_at))
        };

        let mut card = div()
            .p(px(14.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(type_scale::GROUP, p.text_primary, "供应商配额与余额"))
                    .child(text(type_scale::SUB, p.text_secondary, sync_note)),
            );

        for entry in visible {
            let title = if entry.label.trim().is_empty() {
                entry.provider_id.clone()
            } else {
                entry.label.clone()
            };
            let id_tag = format!("{}/{}", entry.plugin_id, entry.provider_id);

            let (status_dot, tier_badge, right_badge) = match entry.status {
                ProviderQuotaStatus::Ok => {
                    let snap = entry.quota.as_ref();
                    let max_ratio = snap.map_or(0.0_f32, primary_quota_max_ratio);
                    let warn = snap.is_some_and(|s| {
                        s.healthy == Some(false)
                            || s.warning.as_deref().is_some_and(|w| !w.trim().is_empty())
                            || s.balance.is_some_and(|b| b < 0.0)
                            || max_ratio >= 0.85
                    });
                    let st = if warn { Status::Warn } else { Status::Ok };
                    let tier = snap.and_then(|s| {
                        s.tier
                            .as_deref()
                            .map(str::trim)
                            .filter(|t| !t.is_empty())
                            .map(ToOwned::to_owned)
                    });
                    let right = snap.and_then(|s| {
                        if let Some(bal) = format_quota_balance(s) {
                            let color = if s.balance.is_some_and(|b| b < 0.0) {
                                p.error
                            } else {
                                p.text_primary
                            };
                            Some(mono(color, bal))
                        } else {
                            s.account_status
                                .as_deref()
                                .map(str::trim)
                                .filter(|v| !v.is_empty())
                                .map(|v| text(type_scale::SUB, p.text_secondary, v.to_string()))
                        }
                    });
                    (st, tier, right)
                }
                ProviderQuotaStatus::Unconfigured => (
                    Status::Idle,
                    None,
                    Some(text(type_scale::SUB, p.text_secondary, "未配置")),
                ),
                ProviderQuotaStatus::Error => (
                    Status::Error,
                    None,
                    Some(text(type_scale::SUB, p.error, "查询失败")),
                ),
                ProviderQuotaStatus::Unsupported | _ => continue,
            };

            let mut header_left = div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(dot(p, status_dot))
                .child(text(type_scale::BODY, p.text_primary, title));
            if let Some(tier) = tier_badge {
                header_left = header_left.child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(c(p.canvas))
                        .border_1()
                        .border_color(c(p.hairline))
                        .child(text(type_scale::SUB, p.text_secondary, tier)),
                );
            }
            header_left = header_left.child(mono(p.text_secondary, id_tag));

            let mut item = div()
                .pt(px(10.))
                .border_t_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(12.))
                        .child(header_left)
                        .when_some(right_badge, |d, badge| d.child(badge)),
                );

            match entry.status {
                ProviderQuotaStatus::Ok => {
                    if let Some(snap) = &entry.quota {
                        if let Some(warn) = snap
                            .warning
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            item = item.child(text(type_scale::SUB, p.warn, format!("⚠ {warn}")));
                        }

                        let mut meta_parts: Vec<String> = Vec::new();
                        if let Some(top_up) = snap.top_up {
                            meta_parts.push(format!(
                                "充值余额 {}",
                                format_quota_money(top_up, snap.currency.as_deref())
                            ));
                        }
                        if let Some(bonus) = snap.bonus {
                            meta_parts.push(format!(
                                "赠金 {}",
                                format_quota_money(bonus, snap.currency.as_deref())
                            ));
                        }
                        if let Some(status) = snap
                            .account_status
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            && format_quota_balance(snap).is_some()
                        {
                            meta_parts.push(format!("状态 {status}"));
                        }
                        if let Some(exp) = snap
                            .expires_at
                            .as_deref()
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                        {
                            meta_parts.push(format!("到期 {}", exp.replace('T', " ")));
                        }
                        if !meta_parts.is_empty() {
                            item = item.child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                meta_parts.join(" · "),
                            ));
                        }

                        for win in &snap.windows {
                            let ratio = quota_window_ratio(win);
                            let detail = format_quota_window_detail(win, snap.unit.as_deref());
                            let reset = format_quota_reset(win);
                            let mut row =
                                div().flex().items_center().justify_between().gap(px(12.));
                            let mut left = div().flex().items_center().gap(px(10.)).child(
                                div().w(px(124.)).child(text(
                                    type_scale::SUB,
                                    p.text_secondary,
                                    win.name.clone(),
                                )),
                            );
                            if let Some(r) = ratio {
                                let bar_color = if r >= 0.95 {
                                    p.error
                                } else if r >= 0.80 {
                                    p.warn
                                } else {
                                    p.accent
                                };
                                let fill_w = (160.0_f32 * r).round().clamp(0.0, 160.0);
                                left = left.child(
                                    div()
                                        .w(px(160.))
                                        .h(px(6.))
                                        .rounded(px(3.))
                                        .bg(c(p.hairline))
                                        .child(
                                            div()
                                                .w(px(fill_w))
                                                .h(px(6.))
                                                .rounded(px(3.))
                                                .bg(c(bar_color)),
                                        ),
                                );
                            }
                            left = left.child(mono(p.text_primary, detail));
                            row = row.child(left).when_some(reset, |d, r| {
                                d.child(text(type_scale::SUB, p.text_secondary, r))
                            });
                            item = item.child(row);
                        }
                    }
                }
                ProviderQuotaStatus::Unconfigured => {
                    let mut hint = entry
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("尚未配置配额查询凭据，请在「模型与 KeyPool」补充对应凭据池。")
                        .to_string();
                    if let Some(pool) = entry
                        .quota_pool
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        && !hint.contains(pool)
                    {
                        hint.push_str(&format!("（凭据池：{}/{pool}）", entry.plugin_id));
                    }
                    item = item.child(text(type_scale::SUB, p.text_secondary, hint));
                }
                ProviderQuotaStatus::Error => {
                    let err = entry
                        .message
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("查询供应商配额失败，请稍后重试。");
                    item = item.child(text(type_scale::SUB, p.error, err.to_string()));
                }
                ProviderQuotaStatus::Unsupported | _ => {}
            }

            card = card.child(item);
        }

        Some(card.into_any_element())
    }

    fn protocol_translation_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let proto = &live.protocol;
        let plugin_label = proto.active_plugin.as_deref().unwrap_or("未激活");
        let gen_label = proto
            .generation
            .map(|g| format!("v{g}"))
            .unwrap_or_else(|| "—".into());
        let protocols_summary = proto
            .capabilities
            .as_ref()
            .filter(|c| !c.protocols.is_empty())
            .map(|c| {
                format!(
                    "{}（{} 条有向转换对）",
                    c.protocols.join(" ⇄ "),
                    c.pairs.len()
                )
            })
            .unwrap_or_else(|| "能力矩阵加载中…".into());
        let lossy_label = match proto.config.lossy_mode {
            ProtocolLossyMode::BestEffort => "尽力映射 (best_effort)",
            ProtocolLossyMode::Strict => "严格模式 (strict)",
        };
        let warn_hdr_label = if proto.config.expose_warning_header {
            "响应警告头：开"
        } else {
            "响应警告头：关"
        };

        div()
            .p(px(14.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("协议转换（独占槽位 · {plugin_label} {gen_label}）"),
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "活跃流 {}/{} · 成功 {} · 失败 {}",
                            proto.active_streams,
                            proto.max_instances,
                            proto.translations_ok,
                            proto.translations_failed
                        ),
                    )),
            )
            .child(text(type_scale::SUB, p.text_secondary, protocols_summary))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Button::new("protocol-toggle-lossy")
                            .label(format!("降级策略：{lossy_label}"))
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &this.live {
                                    let mut cfg = live.protocol.config.clone();
                                    cfg.lossy_mode = match cfg.lossy_mode {
                                        ProtocolLossyMode::BestEffort => ProtocolLossyMode::Strict,
                                        ProtocolLossyMode::Strict => ProtocolLossyMode::BestEffort,
                                    };
                                    let _ = live.tx.send(Command::SaveProtocol(cfg));
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("protocol-toggle-warn-header")
                            .label(warn_hdr_label)
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &this.live {
                                    let mut cfg = live.protocol.config.clone();
                                    cfg.expose_warning_header = !cfg.expose_warning_header;
                                    let _ = live.tx.send(Command::SaveProtocol(cfg));
                                }
                                cx.notify();
                            })),
                    ),
            )
    }

    fn pipeline_middleware_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let total = live.pipeline.middlewares.len();
        let mut card = div()
            .p(px(14.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "请求管线（中间件 · 按序洋葱执行）",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "{total} 个已编排 · 活跃句柄 {}",
                            live.pipeline.live_body_handles
                        ),
                    )),
            );

        for (idx, mw) in live.pipeline.middlewares.iter().enumerate() {
            let st = if !mw.active {
                Status::Idle
            } else if mw.error_count > 0 {
                Status::Warn
            } else if mw.enabled {
                Status::Ok
            } else {
                Status::Idle
            };
            let policy_label = match mw.on_error {
                MiddlewareErrorPolicy::FailClosed => "失败阻断 (fail_closed)",
                MiddlewareErrorPolicy::FailOpen | _ => "旁路放行 (fail_open)",
            };
            let has_inf = mw.surfaces.contains(&PipelineSurface::Inference);
            let has_mcp = mw.surfaces.contains(&PipelineSurface::Mcp);
            let surface_label = match (has_inf, has_mcp) {
                (true, true) => "推理 + MCP",
                (true, false) => "仅推理",
                (false, true) => "仅 MCP",
                (false, false) => "未订阅入口",
            };
            let mut row_controls = div().flex().items_center().gap(px(6.));
            if idx > 0 {
                row_controls = row_controls.child(
                    Button::new(SharedString::from(format!("mw-up-{}", mw.plugin_id)))
                        .label("上移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx < cfg.middlewares.len() && idx > 0 {
                                    cfg.middlewares.swap(idx - 1, idx);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            if idx + 1 < total {
                row_controls = row_controls.child(
                    Button::new(SharedString::from(format!("mw-down-{}", mw.plugin_id)))
                        .label("下移")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if idx + 1 < cfg.middlewares.len() {
                                    cfg.middlewares.swap(idx, idx + 1);
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );
            }
            row_controls = row_controls
                .child(
                    Button::new(SharedString::from(format!("mw-surface-{}", mw.plugin_id)))
                        .label(surface_label)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    let inf = item.surfaces.contains(&PipelineSurface::Inference);
                                    let mcp = item.surfaces.contains(&PipelineSurface::Mcp);
                                    item.surfaces = match (inf, mcp) {
                                        (true, true) => vec![PipelineSurface::Inference],
                                        (true, false) => vec![PipelineSurface::Mcp],
                                        _ => vec![PipelineSurface::Inference, PipelineSurface::Mcp],
                                    };
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("mw-policy-{}", mw.plugin_id)))
                        .label(policy_label)
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.on_error = match item.on_error {
                                        MiddlewareErrorPolicy::FailClosed => {
                                            MiddlewareErrorPolicy::FailOpen
                                        }
                                        MiddlewareErrorPolicy::FailOpen | _ => {
                                            MiddlewareErrorPolicy::FailClosed
                                        }
                                    };
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new(SharedString::from(format!("mw-toggle-{}", mw.plugin_id)))
                        .label(if mw.enabled { "已启用" } else { "已停用" })
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &this.live {
                                let mut cfg = pipeline_status_to_config(&live.pipeline);
                                if let Some(item) = cfg.middlewares.get_mut(idx) {
                                    item.enabled = !item.enabled;
                                    let _ = live.tx.send(Command::SavePipeline(cfg));
                                }
                            }
                            cx.notify();
                        })),
                );

            card = card.child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(mono(p.text_secondary, format!("#{}", idx + 1)))
                            .child(dot(p, st))
                            .child(text(type_scale::BODY, p.text_primary, mw.plugin_id.clone()))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "处理 {} · 短路 {} · 错误 {} · {}ms",
                                    mw.requests_processed,
                                    mw.short_circuited,
                                    mw.error_count,
                                    mw.timeout_ms
                                ),
                            )),
                    )
                    .child(row_controls),
            );
        }
        card
    }

    fn pipeline_observer_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let mut card = div()
            .p(px(14.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "观测器（Observers · 异步只读）",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("{} 个已订阅", live.pipeline.observers.len()),
                    )),
            );

        for (idx, obs) in live.pipeline.observers.iter().enumerate() {
            let (st, circuit_desc) = match obs.circuit_state {
                ObserverCircuitState::Open => (Status::Error, "已熔断"),
                ObserverCircuitState::HalfOpen => (Status::Warn, "半开探测"),
                ObserverCircuitState::Closed | _ => {
                    if !obs.active || !obs.enabled {
                        (Status::Idle, "未运行")
                    } else if obs.dropped_events > 0 {
                        (Status::Warn, "队列有丢弃")
                    } else {
                        (Status::Ok, "正常")
                    }
                }
            };
            let flush_id = obs.plugin_id.clone();
            card = card.child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(dot(p, st))
                            .child(text(type_scale::BODY, p.text_primary, obs.plugin_id.clone()))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!(
                                    "{circuit_desc} · 队列 {}/{} · 送达 {} · 丢弃 {} · 熔断丢弃 {} · 订阅 {} 类事件",
                                    obs.queued,
                                    obs.queue_capacity,
                                    obs.delivered_events,
                                    obs.dropped_events,
                                    obs.circuit_open_drops,
                                    obs.events.len()
                                ),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "obs-toggle-{}",
                                    obs.plugin_id
                                )))
                                .label(if obs.enabled { "已启用" } else { "已停用" })
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &this.live {
                                        let mut cfg = pipeline_status_to_config(&live.pipeline);
                                        if let Some(item) = cfg.observers.get_mut(idx) {
                                            item.enabled = !item.enabled;
                                            let _ = live.tx.send(Command::SavePipeline(cfg));
                                        }
                                    }
                                    cx.notify();
                                })),
                            )
                            .child(
                                Button::new(SharedString::from(format!(
                                    "obs-flush-{}",
                                    obs.plugin_id
                                )))
                                .label("立即刷盘 (Flush)")
                                .outline()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &this.live {
                                        let _ = live.tx.send(Command::FlushObserver {
                                            id: flush_id.clone(),
                                        });
                                    }
                                    cx.notify();
                                })),
                            ),
                    ),
            );
        }
        card
    }

    /// 实时「通用设置与 OTA 更新」页（02-layout.md §4.3、04-cicd-ota.md §5.6）。
    pub(super) fn live_settings(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let theme_idx = match self.mode {
            ThemeMode::Light => 0,
            ThemeMode::Dark => 1,
        };
        let gateway_addrs = match &live.overview {
            Some(o) => format!("{} · {}", o.status.inference_addr, o.status.admin_addr),
            None if live.status == Status::Error => "未连接（本机 zenpied 未就绪）".to_string(),
            None => "连接中…".to_string(),
        };

        let general = div()
            .p(px(16.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(text(type_scale::GROUP, p.text_primary, "常规与网关"))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(type_scale::BODY, p.text_primary, "外观主题"))
                    .child(self.segmented(
                        "settings-theme",
                        &["浅色".to_string(), "深色".to_string()],
                        theme_idx,
                        |this, idx| {
                            this.mode = if idx == 0 {
                                ThemeMode::Light
                            } else {
                                ThemeMode::Dark
                            };
                            this.persist_prefs();
                        },
                        cx,
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(text(type_scale::BODY, p.text_primary, "登录时自动启动"))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "写入当前用户级自启配置（LaunchAgent / systemd --user / HKCU Run）",
                            )),
                    )
                    .child(
                        Switch::new("settings-autostart")
                            .checked(live.autostart)
                            .on_click(cx.listener(|this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SetAutostart(*checked));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "推理面 / 管理面地址",
                    ))
                    .child(mono(p.text_primary, gateway_addrs)),
            );

        let prefs = live
            .ota
            .as_ref()
            .map(|o| o.prefs.clone())
            .unwrap_or_default();
        let auto_disabled = live.ota.as_ref().is_some_and(|o| o.auto_disabled);
        let ota_state = live
            .ota
            .as_ref()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);

        let state_text = match &ota_state {
            UpdateState::Idle => format!("当前版本 v{}（空闲）", env!("CARGO_PKG_VERSION")),
            UpdateState::Checking => "正在检查官方稳定版本…".to_string(),
            UpdateState::UpToDate => format!("当前已是最新版本 v{}", env!("CARGO_PKG_VERSION")),
            UpdateState::Available(offer) => {
                format!(
                    "发现新版本 v{}（资产：{}）",
                    offer.version, offer.asset_name
                )
            }
            UpdateState::Downloading { version } => {
                format!("正在下载并四重校验 v{version}…")
            }
            UpdateState::Ready(prep) => {
                format!("v{} 已校验就绪，点击「立即重启更新」原子切换", prep.version)
            }
            UpdateState::Failed(err) => format!("检查或下载失败：{err}"),
        };

        let prefs_auto_check = prefs.clone();
        let prefs_auto_dl = prefs.clone();

        let mut actions = div().flex().items_center().gap(px(8.)).child(
            Button::new("ota-check-now")
                .label("检查更新")
                .outline()
                .compact()
                .on_click(cx.listener(|this, _, _, cx| {
                    if let Some(live) = &mut this.live {
                        let _ = live.tx.send(Command::OtaCheck);
                        live.message = Some("正在检查客户端更新…".into());
                    }
                    cx.notify();
                })),
        );

        match &ota_state {
            UpdateState::Available(offer) => {
                let offer_dl = offer.clone();
                actions = actions.child(
                    Button::new("ota-download-now")
                        .label(format!("下载更新 v{}", offer.version))
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaDownload(offer_dl.clone()));
                                live.message = Some("正在下载并校验更新包…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            UpdateState::Ready(_) => {
                actions = actions.child(
                    Button::new("ota-restart-apply")
                        .label("立即重启更新")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::OtaRestartAndApply);
                                live.message = Some("正在排空网关并应用更新…".into());
                            }
                            cx.notify();
                        })),
                );
            }
            _ => {}
        }

        let ota_card = div()
            .p(px(16.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(12.))
            .child(text(
                type_scale::GROUP,
                p.text_primary,
                "软件更新（纯 Rust OTA）",
            ))
            .child(text(type_scale::SUB, p.text_secondary, state_text))
            .when(auto_disabled, |d| {
                d.child(text(
                    type_scale::SUB,
                    p.warn,
                    "当前处于开发调试构建或设置了 ZENPIE_NO_UPDATE=1，自动检查已豁免。",
                ))
            })
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "启动与每日自动检查更新",
                    ))
                    .child(
                        Switch::new("ota-auto-check")
                            .checked(prefs.auto_check)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let next = UpdatePreferences {
                                        auto_check: *checked,
                                        auto_download: prefs_auto_check.auto_download,
                                    };
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "发现新版时自动后台下载（仍需手动点击重启）",
                    ))
                    .child(
                        Switch::new("ota-auto-download")
                            .checked(prefs.auto_download)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let next = UpdatePreferences {
                                        auto_check: prefs_auto_dl.auto_check,
                                        auto_download: *checked,
                                    };
                                    let _ = live.tx.send(Command::SetUpdatePrefs(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(actions);

        let (instance_id_val, local_zone_val) = live
            .overview
            .as_ref()
            .map(|o| {
                let iid = if o.status.instance_id.is_empty() {
                    "-".to_string()
                } else {
                    o.status.instance_id.clone()
                };
                (iid, zone_label(o.status.zone).to_string())
            })
            .unwrap_or_else(|| ("-".into(), "本机".into()));

        let mut federation_card = div()
            .p(px(16.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(text(type_scale::GROUP, p.text_primary, "节点与对等联邦"))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "本机实例 ID · 安全域",
                    ))
                    .child(mono(
                        p.text_primary,
                        format!("{instance_id_val} · {local_zone_val}"),
                    )),
            );
        if live.peers.is_empty() {
            federation_card = federation_card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "当前为单机模式，未关联对等节点。可通过 `zenpied peers add` 或管理 API `/api/v1/peers` 添加内网/远端节点。",
            ));
        } else {
            for peer in &live.peers {
                let pid_probe = peer.id.clone();
                let pid_rm = peer.id.clone();
                let st = match peer.health {
                    PeerHealth::Online => Status::Ok,
                    PeerHealth::Degraded => Status::Warn,
                    PeerHealth::Unreachable | _ => Status::Error,
                };
                federation_card = federation_card.child(
                    div()
                        .pt(px(8.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(p, st))
                                .child(text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    format!("{}（{}）", peer.name, zone_label(peer.zone)),
                                ))
                                .child(mono(p.text_secondary, peer.inference_url.clone())),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "set-probe-{}",
                                        peer.id
                                    )))
                                    .label("探测")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ProbePeer {
                                                id: pid_probe.clone(),
                                            });
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "set-rm-peer-{}",
                                        peer.id
                                    )))
                                    .label("移除")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live
                                                .tx
                                                .send(Command::RemovePeer { id: pid_rm.clone() });
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            }
        }

        let storage_card = {
            let home_dir = live
                .storage
                .as_ref()
                .map(|s| s.home_dir.clone())
                .unwrap_or_else(|| "~/.zenpie".into());
            let source_size = live
                .storage
                .as_ref()
                .map(|s| format_bytes(s.source_bytes))
                .unwrap_or_else(|| "—".into());
            let cache_size = live
                .storage
                .as_ref()
                .map(|s| format_bytes(s.cache_bytes))
                .unwrap_or_else(|| "—".into());
            let logs_size = live
                .storage
                .as_ref()
                .map(|s| format_bytes(s.logs_bytes))
                .unwrap_or_else(|| "—".into());
            div()
                .p(px(16.))
                .rounded(px(size::CARD_RADIUS))
                .bg(c(p.elevated))
                .border_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    "存储与缓存（本地优先）",
                ))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(text(type_scale::SUB, p.text_secondary, "统一数据根目录"))
                        .child(mono(p.text_primary, home_dir)),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "用户真源（config/ + data/） · 缓存（cache/） · 日志（logs/）",
                        ))
                        .child(mono(
                            p.text_primary,
                            format!("{source_size} · {cache_size} · {logs_size}"),
                        )),
                )
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "仅清空 cache/ 可重建文件，严格保留配置、凭据与已读基线",
                        ))
                        .child(
                            Button::new("settings-clear-cache")
                                .label("清理缓存")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::ClearCache);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        };

        let sync_card = self.settings_sync_card(live, cx);

        self.padded()
            .id("live-settings-scroll")
            .overflow_y_scroll()
            .gap(px(16.))
            .child(self.page_header("通用设置"))
            .child(general)
            .child(storage_card)
            .child(sync_card)
            .child(federation_card)
            .child(ota_card)
            .into_any_element()
    }

    /// 「设置 → 跨设备同步（私有 Git 仓库）」卡片（13-cross-device-sync.md §8.3，零侧边栏膨胀）。
    fn settings_sync_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let sync = live.sync.clone().unwrap_or_default();
        let git_desc = if sync.git_available {
            sync.git_version
                .clone()
                .unwrap_or_else(|| "已检测到系统 git".into())
        } else {
            "未检测到 `git` 命令，请安装后使用跨设备同步".into()
        };
        let remote_desc = if sync.config.remote_url.is_empty() {
            "尚未绑定私有仓库（可通过 `zenpied sync init <url>` 绑定）".into()
        } else {
            format!("{} ({})", sync.config.remote_url, sync.config.branch)
        };
        let fp_desc = if sync.config.sync_secrets {
            match &sync.config.sync_key_fingerprint {
                Some(fp) => format!("已开启 E2EE（指纹 {fp}）"),
                None => "已开启 E2EE，但缺少 SyncKey（需生成或录入）".into(),
            }
        } else {
            "已关闭（默认零密文上传）".into()
        };
        let cfg_for_toggle = sync.config.clone();
        let cfg_for_secrets = sync.config.clone();
        let cfg_for_gen_key = sync.config.clone();

        let mut card = div()
            .p(px(16.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "跨设备同步（私有 Git 仓库）",
                    ))
                    .child(text(
                        type_scale::SUB,
                        if sync.git_available {
                            p.text_secondary
                        } else {
                            p.warn
                        },
                        git_desc,
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(type_scale::SUB, p.text_secondary, "私有仓库与分支"))
                    .child(mono(p.text_primary, remote_desc)),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(type_scale::SUB, p.text_secondary, "同步状态"))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "{} · 待拉取 {} · 待推送 {} · 冲突 {}",
                            format_synced_ago(sync.last_synced_at),
                            sync.remote_ahead.len(),
                            sync.local_ahead.len(),
                            sync.conflicts.len()
                        ),
                    )),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "启用跨设备同步（默认关闭，手动优先）",
                    ))
                    .child(
                        Switch::new("settings-sync-enabled")
                            .checked(sync.enabled)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let mut next = cfg_for_toggle.clone();
                                    next.enabled = *checked;
                                    let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                }
                                cx.notify();
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(text(
                                type_scale::BODY,
                                p.text_primary,
                                "端到端加密同步凭据（enc:sync:v1:）",
                            ))
                            .child(text(type_scale::SUB, p.text_secondary, fp_desc)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Button::new("sync-gen-key")
                                    .label("生成 SyncKey")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let mut next = cfg_for_gen_key.clone();
                                            next.sync_secrets = true;
                                            next.generate_sync_key = true;
                                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                        }
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Switch::new("settings-sync-secrets")
                                    .checked(sync.config.sync_secrets)
                                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let mut next = cfg_for_secrets.clone();
                                            next.sync_secrets = *checked;
                                            let _ = live.tx.send(Command::SyncUpdateConfig(next));
                                        }
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        if let Some(phrase) = &live.generated_sync_key {
            card = card.child(
                div()
                    .p(px(10.))
                    .rounded(px(6.))
                    .bg(c(p.canvas))
                    .border_1()
                    .border_color(c(p.warn))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(text(
                                type_scale::SUB,
                                p.warn,
                                "一次性 SyncKey 恢复口令（请妥善抄存，其他设备录入后方可解密凭据）：",
                            ))
                            .child(mono(p.text_primary, phrase.clone())),
                    )
                    .child(
                        Button::new("sync-hide-key")
                            .label("我已保存")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.generated_sync_key = None;
                                }
                                cx.notify();
                            })),
                    ),
            );
        }

        if !sync.pending_install_plugins.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "同步发现 {} 个待确认插件（{}），请在「插件中心」审阅权限与 SHA-256 后安装启用。",
                    sync.pending_install_plugins.len(),
                    sync.pending_install_plugins.join("、")
                ),
            ));
        }
        if !sync.pending_sync_agents.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.warn,
                format!(
                    "Profile 已更新，受影响 Agent（{}）已标为 PendingSync，请在「Agent 接入」确认 SyncPlan Diff 后落盘。",
                    sync.pending_sync_agents.join("、")
                ),
            ));
        }

        // 三方并发冲突逐项裁决面板（绝不提供一键盲目全覆盖）
        if !sync.conflicts.is_empty() {
            let mut conflicts_box = div()
                .p(px(10.))
                .rounded(px(6.))
                .bg(c(p.canvas))
                .border_1()
                .border_color(c(p.error))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(
                    type_scale::BODY,
                    p.error,
                    format!(
                        "发现 {} 项并发冲突（已暂停写入，请逐文件裁决）：",
                        sync.conflicts.len()
                    ),
                ));
            for citem in &sync.conflicts {
                let p_keep = citem.path.clone();
                let p_accept = citem.path.clone();
                conflicts_box = conflicts_box.child(
                    div()
                        .pt(px(6.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(mono(p.text_primary, citem.path.clone()))
                                .child(text(
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!(
                                        "Local: {} | Remote: {}",
                                        citem
                                            .local_hash
                                            .as_deref()
                                            .map_or("—", |h| &h[..h.len().min(8)]),
                                        citem
                                            .remote_hash
                                            .as_deref()
                                            .map_or("—", |h| &h[..h.len().min(8)]),
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sync-keep-{}",
                                        citem.path
                                    )))
                                    .label("保留本地")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::SyncResolve {
                                                path: p_keep.clone(),
                                                choice: SyncResolutionChoice::KeepLocal,
                                            });
                                        }
                                        cx.notify();
                                    })),
                                )
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "sync-accept-{}",
                                        citem.path
                                    )))
                                    .label("采纳远端")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::SyncResolve {
                                                path: p_accept.clone(),
                                                choice: SyncResolutionChoice::AcceptRemote,
                                            });
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            }
            card = card.child(conflicts_box);
        }

        card.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .child(
                    Button::new("sync-fetch")
                        .label("检查远端更新")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncFetch);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("sync-pull-apply")
                        .label("拉取并应用")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncPull { apply: true });
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("sync-push")
                        .label("推送本地变更")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncPush);
                            }
                            cx.notify();
                        })),
                ),
        )
    }

    /// 构造命令面板（⌘K / Ctrl+K）全部候选项。
    pub(super) fn command_palette_items(&self) -> Vec<PaletteItem> {
        let mut items = vec![
            PaletteItem {
                title: "总览".into(),
                subtitle: "查看网关运行状态与健康摘要".into(),
                keywords: "overview dashboard home status".into(),
                action: PaletteAction::Goto(PageId::Overview),
            },
            PaletteItem {
                title: "模型与 KeyPool".into(),
                subtitle: "管理供应商凭据池与负载均衡策略".into(),
                keywords: "models providers keypool keys strategy".into(),
                action: PaletteAction::Goto(PageId::Models),
            },
            PaletteItem {
                title: "Agent 接入".into(),
                subtitle: "预览 Diff、原子同步与一键回滚本机 Agent".into(),
                keywords: "agents sync diff claude codex opencode zed".into(),
                action: PaletteAction::Goto(PageId::Agents),
            },
            PaletteItem {
                title: "插件中心".into(),
                subtitle: "独占槽位、已安装插件与官方/社区仓库".into(),
                keywords: "plugins registry install update rollback".into(),
                action: PaletteAction::Goto(PageId::Plugins),
            },
            PaletteItem {
                title: "用量与日志".into(),
                subtitle: "查看网关与插件脱敏日志".into(),
                keywords: "usage logs metrics".into(),
                action: PaletteAction::Goto(PageId::Usage),
            },
            PaletteItem {
                title: "通用设置".into(),
                subtitle: "主题、开机自启与纯 Rust OTA 更新".into(),
                keywords: "settings theme autostart ota update".into(),
                action: PaletteAction::Goto(PageId::Settings),
            },
        ];
        for cap in &self.capabilities {
            items.push(PaletteItem {
                title: format!("能力中心 · {}", cap.label),
                subtitle: format!("{}（{} 槽位）", cap.plugin_id, cap.slot),
                keywords: format!("capability {} {}", cap.plugin_id, cap.slot),
                action: PaletteAction::Goto(PageId::Capability(cap.plugin_id.clone())),
            });
        }
        items.push(PaletteItem {
            title: "切换深色 / 浅色主题".into(),
            subtitle: "立即切换界面外观".into(),
            keywords: "theme dark light".into(),
            action: PaletteAction::ToggleTheme,
        });
        if self.live.is_some() {
            items.push(PaletteItem {
                title: "刷新插件索引".into(),
                subtitle: "拉取官方与已订阅社区仓库的 registry.json".into(),
                keywords: "refresh plugins index discover".into(),
                action: PaletteAction::RefreshPlugins,
            });
            items.push(PaletteItem {
                title: "检查客户端更新".into(),
                subtitle: "只读 HTTPS 查询官方最新稳定版".into(),
                keywords: "check ota update version".into(),
                action: PaletteAction::CheckUpdates,
            });
            items.push(PaletteItem {
                title: "刷新全部运行状态".into(),
                subtitle: "同步网关状态、KeyPool 与日志".into(),
                keywords: "refresh reload status logs".into(),
                action: PaletteAction::RefreshAll,
            });
        }
        items
    }

    pub(super) fn execute_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_selected = 0;
        match action {
            PaletteAction::Goto(page) => {
                self.goto(page);
                self.drawer = false;
            }
            PaletteAction::ToggleTheme => {
                self.mode = match self.mode {
                    ThemeMode::Light => ThemeMode::Dark,
                    ThemeMode::Dark => ThemeMode::Light,
                };
                apply_theme(self.mode, Some(window), cx);
                self.persist_prefs();
            }
            PaletteAction::RefreshPlugins => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SyncPlugins {
                        force: true,
                        mark_seen: false,
                    });
                    live.message = Some("正在同步插件索引…".into());
                }
            }
            PaletteAction::CheckUpdates => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::OtaCheck);
                    live.message = Some("正在检查客户端更新…".into());
                }
            }
            PaletteAction::RefreshAll => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::RefreshAll);
                    live.message = Some("正在刷新运行状态…".into());
                }
            }
        }
        cx.notify();
    }

    /// ⌘K / Ctrl+K 命令面板模态层。
    pub(super) fn command_palette_overlay(&self, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let all = self.command_palette_items();
        let filtered = filter_palette_items(&self.palette_query, &all);
        let selected = self.palette_selected.min(filtered.len().saturating_sub(1));

        let query_display = if self.palette_query.is_empty() {
            "输入页面、插件或动作关键词（↑↓ 移动，Enter 执行，Esc 关闭）…".to_string()
        } else {
            self.palette_query.clone()
        };
        let query_color = if self.palette_query.is_empty() {
            p.text_secondary
        } else {
            p.text_primary
        };

        let mut list = div()
            .id("palette-list")
            .max_h(px(320.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(4.));

        if filtered.is_empty() {
            list = list.child(div().p(px(12.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "未找到匹配条目",
            )));
        } else {
            for (idx, item) in filtered.into_iter().enumerate() {
                let is_sel = idx == selected;
                let act = item.action.clone();
                list = list.child(
                    div()
                        .id(SharedString::from(format!("palette-item-{idx}")))
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(is_sel, |d| d.bg(c(p.hover)))
                        .hover(|d| d.bg(c(p.hover)))
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(text(
                            type_scale::BODY,
                            if is_sel { p.accent } else { p.text_primary },
                            item.title,
                        ))
                        .child(text(type_scale::SUB, p.text_secondary, item.subtitle))
                        .on_click(cx.listener(move |this, _: &ClickEvent, window, cx| {
                            this.execute_palette_action(act.clone(), window, cx);
                        })),
                );
            }
        }

        let card = div()
            .w(px(520.))
            .p(px(14.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .px(px(10.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(c(p.canvas))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .child(text(type_scale::BODY, query_color, query_display))
                    .child(
                        div()
                            .id("palette-close")
                            .cursor_pointer()
                            .child(text(type_scale::SUB, p.text_secondary, "Esc"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.palette_open = false;
                                this.palette_query.clear();
                                cx.notify();
                            })),
                    ),
            )
            .child(list);

        div()
            .absolute()
            .inset_0()
            .pt(px(88.))
            .bg(Hsla::black().opacity(0.32))
            .flex()
            .items_start()
            .justify_center()
            .child(card)
    }

    /// 聚焦到非本机远端节点时在内容区顶部展示高辨识度提醒条（02-layout.md §4.5）。
    pub(super) fn remote_scope_banner(&self, cx: &mut Context<Self>) -> Option<Div> {
        let InstanceScope::Node(id) = &self.scope else {
            return None;
        };
        if id == "local" {
            return None;
        }
        let p = self.palette();
        let label = self
            .live
            .as_ref()
            .and_then(|l| l.peers.iter().find(|pr| &pr.id == id))
            .map(|pr| format!("{}（{}）", pr.name, zone_label(pr.zone)))
            .unwrap_or_else(|| id.clone());
        Some(
            div()
                .w_full()
                .px(px(16.))
                .py(px(6.))
                .bg(c(p.elevated))
                .border_b_1()
                .border_color(c(p.hairline))
                .flex()
                .items_center()
                .justify_between()
                .child(text(
                    type_scale::SUB,
                    p.warn,
                    format!("当前视图已聚焦远端节点：{label} —— 操作将作用于该节点"),
                ))
                .child(
                    Button::new("scope-return-all")
                        .label("返回联邦视图")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.scope = InstanceScope::FederationAll;
                            cx.notify();
                        })),
                ),
        )
    }

    /// 顶栏多节点分组作用域下拉浮层（本机 / 内网 / 远端，02-layout.md §4.5）。
    pub(super) fn scope_dropdown_overlay(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let p = self.palette();
        let peers = self
            .live
            .as_ref()
            .map(|l| l.peers.clone())
            .unwrap_or_default();
        let mut menu = div()
            .w(px(300.))
            .p(px(10.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.hairline))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                div()
                    .id("scope-opt-all")
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(self.scope == InstanceScope::FederationAll, |d| {
                        d.bg(c(p.hover))
                    })
                    .hover(|d| d.bg(c(p.hover)))
                    .child(text(
                        type_scale::BODY,
                        p.text_primary,
                        "全部节点（联邦汇总）",
                    ))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.scope = InstanceScope::FederationAll;
                        this.scope_menu_open = false;
                        cx.notify();
                    })),
            )
            .child(hairline_h(p))
            .child(text(type_scale::SUB, p.text_secondary, "本机"))
            .child(
                div()
                    .id("scope-opt-local")
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(self.scope == InstanceScope::Node("local".into()), |d| {
                        d.bg(c(p.hover))
                    })
                    .hover(|d| d.bg(c(p.hover)))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(dot(p, Status::Ok))
                    .child(text(type_scale::BODY, p.text_primary, "本机网关 (local)"))
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.scope = InstanceScope::Node("local".into());
                        this.scope_menu_open = false;
                        cx.notify();
                    })),
            );

        for (zone, heading) in [
            (NetworkZone::Intranet, "内网"),
            (NetworkZone::External, "远端"),
        ] {
            let group: Vec<&PeerInfo> = peers.iter().filter(|pr| pr.zone == zone).collect();
            if group.is_empty() {
                continue;
            }
            menu =
                menu.child(hairline_h(p))
                    .child(text(type_scale::SUB, p.text_secondary, heading));
            for pr in group {
                let pid = pr.id.clone();
                let is_sel = matches!(&self.scope, InstanceScope::Node(cur) if cur == &pr.id);
                let st = match pr.health {
                    PeerHealth::Online => Status::Ok,
                    PeerHealth::Degraded => Status::Warn,
                    PeerHealth::Unreachable | _ => Status::Error,
                };
                menu = menu.child(
                    div()
                        .id(SharedString::from(format!("scope-opt-{}", pr.id)))
                        .px(px(10.))
                        .py(px(6.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(is_sel, |d| d.bg(c(p.hover)))
                        .hover(|d| d.bg(c(p.hover)))
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(dot(p, st))
                                .child(text(type_scale::BODY, p.text_primary, pr.name.clone())),
                        )
                        .child(mono(p.text_secondary, pr.id.clone()))
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.scope = InstanceScope::Node(pid.clone());
                            this.scope_menu_open = false;
                            cx.notify();
                        })),
                );
            }
        }

        div()
            .id("scope-overlay-backdrop")
            .absolute()
            .inset_0()
            .pt(px(size::TOPBAR_H + 4.))
            .pl(px(if cfg!(target_os = "macos") {
                size::MACOS_TRAFFIC_LIGHTS + 8.
            } else {
                16.
            }))
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                this.scope_menu_open = false;
                cx.notify();
            }))
            .child(menu)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[core::prelude::v1::test]
    fn unified_diff_computes_added_removed_and_context_lines() {
        let before = "line1\nold_url = \"http://old\"\nline3\n";
        let after = "line1\nnew_url = \"http://127.0.0.1:3625\"\nline3\nextra = true\n";
        let lines = unified_diff_lines(Some(before), Some(after));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Context,
            text: "line1".into(),
        }));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Removed,
            text: "old_url = \"http://old\"".into(),
        }));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Added,
            text: "new_url = \"http://127.0.0.1:3625\"".into(),
        }));
        assert!(lines.contains(&DiffLine {
            kind: DiffKind::Added,
            text: "extra = true".into(),
        }));
        assert!(unified_diff_lines(Some(after), Some(after)).is_empty());
    }

    #[core::prelude::v1::test]
    fn palette_filter_matches_multi_term_case_insensitively() {
        let items = vec![
            PaletteItem {
                title: "模型与 KeyPool".into(),
                subtitle: "管理供应商凭据池".into(),
                keywords: "models keypool".into(),
                action: PaletteAction::Goto(PageId::Models),
            },
            PaletteItem {
                title: "检查客户端更新".into(),
                subtitle: "纯 Rust OTA".into(),
                keywords: "ota update check".into(),
                action: PaletteAction::CheckUpdates,
            },
        ];
        assert_eq!(filter_palette_items("", &items).len(), 2);
        let hits = filter_palette_items("OTA update", &items);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].action, PaletteAction::CheckUpdates);
        assert!(filter_palette_items("nonexistent", &items).is_empty());
    }

    #[core::prelude::v1::test]
    fn quota_helpers_filter_unsupported_and_format_windows() {
        let resp = ProviderQuotaResponse {
            fetched_at: 1_700_000_000,
            entries: vec![
                ProviderQuotaEntry {
                    plugin_id: "provider-zenmux".into(),
                    provider_id: "zenmux".into(),
                    label: "ZenMux".into(),
                    status: ProviderQuotaStatus::Ok,
                    quota: Some(ProviderQuotaSnapshot {
                        display: Some("$12.3456".into()),
                        unit: Some("Flows".into()),
                        windows: vec![
                            ProviderQuotaWindow {
                                name: "5 小时".into(),
                                used: Some(300.0),
                                limit: Some(1000.0),
                                usage_percent: Some(30.0),
                                resets_at: Some("2026-12-09T12:00:00Z".into()),
                                remaining_resets: Some(2),
                                ..Default::default()
                            },
                            ProviderQuotaWindow {
                                name: "月度上限".into(),
                                used: None,
                                limit: Some(20000.0),
                                usage_percent: None,
                                resets_at: None,
                                remaining_resets: None,
                                ..Default::default()
                            },
                            ProviderQuotaWindow {
                                name: "Video · 24 hours".into(),
                                used: Some(10.0),
                                limit: Some(10.0),
                                usage_percent: Some(100.0),
                                unit: Some("videos".into()),
                                aside: true,
                                ..Default::default()
                            },
                        ],
                        ..Default::default()
                    }),
                    ..Default::default()
                },
                ProviderQuotaEntry {
                    plugin_id: "provider-std".into(),
                    provider_id: "openai".into(),
                    label: "OpenAI".into(),
                    status: ProviderQuotaStatus::Unsupported,
                    ..Default::default()
                },
            ],
        };
        let visible = visible_quota_entries(&resp);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].plugin_id, "provider-zenmux");

        let snap = visible[0].quota.as_ref().expect("snapshot");
        assert_eq!(format_quota_balance(snap).as_deref(), Some("$12.3456"));
        assert_eq!(quota_window_ratio(&snap.windows[0]), Some(0.3));
        assert_eq!(quota_window_ratio(&snap.windows[1]), None);
        assert_eq!(
            format_quota_window_detail(&snap.windows[0], snap.unit.as_deref()),
            "300 / 1000 Flows · 30%"
        );
        assert_eq!(
            format_quota_window_detail(&snap.windows[1], snap.unit.as_deref()),
            "上限 20000 Flows"
        );
        assert_eq!(
            format_quota_window_detail(&snap.windows[2], snap.unit.as_deref()),
            "10 / 10 videos · 100%"
        );
        // aside=true 的附属窗口达到 100% 不应拉高主状态点使用率
        assert_eq!(primary_quota_max_ratio(snap), 0.3);
        assert_eq!(
            format_quota_reset(&snap.windows[0]).as_deref(),
            Some("重置 2026-12-09 12:00:00 UTC · 剩余 2 次重置")
        );
        assert_eq!(format_quota_reset(&snap.windows[1]), None);
    }
}
