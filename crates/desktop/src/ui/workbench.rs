//! ZenPie 桌面端工作台页面（`WorkbenchView`）。
//!
//! 严格遵循 `DESIGN.md` Layout / Fixed Position / Components / Interaction Conventions 规范：
//! - **左 256px Agent 侧栏**（`bench` 底 + 右侧 `1px line` 发丝线）：固定顺序渲染全部已安装 Agent，
//!   状态变化绝不重排（`The Fixed Position Rule`）；单行 56px 高，选中为 `slab` 底 + 上下 `line` 发丝线 + `ink` 字；
//! - **右详情区**（`flex_1` + `min_w_0` + `overflow_hidden` + 纵向滚动容器，子项均带 `flex_shrink_0` 防 Taffy 压缩）：
//!   - 56px 详情标题栏：Agent 名称（`Title` 18px 单行截断）、接管方式 `SegmentedUnderline`（`接管配置` / `只读监控` / `不接管`）、
//!     固定宽度操作位（`回滚上次写入` 幽灵按钮 + `预览 Diff` 主/幽灵按钮，以透明度显隐保持位置恒定）；
//!   - 路由与策略条（发丝线分隔，无框中框）：默认模型路由、可点击的 `4×12px` 密钥池 `MeterSegments`（点击跳模型页并打开该池抽屉），
//!     以及直连 `ModelPolicyDto` 的上下文上限与思考强度按 Agent 控制项；
//!   - 工具勾选框网格：分类 `SegmentedUnderline`（`全部` / `MCP` / `Skills`）+ `24px` `FilterInput`（`InputState` 由本视图持有）+
//!     2 列 `48px` `CheckboxGridCell` 网格，双向同步 `DesktopStore` 并显式展示 `CapabilityEligibility` 不支持原因；
//! - 严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

use std::fmt;

use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, ParentElement as _, Render, SharedString, StatefulInteractiveElement as _, Styled,
    Subscription, TestSupportExt as _, Window, div,
};
use zenpie_api::{ModelPolicyDto, PoolStatus};

use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy};
use crate::demo::{AssignmentSyncState, DemoAgent};
use crate::matrix::{Capability, MatrixRow, SEARCH_TOOLS};
use crate::orrery::math::NodeStatus;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    CheckboxGridCell, FilterInput, MeterSegments, SegmentItem, SegmentedUnderline, ZpButton,
    ZpButtonVariant,
};
use crate::ui::shell::NavTab;
use crate::ui::state::{DesktopModel, DesktopStore, agent_short_label};
use crate::ui::sync_modal::SyncDiffModal;

/// 工作台工具网格分类筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToolCategoryFilter {
    /// 全部能力（MCP + 联网工具 + Skills）。
    #[default]
    All,
    /// 仅 MCP 服务与内置联网工具。
    Mcp,
    /// 仅本机 Skills。
    Skills,
}

impl ToolCategoryFilter {
    /// 稳定分段标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcp => "mcp",
            Self::Skills => "skills",
        }
    }

    /// 从分段标识解析。
    pub fn from_id(id: &str) -> Self {
        match id {
            "mcp" => Self::Mcp,
            "skills" => Self::Skills,
            _ => Self::All,
        }
    }

    /// 校验矩阵行是否匹配当前分类。
    pub const fn matches(self, capability: Capability) -> bool {
        match self {
            Self::All => true,
            Self::Mcp => matches!(capability, Capability::Mcp),
            Self::Skills => matches!(capability, Capability::Skills),
        }
    }
}

/// 接管方式分段标识与 `AgentOwnershipMode` 的映射。
pub const fn takeover_segment_id(mode: AgentOwnershipMode) -> &'static str {
    match mode {
        AgentOwnershipMode::FullTakeover => "full_takeover",
        AgentOwnershipMode::Merge => "merge",
        AgentOwnershipMode::Private => "private",
    }
}

/// 从工作台接管方式分段标识还原 `AgentOwnershipMode`。
pub fn takeover_mode_from_segment_id(id: &str) -> Option<AgentOwnershipMode> {
    match id {
        "full_takeover" => Some(AgentOwnershipMode::FullTakeover),
        "merge" => Some(AgentOwnershipMode::Merge),
        "private" => Some(AgentOwnershipMode::Private),
        _ => None,
    }
}

/// 上下文上限快捷档位：`(分段 id, 展示文案, token 上限)`。
const CONTEXT_CAP_PRESETS: [(&str, &str, Option<u64>); 5] = [
    ("inherit", "跟随全局", None),
    ("128000", "128K", Some(128_000)),
    ("200000", "200K", Some(200_000)),
    ("400000", "400K", Some(400_000)),
    ("1000000", "1M", Some(1_000_000)),
];

/// 思考强度档位：`(分段 id, 展示文案, 策略值)`。
const REASONING_EFFORT_PRESETS: [(&str, &str, Option<&str>); 5] = [
    ("default", "默认", None),
    ("low", "低", Some("low")),
    ("medium", "中", Some("medium")),
    ("high", "高", Some("high")),
    ("xhigh", "极高", Some("xhigh")),
];

/// 格式化 Token 上限为紧凑读数（如 `200K` / `1M` / `512K`）。
pub fn format_context_tokens(tokens: u64) -> String {
    if tokens >= 1_000_000 && tokens.is_multiple_of(1_000_000) {
        format!("{}M", tokens / 1_000_000)
    } else if tokens >= 1_000 && tokens.is_multiple_of(1_000) {
        format!("{}K", tokens / 1_000)
    } else if tokens >= 1_024 && tokens.is_multiple_of(1_024) {
        format!("{}K", tokens / 1_024)
    } else {
        format!("{tokens}")
    }
}

