//! ZenPie 桌面端模型与供应商页面（`ModelsView`）。
//!
//! 严格遵循 `DESIGN.md` 规范：
//! - **86px `PageHead`**：全页唯一一处 `24px` Geist Pixel Square 分子读数（如 `8`，任一密钥 429 限流时转 `warn`）+
//!   `11px ink-3` 分母与单位（`/ 9 可用密钥`）、2 组键值（`首字延迟`、`在用供应商`）与右侧无边框全局路由策略
//!   `SegmentedUnderline`（`故障转移` / `均衡轮询`）+ 默认折叠的极简无边框放大镜搜索按钮（点按或 `/` 展开 `160ms ease-out` `FilterInput`）；
//! - **44px 无边框页面内输入条**（`bench` 底 + 统一单条底线）：承接粘贴 API Key、`curl` 或 `.env` 片段，
//!   自动加密入池（命中已知前缀直接写入并打开抽屉，未命中时保留明文预填至抽屉添加表单），提交反馈以非挤压浮动提示浮层呈现；
//! - **虚拟化全宽 6 列 `56px` `ListRow` 列表**（`gpui_kit::uniform_list` + `Scrollbar::vertical`，绝不做左右分栏主从视图）：
//!   1. `17px` 单色品牌 SVG + 名称与 `mono` Host 副标题；
//!   2. 固定宽度大号 `8×16px` `MeterSegments`（最多渲染 8 格，超 8 把 Key 显示 6 格 + `+N` 角标，零列偏移）+ 永不截断的 `avail/total` 与固定槽状态点；
//!   3. 可交互无边框单色 SVG `AgentStrip`（展示全部已接管 Agent，点击直接将该供应商主模型绑定至对应 Agent 并标记待同步）；
//!   4. 居中对称 `VernierScaleView`（窄窗 `< 1040px` 自动收紧至 16 格，由各池独立 `VernierSpring` 帧同步驱动，`reduced_motion` 下直接吸附）+ 永不截断的配额读数；
//!   5. 右对齐紧凑延迟读数（`compact_latency_ms`，测试连通 / 刷新后经 `event_lit_intensity` 在 1.4s 内平滑褪色）；
//!   6. 去噪模型预览（`strip_model_display_noise`，窄列 `< 96px` 降级为 `"{n} 模型"`，`OverflowTooltipText` 仅溢出或精简时提示）与悬停微弱箭头；
//! - **`468px` 右侧动画 `DetailDrawer`（基于 `base::Presence` 无遮罩进出场，零手动后台定时任务；列表保持可点击、点另一行原地 160ms 切换、关闭 180ms 滑出）**：
//!   - 顶部单行不换行三列 `cp-meta`（`协议 | 首字延迟 + 测试 | 剩余配额 + 刷新`，三列值行统一 `24px` 居中基线）；
//!   - 全宽边到边发丝线分区，标题统一 `15px Headline ink` + `items_baseline()`：`密钥列表`（行内折叠 `+ 添加密钥` 表单 + `40px` 单行密集行 + 悬停/聚焦浮层 `上移` / `备注` / `轮换` / 两段确认 `移除`）、
//!     `路由到这里`（去噪模型 ID、备用供应商与单色 Agent SVG）、`模型可见性`（`uniform_list` 虚拟化 + 键盘可聚焦 `ZpCheckbox`）；
//!   - 底部内凹 `bench` 底栏：网关加密安全说明（武装时切换为实时影响提示）+ 幽灵两段确认 `移除供应商`。

mod animation;
mod detail_drawer;
mod detail_keys;
mod detail_models;
mod intake;
mod list_row;
mod oauth_custom;
mod page_head;
mod projection;
mod quota;
mod routing_drawer;

