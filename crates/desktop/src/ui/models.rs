//! ZenPie 桌面端模型与密钥池页面（`ModelsView`）。
//!
//! 严格遵循 `DESIGN.md` 规范：
//! - **86px `PageHead`**：全页唯一一处 `24px` Geist Pixel Square 读数（健康 / 总 API Key 数，如 `7/9 可用密钥`）、
//!   2 组键值（激活密钥池数、协议引擎摘要）与右侧 `24px` 筛选框 + `刷新配额` / `刷新目录` 小按钮；
//! - **铺满全宽的 `56px` `ListRow` 列表**（绝不做左右分栏主从视图）：
//!   - 严格遵守 `The Comparison Test Rule` 与 `The Drawer Zone Rule`：
//!     1. 名称列（未使用降为 `ink-3` 并标“未使用”）；
//!     2. 名称右侧固定显示路由至此池的 `AgentStrip`（打开 468px 抽屉后仍保持可见）；
//!     3. 大号 `8×16px` `MeterSegments`（切换路由策略后与工作台同步即时变化）；
//!     4. 配额 `VernierScaleView`（常规 `ink` 尖端、`< 45%` 为 `warn` 尖端）与刷新后 1.4s `live` 亮起读数；
//!     5. 行尾仅放抽屉内也可见的次要策略文本与悬停/选中操作线索；
//! - **`468px` 右侧 `DetailDrawer`（无遮罩，列表保持可点击、点另一行原地切换）**：
//!   - 四大发丝线分隔分区（零框中框）：路由策略（`SegmentedUnderline`）、密钥列表（`40px` 密集行 + 启停 + 两段点击 `Danger` 移除）、
//!     模型可见性过滤（勾选框 + 刷新目录）、配额与 4 协议转换状态。

use std::collections::BTreeMap;
use std::fmt;
use std::time::Duration;

use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, AsyncApp, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Task, Window, actions, div,
};
use zenpie_api::{
    PoolStatus, ProtocolLossyMode, ProtocolStatus, ProviderModelFetchStatus, ProviderModelsEntry,
    ProviderQuotaEntry, ProviderQuotaStatus, ProviderQuotaWindow,
};

use crate::orrery::math::{AgentTakeoverMode, NodeStatus};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentChip, AgentChipState, AgentStrip, DetailDrawer, FilterInput, KeySegmentState, ListRow,
    MeterSegments, PageHead, PageHeadKv, SegmentItem, SegmentedUnderline, StatusTone,
    VernierScaleView, VernierTone, ZpButton,
};
use crate::ui::state::{
    DangerAction, DesktopModel, DesktopStore, EVENT_LIT_DURATION_MS, QUOTA_WARN_REMAINING_PCT,
    agent_short_label,
};

const MODELS_KEY_CONTEXT: &str = "ZenPieModels";

actions!(
    zenpie_models,
    [
        SelectPrevPool,
        SelectNextPool,
        OpenSelectedPoolDrawer,
        CloseModelsDrawer,
    ]
);

/// 注册模型页键盘导航快捷键（`↑` / `↓` / `Enter` / `Esc`）。
pub fn bind_models_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("enter", OpenSelectedPoolDrawer, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("escape", CloseModelsDrawer, Some(MODELS_KEY_CONTEXT)),
    ]);
}

#[cfg(test)]
fn register_test_target<E: gpui_kit::test::TestSupportExt + IntoElement>(
    el: E,
) -> gpui_kit::AnyElement {
    el.test_support().into_any_element()
}

#[cfg(not(test))]
#[inline]
fn register_test_target<E: IntoElement>(el: E) -> gpui_kit::AnyElement {
    el.into_any_element()
}

// ============================================================================
// 纯领域派生与格式化辅助函数
// ============================================================================

/// 单个供应商密钥池在列表行与抽屉中的配额派生视图。
#[derive(Debug, Clone, PartialEq)]
pub enum PoolQuotaDisplay {
    /// 成功获取到配额或余额快照。
    Ok {
        /// 主受限窗口的剩余百分比（`0.0..=100.0`）。
        remaining_pct: f64,
        /// 归一化到 `0.0..=1.0` 的游标刻度位置。
        normalized: f32,
        /// 是否低于 `45%` 警示阈值或已超限。
        is_low: bool,
        /// 列表行紧凑数值读数（如 `"78%"`、`"32% · 偏低"`、`"超限 142%"`）。
        readout: String,
        /// 主受限窗口名称（如 `"5 小时"`）。
        primary_window_name: Option<String>,
        /// 余额展示文本（如 `"$78.40"`）。
        balance_display: Option<String>,
        /// 告警提示（如有）。
        warning: Option<String>,
        /// 探测延迟（毫秒）。
        latency_ms: u64,
    },
    /// 供应商不支持配额查询。
    Unsupported(String),
    /// 尚未配置配额查询凭据。
    Unconfigured(String),
    /// 上游配额查询失败。
    Error(String),
    /// 尚未有配额快照条目。
    Missing,
}

/// 统计全部密钥池的 `(可用健康密钥数, 总密钥数)`。
pub fn aggregate_key_counts(model: &DesktopModel) -> (usize, usize) {
    model
        .keypools()
        .iter()
        .fold((0usize, 0usize), |(ok_acc, total_acc), pool| {
            let (ok, total) = model.pool_available_key_counts(pool);
            (ok_acc + ok, total_acc + total)
        })
}

/// 派生页头协议引擎摘要文本（区分内置 4 协议与外部独占协议插件）。
pub fn protocol_engine_summary(status: &ProtocolStatus) -> SharedString {
    match status.active_plugin.as_deref().map(str::trim) {
        None | Some("") | Some("protocol-core") => SharedString::from("内置 4 协议"),
        Some(plugin_id) => SharedString::from(format!("外部插件 · {plugin_id}")),
    }
}

/// 派生当前协议引擎支持的协议集合（未声明时回退内置 4 协议）。
pub fn protocol_supported_list(status: &ProtocolStatus) -> Vec<String> {
    if let Some(caps) = &status.capabilities
        && !caps.protocols.is_empty()
    {
        return caps.protocols.clone();
    }
    vec![
        "openai_chat".to_string(),
        "openai_responses".to_string(),
        "anthropic".to_string(),
        "gemini".to_string(),
    ]
}

/// 将策略编码映射为正式中文文案。
pub fn strategy_label(strategy: &str) -> SharedString {
    if strategy.eq_ignore_ascii_case("failover") {
        SharedString::from("故障转移")
    } else if strategy.eq_ignore_ascii_case("round_robin") {
        SharedString::from("均衡轮询")
    } else if strategy.trim().is_empty() {
        SharedString::from("故障转移")
    } else {
        SharedString::from(strategy.to_string())
    }
}

/// 将单把 API Key 的计量段状态映射为非色彩文字线索与语义色调。
pub fn key_segment_cue(
    state: KeySegmentState,
    cooldown_secs: Option<u64>,
) -> (SharedString, StatusTone) {
    match state {
        KeySegmentState::Active => (SharedString::from("运行"), StatusTone::Neutral),
        KeySegmentState::Standby => (SharedString::from("备援"), StatusTone::Neutral),
        KeySegmentState::Disabled => (SharedString::from("已停用"), StatusTone::Neutral),
        KeySegmentState::RateLimited => {
            let text = match cooldown_secs.filter(|&s| s > 0) {
                Some(secs) => format!("429 限流 · {secs}s"),
                None => "429 限流".to_string(),
            };
            (SharedString::from(text), StatusTone::Warn)
        }
        KeySegmentState::Error => (SharedString::from("异常"), StatusTone::Err),
    }
}

/// 派生密钥池的状态徽标文案与色调（严格遵守 `The Second Cue Rule`）。
pub fn pool_status_badge(
    model: &DesktopModel,
    pool: &PoolStatus,
    is_used: bool,
) -> (SharedString, StatusTone) {
    let segments = model.pool_meter_segments(pool);
    match model.pool_status_tone(pool) {
        NodeStatus::Err => (SharedString::from("密钥异常"), StatusTone::Err),
        NodeStatus::Warn => {
            if segments
                .iter()
                .any(|s| matches!(s, KeySegmentState::RateLimited))
            {
                (SharedString::from("429 限流"), StatusTone::Warn)
            } else {
                (SharedString::from("配额偏低"), StatusTone::Warn)
            }
        }
        NodeStatus::Neutral | NodeStatus::Live => {
            if pool.keys.is_empty() {
                (SharedString::from("未配置密钥"), StatusTone::Neutral)
            } else if !is_used {
                (SharedString::from("未使用"), StatusTone::Neutral)
            } else {
                (SharedString::from("运行正常"), StatusTone::Neutral)
            }
        }
    }
}