/// 将 `ModelPolicyDto` 中指定 Agent 的上下文上限更新为预设值（`None` 表示移除覆盖、跟随全局）。
pub fn apply_agent_context_cap(
    policy: &ModelPolicyDto,
    agent_id: &str,
    cap: Option<u64>,
) -> ModelPolicyDto {
    let mut next = policy.clone();
    match cap {
        Some(tokens) if tokens > 0 => {
            next.per_agent_max_context_tokens
                .insert(agent_id.to_string(), tokens);
        }
        _ => {
            next.per_agent_max_context_tokens.remove(agent_id);
        }
    }
    next
}

/// 将 `ModelPolicyDto` 中指定 Agent 的默认思考强度更新为目标档位（`None` 表示恢复默认）。
pub fn apply_agent_reasoning_effort(
    policy: &ModelPolicyDto,
    agent_id: &str,
    effort: Option<&str>,
) -> ModelPolicyDto {
    let mut next = policy.clone();
    match effort.map(str::trim).filter(|s| !s.is_empty()) {
        Some(level) => {
            next.per_agent_reasoning_effort
                .insert(agent_id.to_string(), level.to_string());
        }
        None => {
            next.per_agent_reasoning_effort.remove(agent_id);
        }
    }
    next
}

/// 按分类与关键词过滤工具矩阵行（保持稳定顺序，绝不重排）。
pub fn filter_tool_rows<'a>(
    rows: &'a [MatrixRow],
    category: ToolCategoryFilter,
    query: &str,
) -> Vec<&'a MatrixRow> {
    let needle = query.trim().to_lowercase();
    rows.iter()
        .filter(|row| {
            if !category.matches(row.capability) {
                return false;
            }
            if needle.is_empty() {
                return true;
            }
            row.assignment.id.to_lowercase().contains(&needle)
                || row.assignment.label.to_lowercase().contains(&needle)
        })
        .collect()
}

fn route_strategy_label(strategy: &str) -> &'static str {
    match strategy.trim().to_ascii_lowercase().as_str() {
        "failover" => "故障转移",
        "round_robin" | "round-robin" => "均衡轮询",
        _ => "默认路由",
    }
}

fn tool_icon(row: &MatrixRow) -> IconName {
    match row.capability {
        Capability::Mcp => {
            if SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id) {
                IconName::Globe
            } else {
                IconName::Network
            }
        }
        Capability::Skills => IconName::BookOpen,
    }
}

fn active_pools_for_agent<'a>(model: &'a DesktopModel, agent: &DemoAgent) -> Vec<&'a PoolStatus> {
    let active_model = agent
        .policy
        .default_model
        .as_deref()
        .or(model.router_config().default_route.as_deref());
    let mut pools = Vec::new();
    if let Some(model_name) = active_model {
        for pool_name in model.pools_for_model(model_name) {
            if let Some(pool) = model.find_pool(&pool_name)
                && !pools.iter().any(|p: &&PoolStatus| p.pool == pool.pool)
            {
                pools.push(pool);
            }
        }
    }
    pools
}

fn build_updated_policy(
    model: &DesktopModel,
    agent: &DemoAgent,
    next_mode: AgentOwnershipMode,
) -> AgentSyncPolicy {
    let mut next = agent.policy.clone();
    let was_private = next.mode == AgentOwnershipMode::Private;
    next.mode = next_mode;
    if was_private && next_mode != AgentOwnershipMode::Private {
        next.sync_models = true;
        next.sync_mcp = true;
        next.sync_rules = true;
        next.sync_skills = model
            .eligibility()
            .check(&agent.agent_id, Capability::Skills, "default")
            .is_eligible();
    }
    next
}

/// ZenPie 桌面端工作台视图（`Entity<WorkbenchView>`）。
pub struct WorkbenchView {
    store: Entity<DesktopStore>,
    filter_input: Entity<InputState>,
    tool_category: ToolCategoryFilter,
    focus_handle: FocusHandle,
    render_sync_modal: bool,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for WorkbenchView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkbenchView")
            .field("tool_category", &self.tool_category)
            .field("render_sync_modal", &self.render_sync_modal)
            .finish()
    }
}

impl Focusable for WorkbenchView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl WorkbenchView {
    /// 创建绑定至 [`DesktopStore`] 的工作台视图，自动订阅仓库更新与工具筛选输入变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let filter_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选工具或技能…"));

        let store_sub = cx.observe(&store, |_, _, cx| cx.notify());
        let input_sub = cx.observe(&filter_input, |_, _, cx| cx.notify());