#[cfg(test)]
mod tests_drawers;
#[cfg(test)]
mod tests_interactions;
#[cfg(test)]
mod tests_unit;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::time::Instant;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Render, ScrollStrategy, SharedString, Styled,
    Subscription, Task, UniformListScrollHandle, Window, actions, div,
};
use zenpie_api::{ModelPolicyDto, PoolStatus, RouterConfigDto};

use crate::orrery::spring::VernierSpring;
use crate::theme::zp_tokens;
use crate::ui::components::StatusTone;
use crate::ui::shell::NavTab;
use crate::ui::state::{CustomProviderDraft, DesktopStore};

pub use intake::{IntakeParseResult, parse_intake_input};
#[cfg(test)]
use list_row::PoolRowColumnBudget;
#[cfg(test)]
use projection::pool_models_preview_for_budget;
pub use projection::{
    PoolRouteEntry, aggregate_key_counts, build_remove_provider_impact, derive_global_strategy,
    filter_pools, has_any_rate_limited_key, key_segment_cue, pool_host,
    pool_interactive_agent_chips, pool_models_preview, pool_protocol_label,
    pool_routed_agent_chips, pool_routed_routes, pool_status_badge, protocol_engine_summary,
    protocol_supported_list, strategy_label,
};
pub use quota::{
    PoolQuotaDisplay, aggregate_first_token_latency_ms, blend_event_lit_color, derive_pool_quota,
    format_token_limit, parse_context_cap_input, pool_latency_ms,
};

use projection::filter_visible_pools;

const MODELS_KEY_CONTEXT: &str = "ZenPieModels";
const MODELS_CONTROL_KEY_CONTEXT: &str = "ZenPieModelsControl";

actions!(
    zenpie_models,
    [
        SelectPrevPool,
        SelectNextPool,
        OpenSelectedPoolDrawer,
        CloseModelsDrawer,
        FocusModelsSearch,
    ]
);

/// 注册模型页键盘导航快捷键（`↑` / `↓` / `Enter` / `Esc` / `/`）。
pub fn bind_models_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("up", SelectPrevPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("down", SelectNextPool, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new(
            "enter",
            OpenSelectedPoolDrawer,
            Some("ZenPieModels && !Input && !ZenPieModelsControl"),
        ),
        KeyBinding::new("escape", CloseModelsDrawer, Some(MODELS_KEY_CONTEXT)),
        KeyBinding::new("/", FocusModelsSearch, Some("ZenPieModels && !Input")),
    ]);
}

/// 抽屉内单把密钥的行内编辑模式（编辑备注或轮换密钥明文）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyInlineEditorMode {
    Label,
    RotateSecret,
}

/// 当前正在行内编辑的密钥目标状态。
#[derive(Debug, Clone, PartialEq, Eq)]
struct KeyInlineEditorState {
    plugin: String,
    pool: String,
    key_id: u64,
    mode: KeyInlineEditorMode,
    error: Option<String>,
}

/// 右侧互斥抽屉退场快照（统一三种模型页抽屉的单 `Presence` 生命周期，杜绝双阴影叠压与原地重滑）。
#[derive(Clone)]
enum ModelsDrawerSnapshot {
    Pool(String),
    Custom(CustomProviderDraft),
    Advanced,
}