/// 查找密钥池对应的配额条目。
fn find_pool_quota_entry<'a>(
    model: &'a DesktopModel,
    pool: &PoolStatus,
) -> Option<&'a ProviderQuotaEntry> {
    model
        .provider_quotas()
        .entries
        .iter()
        .find(|e| e.plugin_id == pool.plugin && e.provider_id == pool.pool)
        .or_else(|| {
            model
                .provider_quotas()
                .entries
                .iter()
                .find(|e| e.provider_id == pool.pool)
        })
}

/// 查找密钥池对应的供应商模型目录条目。
fn find_pool_models_entry<'a>(
    model: &'a DesktopModel,
    pool: &PoolStatus,
) -> Option<&'a ProviderModelsEntry> {
    model
        .provider_models()
        .providers
        .iter()
        .find(|e| e.plugin_id == pool.plugin && (e.pool == pool.pool || e.provider_id == pool.pool))
        .or_else(|| {
            model
                .provider_models()
                .providers
                .iter()
                .find(|e| e.pool == pool.pool || e.provider_id == pool.pool)
        })
}

/// 选取最受限的主配额窗口（优先非 `aside` 窗口，按剩余比例最低排序）。
fn select_primary_quota_window(windows: &[ProviderQuotaWindow]) -> Option<&ProviderQuotaWindow> {
    let pick_from = |only_primary: bool| {
        windows
            .iter()
            .filter(|w| (!only_primary || !w.aside) && w.usage_percent.is_some())
            .max_by(|a, b| {
                let ua = a.usage_percent.unwrap_or(0.0);
                let ub = b.usage_percent.unwrap_or(0.0);
                ua.total_cmp(&ub)
            })
    };
    pick_from(true).or_else(|| pick_from(false))
}

/// 从 `DesktopModel` 派生指定密钥池的配额展示模型。
pub fn derive_pool_quota(model: &DesktopModel, pool: &PoolStatus) -> PoolQuotaDisplay {
    let Some(entry) = find_pool_quota_entry(model, pool) else {
        return PoolQuotaDisplay::Missing;
    };
    match entry.status {
        ProviderQuotaStatus::Unsupported => PoolQuotaDisplay::Unsupported(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "无配额接口".to_string()),
        ),
        ProviderQuotaStatus::Unconfigured => PoolQuotaDisplay::Unconfigured(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "未配置配额凭据".to_string()),
        ),
        ProviderQuotaStatus::Error => PoolQuotaDisplay::Error(
            entry
                .message
                .clone()
                .unwrap_or_else(|| "配额查询失败".to_string()),
        ),
        ProviderQuotaStatus::Ok => {
            let Some(snapshot) = &entry.quota else {
                return PoolQuotaDisplay::Missing;
            };
            let primary = select_primary_quota_window(&snapshot.windows);
            if let Some(window) = primary {
                let used_pct = window.usage_percent.unwrap_or(0.0);
                let remaining_pct = (100.0 - used_pct).clamp(0.0, 100.0);
                let normalized = (remaining_pct / 100.0).clamp(0.0, 1.0) as f32;
                let is_low = remaining_pct < QUOTA_WARN_REMAINING_PCT || used_pct > 100.0;
                let readout = if used_pct > 100.0 {
                    format!("超限 {:.0}%", used_pct)
                } else if remaining_pct <= 0.0 {
                    "0% · 耗尽".to_string()
                } else if is_low {
                    format!("{:.0}% · 偏低", remaining_pct)
                } else {
                    format!("{:.0}%", remaining_pct)
                };
                PoolQuotaDisplay::Ok {
                    remaining_pct,
                    normalized,
                    is_low,
                    readout,
                    primary_window_name: if window.name.trim().is_empty() {
                        None
                    } else {
                        Some(window.name.clone())
                    },
                    balance_display: snapshot.display.clone(),
                    warning: snapshot.warning.clone(),
                    latency_ms: entry.latency_ms,
                }
            } else if let Some(display) = &snapshot.display {
                let is_negative = snapshot.balance.is_some_and(|b| b < 0.0);
                PoolQuotaDisplay::Ok {
                    remaining_pct: if is_negative { 0.0 } else { 100.0 },
                    normalized: if is_negative { 0.0 } else { 1.0 },
                    is_low: is_negative,
                    readout: display.clone(),
                    primary_window_name: None,
                    balance_display: Some(display.clone()),
                    warning: snapshot.warning.clone(),
                    latency_ms: entry.latency_ms,
                }
            } else {
                PoolQuotaDisplay::Missing
            }
        }
        _ => PoolQuotaDisplay::Missing,
    }
}

/// 投影路由到指定密钥池的已接管 Agent 芯片序列（按侧栏固定顺序，未接管 Agent 不占位）。
pub fn pool_routed_agent_chips(model: &DesktopModel, pool_name: &str) -> Vec<AgentChip> {
    let scene = model.orrery_scene_input();
    let pool_map: BTreeMap<String, Vec<String>> = scene
        .agents
        .into_iter()
        .filter(|a| a.takeover == AgentTakeoverMode::Managed)
        .map(|a| (a.id, a.pool_ids))
        .collect();

    model
        .managed_agents()
        .into_iter()
        .map(|agent| {
            let routed = pool_map
                .get(&agent.agent_id)
                .is_some_and(|pools| pools.iter().any(|p| p == pool_name));
            let state = if routed {
                AgentChipState::Assigned
            } else {
                AgentChipState::Unassigned
            };
            AgentChip::new(
                agent.agent_id.clone(),
                agent_short_label(&agent.agent_id, &agent.name),
                agent.name.clone(),
                state,
            )
        })
        .collect()
}

/// 按筛选关键词过滤密钥池列表（严格保持原有顺序，绝不因状态变化重排）。
pub fn filter_pools<'a>(model: &'a DesktopModel, raw_query: &str) -> Vec<&'a PoolStatus> {
    let query = raw_query.trim().to_lowercase();
    if query.is_empty() {
        return model.keypools().iter().collect();
    }

    model
        .keypools()
        .iter()
        .filter(|pool| {
            let label = model.pool_label(&pool.pool).to_lowercase();
            let strategy_zh = strategy_label(&pool.strategy).to_lowercase();
            if pool.pool.to_lowercase().contains(&query)
                || label.contains(&query)
                || pool.plugin.to_lowercase().contains(&query)
                || pool.strategy.to_lowercase().contains(&query)
                || strategy_zh.contains(&query)
            {
                return true;
            }
            if pool.keys.iter().any(|k| {
                k.label.to_lowercase().contains(&query) || k.masked.to_lowercase().contains(&query)
            }) {
                return true;
            }
            if let Some(entry) = find_pool_models_entry(model, pool)
                && entry.models.iter().any(|m| {
                    m.id.to_lowercase().contains(&query) || m.name.to_lowercase().contains(&query)
                })
            {
                return true;
            }
            false
        })
        .collect()
}

/// 将上下文 / 输出 token 上限格式化为紧凑对齐文本（如 `200K`、`1M`）。
pub fn format_token_limit(tokens: u64) -> String {
    if tokens >= 1_000_000 {
        if tokens.is_multiple_of(1_000_000) {
            format!("{}M", tokens / 1_000_000)
        } else {
            format!("{:.1}M", tokens as f64 / 1_000_000.0)
        }
    } else if tokens >= 1_000 {
        if tokens.is_multiple_of(1_000) {
            format!("{}K", tokens / 1_000)
        } else {
            format!("{:.1}K", tokens as f64 / 1_000.0)
        }
    } else {
        tokens.to_string()
    }
}

fn format_quota_number(val: f64) -> String {
    if (val - val.round()).abs() < 0.05 {
        format!("{:.0}", val.round())
    } else {
        format!("{val:.1}")
    }
}

// ============================================================================
// ModelsView：GPUI 响应式页面视图
// ============================================================================

/// ZenPie 桌面端 M2 模型与密钥池页面视图。
///
/// 观察 [`DesktopStore`]，持有筛选框 [`InputState`] 与本地键盘选中态；
/// 业务状态与抽屉上下文均归属 [`DesktopStore`]，与工作台和天体仪保持单一真源。
pub struct ModelsView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    filter_input: Entity<InputState>,
    selected_pool: Option<String>,
    live_fade_task: Option<Task<()>>,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for ModelsView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelsView")
            .field("selected_pool", &self.selected_pool)
            .finish()
    }
}

impl ModelsView {
    /// 创建模型与密钥池页面视图，并订阅 [`DesktopStore`] 与筛选输入变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let filter_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("筛选密钥池、供应商或模型…"));

        let initial_selected = {
            let model = store.read(cx).model();
            model
                .models_drawer_pool
                .clone()
                .or_else(|| model.keypools().first().map(|p| p.pool.clone()))
        };