        Self {
            store,
            filter_input,
            tool_category: ToolCategoryFilter::All,
            focus_handle,
            render_sync_modal: true,
            _subscriptions: vec![store_sub, input_sub],
        }
    }

    /// 配置是否在本视图内嵌渲染 [`SyncDiffModal`]（默认 `true`；若外层 `AppShell` 统一挂载模态则可设为 `false`）。
    pub fn with_embedded_sync_modal(mut self, enabled: bool) -> Self {
        self.render_sync_modal = enabled;
        self
    }

    /// 获取绑定的 [`DesktopStore`] 句柄。
    pub fn store(&self) -> &Entity<DesktopStore> {
        &self.store
    }

    /// 获取当前工具分类筛选。
    pub fn tool_category(&self) -> ToolCategoryFilter {
        self.tool_category
    }

    /// 切换工具分类筛选。
    pub fn set_tool_category(&mut self, category: ToolCategoryFilter, cx: &mut Context<Self>) {
        if self.tool_category != category {
            self.tool_category = category;
            cx.notify();
        }
    }

    /// 读取当前工具筛选关键词。
    pub fn filter_query(&self, cx: &App) -> String {
        self.filter_input.read(cx).value().to_string()
    }

    /// 清除工具筛选关键词并重置分类为“全部”。
    pub fn clear_filter(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.tool_category = ToolCategoryFilter::All;
        self.filter_input
            .update(cx, |state, cx| state.set_value("", window, cx));
        cx.notify();
    }

    // ---------------------------------------------------------------- 左侧 256px Agent 侧栏

    fn render_sidebar(&self, model: &DesktopModel, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let agents = model.agents();
        let selected_id = model.selected_agent_id.as_deref();

        let list = v_flex()
            .id("workbench-agent-list")
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scrollbar()
            .when(agents.is_empty(), |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .flex_shrink_0()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xxl)
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.body, &fonts)
                                .child("未发现本机 Agent"),
                        ),
                )
            })
            .children(agents.iter().map(|agent| {
                let is_selected = selected_id == Some(agent.agent_id.as_str());
                let is_managed = agent.is_managed();
                let pending_count = model.agent_pending_count(&agent.agent_id);
                let has_pending = is_managed && (pending_count > 0 || agent.pending_sync);
                let short = agent_short_label(&agent.agent_id, &agent.name);
                let agent_id_for_click = agent.agent_id.clone();
                let store = self.store.clone();

                let row_bg = if is_selected { c.slab } else { c.bench };
                let name_color = if is_selected {
                    c.ink
                } else if !is_managed {
                    c.ink_3
                } else {
                    c.ink_2
                };
                let icon_bg = if is_managed { c.slab } else { c.bench };
                let icon_fg = if is_selected {
                    c.ink
                } else if is_managed {
                    c.ink_2
                } else {
                    c.ink_4
                };
                let icon_border = if is_managed { c.line_strong } else { c.line };

                let trailing_cue = h_flex()
                    .w(px_to_rems(56.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_end()
                    .gap(tokens.spacing.xs)
                    .map(|this| {
                        if !is_managed {
                            this.child(
                                div()
                                    .text_color(c.ink_4)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("未接管"),
                            )
                        } else if has_pending {
                            let is_numeric = pending_count > 0;
                            let label = if is_numeric {
                                pending_count.to_string()
                            } else {
                                "待同步".to_string()
                            };
                            let text_role = if is_numeric {
                                tokens.typography.mono
                            } else {
                                tokens.typography.label
                            };
                            this.child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.warn),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .text_color(c.warn)
                                    .zp_text(text_role, &fonts)
                                    .child(label),
                            )
                        } else {
                            this.opacity(0.0)
                                .child(div().zp_text(tokens.typography.label, &fonts).child("0"))
                        }
                    });

                h_flex()
                    .id(SharedString::from(format!(
                        "wb-agent-row:{}",
                        agent.plugin_id
                    )))
                    .test_support()
                    .w_full()
                    .h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.lg)
                    .bg(row_bg)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .when(is_selected, |this| {
                        this.border_t_1().border_b_1().border_color(c.line)
                    })
                    .when(!is_selected, |this| {
                        this.border_b_1()
                            .border_color(c.line.opacity(0.6))
                            .hover(move |s| s.bg(c.hover).text_color(c.ink))
                    })
                    .on_click(move |_, _, cx| {
                        store.update(cx, |s, cx| {
                            s.select_agent(&agent_id_for_click, cx);
                        });
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            // Agent 图标格（sm 4px 圆角，与能力页 AgentStrip 同一概念同一组件）
                            .child(
                                div()
                                    .size(tokens.layout.agent_square_size)
                                    .flex_shrink_0()
                                    .rounded(tokens.radius.sm)
                                    .bg(icon_bg)
                                    .border_1()
                                    .border_color(icon_border)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_color(icon_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(short),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(name_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child(agent.name.clone()),
                            ),
                    )
                    .child(trailing_cue)
            }));

        v_flex()
            .id("workbench-sidebar")
            .test_support()
            .w(tokens.layout.sidebar_width)
            .h_full()
            .flex_shrink_0()
            .bg(c.bench)
            .border_r_1()
            .border_color(c.line)
            .child(list)
    }

    // ---------------------------------------------------------------- 右侧详情 56px 标题栏

    fn render_detail_header(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let pending_count = model.agent_pending_count(&agent.agent_id);
        let has_pending = agent.is_managed() && (pending_count > 0 || agent.pending_sync);
        let has_snapshot = agent.last_snapshot.is_some();
        let is_unsync_action = agent.policy.mode == AgentOwnershipMode::Private && has_snapshot;

        let mode_items = vec![
            SegmentItem::new("full_takeover", "接管配置"),
            SegmentItem::new("merge", "只读监控"),
            SegmentItem::new("private", "不接管"),
        ];
        let active_mode_id = takeover_segment_id(agent.policy.mode);

        let store_for_mode = self.store.clone();
        let plugin_id_for_mode = agent.plugin_id.clone();

        let store_for_rollback = self.store.clone();
        let plugin_id_for_rollback = agent.plugin_id.clone();

        let store_for_diff = self.store.clone();
        let plugin_id_for_diff = agent.plugin_id.clone();

        let diff_variant = if has_pending {
            ZpButtonVariant::Primary
        } else {
            ZpButtonVariant::Ghost
        };
        let diff_label = if is_unsync_action {
            "预览解绑"
        } else {
            "预览 Diff"
        };

        // 固定宽度操作位（The Fixed Position Rule：回滚按钮按快照有无通过透明度显隐，绝不挤动相邻按钮）
        let rollback_slot = h_flex()
            .id("wb-rollback-slot")
            .test_support()
            .w(px_to_rems(104.0))
            .flex_shrink_0()
            .justify_end()
            .when(!has_snapshot, |this| this.opacity(0.0))
            .child(
                ZpButton::new(SharedString::from(format!(
                    "wb-rollback:{}",
                    agent.plugin_id
                )))
                .ghost()
                .label("回滚上次写入")
                .disabled(!has_snapshot)
                .on_click(move |_, _, cx| {
                    store_for_rollback.update(cx, |s, cx| {
                        s.rollback_agent_sync(&plugin_id_for_rollback, None, cx);
                    });
                }),
            );

        let diff_slot = h_flex()
            .id("wb-preview-diff-slot")
            .test_support()
            .w(px_to_rems(96.0))
            .flex_shrink_0()
            .justify_end()
            .child(
                ZpButton::new(SharedString::from(format!(
                    "wb-preview-diff:{}",
                    agent.plugin_id
                )))
                .with_variant(diff_variant)
                .label(diff_label)
                .on_click(move |_, _, cx| {
                    store_for_diff.update(cx, |s, cx| {
                        if is_unsync_action {
                            s.plan_agent_unsync(&plugin_id_for_diff, cx);
                        } else {
                            s.plan_agent_sync(&plugin_id_for_diff, cx);
                        }
                    });
                }),
            );

        h_flex()
            .id("workbench-detail-header")
            .w_full()
            .h(tokens.height.list_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.lg)
                    .child(
                        div()
                            .id("wb-agent-title")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.title, &fonts)
                            .child(agent.name.clone()),
                    )
                    .child(
                        div()
                            .id("wb-takeover-mode-slot")
                            .test_support()
                            .flex_shrink_0()
                            .child(
                                SegmentedUnderline::new(
                                    SharedString::from(format!(
                                        "wb-takeover-mode:{}",
                                        agent.plugin_id
                                    )),
                                    mode_items,
                                    active_mode_id,
                                )
                                .on_select(
                                    move |seg_id: &SharedString, _, cx| {
                                        let Some(next_mode) =
                                            takeover_mode_from_segment_id(seg_id.as_ref())
                                        else {
                                            return;
                                        };
                                        store_for_mode.update(cx, |s, cx| {
                                            let Some(current_agent) =
                                                s.model().find_agent(&plugin_id_for_mode).cloned()
                                            else {
                                                return;
                                            };
                                            if current_agent.policy.mode == next_mode {
                                                return;
                                            }
                                            let next_policy = build_updated_policy(
                                                s.model(),
                                                &current_agent,
                                                next_mode,
                                            );
                                            s.save_agent_sync_policy(
                                                &plugin_id_for_mode,
                                                next_policy,
                                                cx,
                                            );
                                        });
                                    },
                                ),
                            ),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(rollback_slot)
                    .child(diff_slot),
            )
    }

    // ---------------------------------------------------------------- 路由与模型策略带

    fn render_routing_and_policy_strip(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let active_model = agent
            .policy
            .default_model
            .as_deref()
            .or(model.router_config().default_route.as_deref());
        let pools = active_pools_for_agent(model, agent);
        let route_strategy = active_model.and_then(|name| {
            let resolved = model
                .router_config()
                .aliases
                .get(name)
                .map_or(name, String::as_str);
            model
                .router_config()
                .routes
                .iter()
                .find(|r| r.name == resolved || r.name == name)
                .map(|r| route_strategy_label(&r.strategy))
        });

        // 1. 路由与可点击 4×12px 密钥池 MeterSegments 行
        let route_row = h_flex()
            .id("workbench-routing-row")
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            .child(
                h_flex()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("默认模型"),
                    )
                    .child(
                        div()
                            .max_w(px_to_rems(280.0))
                            .truncate()
                            .text_color(if active_model.is_some() {
                                c.ink
                            } else {
                                c.ink_4
                            })
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(active_model.unwrap_or("未指定路由").to_string()),
                    )
                    .when_some(route_strategy, |this, strategy| {
                        this.child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(strategy),
                        )
                    }),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .when(pools.is_empty(), |this| {
                        this.child(
                            div()
                                .text_color(c.ink_4)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("无活跃密钥池"),
                        )
                    })
                    .children(pools.into_iter().map(|pool| {
                        let pool_id = pool.pool.clone();
                        let pool_label = model.pool_label(&pool.pool);
                        let segments = model.pool_meter_segments(pool);
                        let (avail, total) = model.pool_available_key_counts(pool);
                        let tone = model.pool_status_tone(pool);
                        let summary = match tone {
                            NodeStatus::Warn => format!("{avail}/{total} · 429"),
                            NodeStatus::Err => format!("{avail}/{total} · 异常"),
                            NodeStatus::Neutral | NodeStatus::Live => format!("{avail}/{total}"),
                        };
                        let tip = SharedString::from(format!("打开模型页查看 {pool_label} 密钥池"));
                        let store_for_pool = self.store.clone();
                        let click_pool_id = pool_id.clone();

                        h_flex()
                            .id(SharedString::from(format!("wb-pool-meter:{pool_id}")))
                            .test_support()
                            .flex_shrink_0()
                            .h(tokens.height.control)
                            .px(tokens.spacing.sm)
                            .rounded(tokens.radius.md)
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .hover(move |s| s.bg(c.hover))
                            .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
                            .on_click(move |_, _, cx| {
                                store_for_pool.update(cx, |s, cx| {
                                    s.open_pool_in_models(&click_pool_id, cx);
                                });
                            })
                            .child(
                                div()
                                    .max_w(px_to_rems(140.0))
                                    .truncate()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(pool_label),
                            )
                            .child(
                                MeterSegments::new(
                                    SharedString::from(format!("wb-meter-seg:{pool_id}")),
                                    segments,
                                )
                                .small()
                                .summary(summary),
                            )
                    })),
            );

        // 2. 真实 ModelPolicyDto 按 Agent 策略行（上下文上限 + 思考强度）
        let model_policy = model.model_policy();
        let current_cap = model_policy
            .per_agent_max_context_tokens
            .get(&agent.agent_id)
            .copied();
        let active_cap_id: SharedString = match current_cap {
            None => SharedString::from("inherit"),
            Some(v) => SharedString::from(v.to_string()),
        };

        let mut cap_items: Vec<SegmentItem> = CONTEXT_CAP_PRESETS
            .iter()
            .map(|(id, label, _)| {
                let text = if *id == "inherit" {
                    if let Some(global) = model_policy.global_max_context_tokens {
                        format!("全局 {}", format_context_tokens(global))
                    } else {
                        (*label).to_string()
                    }
                } else {
                    (*label).to_string()
                };
                SegmentItem::new(*id, text)
            })
            .collect();
        if let Some(custom_val) = current_cap
            && !CONTEXT_CAP_PRESETS
                .iter()
                .any(|(_, _, v)| *v == Some(custom_val))
        {
            cap_items.push(SegmentItem::new(
                custom_val.to_string(),
                format_context_tokens(custom_val),
            ));
        }

        let current_effort = model_policy
            .reasoning_effort_for_agent(Some(&agent.agent_id))
            .map(str::to_string);
        let active_effort_id: SharedString = current_effort.as_deref().map_or_else(
            || SharedString::from("default"),
            |s| SharedString::from(s.to_string()),
        );
        let mut effort_items: Vec<SegmentItem> = REASONING_EFFORT_PRESETS
            .iter()
            .map(|(id, label, _)| SegmentItem::new(*id, *label))
            .collect();
        if let Some(custom_effort) = current_effort.as_deref()
            && !REASONING_EFFORT_PRESETS
                .iter()
                .any(|(id, _, _)| *id == custom_effort)
        {
            effort_items.push(SegmentItem::new(
                custom_effort.to_string(),
                custom_effort.to_string(),
            ));
        }

        let store_for_cap = self.store.clone();
        let agent_id_for_cap = agent.agent_id.clone();

        let store_for_effort = self.store.clone();
        let agent_id_for_effort = agent.agent_id.clone();

        let policy_row = h_flex()
            .id("workbench-policy-row")
            .w_full()
            .flex_shrink_0()
            .flex_wrap()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.lg)
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("上下文上限"),
                    )
                    .child(
                        div().id("wb-context-cap-slot").test_support().child(
                            SegmentedUnderline::new(
                                SharedString::from(format!("wb-context-cap:{}", agent.agent_id)),
                                cap_items,
                                active_cap_id,
                            )
                            .on_select(
                                move |seg_id: &SharedString, _, cx| {
                                    let cap = if seg_id.as_ref() == "inherit" {
                                        None
                                    } else {
                                        seg_id.as_ref().parse::<u64>().ok()
                                    };
                                    store_for_cap.update(cx, |s, cx| {
                                        let next = apply_agent_context_cap(
                                            s.model().model_policy(),
                                            &agent_id_for_cap,
                                            cap,
                                        );
                                        s.save_model_policy(next, cx);
                                    });
                                },
                            ),
                        ),
                    ),
            )
            .child(
                h_flex()
                    .flex_wrap()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("思考强度"),
                    )
                    .child(
                        div().id("wb-reasoning-effort-slot").test_support().child(
                            SegmentedUnderline::new(
                                SharedString::from(format!(
                                    "wb-reasoning-effort:{}",
                                    agent.agent_id
                                )),
                                effort_items,
                                active_effort_id,
                            )
                            .on_select(
                                move |seg_id: &SharedString, _, cx| {
                                    let effort = if seg_id.as_ref() == "default" {
                                        None
                                    } else {
                                        Some(seg_id.as_ref())
                                    };
                                    store_for_effort.update(cx, |s, cx| {
                                        let next = apply_agent_reasoning_effort(
                                            s.model().model_policy(),
                                            &agent_id_for_effort,
                                            effort,
                                        );
                                        s.save_model_policy(next, cx);
                                    });
                                },
                            ),
                        ),
                    ),
            );

        v_flex()
            .id("workbench-routing-policy-strip")
            .w_full()
            .flex_shrink_0()
            .child(route_row)
            .child(policy_row)
    }

    // ---------------------------------------------------------------- 工具勾选框网格区

    fn render_unmanaged_state(
        &self,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let store = self.store.clone();
        let plugin_id = agent.plugin_id.clone();

        let (headline, detail) = if !agent.active {
            (
                format!("{} 插件未启用", agent.name),
                "该 Agent 插件当前未启用，ZenPie 不会读取或写入其本地配置。启用并切换为接管配置后即可管理路由与工具。"
                    .to_string(),
            )
        } else {
            (
                format!("{} 当前处于不接管模式", agent.name),
                "ZenPie 不会向不接管的 Agent 写入路由、MCP 或 Skills 配置。切换为接管配置或只读监控后，可在此勾选可用工具。"
                    .to_string(),
            )
        };

        v_flex()
            .id("workbench-unmanaged-state")
            .test_support()
            .w_full()
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.xxl)
            .gap(tokens.spacing.md)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child(headline),
            )
            .child(
                div()
                    .max_w(px_to_rems(520.0))
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(detail),
            )
            .child(
                h_flex().items_center().gap(tokens.spacing.sm).child(
                    div().id("wb-enable-takeover-slot").test_support().child(
                        ZpButton::new(SharedString::from(format!(
                            "wb-enable-takeover:{}",
                            agent.plugin_id
                        )))
                        .primary()
                        .label("切换为接管配置")
                        .on_click(move |_, _, cx| {
                            store.update(cx, |s, cx| {
                                let Some(current) = s.model().find_agent(&plugin_id).cloned()
                                else {
                                    return;
                                };
                                let next = build_updated_policy(
                                    s.model(),
                                    &current,
                                    AgentOwnershipMode::FullTakeover,
                                );
                                s.save_agent_sync_policy(&plugin_id, next, cx);
                            });
                        }),
                    ),
                ),
            )
    }

    fn render_tools_section(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if !agent.is_managed() {
            return self.render_unmanaged_state(agent, cx).into_any_element();
        }

        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let all_rows = model.matrix_rows();
        let mcp_count = all_rows
            .iter()
            .filter(|r| r.capability == Capability::Mcp)
            .count();
        let skills_count = all_rows
            .iter()
            .filter(|r| r.capability == Capability::Skills)
            .count();
        let query = self.filter_query(cx);
        let filtered_rows = filter_tool_rows(all_rows, self.tool_category, &query);

        let mut assigned_count = 0usize;
        let mut eligible_count = 0usize;
        for row in all_rows {
            let (sync_state, _) = model.assignment_state(&agent.agent_id, row);
            if sync_state != AssignmentSyncState::Unsupported {
                eligible_count += 1;
                if matches!(
                    sync_state,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                ) {
                    assigned_count += 1;
                }
            }
        }

        let category_items = vec![
            SegmentItem::new("all", "全部").count(all_rows.len()),
            SegmentItem::new("mcp", "MCP").count(mcp_count),
            SegmentItem::new("skills", "Skills").count(skills_count),
        ];

        let toolbar = h_flex()
            .id("workbench-tools-toolbar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .id("wb-tool-category-slot")
                    .test_support()
                    .flex_shrink_0()
                    .child(
                        SegmentedUnderline::new(
                            "wb-tool-category",
                            category_items,
                            self.tool_category.id(),
                        )
                        .on_select(cx.listener(
                            |this, seg_id: &SharedString, _, cx| {
                                this.set_tool_category(
                                    ToolCategoryFilter::from_id(seg_id.as_ref()),
                                    cx,
                                );
                            },
                        )),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(format!("{assigned_count} / {eligible_count}")),
                    )
                    .child(
                        div()
                            .id("wb-tool-filter-slot")
                            .test_support()
                            .w(px_to_rems(196.0))
                            .child(FilterInput::filter(
                                "workbench-tool-filter",
                                &self.filter_input,
                            )),
                    ),
            );

        let has_active_filter =
            !query.trim().is_empty() || self.tool_category != ToolCategoryFilter::All;
        let store_for_caps = self.store.clone();

        let grid_body = if filtered_rows.is_empty() {
            v_flex()
                .id("workbench-tools-empty")
                .test_support()
                .w_full()
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if has_active_filter {
                            "当前筛选条件下没有匹配的工具。"
                        } else {
                            "尚未接入任何 MCP 服务或本机 Skills。新增能力默认对已有 Agent 不可见，可在能力页添加后按需分配。"
                        }),
                )
                .child(if has_active_filter {
                    div()
                        .id("wb-clear-filter-slot")
                        .test_support()
                        .child(
                            ZpButton::new("wb-clear-filter")
                                .label("清除筛选")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.clear_filter(window, cx);
                                })),
                        )
                        .into_any_element()
                } else {
                    div()
                        .id("wb-goto-capabilities-slot")
                        .test_support()
                        .child(
                            ZpButton::new("wb-goto-capabilities")
                                .label("前往能力页")
                                .on_click(move |_, _, cx| {
                                    store_for_caps.update(cx, |s, cx| {
                                        s.set_active_tab(NavTab::Capabilities, cx);
                                    });
                                }),
                        )
                        .into_any_element()
                })
                .into_any_element()
        } else {
            let mut rows_el = v_flex().id("workbench-tools-grid").w_full().flex_shrink_0();
            for pair in filtered_rows.chunks(2) {
                let left = pair[0];
                let right = pair.get(1).copied();

                let left_cell = self.render_tool_cell(model, agent, left);
                let left_slot = div()
                    .id(SharedString::from(format!(
                        "wb-tool-cell:{}:{}:{}",
                        agent.agent_id,
                        left.capability.slot(),
                        left.assignment.id
                    )))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .border_r_1()
                    .border_color(c.line)
                    .child(left_cell);

                let right_slot = if let Some(right_row) = right {
                    let right_cell = self.render_tool_cell(model, agent, right_row);
                    div()
                        .id(SharedString::from(format!(
                            "wb-tool-cell:{}:{}:{}",
                            agent.agent_id,
                            right_row.capability.slot(),
                            right_row.assignment.id
                        )))
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .child(right_cell)
                        .into_any_element()
                } else {
                    div()
                        .flex_1()
                        .min_w_0()
                        .h(tokens.height.grid_cell)
                        .bg(c.bench)
                        .border_b_1()
                        .border_color(c.line)
                        .into_any_element()
                };

                rows_el = rows_el.child(
                    h_flex()
                        .w_full()
                        .flex_shrink_0()
                        .items_stretch()
                        .child(left_slot)
                        .child(right_slot),
                );
            }
            rows_el.into_any_element()
        };

        v_flex()
            .id("workbench-tools-section")
            .w_full()
            .flex_shrink_0()
            .child(toolbar)
            .child(grid_body)
            .into_any_element()
    }

    fn render_tool_cell(
        &self,
        model: &DesktopModel,
        agent: &DemoAgent,
        row: &MatrixRow,
    ) -> CheckboxGridCell {
        let (sync_state, unsupported_reason) = model.assignment_state(&agent.agent_id, row);
        let checked = matches!(
            sync_state,
            AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
        );
        let pending_sync = matches!(
            sync_state,
            AssignmentSyncState::PendingWrite | AssignmentSyncState::PendingRemove
        );
        let label = if row.assignment.label.trim().is_empty() {
            row.assignment.id.clone()
        } else {
            row.assignment.label.clone()
        };
        let cell_id = SharedString::from(format!(
            "wb-tool:{}:{}:{}",
            agent.agent_id,
            row.capability.slot(),
            row.assignment.id
        ));

        let mut cell = CheckboxGridCell::new(cell_id, label, checked)
            .icon(tool_icon(row))
            .pending_sync(pending_sync);

        if let Some(reason) = unsupported_reason {
            cell = cell.unsupported_reason(reason);
        } else {
            let store = self.store.clone();
            let agent_id = agent.agent_id.clone();
            let capability = row.capability;
            let tool_id = row.assignment.id.clone();
            cell = cell.on_toggle(move |_, _, cx| {
                store.update(cx, |s, cx| {
                    s.toggle_tool_assignment(&agent_id, capability, &tool_id, cx);
                });
            });
        }

        cell
    }

    // ---------------------------------------------------------------- 右侧详情主面板

    fn render_detail(&self, model: &DesktopModel, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let Some(agent) = model.selected_agent() else {
            return v_flex()
                .id("workbench-detail")
                .flex_1()
                .min_w_0()
                .h_full()
                .overflow_hidden()
                .bg(c.bench)
                .items_center()
                .justify_center()
                .px(tokens.spacing.xl)
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("未选择 Agent"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("在左侧列表选择一个本机 Agent 查看模型路由与工具分配。"),
                )
                .into_any_element();
        };

        v_flex()
            .id("workbench-detail")
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_hidden()
            .bg(c.bench)
            // 1. 固定 56px 详情标题栏
            .child(self.render_detail_header(model, agent, cx))
            // 2. 纵向滚动主体（子容器严格带 flex_shrink_0，防止 Taffy 折叠）
            .child(
                v_flex()
                    .id("workbench-detail-scroll")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_y_scrollbar()
                    .child(self.render_routing_and_policy_strip(model, agent, cx))
                    .child(self.render_tools_section(model, agent, cx)),
            )
            .into_any_element()
    }
}