/// ZenPie 桌面端模型与供应商页面视图。
///
/// 观察 [`DesktopStore`]，持有筛选框与页面内输入条 [`InputState`]、虚拟列表滚动句柄 [`UniformListScrollHandle`]、
/// 各池独立的 [`VernierSpring`] 物理指针与帧同步 `event_lit_intensity` 平滑褪色时钟；
/// 抽屉退场由 `base::Presence` 原生驱动，空闲态零后台定时任务；业务状态归属 [`DesktopStore`]。
pub struct ModelsView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    filter_input: Entity<InputState>,
    /// 页头筛选输入框是否处于展开态（默认折叠为安静的无边框放大镜图标按钮，点按或按 `/` 展开）。
    search_expanded: bool,
    /// 记录上一帧 `filter_input` 是否曾获得焦点，用于稳定检测失焦自动折叠。
    search_was_focused: bool,
    intake_input: Entity<InputState>,
    pool_list_scroll_handle: UniformListScrollHandle,
    /// 页面内输入条提交后的非挤压浮动反馈消息（点击浮层或继续输入时自动清除）。
    intake_feedback: Option<(String, StatusTone)>,
    /// 键盘 `↑`/`↓` 聚焦行标识（仅在抽屉打开或用户显式键盘导航时高亮，杜绝关闭态误高亮）。
    selected_pool: Option<String>,
    keyboard_nav_active: bool,
    /// 记录最近一次打开的抽屉池（用于跨 pool 切换检测）。
    last_open_drawer_pool: Option<String>,
    /// 记录最近一次打开的右侧抽屉快照，供统一 `base::Presence` 在 180ms 滑出退场期间渲染。
    last_drawer_snapshot: Option<ModelsDrawerSnapshot>,
    /// 各供应商配额游标刻度尺的二阶阻尼振子指针（范围 `0.0..=100.0`）。
    quota_springs: BTreeMap<String, VernierSpring>,
    /// 连通测试覆盖延迟（毫秒）。
    probed_latencies: BTreeMap<String, u64>,
    /// 抽屉底部「移除供应商」二次确认武装态（按 `Esc` 优先解除）。
    armed_remove_provider: Option<String>,
    remove_provider_arm_task: Option<Task<()>>,
    /// 编辑自定义 `provider-std` 抽屉底部的二次确认删除武装态。
    armed_delete_custom_provider: Option<String>,
    /// 离线演示模式下确认移除的供应商集合。
    removed_pools: BTreeSet<String>,
    /// 演示模式下的真实壁钟起点映射（驱动 `model.event_lit_intensity` 在 `--demo` 下同样 1.4s 平滑褪色）。
    demo_lit_wall_starts: BTreeMap<String, Instant>,
    /// 本地瞬时事件亮起时钟（例如抽屉内「测试连通」反馈）。
    local_lit_starts: BTreeMap<String, Instant>,
    last_observed_toast_id: Option<u64>,
    /// 上一动画帧时间戳（仅在弹簧运动或 1.4s 褪色期间通过 `window.request_animation_frame()` 帧同步推进，空闲态零定时器）。
    last_animation_tick: Option<Instant>,
    /// 抽屉「模型可见性」虚拟列表滚动句柄（支持 200+ 模型平滑滚动）。
    models_visibility_scroll_handle: UniformListScrollHandle,
    // ---- Batch 3 & Stage 2: OAuth / 自定义供应商 / 密钥行内添加与编辑 / 高级路由抽屉控件状态 ----
    add_key_open: bool,
    add_key_from_unmatched_intake: bool,
    add_key_target_pool: Option<(String, String)>,
    add_key_secret_input: Entity<InputState>,
    add_key_label_input: Entity<InputState>,
    add_key_error: Option<String>,
    oauth_callback_input: Entity<InputState>,
    oauth_copied_feedback: bool,
    custom_label_input: Entity<InputState>,
    custom_id_input: Entity<InputState>,
    custom_url_input: Entity<InputState>,
    custom_key_input: Entity<InputState>,
    custom_protocol_draft: String,
    key_inline_editor: Option<KeyInlineEditorState>,
    key_editor_input: Entity<InputState>,
    adv_default_route_input: Entity<InputState>,
    adv_alias_key_input: Entity<InputState>,
    adv_alias_target_input: Entity<InputState>,
    adv_max_context_input: Entity<InputState>,
    adv_router_draft: RouterConfigDto,
    adv_policy_draft: ModelPolicyDto,
    adv_error: Option<String>,
    adv_initialized: bool,
    // 冻结供应商排序快照：就地点击 AgentStrip 不跳行，仅在搜索词或池集合变更时按「活跃路由 → 已配未用 → 未配置」重排
    frozen_pool_order: Vec<String>,
    frozen_pool_sig: (String, Vec<String>),
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for ModelsView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelsView")
            .field("selected_pool", &self.selected_pool)
            .field("keyboard_nav_active", &self.keyboard_nav_active)
            .field("quota_springs_count", &self.quota_springs.len())
            .finish()
    }
}