        let store_sub = cx.observe(&store, |this, store, cx| {
            this.sync_from_store(&store, cx);
            cx.notify();
        });
        let filter_sub = cx.observe(&filter_input, |this, _, cx| {
            this.ensure_valid_selection(cx);
            cx.notify();
        });

        Self {
            store,
            focus_handle,
            filter_input,
            selected_pool: initial_selected,
            live_fade_task: None,
            _subscriptions: vec![store_sub, filter_sub],
        }
    }

    /// 返回关联的统一状态仓库句柄。
    pub fn store(&self) -> &Entity<DesktopStore> {
        &self.store
    }

    /// 返回当前列表选中的密钥池 ID（与键盘 `↑`/`↓` 焦点一致）。
    pub fn selected_pool(&self) -> Option<&str> {
        self.selected_pool.as_deref()
    }

    /// 详情抽屉当前是否打开。
    pub fn is_drawer_open(&self, cx: &App) -> bool {
        self.store.read(cx).model().models_drawer_pool.is_some()
    }

    /// 读取当前筛选框文本。
    pub fn filter_query(&self, cx: &App) -> SharedString {
        self.filter_input.read(cx).value()
    }

    /// 清空筛选框并将焦点归还列表。
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.ensure_valid_selection(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 单击某个密钥池行：点同一行关闭抽屉，点另一行原地切换抽屉内容。
    pub fn click_pool_row(&mut self, pool_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let already_open =
            self.store.read(cx).model().models_drawer_pool.as_deref() == Some(pool_id);
        self.selected_pool = Some(pool_id.to_string());
        if already_open {
            self.store.update(cx, |s, cx| s.close_models_drawer(cx));
        } else {
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(pool_id, cx));
        }
        cx.notify();
    }

    /// 方向键 `↑`/`↓` 移动选择；若抽屉已打开则原地切换抽屉内容（Interaction Convention #3）。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let visible_ids: Vec<String> = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            filter_pools(model, query.as_ref())
                .into_iter()
                .map(|p| p.pool.clone())
                .collect()
        };
        if visible_ids.is_empty() {
            return None;
        }

        let current_ix = self
            .selected_pool
            .as_deref()
            .and_then(|id| visible_ids.iter().position(|x| x == id));

        let next_ix = match current_ix {
            Some(ix) => (ix as isize + delta).clamp(0, (visible_ids.len() - 1) as isize) as usize,
            None => {
                if delta >= 0 {
                    0
                } else {
                    visible_ids.len() - 1
                }
            }
        };

        let next_pool = visible_ids[next_ix].clone();
        self.selected_pool = Some(next_pool.clone());
        let drawer_open = self.store.read(cx).model().models_drawer_pool.is_some();
        if drawer_open {
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&next_pool, cx));
        }
        cx.notify();
        Some(next_pool)
    }

    /// 回车键打开当前选中密钥池的详情抽屉。
    pub fn open_selected_drawer(&mut self, cx: &mut Context<Self>) {
        let target = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            let visible = filter_pools(model, query.as_ref());
            if let Some(sel) = self.selected_pool.as_deref()
                && visible.iter().any(|p| p.pool == sel)
            {
                Some(sel.to_string())
            } else {
                visible.first().map(|p| p.pool.clone())
            }
        };
        if let Some(pool_id) = target {
            self.selected_pool = Some(pool_id.clone());
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
            cx.notify();
        }
    }

    /// 响应 `Esc`：遵循 `The Topmost First Rule` 先解除二次确认，再关闭抽屉并归还焦点。
    pub fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let was_open = self.is_drawer_open(cx);
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled && was_open && !self.is_drawer_open(cx) {
            window.focus(&self.focus_handle, cx);
        }
        if handled {
            cx.notify();
        }
    }

    /// 直接关闭详情抽屉（点击关闭按钮或列表空白处）并将焦点归还列表。
    pub fn close_drawer_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_drawer_open(cx) {
            self.store.update(cx, |s, cx| s.close_models_drawer(cx));
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn sync_from_store(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let (drawer_pool, should_schedule_fade) = {
            let model = store.read(cx).model();
            let now_ms = model.now_ms();
            let any_lit = !model.is_demo()
                && (model.is_event_lit("quotas", now_ms)
                    || model.is_event_lit("models", now_ms)
                    || model
                        .keypools()
                        .iter()
                        .any(|p| model.is_event_lit(&format!("quota:{}", p.pool), now_ms)));
            (model.models_drawer_pool.clone(), any_lit)
        };
        if let Some(pool) = drawer_pool {
            self.selected_pool = Some(pool);
        } else {
            self.ensure_valid_selection(cx);
        }
        if should_schedule_fade {
            self.schedule_live_fade_redraw(cx);
        }
    }

    fn ensure_valid_selection(&mut self, cx: &App) {
        let query = self.filter_input.read(cx).value();
        let model = self.store.read(cx).model();
        let visible = filter_pools(model, query.as_ref());
        let still_valid = self
            .selected_pool
            .as_deref()
            .is_some_and(|sel| visible.iter().any(|p| p.pool == sel));
        if !still_valid {
            self.selected_pool = visible.first().map(|p| p.pool.clone());
        }
    }

    /// 实时模式下在 1.4 秒事件亮起窗口结束后触发一次重绘，确保 `live` 色自动褪回中性色。
    fn schedule_live_fade_redraw(&mut self, cx: &mut Context<Self>) {
        self.live_fade_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
            cx.background_executor()
                .timer(Duration::from_millis(EVENT_LIT_DURATION_MS + 40))
                .await;
            let _ = this.update(cx, |_, cx| {
                cx.notify();
            });
        }));
    }

    // ---------------------------------------------------------------- 1. PageHead (86px)

    fn render_page_head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let (healthy_keys, total_keys) = aggregate_key_counts(model);
        let active_pools = model.active_pools().len();
        let total_pools = model.keypools().len();
        let protocol_summary = protocol_engine_summary(model.protocol_status());
        let quotas_loading = model.is_provider_quotas_loading();
        let models_refreshing = model.is_provider_models_refreshing();

        let readout_tone = if total_keys > 0 && healthy_keys == 0 {
            StatusTone::Err
        } else {
            StatusTone::Neutral
        };

        let store_for_quotas = self.store.clone();
        let store_for_models = self.store.clone();

        PageHead::new(format!("{healthy_keys}/{total_keys}"))
            .readout_unit("可用密钥")
            .readout_tone(readout_tone)
            .kv(PageHeadKv::new(
                "激活密钥池",
                format!("{active_pools} / {total_pools}"),
            ))
            .kv(PageHeadKv::new("协议引擎", protocol_summary))
            .control(div().w(px_to_rems(188.0)).child(FilterInput::filter(
                "models-filter-input",
                &self.filter_input,
            )))
            .control(
                // 固定最小宽度遵循 Fixed Position Rule：加载态换文案不挤动相邻按钮
                div().min_w(px_to_rems(72.0)).child(
                    ZpButton::new("models-refresh-quotas")
                        .small()
                        .disabled(quotas_loading)
                        .label(if quotas_loading {
                            "刷新中…"
                        } else {
                            "刷新配额"
                        })
                        .on_click(move |_, _, cx| {
                            store_for_quotas.update(cx, |s, cx| s.refresh_provider_quotas(cx));
                        }),
                ),
            )
            .control(
                div().min_w(px_to_rems(72.0)).child(
                    ZpButton::new("models-refresh-models")
                        .small()
                        .disabled(models_refreshing)
                        .label(if models_refreshing {
                            "刷新中…"
                        } else {
                            "刷新目录"
                        })
                        .on_click(move |_, _, cx| {
                            store_for_models.update(cx, |s, cx| {
                                s.refresh_provider_models(None, None, true, cx);
                            });
                        }),
                ),
            )
    }

    // ---------------------------------------------------------------- 2. Full-width 56px ListRow List

    fn render_pool_list(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let query = self.filter_input.read(cx).value();
        let model = self.store.read(cx).model();
        let total_pools = model.keypools().len();
        let filtered: Vec<PoolStatus> = filter_pools(model, query.as_ref())
            .into_iter()
            .cloned()
            .collect();
        let drawer_pool = model.models_drawer_pool.clone();
        let now_ms = model.now_ms();

        // 空状态分支：遵循 Interaction Convention #5（说明原因并给出出路）
        if filtered.is_empty() {
            let trimmed = query.trim().to_string();
            let store_for_refresh = self.store.clone();
            return v_flex()
                .id("models-list-empty")
                .size_full()
                .bg(c.bench)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .px(tokens.spacing.xl)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if total_pools == 0 {
                            SharedString::from("当前尚未配置任何供应商密钥池")
                        } else {
                            SharedString::from(format!("没有匹配“{trimmed}”的密钥池或模型"))
                        }),
                )
                .child(if total_pools == 0 {
                    register_test_target(
                        div().id("models-empty-refresh-wrap").child(
                            ZpButton::new("models-empty-refresh")
                                .label("刷新目录")
                                .on_click(move |_, _, cx| {
                                    store_for_refresh.update(cx, |s, cx| {
                                        s.refresh_provider_models(None, None, true, cx);
                                    });
                                }),
                        ),
                    )
                    .into_any_element()
                } else {
                    register_test_target(
                        div().id("models-clear-filter-wrap").child(
                            ZpButton::new("models-clear-filter")
                                .label("清除筛选")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_filter(window, cx);
                                })),
                        ),
                    )
                    .into_any_element()
                })
                .into_any_element();
        }

        let mut rows = Vec::with_capacity(filtered.len());
        for pool in &filtered {
            rows.push(self.render_pool_row(pool, drawer_pool.as_deref(), now_ms, cx));
        }

        v_flex()
            .id("models-list-scroll")
            .size_full()
            .bg(c.bench)
            .overflow_y_scrollbar()
            .children(rows)
            // 列表下方空白区：点击关闭抽屉（不干扰任意行的点击事件）
            .child(register_test_target(
                div()
                    .id("models-list-blank-area")
                    .flex_1()
                    .min_h(tokens.spacing.xxl)
                    .w_full()
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.close_drawer_direct(window, cx);
                    })),
            ))
            .into_any_element()
    }

    fn render_pool_row(
        &self,
        pool: &PoolStatus,
        drawer_pool: Option<&str>,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let pool_id = pool.pool.clone();
        let label = model.pool_label(&pool.pool);
        let is_used = model.is_pool_used(&pool.pool);
        let is_selected = drawer_pool == Some(pool.pool.as_str())
            || (drawer_pool.is_none() && self.selected_pool.as_deref() == Some(pool.pool.as_str()));

        // Column 2：名称列右侧的 AgentStrip（遵守 Drawer Zone Rule，打开抽屉后仍可见）
        let agent_chips = pool_routed_agent_chips(model, &pool.pool);

        // Column 3：大号 8×16px MeterSegments + 非色彩摘要线索
        let segments = model.pool_meter_segments(pool);
        let (avail, total) = model.pool_available_key_counts(pool);
        let meter_summary = if segments
            .iter()
            .any(|s| matches!(s, KeySegmentState::RateLimited))
        {
            format!("{avail}/{total} · 429")
        } else if segments.iter().any(|s| matches!(s, KeySegmentState::Error)) {
            format!("{avail}/{total} · 异常")
        } else {
            format!("{avail}/{total}")
        };

        // Column 4：配额 VernierScaleView + 刷新后 1.4s live 亮起数值读数
        let quota_display = derive_pool_quota(model, pool);
        let quota_lit = model.is_event_lit(&format!("quota:{}", pool.pool), now_ms)
            || model.is_event_lit("quotas", now_ms);

        let quota_el = match quota_display {
            PoolQuotaDisplay::Ok {
                normalized,
                is_low,
                readout,
                ..
            } => {
                let readout_color = if quota_lit {
                    c.live
                } else if is_low {
                    c.warn
                } else {
                    c.ink_2
                };
                h_flex()
                    .w(px_to_rems(172.0))
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        VernierScaleView::new(
                            SharedString::from(format!("models-vernier-{pool_id}")),
                            normalized,
                        )
                        .tick_count(16)
                        .major_every(5)
                        .tone(if is_low {
                            VernierTone::Warn
                        } else {
                            VernierTone::Quota
                        }),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(readout_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(readout),
                    )
                    .into_any_element()
            }
            PoolQuotaDisplay::Unsupported(_) => div()
                .w(px_to_rems(172.0))
                .flex_shrink_0()
                .truncate()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("无配额接口")
                .into_any_element(),
            PoolQuotaDisplay::Unconfigured(_) => div()
                .w(px_to_rems(172.0))
                .flex_shrink_0()
                .truncate()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child("未配置配额")
                .into_any_element(),
            PoolQuotaDisplay::Error(_) => div()
                .w(px_to_rems(172.0))
                .flex_shrink_0()
                .truncate()
                .text_color(c.err)
                .zp_text(tokens.typography.label, &fonts)
                .child("查询失败")
                .into_any_element(),
            PoolQuotaDisplay::Missing => div()
                .w(px_to_rems(172.0))
                .flex_shrink_0()
                .text_color(c.ink_4)
                .zp_text(tokens.typography.label, &fonts)
                .child("—")
                .into_any_element(),
        };

        let middle = h_flex()
            .items_center()
            .gap(tokens.spacing.lg)
            // Column 2：已接管 Agent 条（固定最小宽对齐各行）
            .child(
                div()
                    .min_w(px_to_rems(132.0))
                    .flex_shrink_0()
                    .child(AgentStrip::new(
                        SharedString::from(format!("models-agents-{pool_id}")),
                        agent_chips,
                    )),
            )
            // Column 3：大号 8×16px 计量竖条
            .child(
                div().min_w(px_to_rems(132.0)).flex_shrink_0().child(
                    MeterSegments::new(
                        SharedString::from(format!("models-meter-{pool_id}")),
                        segments,
                    )
                    .large()
                    .summary(meter_summary),
                ),
            )
            // Column 4：游标刻度尺与配额读数
            .child(quota_el);

        // Row end（次要信息，抽屉打开时覆盖此区；悬停/选中显现操作提示且预留固定宽）
        let row_group = SharedString::from(format!("models-row-group-{pool_id}"));
        let strategy_text = strategy_label(&pool.strategy);
        let action_label = if drawer_pool == Some(pool.pool.as_str()) {
            "收起"
        } else {
            "详情"
        };
        let trailing = h_flex()
            .items_center()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .w(px_to_rems(56.0))
                    .flex_shrink_0()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(strategy_text),
            )
            .child(
                div()
                    .w(px_to_rems(32.0))
                    .flex_shrink_0()
                    .text_color(if is_selected { c.ink } else { c.ink_2 })
                    .zp_text(tokens.typography.label, &fonts)
                    .opacity(if is_selected { 1.0 } else { 0.0 })
                    .group_hover(row_group.clone(), |s| s.opacity(1.0))
                    .child(action_label),
            );

        let click_pool_id = pool_id.clone();
        let row_test_id = SharedString::from(format!("models-row-{pool_id}"));
        let list_row = ListRow::new(
            SharedString::from(format!("models-list-row-{pool_id}")),
            label,
        )
        .selected(is_selected)
        .unused(!is_used)
        .show_unused_tag(true)
        .middle(middle)
        .trailing(trailing)
        .on_click(cx.listener(move |this, _, window, cx| {
            this.click_pool_row(&click_pool_id, window, cx);
        }));

        register_test_target(
            div()
                .id(row_test_id)
                .w_full()
                .group(row_group)
                .child(list_row),
        )
    }

    // ---------------------------------------------------------------- 3. 468px Right DetailDrawer

    fn render_detail_drawer(
        &self,
        pool_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let model = self.store.read(cx).model();
        let pool = model.find_pool(pool_id)?.clone();
        let now_ms = model.now_ms();
        let is_used = model.is_pool_used(&pool.pool);
        let title = model.pool_label(&pool.pool);
        let (badge_text, badge_tone) = pool_status_badge(model, &pool, is_used);
        let (avail, total) = model.pool_available_key_counts(&pool);

        let subtitle = format!("{} · {} · {avail}/{total} 可用", pool.pool, badge_text);

        let section_strategy =
            self.render_drawer_strategy_section(&pool, is_used, badge_text, badge_tone, cx);
        let section_keys = self.render_drawer_keys_section(&pool, cx);
        let section_models = self.render_drawer_models_section(&pool, now_ms, cx);
        let section_quota_protocol =
            self.render_drawer_quota_and_protocol_section(&pool, now_ms, cx);

        let drawer = DetailDrawer::new("models-detail-drawer", title)
            .subtitle(subtitle)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(section_strategy)
            .child(section_keys)
            .child(section_models)
            .child(section_quota_protocol);

        Some(register_test_target(
            div()
                .id("models-drawer-host")
                .absolute()
                .top_0()
                .right_0()
                .bottom_0()
                .child(drawer),
        ))
    }

    fn render_drawer_strategy_section(
        &self,
        pool: &PoolStatus,
        is_used: bool,
        badge_text: SharedString,
        badge_tone: StatusTone,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let segments = model.pool_meter_segments(pool);
        let (avail, total) = model.pool_available_key_counts(pool);
        let routed_chips = pool_routed_agent_chips(model, &pool.pool);
        let routed_count = routed_chips
            .iter()
            .filter(|chip| matches!(chip.state, AgentChipState::Assigned))
            .count();

        let (badge_fg, dot_color) = match badge_tone {
            StatusTone::Err => (c.err, Some(c.err)),
            StatusTone::Warn => (c.warn, Some(c.warn)),
            StatusTone::Live => (c.live, Some(c.live)),
            StatusTone::Neutral => (if is_used { c.ink_2 } else { c.ink_3 }, None),
        };

        let active_strategy = if pool.strategy.eq_ignore_ascii_case("round_robin") {
            "round_robin"
        } else {
            "failover"
        };

        let store_for_strategy = self.store.clone();
        let plugin = pool.plugin.clone();
        let pool_name = pool.pool.clone();

        v_flex()
            .w_full()
            .gap(tokens.spacing.md)
            // 状态摘要 + 计量竖条 + 路由 Agent
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .when_some(dot_color, |this, dc| {
                                this.child(
                                    div()
                                        .size(tokens.layout.status_dot_size)
                                        .rounded(tokens.radius.full)
                                        .bg(dc),
                                )
                            })
                            .child(
                                div()
                                    .text_color(badge_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(badge_text),
                            ),
                    )
                    .child(
                        MeterSegments::new(
                            SharedString::from(format!("models-drawer-meter-{}", pool.pool)),
                            segments,
                        )
                        .large()
                        .summary(format!("{avail}/{total}")),
                    ),
            )
            // 路由策略切换（SegmentedUnderline）
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("路由策略"),
                    )
                    .child(register_test_target(
                        div().id("models-drawer-strategy").child(
                            SegmentedUnderline::new(
                                "models-strategy-segment",
                                vec![
                                    SegmentItem::new("failover", "故障转移"),
                                    SegmentItem::new("round_robin", "均衡轮询"),
                                ],
                                active_strategy,
                            )
                            .on_select(
                                move |selected: &SharedString, _, cx| {
                                    store_for_strategy.update(cx, |s, cx| {
                                        s.set_pool_strategy(
                                            &plugin,
                                            &pool_name,
                                            selected.as_ref(),
                                            cx,
                                        );
                                    });
                                },
                            ),
                        ),
                    )),
            )
            // 使用此池的 Agent 列表
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(format!("路由 Agent ({routed_count})")),
                    )
                    .child(AgentStrip::new(
                        SharedString::from(format!("models-drawer-agents-{}", pool.pool)),
                        routed_chips,
                    )),
            )
    }

    fn render_drawer_keys_section(
        &self,
        pool: &PoolStatus,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let segments = model.pool_meter_segments(pool);
        let (avail, total) = model.pool_available_key_counts(pool);

        let mut key_rows = Vec::with_capacity(pool.keys.len());
        for (key, &seg_state) in pool.keys.iter().zip(segments.iter()) {
            let meta = model.key_meta(&pool.plugin, &pool.pool, key.id);
            let is_disabled = meta.is_some_and(|m| m.disabled);
            let (cue_text, cue_tone) = key_segment_cue(seg_state, key.cooldown_secs);
            let cue_color = match cue_tone {
                StatusTone::Err => c.err,
                StatusTone::Warn => c.warn,
                StatusTone::Live => c.live,
                StatusTone::Neutral => match seg_state {
                    KeySegmentState::Active => c.ink,
                    KeySegmentState::Disabled => c.ink_4,
                    _ => c.ink_3,
                },
            };

            let danger_action = DangerAction::RemovePoolKey {
                plugin: pool.plugin.clone(),
                pool: pool.pool.clone(),
                key_id: key.id,
            };
            let is_armed = model.is_danger_armed(&danger_action);

            let key_uid = SharedString::from(format!("{}:{}:{}", pool.plugin, pool.pool, key.id));
            let label_text = if key.label.trim().is_empty() {
                format!("密钥 #{}", key.id)
            } else {
                key.label.clone()
            };
            let masked_text = if key.masked.trim().is_empty() {
                "••••".to_string()
            } else {
                key.masked.clone()
            };
            let last_error = meta.and_then(|m| m.last_error.clone());
            let error_color = match seg_state {
                KeySegmentState::RateLimited => c.warn,
                KeySegmentState::Error => c.err,
                _ => c.ink_3,
            };

            let store_for_toggle = self.store.clone();
            let toggle_plugin = pool.plugin.clone();
            let toggle_pool = pool.pool.clone();
            let toggle_key_id = key.id;

            let store_for_remove = self.store.clone();
            let remove_action = danger_action.clone();

            key_rows.push(
                v_flex()
                    .id(SharedString::from(format!("models-key-row-{key_uid}")))
                    .w_full()
                    .py(tokens.spacing.xs)
                    .gap(tokens.spacing.xxs)
                    .border_b_1()
                    .border_color(c.line)
                    // 40px 密集行主体
                    .child(
                        h_flex()
                            .w_full()
                            .min_h(tokens.height.dense_row)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    // 优先级 / 顺序
                                    .child(
                                        div()
                                            .w(px_to_rems(24.0))
                                            .flex_shrink_0()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .child(format!("#{}", key.priority + 1)),
                                    )
                                    // 密钥备注 + 尾号掩码（Geist Mono 12px）
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(tokens.spacing.xxs)
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_color(if is_disabled {
                                                        c.ink_3
                                                    } else {
                                                        c.ink
                                                    })
                                                    .zp_text(tokens.typography.control, &fonts)
                                                    .child(label_text),
                                            )
                                            .child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(tokens.spacing.sm)
                                                    .child(
                                                        div()
                                                            .truncate()
                                                            .text_color(c.ink_3)
                                                            .zp_text(tokens.typography.mono, &fonts)
                                                            .child(masked_text),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex_shrink_0()
                                                            .text_color(cue_color)
                                                            .zp_text(
                                                                tokens.typography.label,
                                                                &fonts,
                                                            )
                                                            .child(cue_text),
                                                    ),
                                            ),
                                    ),
                            )
                            // 启停 + 两段确认危险移除
                            .child(
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .child(register_test_target(
                                        div()
                                            .id(SharedString::from(format!(
                                                "models-key-toggle-{}",
                                                key.id
                                            )))
                                            .child(
                                                ZpButton::new(SharedString::from(format!(
                                                    "models-key-toggle-btn-{key_uid}"
                                                )))
                                                .small()
                                                .ghost()
                                                .label(if is_disabled {
                                                    "启用"
                                                } else {
                                                    "停用"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    store_for_toggle.update(cx, |s, cx| {
                                                        s.set_pool_key_disabled(
                                                            &toggle_plugin,
                                                            &toggle_pool,
                                                            toggle_key_id,
                                                            !is_disabled,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                            ),
                                    ))
                                    .child(register_test_target(
                                        div()
                                            .id(SharedString::from(format!(
                                                "models-key-remove-{}",
                                                key.id
                                            )))
                                            .child(
                                                ZpButton::new(SharedString::from(format!(
                                                    "models-key-remove-btn-{key_uid}"
                                                )))
                                                .small()
                                                .danger()
                                                .confirm_pending(is_armed)
                                                .label(if is_armed {
                                                    "再次点击确认移除"
                                                } else {
                                                    "移除密钥"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    store_for_remove.update(cx, |s, cx| {
                                                        s.trigger_danger_action(
                                                            remove_action.clone(),
                                                            cx,
                                                        );
                                                    });
                                                }),
                                            ),
                                    )),
                            ),
                    )
                    // 脱敏报错事实（如有，单行截断防止超长报错撑爆 468px 抽屉）
                    .when_some(last_error, |this, err| {
                        this.child(
                            div()
                                .w_full()
                                .pl(tokens.spacing.xxl)
                                .truncate()
                                .text_color(error_color)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(err),
                        )
                    }),
            );
        }

        v_flex()
            .w_full()
            .pt(tokens.spacing.lg)
            .border_t_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("密钥列表"),
                    )
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(format!("{avail}/{total} 可用")),
                    ),
            )
            .when(key_rows.is_empty(), |this| {
                this.child(
                    div()
                        .py(tokens.spacing.sm)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("该密钥池尚未配置 API Key"),
                )
            })
            .children(key_rows)
    }

    fn render_drawer_models_section(
        &self,
        pool: &PoolStatus,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let entry = find_pool_models_entry(model, pool).cloned();
        let refreshing = model.is_provider_models_refreshing();
        let models_lit = model.is_event_lit("models", now_ms)
            || model.is_event_lit(&format!("provider:{}", pool.pool), now_ms);

        let (enabled_count, total_count) = match &entry {
            Some(e) => (
                e.models.iter().filter(|m| m.enabled).count(),
                e.models.len(),
            ),
            None => (0, 0),
        };

        let store_for_refresh = self.store.clone();
        let refresh_plugin = pool.plugin.clone();
        let refresh_provider = entry
            .as_ref()
            .map_or_else(|| pool.pool.clone(), |e| e.provider_id.clone());

        let mut model_rows = Vec::new();
        if let Some(ref e) = entry {
            for item in &e.models {
                let checked = item.enabled;
                let store_for_toggle = self.store.clone();
                let plugin_id = e.plugin_id.clone();
                let provider_id = e.provider_id.clone();
                let model_id = item.id.clone();
                let row_uid = SharedString::from(format!("{}:{}", provider_id, item.id));
                let display_name = if item.name.trim().is_empty() {
                    item.id.clone()
                } else {
                    item.name.clone()
                };
                let show_id_sub = display_name != item.id;
                let limit_summary = item
                    .limit
                    .as_ref()
                    .and_then(|l| l.context)
                    .map(format_token_limit);

                let checkbox = div()
                    .size(tokens.layout.checkbox_size)
                    .flex_shrink_0()
                    .rounded(tokens.radius.sm)
                    .flex()
                    .items_center()
                    .justify_center()
                    .map(|this| {
                        if checked {
                            this.bg(c.ink).child(
                                Icon::new(IconName::Check)
                                    .size(px_to_rems(9.0))
                                    .text_color(c.ink_inv),
                            )
                        } else {
                            this.border_1().border_color(c.line_strong)
                        }
                    });

                model_rows.push(register_test_target(
                    div()
                        .id(SharedString::from(format!(
                            "models-visibility-row-{row_uid}"
                        )))
                        .w_full()
                        .min_h(tokens.height.command_item)
                        .py(tokens.spacing.xs)
                        .border_b_1()
                        .border_color(c.line)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .hover(move |s| s.bg(c.hover))
                        .on_click(move |_, _, cx| {
                            store_for_toggle.update(cx, |s, cx| {
                                s.set_provider_model_enabled(
                                    &plugin_id,
                                    &provider_id,
                                    &model_id,
                                    !checked,
                                    cx,
                                );
                            });
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(checkbox)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(if checked { c.ink } else { c.ink_3 })
                                                .zp_text(tokens.typography.name, &fonts)
                                                .child(display_name),
                                        )
                                        .when(show_id_sub, |this| {
                                            this.child(
                                                div()
                                                    .truncate()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.mono, &fonts)
                                                    .child(item.id.clone()),
                                            )
                                        }),
                                ),
                        )
                        .when_some(limit_summary, |this, lim| {
                            this.child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(lim),
                            )
                        }),
                ));
            }
        }

        let fetch_error = entry
            .as_ref()
            .filter(|e| e.status == ProviderModelFetchStatus::Error)
            .and_then(|e| e.error.clone());

        v_flex()
            .w_full()
            .pt(tokens.spacing.lg)
            .border_t_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("模型可见性"),
                            )
                            .child(
                                div()
                                    .text_color(if models_lit { c.live } else { c.ink_3 })
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(format!("{enabled_count}/{total_count}")),
                            ),
                    )
                    .child(
                        ZpButton::new("models-drawer-refresh-models")
                            .small()
                            .disabled(refreshing)
                            .label(if refreshing {
                                "刷新中…"
                            } else {
                                "刷新目录"
                            })
                            .on_click(move |_, _, cx| {
                                store_for_refresh.update(cx, |s, cx| {
                                    s.refresh_provider_models(
                                        Some(refresh_plugin.clone()),
                                        Some(refresh_provider.clone()),
                                        true,
                                        cx,
                                    );
                                });
                            }),
                    ),
            )
            .when_some(fetch_error, |this, err| {
                this.child(
                    div()
                        .w_full()
                        .overflow_hidden()
                        .text_color(c.err)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            })
            .when(model_rows.is_empty(), |this| {
                this.child(
                    div()
                        .py(tokens.spacing.xs)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("当前供应商暂无已拉取的模型目录"),
                )
            })
            .children(model_rows)
    }

    fn render_drawer_quota_and_protocol_section(
        &self,
        pool: &PoolStatus,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let quota_entry = find_pool_quota_entry(model, pool).cloned();
        let quota_display = derive_pool_quota(model, pool);
        let quotas_loading = model.is_provider_quotas_loading();
        let quota_lit = model.is_event_lit(&format!("quota:{}", pool.pool), now_ms)
            || model.is_event_lit("quotas", now_ms);

        let protocol = model.protocol_status().clone();
        let protocol_summary = protocol_engine_summary(&protocol);
        let supported_protocols = protocol_supported_list(&protocol).join(" · ");
        let lossy_label = match protocol.config.lossy_mode {
            ProtocolLossyMode::Strict => "严格模式",
            ProtocolLossyMode::BestEffort => "兼容模式",
        };

        let store_for_quotas = self.store.clone();

        let quota_body = match quota_display {
            PoolQuotaDisplay::Ok {
                balance_display,
                warning,
                latency_ms,
                ..
            } => {
                let windows: Vec<ProviderQuotaWindow> = quota_entry
                    .as_ref()
                    .and_then(|e| e.quota.as_ref())
                    .map(|q| q.windows.clone())
                    .unwrap_or_default();
                let default_unit = quota_entry
                    .as_ref()
                    .and_then(|e| e.quota.as_ref())
                    .and_then(|q| q.unit.clone());

                v_flex()
                    .w_full()
                    .gap(tokens.spacing.sm)
                    .when_some(balance_display, |this, bal| {
                        this.child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("当前余额"),
                                )
                                .child(
                                    div()
                                        .truncate()
                                        .text_color(if quota_lit { c.live } else { c.ink })
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(bal),
                                ),
                        )
                    })
                    .when_some(warning, |this, warn_msg| {
                        this.child(
                            div()
                                .w_full()
                                .text_color(c.warn)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(warn_msg),
                        )
                    })
                    .children(windows.into_iter().map(|w| {
                        let used_pct = w.usage_percent.unwrap_or(0.0);
                        let rem_pct = (100.0 - used_pct).clamp(0.0, 100.0);
                        let norm = (rem_pct / 100.0).clamp(0.0, 1.0) as f32;
                        let is_low = rem_pct < QUOTA_WARN_REMAINING_PCT || used_pct > 100.0;
                        let val_color = if quota_lit {
                            c.live
                        } else if is_low {
                            c.warn
                        } else {
                            c.ink_2
                        };
                        let unit = w.unit.as_deref().or(default_unit.as_deref()).unwrap_or("");
                        let detail_num = match (w.used, w.limit) {
                            (Some(used), Some(limit)) => {
                                let u_str = format_quota_number(used);
                                let l_str = format_quota_number(limit);
                                if unit.is_empty() {
                                    format!("{u_str} / {l_str}")
                                } else {
                                    format!("{u_str} / {l_str} {unit}")
                                }
                            }
                            _ => format!("剩余 {:.0}%", rem_pct),
                        };
                        let win_id = SharedString::from(format!(
                            "models-drawer-vernier-{}-{}",
                            pool.pool, w.name
                        ));

                        v_flex()
                            .w_full()
                            .gap(tokens.spacing.xs)
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(c.ink_2)
                                            .zp_text(tokens.typography.control, &fonts)
                                            .child(w.name),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(val_color)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .child(detail_num),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(VernierScaleView::new(win_id, norm).tone(if is_low {
                                        VernierTone::Warn
                                    } else {
                                        VernierTone::Quota
                                    }))
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(val_color)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .child(if used_pct > 100.0 {
                                                format!("超限 {:.0}%", used_pct)
                                            } else {
                                                format!("剩余 {:.0}%", rem_pct)
                                            }),
                                    ),
                            )
                    }))
                    .when(latency_ms > 0, |this| {
                        this.child(
                            div()
                                .text_color(if quota_lit { c.live } else { c.ink_3 })
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(format!("探测延迟 {latency_ms}ms")),
                        )
                    })
                    .into_any_element()
            }
            PoolQuotaDisplay::Unsupported(msg) | PoolQuotaDisplay::Unconfigured(msg) => div()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.body, &fonts)
                .child(msg)
                .into_any_element(),
            PoolQuotaDisplay::Error(msg) => div()
                .text_color(c.err)
                .zp_text(tokens.typography.body, &fonts)
                .child(msg)
                .into_any_element(),
            PoolQuotaDisplay::Missing => div()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.body, &fonts)
                .child("尚未拉取该供应商的配额快照")
                .into_any_element(),
        };

        v_flex()
            .w_full()
            .pt(tokens.spacing.lg)
            .border_t_1()
            .border_color(c.line)
            .gap(tokens.spacing.md)
            // 配额标题与刷新按钮
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("配额状态"),
                    )
                    .child(register_test_target(
                        div().id("models-drawer-refresh-quotas-wrap").child(
                            ZpButton::new("models-drawer-refresh-quotas")
                                .small()
                                .disabled(quotas_loading)
                                .label(if quotas_loading {
                                    "刷新中…"
                                } else {
                                    "刷新配额"
                                })
                                .on_click(move |_, _, cx| {
                                    store_for_quotas
                                        .update(cx, |s, cx| s.refresh_provider_quotas(cx));
                                }),
                        ),
                    )),
            )
            .child(quota_body)
            // 4 协议转换摘要（同层发丝线分隔）
            .child(
                v_flex()
                    .w_full()
                    .pt(tokens.spacing.md)
                    .border_t_1()
                    .border_color(c.line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("协议转换"),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(protocol_summary),
                            ),
                    )
                    .child(
                        div()
                            .w_full()
                            .truncate()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(supported_protocols),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(format!(
                                        "{lossy_label} · 并发 {}/{}",
                                        protocol.active_streams, protocol.max_instances
                                    )),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(if protocol.translations_failed > 0 {
                                        c.warn
                                    } else {
                                        c.ink_3
                                    })
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(format!(
                                        "成功 {} / 失败 {}",
                                        protocol.translations_ok, protocol.translations_failed
                                    )),
                            ),
                    ),
            )
    }
}