impl Render for WorkbenchView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let c = zp_tokens(cx).colors;
        let model = self.store.read(cx).model().clone();
        let show_modal = self.render_sync_modal && model.sync_diff_modal.is_some();
        let focus_for_restore = self.focus_handle.clone();

        div()
            .id("workbench-page")
            .test_support()
            .relative()
            .size_full()
            .min_w_0()
            .min_h_0()
            .overflow_hidden()
            .bg(c.bench)
            .track_focus(&self.focus_handle)
            .child(
                h_flex()
                    .items_stretch()
                    .size_full()
                    .min_w_0()
                    .min_h_0()
                    .child(self.render_sidebar(&model, cx))
                    .child(self.render_detail(&model, cx)),
            )
            .when(show_modal, |this| {
                this.child(
                    SyncDiffModal::new(&self.store).on_dismiss(move |window, cx| {
                        window.focus(&focus_for_restore, cx);
                    }),
                )
            })
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{Bounds, ElementId, TestAppContext, WindowBounds, WindowOptions, px, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode};
    use crate::theme::{apply_theme, register_fonts};
    use crate::tokens::ThemeMode;
    use crate::ui::components::AgentChipState;

    #[test]
    fn pure_helpers_handle_policy_mutations_filtering_and_mode_mapping() {
        assert_eq!(
            takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::FullTakeover)),
            Some(AgentOwnershipMode::FullTakeover)
        );
        assert_eq!(
            takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::Merge)),
            Some(AgentOwnershipMode::Merge)
        );
        assert_eq!(
            takeover_mode_from_segment_id(takeover_segment_id(AgentOwnershipMode::Private)),
            Some(AgentOwnershipMode::Private)
        );
        assert_eq!(takeover_mode_from_segment_id("unknown"), None);

        assert_eq!(format_context_tokens(128_000), "128K");
        assert_eq!(format_context_tokens(200_000), "200K");
        assert_eq!(format_context_tokens(524_288), "512K");
        assert_eq!(format_context_tokens(1_000_000), "1M");

        let base = ModelPolicyDto::default();
        let capped = apply_agent_context_cap(&base, "claude", Some(200_000));
        assert_eq!(
            capped.per_agent_max_context_tokens.get("claude"),
            Some(&200_000)
        );
        let cleared_cap = apply_agent_context_cap(&capped, "claude", None);
        assert!(
            !cleared_cap
                .per_agent_max_context_tokens
                .contains_key("claude")
        );

        let reasoned = apply_agent_reasoning_effort(&base, "claude", Some("high"));
        assert_eq!(
            reasoned.reasoning_effort_for_agent(Some("claude")),
            Some("high")
        );
        let cleared_effort = apply_agent_reasoning_effort(&reasoned, "claude", None);
        assert_eq!(
            cleared_effort.reasoning_effort_for_agent(Some("claude")),
            None
        );

        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Workbench);
        let all = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::All, "");
        let mcp = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Mcp, "");
        let skills = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::Skills, "");
        assert_eq!(all.len(), mcp.len() + skills.len());
        assert!(!mcp.is_empty());
        assert!(!skills.is_empty());

        let matched = filter_tool_rows(model.matrix_rows(), ToolCategoryFilter::All, "github");
        assert!(matched.iter().any(|r| r.assignment.id == "github"));
        let empty = filter_tool_rows(
            model.matrix_rows(),
            ToolCategoryFilter::All,
            "no-such-tool-xyz",
        );
        assert!(empty.is_empty());
    }

    #[gpui_kit::test]
    async fn workbench_renders_normal_toggles_tool_jumps_to_models_and_applies_diff(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        let (handle, view) = cx
            .update(|cx| {
                let store_for_win = store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| WorkbenchView::new(store_for_win, window, cx)),
                )
            })
            .await
            .expect("open workbench window at 960x640");

        let initial_order: Vec<String> = cx.read_entity(&store, |s, _| {
            s.model()
                .agents()
                .iter()
                .map(|a| a.plugin_id.clone())
                .collect()
        });
        assert_eq!(initial_order.len(), 6);

        let initial_pending = cx.read_entity(&store, |s, _| s.model().pending_write_count());

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 验证侧栏宽度 256px 且无水平溢出
            let sidebar_bounds = window.find("workbench-sidebar").bounds();
            let detail_bounds = window.find("workbench-detail").bounds();
            assert!((f32::from(sidebar_bounds.size.width) - 256.0).abs() < 1.0);
            assert!(detail_bounds.size.width > px(600.0));
            assert!(detail_bounds.right() <= px(960.5));

            // 切换到 Pi 并在工作台勾选未分配的 github（MCP），验证待写入计数 +1 且侧栏顺序不变
            window.click("wb-agent-row:agent-pi", cx);
            window.render_frame(cx);
            assert_eq!(
                store.read(cx).model().selected_agent_id.as_deref(),
                Some("pi")
            );

            window.click("wb-tool-cell:pi:mcp:github", cx);
            window.render_frame(cx);

            let after_toggle_pending = store.read(cx).model().pending_write_count();
            assert_eq!(after_toggle_pending, initial_pending + 1);

            // 双向同步到能力页 AgentStrip
            let github_row = store
                .read(cx)
                .model()
                .find_matrix_row_by_id("github")
                .expect("github row exists")
                .clone();
            let pi_chip = store
                .read(cx)
                .model()
                .capability_agent_chips(&github_row)
                .into_iter()
                .find(|c| c.id.as_ref() == "pi")
                .expect("pi chip exists");
            assert_eq!(pi_chip.state, AgentChipState::PendingWrite);

            // 侧栏 Agent 顺序保持稳定（Fixed Position Rule）
            let order_after_toggle: Vec<String> = store
                .read(cx)
                .model()
                .agents()
                .iter()
                .map(|a| a.plugin_id.clone())
                .collect();
            assert_eq!(order_after_toggle, initial_order);

            // 点击工作台「预览 Diff」按钮打开 SyncDiffModal，并确认写入落盘
            window.click("wb-preview-diff-slot", cx);
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_some());
            assert!(window.try_find("sync-diff-modal").is_some());

            window.click((ElementId::from("sync-diff-modal"), "apply-slot"), cx);
            window.render_frame(cx);
            assert!(store.read(cx).model().sync_diff_modal.is_none());
            assert_eq!(store.read(cx).model().agent_pending_count("pi"), 0);

            // 点击「回滚上次写入」恢复 Pi 的待写入状态
            window.click("wb-rollback-slot", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().agent_pending_count("pi"), 1);

            // 切换到 Zed，确认不支持的 Skills 格子点击不产生误变更
            window.click("wb-agent-row:agent-zed", cx);
            window.render_frame(cx);
            let zed_pending_before = store.read(cx).model().agent_pending_count("zed");
            window.click("wb-tool-cell:zed:skills:rust-review", cx);
            window.render_frame(cx);
            assert_eq!(
                store.read(cx).model().agent_pending_count("zed"),
                zed_pending_before
            );

            // 切换到 Claude 并点击路由条上的密钥池计量竖条 -> 跳转模型页并打开对应抽屉
            window.click("wb-agent-row:agent-claude", cx);
            window.render_frame(cx);
            window.click("wb-pool-meter:zenmux-builder", cx);
            window.render_frame(cx);
            assert_eq!(store.read(cx).model().active_tab, NavTab::Models);
            assert_eq!(
                store.read(cx).model().models_drawer_pool.as_deref(),
                Some("zenmux-builder")
            );

            // 验证筛选空态与“清除筛选”出路
            store.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
            view.update(cx, |v, cx| {
                v.filter_input.update(cx, |input, cx| {
                    input.set_value("nonexistent-xyz", window, cx)
                });
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("workbench-tools-empty").is_some());
            window.click("wb-clear-filter-slot", cx);
            window.render_frame(cx);
            assert_eq!(view.read(cx).filter_query(cx), "");
            assert!(window.try_find("workbench-tools-empty").is_none());

            // 切换到未接管的 Dsh 应渲染清晰的未接管状态与接管按钮，
            // 且 Diff 操作按钮位置在有无 last_snapshot 之间严格保持不变（Fixed Position Rule）
            let diff_pos_with_snapshot = window.find("wb-preview-diff-slot").bounds().origin;
            window.click("wb-agent-row:agent-dsh", cx);
            window.render_frame(cx);
            assert!(window.try_find("workbench-unmanaged-state").is_some());
            let diff_pos_without_snapshot = window.find("wb-preview-diff-slot").bounds().origin;
            assert_eq!(
                diff_pos_with_snapshot, diff_pos_without_snapshot,
                "预览 Diff 按钮位置在切换有无快照的 Agent 时不得漂移"
            );

            // 验证 ModelPolicyDto 按 Agent 保存后立即更新仓库并重绘无误
            store.update(cx, |s, cx| {
                let next =
                    apply_agent_context_cap(s.model().model_policy(), "claude", Some(400_000));
                let next = apply_agent_reasoning_effort(&next, "claude", Some("xhigh"));
                s.save_model_policy(next, cx);
            });
            window.click("wb-agent-row:agent-claude", cx);
            window.render_frame(cx);
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .model_policy()
                    .effective_context_cap(Some("claude")),
                Some(400_000)
            );
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .model_policy()
                    .reasoning_effort_for_agent(Some("claude")),
                Some("xhigh")
            );
        })
        .expect("run workbench interaction flow");
    }

    #[gpui_kit::test]
    async fn workbench_renders_worst_case_and_empty_datasets_at_960x640_without_overflow(
        cx: &mut TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        // 1. WorstCase 数据集（120+ 字符名称、200+ 工具、极值数字）在 960x640 暗色模式下正常绘制
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Workbench, cx));
        let (worst_handle, _worst_view) = cx
            .update(|cx| {
                let s = worst_store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
                )
            })
            .await
            .expect("open worst-case workbench window");

        cx.update_window(worst_handle, |_, window, cx| {
            window.render_frame(cx);
            let page_bounds = window.find("workbench-page").bounds();
            let detail_bounds = window.find("workbench-detail").bounds();
            assert!(page_bounds.size.width <= px(960.5));
            assert!(detail_bounds.right() <= px(960.5));

            // WorstCase 下打开 SyncDiffModal 也应稳定适配 960x640
            window.click("wb-preview-diff-slot", cx);
            window.render_frame(cx);
            let modal_bounds = window.find("sync-diff-modal").bounds();
            assert!(modal_bounds.size.width <= px(960.5));
            assert!(modal_bounds.size.height <= px(640.5));
        })
        .expect("verify worst-case layout");

        // 2. Empty 空数据集应清晰展示空态且无崩溃
        let empty_store = cx
            .new(|cx| DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Workbench, cx));
        let (empty_handle, _empty_view) = cx
            .update(|cx| {
                let s = empty_store.clone();
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(960.0), px(640.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| WorkbenchView::new(s, window, cx)),
                )
            })
            .await
            .expect("open empty workbench window");

        cx.update_window(empty_handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("workbench-sidebar").is_some());
        })
        .expect("verify empty workbench layout");
    }
}