impl ModelsView {
    /// 创建模型与供应商页面视图，并订阅 [`DesktopStore`] 与输入框变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选供应商或模型"));
        let intake_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("粘贴 API Key、curl 命令或 .env 配置")
        });
        let add_key_secret_input = cx.new(|cx| {
            InputState::new(window, cx)
                .masked(true)
                .placeholder("粘贴 API Key")
        });
        let add_key_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("备注（可选，例如 生产主力）"));
        let oauth_callback_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("可选：粘贴浏览器回调授权码"));
        let custom_label_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("例如 DeepSeek 或公司内网网关"));
        let custom_id_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("小写字母、数字、- 或 _，例如 deepseek")
        });
        let custom_url_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://api.deepseek.com/v1"));
        let custom_key_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("可选，保存后加密写入密钥池"));
        let key_editor_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("输入新备注或粘贴新 API Key"));
        let adv_default_route_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("留空表示不设全局默认路由"));
        let adv_alias_key_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("别名，例如 fast"));
        let adv_alias_target_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("目标模型，例如 gpt-5.4 或 hk-gpu/deepseek-r1")
        });
        let adv_max_context_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("留空表示不限制，例如 524288 或 200K")
        });

        let (
            initial_drawer,
            initial_springs,
            initial_toast_id,
            initial_router,
            initial_policy,
            initial_custom_draft,
        ) = {
            let model = store.read(cx).model();
            let mut springs = BTreeMap::new();
            for pool in model.keypools() {
                if let PoolQuotaDisplay::Ok { remaining_pct, .. } = derive_pool_quota(model, pool) {
                    springs.insert(pool.pool.clone(), VernierSpring::new(remaining_pct));
                }
            }
            (
                model.models_drawer_pool.clone(),
                springs,
                model.toast.as_ref().map(|t| t.id),
                model.router_config().clone(),
                model.model_policy().clone(),
                model.custom_provider_drawer().cloned(),
            )
        };

        let store_sub = cx.observe(&store, |this, store, cx| {
            this.sync_from_store(&store, cx);
            cx.notify();
        });
        let filter_sub = cx.observe(&filter_input, |this, _, cx| {
            this.ensure_valid_selection(cx);
            cx.notify();
        });
        let filter_event_sub = cx.subscribe_in(
            &filter_input,
            window,
            |this, _, event: &InputEvent, _window, cx| {
                if matches!(event, InputEvent::Blur)
                    && this.search_expanded
                    && this.filter_input.read(cx).value().trim().is_empty()
                {
                    this.search_expanded = false;
                    cx.notify();
                }
            },
        );
        let intake_sub = cx.subscribe_in(
            &intake_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::Change => {
                    this.intake_feedback = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => {
                    this.submit_intake(window, cx);
                }
                _ => {}
            },
        );
        let add_key_secret_sub = cx.subscribe_in(
            &add_key_secret_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.submit_add_key(window, cx);
                }
                InputEvent::Change if this.add_key_error.is_some() => {
                    this.add_key_error = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        let add_key_label_sub = cx.subscribe_in(
            &add_key_label_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.submit_add_key(window, cx);
                }
                InputEvent::Change if this.add_key_error.is_some() => {
                    this.add_key_error = None;
                    cx.notify();
                }
                _ => {}
            },
        );
        let key_editor_sub = cx.subscribe_in(
            &key_editor_input,
            window,
            |this, _, event: &InputEvent, window, cx| match event {
                InputEvent::PressEnter { .. } => {
                    this.submit_key_inline_editor(window, cx);
                }
                InputEvent::Change => {
                    if let Some(editor) = this.key_inline_editor.as_mut()
                        && editor.error.is_some()
                    {
                        editor.error = None;
                        cx.notify();
                    }
                }
                _ => {}
            },
        );
        let oauth_input_sub = cx.subscribe_in(
            &oauth_callback_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_oauth_finish(window, cx);
                }
            },
        );

        Self {
            store,
            focus_handle,
            filter_input,
            search_expanded: false,
            search_was_focused: false,
            intake_input,
            pool_list_scroll_handle: UniformListScrollHandle::new(),
            intake_feedback: None,
            selected_pool: initial_drawer.clone(),
            keyboard_nav_active: false,
            last_open_drawer_pool: initial_drawer.clone(),
            last_drawer_snapshot: initial_custom_draft
                .map(ModelsDrawerSnapshot::Custom)
                .or_else(|| initial_drawer.map(ModelsDrawerSnapshot::Pool)),
            quota_springs: initial_springs,
            probed_latencies: BTreeMap::new(),
            armed_remove_provider: None,
            remove_provider_arm_task: None,
            armed_delete_custom_provider: None,
            removed_pools: BTreeSet::new(),
            demo_lit_wall_starts: BTreeMap::new(),
            local_lit_starts: BTreeMap::new(),
            last_observed_toast_id: initial_toast_id,
            last_animation_tick: None,
            models_visibility_scroll_handle: UniformListScrollHandle::new(),
            add_key_open: false,
            add_key_from_unmatched_intake: false,
            add_key_target_pool: None,
            add_key_secret_input,
            add_key_label_input,
            add_key_error: None,
            oauth_callback_input,
            oauth_copied_feedback: false,
            custom_label_input,
            custom_id_input,
            custom_url_input,
            custom_key_input,
            custom_protocol_draft: "openai".to_string(),
            key_inline_editor: None,
            key_editor_input,
            adv_default_route_input,
            adv_alias_key_input,
            adv_alias_target_input,
            adv_max_context_input,
            adv_router_draft: initial_router,
            adv_policy_draft: initial_policy,
            adv_error: None,
            adv_initialized: false,
            frozen_pool_order: Vec::new(),
            frozen_pool_sig: (String::new(), Vec::new()),
            _subscriptions: vec![
                store_sub,
                filter_sub,
                filter_event_sub,
                intake_sub,
                add_key_secret_sub,
                add_key_label_sub,
                key_editor_sub,
                oauth_input_sub,
            ],
        }
    }

    /// 返回关联的统一状态仓库句柄。
    pub fn store(&self) -> &Entity<DesktopStore> {
        &self.store
    }

    /// 返回当前列表选中的密钥池 ID（初始抽屉关闭时为 `None`，与键盘 `↑`/`↓` 焦点一致）。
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

    /// 页头折叠式搜索框当前是否处于展开态（显式展开或包含非空筛选词）。
    pub fn is_search_expanded(&self, cx: &App) -> bool {
        self.search_expanded || !self.filter_input.read(cx).value().trim().is_empty()
    }

    /// 展开页头行内搜索框并自动聚焦输入光标（点击放大镜图标或按 `/` 触发）。
    pub fn expand_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_expanded = true;
        let fh = self.filter_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 读取指定密钥池当前的 `VernierSpring` 物理指针（供测试校验弹簧收敛与 `reduced_motion` 吸附）。
    pub fn quota_spring(&self, pool_id: &str) -> Option<&VernierSpring> {
        self.quota_springs.get(pool_id)
    }

    /// 清空筛选框、收起折叠搜索并将焦点归还列表。
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search_expanded = false;
        self.search_was_focused = false;
        self.filter_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.ensure_valid_selection(cx);
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 返回顶部 44px 智能接入输入框实体（供跨视图集成测试校验焦点与提交链路）。
    pub fn intake_input(&self) -> &Entity<InputState> {
        &self.intake_input
    }

    /// 单击某个供应商行：点同一行关闭抽屉，点另一行原地切换抽屉内容。
    pub fn click_pool_row(&mut self, pool_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus_handle, cx);
        let already_open =
            self.store.read(cx).model().models_drawer_pool.as_deref() == Some(pool_id);
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        if !self.add_key_from_unmatched_intake {
            self.add_key_open = false;
            self.add_key_target_pool = None;
            self.add_key_error = None;
        }
        self.armed_delete_custom_provider = None;
        self.oauth_copied_feedback = false;
        if already_open {
            self.add_key_open = false;
            self.add_key_from_unmatched_intake = false;
            self.add_key_target_pool = None;
            self.add_key_error = None;
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| s.close_models_drawer(cx));
        } else {
            if self.add_key_from_unmatched_intake
                && let Some(pool) = self.store.read(cx).model().find_pool_or_virtual(pool_id)
            {
                self.add_key_target_pool = Some((pool.plugin, pool.pool));
            }
            self.selected_pool = Some(pool_id.to_string());
            self.last_open_drawer_pool = Some(pool_id.to_string());
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| {
                s.close_custom_provider_drawer(cx);
                s.close_advanced_routing_drawer(cx);
                s.open_pool_in_models(pool_id, cx);
            });
        }
        cx.notify();
    }

    /// 方向键 `↑`/`↓` 移动选择；若抽屉已打开则原地切换抽屉内容（Interaction Convention #3）。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let visible_ids: Vec<String> = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            filter_visible_pools(model, query.as_ref())
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .map(|p| p.pool)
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
        self.keyboard_nav_active = true;
        self.pool_list_scroll_handle
            .scroll_to_item(next_ix, ScrollStrategy::Nearest);
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        let drawer_open = self.store.read(cx).model().models_drawer_pool.is_some();
        if drawer_open {
            self.last_open_drawer_pool = Some(next_pool.clone());
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&next_pool, cx));
        }
        cx.notify();
        Some(next_pool)
    }

    /// 回车键打开当前选中供应商的详情抽屉。
    pub fn open_selected_drawer(&mut self, cx: &mut Context<Self>) {
        let target = {
            let query = self.filter_input.read(cx).value();
            let model = self.store.read(cx).model();
            let visible: Vec<PoolStatus> = filter_visible_pools(model, query.as_ref())
                .into_iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .collect();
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
            self.last_open_drawer_pool = Some(pool_id.clone());
            self.store
                .update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
            cx.notify();
        }
    }

    /// 响应 `Esc`：遵循 `The Topmost First Rule` 先关闭行内添加/编辑与二次确认，再逐层关闭 OAuth / 自定义供应商 / 高级路由 / 详情抽屉并归还焦点。
    pub fn handle_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1. 优先关闭抽屉内的单把密钥行内编辑或添加面板
        if self.key_inline_editor.is_some() {
            self.key_inline_editor = None;
            window.focus(&self.focus_handle, cx);
            cx.notify();
            return;
        }
        if self.add_key_open {
            self.close_add_key_form(window, cx);
            return;
        }
        // 2. 优先解除「移除供应商」或「删除自定义供应商」二次确认武装态，不关闭抽屉
        if self.armed_remove_provider.is_some() {
            self.clear_remove_provider_arm();
            cx.notify();
            return;
        }
        if self.armed_delete_custom_provider.is_some() {
            self.armed_delete_custom_provider = None;
            cx.notify();
            return;
        }
        // 3. 若折叠式搜索框当前聚焦，优先清空并折叠回安静放大镜图标
        if self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window)
        {
            self.clear_filter(window, cx);
            return;
        }
        let any_drawer_before = self.is_any_models_drawer_open(cx);
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled && any_drawer_before && !self.is_any_models_drawer_open(cx) {
            self.keyboard_nav_active = false;
            self.adv_initialized = false;
            window.focus(&self.focus_handle, cx);
        }
        if handled {
            cx.notify();
            return;
        }
        // 4. 无上层抽屉或危险确认时，按 Esc 收起展开态搜索框
        if self.is_search_expanded(cx) {
            self.clear_filter(window, cx);
        }
    }

    fn is_any_models_drawer_open(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        model.models_drawer_pool.is_some()
            || model.custom_provider_drawer().is_some()
            || model.is_advanced_routing_drawer_open()
    }

    /// 直接关闭当前打开的模型页右侧抽屉（点击关闭按钮或列表空白处）并将焦点归还列表。
    pub fn close_drawer_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.add_key_open = false;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = None;
        self.add_key_error = None;
        self.armed_delete_custom_provider = None;
        self.adv_initialized = false;
        if self.is_any_models_drawer_open(cx) {
            self.keyboard_nav_active = false;
            self.store.update(cx, |s, cx| {
                s.cancel_provider_oauth(cx);
                s.close_custom_provider_drawer(cx);
                s.close_advanced_routing_drawer(cx);
                s.close_models_drawer(cx);
            });
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn apply_global_strategy(&mut self, strategy: &str, cx: &mut Context<Self>) {
        let targets: Vec<(String, String)> = {
            let model = self.store.read(cx).model();
            model
                .keypools()
                .iter()
                .filter(|p| !self.removed_pools.contains(&p.pool))
                .filter(|p| !p.strategy.eq_ignore_ascii_case(strategy))
                .map(|p| (p.plugin.clone(), p.pool.clone()))
                .collect()
        };
        if targets.is_empty() {
            return;
        }
        self.store.update(cx, |s, cx| {
            for (plugin, pool) in targets {
                s.set_pool_strategy(&plugin, &pool, strategy, cx);
            }
        });
    }

    fn ensure_valid_selection(&mut self, cx: &App) {
        let Some(sel) = self.selected_pool.as_deref() else {
            return;
        };
        let query = self.filter_input.read(cx).value();
        let model = self.store.read(cx).model();
        let still_valid = filter_visible_pools(model, query.as_ref())
            .into_iter()
            .filter(|p| !self.removed_pools.contains(&p.pool))
            .any(|p| p.pool == sel);
        if !still_valid {
            self.selected_pool = None;
            self.keyboard_nav_active = false;
        }
    }
}