impl Focusable for ModelsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ModelsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = zp_tokens(cx).colors;
        let drawer_pool = self.store.read(cx).model().models_drawer_pool.clone();

        v_flex()
            .id("models-page")
            .key_context(MODELS_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(c.bench)
            .text_color(c.ink)
            .on_action(cx.listener(|this, _: &SelectPrevPool, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNextPool, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSelectedPoolDrawer, _, cx| {
                this.open_selected_drawer(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseModelsDrawer, window, cx| {
                this.handle_escape(window, cx);
            }))
            .child(self.render_page_head(cx))
            // 下方内容区：铺满全宽列表 + 右侧 468px 悬浮详情抽屉（无遮罩，左侧保持可点击）
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(c.bench)
                    .child(self.render_pool_list(cx))
                    .when_some(drawer_pool, |this, pool_id| {
                        this.when_some(self.render_detail_drawer(&pool_id, cx), |this, drawer| {
                            this.child(drawer)
                        })
                    }),
            )
    }
}

// ============================================================================
// 单元测试与 #[gpui_kit::test] 无头渲染及交互测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, WindowBounds, WindowOptions, px, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode, WORST_CASE_LONG_MODEL_ID};
    use crate::theme::{apply_theme, register_fonts};
    use crate::tokens::ThemeMode;
    use crate::ui::shell::NavTab;
    use crate::ui::state::DangerClickOutcome;

    #[test]
    fn aggregate_key_counts_and_protocol_summary_cover_all_datasets() {
        let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);
        assert_eq!(aggregate_key_counts(&normal), (7, 9));
        assert_eq!(normal.active_pools().len(), 3);
        assert_eq!(normal.keypools().len(), 4);
        assert_eq!(
            protocol_engine_summary(normal.protocol_status()).as_ref(),
            "内置 4 协议"
        );

        let mut external_proto = normal.protocol_status().clone();
        external_proto.active_plugin = Some("protocol-acme-custom".to_string());
        assert_eq!(
            protocol_engine_summary(&external_proto).as_ref(),
            "外部插件 · protocol-acme-custom"
        );

        let empty = DesktopModel::from_demo_dataset(DemoDataset::empty(), NavTab::Models);
        assert_eq!(aggregate_key_counts(&empty), (0, 0));
        assert_eq!(
            protocol_engine_summary(empty.protocol_status()).as_ref(),
            "内置 4 协议"
        );

        let single = DesktopModel::from_demo_dataset(DemoDataset::single_item(), NavTab::Models);
        assert_eq!(aggregate_key_counts(&single), (1, 1));
    }

    #[test]
    fn derive_pool_quota_handles_normal_low_overlimit_and_unsupported() {
        let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

        let zenmux = normal
            .find_pool("zenmux-builder")
            .expect("normal 数据集应含 zenmux-builder");
        match derive_pool_quota(&normal, zenmux) {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                is_low,
                readout,
                ..
            } => {
                assert!((remaining_pct - 32.0).abs() < 0.1);
                assert!(is_low);
                assert!(readout.contains("32%"));
                assert!(readout.contains("偏低"));
            }
            other => panic!("期望 zenmux-builder 低配额 Ok，实际得到：{other:?}"),
        }

        let openai = normal
            .find_pool("openai")
            .expect("normal 数据集应含 openai");
        match derive_pool_quota(&normal, openai) {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                is_low,
                balance_display,
                ..
            } => {
                assert!(remaining_pct > 70.0);
                assert!(!is_low);
                assert_eq!(balance_display.as_deref(), Some("$78.40"));
            }
            other => panic!("期望 openai 正常配额 Ok，实际得到：{other:?}"),
        }

        let anthropic = normal
            .find_pool("anthropic")
            .expect("normal 数据集应含 anthropic");
        assert!(matches!(
            derive_pool_quota(&normal, anthropic),
            PoolQuotaDisplay::Unsupported(_)
        ));

        let worst = DesktopModel::from_demo(DemoMode::WorstCase, NavTab::Models);
        let enterprise = worst
            .find_pool("enterprise-primary")
            .expect("worst_case 应含 enterprise-primary");
        match derive_pool_quota(&worst, enterprise) {
            PoolQuotaDisplay::Ok {
                remaining_pct,
                is_low,
                readout,
                ..
            } => {
                assert_eq!(remaining_pct, 0.0);
                assert!(is_low);
                assert!(readout.contains("超限 142%"));
            }
            other => panic!("期望 enterprise-primary 超限 Ok，实际得到：{other:?}"),
        }

        let empty_pool = worst
            .find_pool("unconfigured-empty-pool")
            .expect("worst_case 应含 unconfigured-empty-pool");
        assert!(matches!(
            derive_pool_quota(&worst, empty_pool),
            PoolQuotaDisplay::Unconfigured(_)
        ));
    }

    #[test]
    fn filter_pools_and_routed_agent_chips_respect_managed_order_and_unused_pools() {
        let normal = DesktopModel::from_demo(DemoMode::Normal, NavTab::Models);

        // 筛选模型 ID（大小写不敏感）
        let by_model = filter_pools(&normal, "GPT-5.4");
        assert_eq!(by_model.len(), 1);
        assert_eq!(by_model[0].pool, "openai");

        // 筛选策略中文名
        let by_strategy = filter_pools(&normal, "均衡轮询");
        assert_eq!(by_strategy.len(), 1);
        assert_eq!(by_strategy[0].pool, "openai");

        // 无匹配返回空列表
        assert!(filter_pools(&normal, "non-existent-provider-xyz").is_empty());

        // AgentStrip 仅包含已接管 Agent（5 个，不含未接管 dsh）
        let anthropic_chips = pool_routed_agent_chips(&normal, "anthropic");
        assert_eq!(anthropic_chips.len(), 5);
        assert!(!anthropic_chips.iter().any(|c| c.id.as_ref() == "dsh"));
        assert!(
            anthropic_chips
                .iter()
                .any(|c| c.id.as_ref() == "claude" && c.state == AgentChipState::Assigned)
        );

        // 未使用的 minimax-cn 所有已接管 Agent 均应为 Unassigned
        assert!(!normal.is_pool_used("minimax-cn"));
        let minimax_chips = pool_routed_agent_chips(&normal, "minimax-cn");
        assert_eq!(minimax_chips.len(), 5);
        assert!(
            minimax_chips
                .iter()
                .all(|c| c.state == AgentChipState::Unassigned)
        );
    }

    #[gpui_kit::test]
    async fn models_view_renders_normal_worst_case_empty_and_960x640(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        // 1. 960x640 最小窗口 + Normal 数据集 + 浅/深双主题 + 抽屉打开
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open 960x640 normal models window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!view.read(cx).is_drawer_open(cx));
            assert!(window.try_find("models-row-anthropic").is_some());
            assert!(window.try_find("models-row-zenmux-builder").is_some());
            assert!(window.try_find("models-row-minimax-cn").is_some());

            // 切深色主题并打开抽屉，验证 960x640 下无 panic 且抽屉正确渲染
            apply_theme(ThemeMode::Dark, cx);
            store.update(cx, |s, cx| s.open_pool_in_models("zenmux-builder", cx));
            window.render_frame(cx);
            assert!(view.read(cx).is_drawer_open(cx));
            let drawer = window.find("models-drawer-host");
            assert!(drawer.visible());
            assert!(drawer.bounds().size.width > px(460.0));
        })
        .expect("update 960x640 normal window");

        // 2. WorstCase 极限压测数据集（16 把 Key、120+ 字符模型 ID、0% / 142% 超限配额、空池）
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Models, cx));
        let worst_clone = worst_store.clone();
        let (worst_handle, _worst_view) = cx
            .update(|cx| {
                apply_theme(ThemeMode::Light, cx);
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(worst_clone, window, cx)),
                )
            })
            .await
            .expect("open 960x640 worst-case models window");

        cx.update_window(worst_handle, |_, window, cx| {
            worst_store.update(cx, |s, cx| s.open_pool_in_models("enterprise-primary", cx));
            window.render_frame(cx);
            assert!(window.try_find("models-drawer-host").is_some());
            assert!(
                worst_store
                    .read(cx)
                    .model()
                    .provider_models()
                    .providers
                    .iter()
                    .any(|p| p.models.iter().any(|m| m.id == WORST_CASE_LONG_MODEL_ID))
            );
            // 切换到空密钥池抽屉也能干净渲染
            worst_store.update(cx, |s, cx| {
                s.open_pool_in_models("unconfigured-empty-pool", cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("models-drawer-host").is_some());
        })
        .expect("update worst-case window");

        // 3. 空数据集（0 个密钥池）
        let empty_store =
            cx.new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Models, cx));
        let empty_clone = empty_store.clone();
        let (empty_handle, _) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(empty_clone, window, cx)),
                )
            })
            .await
            .expect("open empty dataset models window");

        cx.update_window(empty_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("models-empty-refresh-wrap").is_some());
        })
        .expect("update empty dataset window");
    }

    #[gpui_kit::test]
    async fn drawer_open_switch_keyboard_and_blank_area_dismiss_work(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open models interaction window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            // 初始抽屉关闭，默认高亮首行 anthropic
            assert!(!view.read(cx).is_drawer_open(cx));
            assert_eq!(view.read(cx).selected_pool(), Some("anthropic"));

            // 1. 聚焦后按 ↓：仅移动选择，不主动打开抽屉
            let fh = view.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            window.press("down", cx);
            assert_eq!(view.read(cx).selected_pool(), Some("zenmux-builder"));
            assert!(!view.read(cx).is_drawer_open(cx));

            // 2. 按 Enter 打开当前选中行（zenmux-builder）抽屉
            window.press("enter", cx);
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("zenmux-builder")
            );
            assert!(window.try_find("models-drawer-host").is_some());

            // 3. 抽屉打开状态下按 ↓：原地切换抽屉内容为 openai
            window.press("down", cx);
            assert_eq!(view.read(cx).selected_pool(), Some("openai"));
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("openai")
            );

            // 4. 点击另一行（左侧列表仍可点击，无遮罩）：原地切换到 anthropic
            window.click_at(
                "models-row-anthropic",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("anthropic")
            );

            // 5. 再次点击同一行（anthropic）：关闭抽屉
            window.click_at(
                "models-row-anthropic",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            assert!(!view.read(cx).is_drawer_open(cx));

            // 6. 打开后点击列表空白处关闭抽屉
            window.click_at("models-row-openai", gpui_kit::point(px(80.0), px(28.0)), cx);
            assert!(view.read(cx).is_drawer_open(cx));
            window.click_at(
                "models-list-blank-area",
                gpui_kit::point(px(80.0), px(20.0)),
                cx,
            );
            assert!(!view.read(cx).is_drawer_open(cx));

            // 7. 打开后按 Esc 关闭抽屉并将焦点归还列表
            window.click_at(
                "models-row-anthropic",
                gpui_kit::point(px(80.0), px(28.0)),
                cx,
            );
            assert!(view.read(cx).is_drawer_open(cx));
            window.press("escape", cx);
            assert!(!view.read(cx).is_drawer_open(cx));
            assert!(view.read(cx).focus_handle(cx).is_focused(window));
        })
        .expect("run drawer navigation interactions");
    }

    #[gpui_kit::test]
    async fn strategy_toggle_key_danger_remove_model_visibility_quota_flash_and_filter_clear(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_models_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Models, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(880.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| ModelsView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open models actions window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 1. 打开 anthropic 抽屉，验证 failover 初始计量竖条：[Active, Standby, Disabled]
            store.update(cx, |s, cx| s.open_pool_in_models("anthropic", cx));
            window.render_frame(cx);
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                assert_eq!(
                    model.pool_meter_segments(pool),
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Standby,
                        KeySegmentState::Disabled,
                    ]
                );
            }

            // 2. 切换路由策略为均衡轮询（round_robin）-> 计量竖条立刻变为 [Active, Active, Disabled]
            store.update(cx, |s, cx| {
                s.set_pool_strategy("provider-std", "anthropic", "round_robin", cx);
            });
            window.render_frame(cx);
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                assert_eq!(pool.strategy, "round_robin");
                assert_eq!(
                    model.pool_meter_segments(pool),
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Active,
                        KeySegmentState::Disabled,
                    ]
                );
            }

            // 3. 停用 Key #2 -> 计量竖条变为 [Active, Disabled, Disabled]，可用密钥数减少
            window.click("models-key-toggle-2", cx);
            {
                let model = store.read(cx).model();
                let pool = model.find_pool("anthropic").expect("anthropic 池应存在");
                assert_eq!(
                    model.pool_meter_segments(pool),
                    vec![
                        KeySegmentState::Active,
                        KeySegmentState::Disabled,
                        KeySegmentState::Disabled,
                    ]
                );
                assert_eq!(model.pool_available_key_counts(pool), (1, 3));
            }

            // 4. 不可逆删除两段点击确认（Topmost First：第一次点击武装，按 Esc 解除而不关抽屉）
            let action = DangerAction::RemovePoolKey {
                plugin: "provider-std".to_string(),
                pool: "anthropic".to_string(),
                key_id: 3,
            };
            window.click("models-key-remove-3", cx);
            assert!(store.read(cx).model().is_danger_armed(&action));
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic 池应存在")
                    .keys
                    .len(),
                3
            );

            // 按 Esc 仅解除危险二次确认，抽屉保持打开
            let fh = view.read(cx).focus_handle(cx);
            window.focus(&fh, cx);
            window.press("escape", cx);
            assert!(!store.read(cx).model().is_danger_armed(&action));
            assert!(view.read(cx).is_drawer_open(cx));

            // 再次连续点击两次完成移除
            window.click("models-key-remove-3", cx);
            assert!(store.read(cx).model().is_danger_armed(&action));
            window.click("models-key-remove-3", cx);
            assert!(!store.read(cx).model().is_danger_armed(&action));
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_pool("anthropic")
                    .expect("anthropic 池应存在")
                    .keys
                    .len(),
                2
            );

            // 验证 store.trigger_danger_action 返回值语义
            let dummy = DangerAction::RemovePoolKey {
                plugin: "provider-std".to_string(),
                pool: "anthropic".to_string(),
                key_id: 999,
            };
            let armed = store.update(cx, |s, cx| s.trigger_danger_action(dummy.clone(), cx));
            assert_eq!(armed, DangerClickOutcome::Armed(dummy.clone()));
            let confirmed = store.update(cx, |s, cx| s.trigger_danger_action(dummy.clone(), cx));
            assert_eq!(confirmed, DangerClickOutcome::Confirmed(dummy));

            // 5. 模型可见性过滤点击切换（真实点击关闭 claude-sonnet-4-6）
            window.click("models-visibility-row-anthropic:claude-sonnet-4-6", cx);
            {
                let entry = store
                    .read(cx)
                    .model()
                    .provider_models()
                    .providers
                    .iter()
                    .find(|p| p.provider_id == "anthropic")
                    .expect("anthropic 模型目录应存在");
                assert_eq!(entry.enabled_count, 1);
            }

            // 6. 刷新配额触发 1.4s live 亮起标记
            window.click("models-drawer-refresh-quotas-wrap", cx);
            {
                let model = store.read(cx).model();
                let now = model.now_ms();
                assert!(model.is_event_lit("quotas", now));
                assert!(model.is_event_lit("quota:zenmux-builder", now));
            }

            // 7. 筛选空状态与「清除筛选」按钮
            view.update(cx, |v, cx| {
                v.filter_input
                    .update(cx, |input, cx| input.set_value("no-match-999", window, cx));
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("models-clear-filter-wrap").is_some());
            assert!(window.try_find("models-row-anthropic").is_none());

            window.click("models-clear-filter-wrap", cx);
            assert_eq!(view.read(cx).filter_query(cx).as_ref(), "");
            assert!(window.try_find("models-row-anthropic").is_some());
        })
        .expect("run models actions integration test");
    }
}