impl Focusable for ModelsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for ModelsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.step_animations_for_frame(window, cx);

        // 双入口上下文总线（Loop A/B）：承接来自工作台跳转的聚焦请求与 `⌘K` 粘贴直通载荷
        let should_focus_intake = self
            .store
            .update(cx, |s, cx| s.take_focus_intake_for(NavTab::Models, cx));
        if should_focus_intake {
            let intake_fh = self.intake_input.read(cx).focus_handle(cx);
            window.focus(&intake_fh, cx);
        }
        let queued_paste = {
            let model = self.store.read(cx).model();
            model.active_tab == NavTab::Models && model.queued_paste_payload().is_some()
        }
        .then(|| {
            self.store
                .update(cx, |s, cx| s.take_queued_paste_payload(cx))
        })
        .flatten();
        if let Some(payload) = queued_paste {
            self.intake_input
                .update(cx, |input, cx| input.set_value(payload, window, cx));
            self.submit_intake(window, cx);
        }

        let filter_focused = self
            .filter_input
            .read(cx)
            .focus_handle(cx)
            .is_focused(window);
        if filter_focused {
            self.search_was_focused = true;
        } else if self.search_was_focused {
            self.search_was_focused = false;
            if self.search_expanded && self.filter_input.read(cx).value().trim().is_empty() {
                self.search_expanded = false;
            }
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let m = tokens.motion;

        let (open_pool, custom_draft_open, adv_is_open) = {
            let model = self.store.read(cx).model();
            (
                model.models_drawer_pool.clone(),
                model.custom_provider_drawer().cloned(),
                model.is_advanced_routing_drawer_open(),
            )
        };
        if adv_is_open && !self.adv_initialized {
            self.sync_advanced_routing_draft(window, cx);
        } else if !adv_is_open && self.adv_initialized {
            self.adv_initialized = false;
        }

        if let Some(ref pool_id) = open_pool {
            self.last_open_drawer_pool = Some(pool_id.clone());
        }
        // 统一单 Presence 驱动三个互斥 468px 抽屉：互相切换时走 160ms 原地换内容，杜绝双层阴影叠压与 64px 重滑
        let active_drawer = if adv_is_open {
            Some(ModelsDrawerSnapshot::Advanced)
        } else if let Some(draft) = custom_draft_open {
            Some(ModelsDrawerSnapshot::Custom(draft))
        } else {
            open_pool.map(ModelsDrawerSnapshot::Pool)
        };
        let drawer_present = active_drawer.is_some();
        if let Some(ref snap) = active_drawer {
            self.last_drawer_snapshot = Some(snap.clone());
        }
        let drawer_dur = if drawer_present && self.keyboard_nav_active {
            std::time::Duration::ZERO
        } else if drawer_present {
            m.drawer_enter
        } else {
            m.drawer_exit
        };
        let drawer_presence = Presence::new("models-right-drawer-presence", drawer_present)
            .transition(Transition::new(drawer_dur).easing(m.gpui_ease_drawer()))
            .sample(window, cx);
        if !drawer_present && !drawer_presence.should_render() {
            self.last_drawer_snapshot = None;
        }
        let drawer_progress = drawer_presence.progress.clamp(0.0, 1.0);
        let drawer_overlay = if let Some(snap) = active_drawer {
            match snap {
                ModelsDrawerSnapshot::Pool(pool_id) => self
                    .render_detail_drawer(&pool_id, false, drawer_progress, window, cx)
                    .map(IntoElement::into_any_element),
                ModelsDrawerSnapshot::Custom(draft) => Some(
                    self.render_custom_provider_drawer(&draft, false, drawer_progress, cx)
                        .into_any_element(),
                ),
                ModelsDrawerSnapshot::Advanced => Some(
                    self.render_advanced_routing_drawer(false, drawer_progress, cx)
                        .into_any_element(),
                ),
            }
        } else if drawer_presence.should_render() {
            self.last_drawer_snapshot
                .clone()
                .and_then(|snap| match snap {
                    ModelsDrawerSnapshot::Pool(pool_id) => self
                        .render_detail_drawer(&pool_id, true, drawer_progress, window, cx)
                        .map(IntoElement::into_any_element),
                    ModelsDrawerSnapshot::Custom(draft) => Some(
                        self.render_custom_provider_drawer(&draft, true, drawer_progress, cx)
                            .into_any_element(),
                    ),
                    ModelsDrawerSnapshot::Advanced => Some(
                        self.render_advanced_routing_drawer(true, drawer_progress, cx)
                            .into_any_element(),
                    ),
                })
        } else {
            None
        };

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
            .on_action(cx.listener(|this, _: &FocusModelsSearch, window, cx| {
                this.expand_search(window, cx);
            }))
            .child(self.render_page_head(window, cx))
            .child(self.render_intake_bar(cx))
            // 下方内容区：100% 单一供应商密钥池列表（ADR-0016）+ 右侧 468px 悬浮抽屉 + 非挤压浮动反馈胶囊
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .bg(c.bench)
                    .child(self.render_pool_list(window, cx))
                    .when_some(drawer_overlay, |this, drawer| this.child(drawer))
                    .when_some(self.render_intake_feedback_overlay(cx), |this, overlay| {
                        this.child(overlay)
                    }),
            )
    }
}
