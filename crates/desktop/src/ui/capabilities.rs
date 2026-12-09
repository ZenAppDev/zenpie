//! ZenPie 能力页视图（`CapabilitiesView`）。
//!
//! 严格对齐 `DESIGN.md` 与 `PRODUCT.md`：
//! - 86px 实材质 `PageHead`：唯一 24px Geist Pixel Square 读数（`已分配/总数` + `已分配能力`），
//!   两组键值（`接管的 Agent X / Y`、`待写入 N`），右侧分类下划线分段（`全部` / `MCP` / `Skills`）、
//!   24px `FilterInput` 与固定占位宽度的「预览 Diff」按钮（遵循 `The Fixed Position Rule`）；
//! - 铺满整页的 56px `ListRow` 列表：遵循 `The Drawer Zone Rule`，左侧名称与中性类别文案（无彩色类型徽章），
//!   名称右侧为仅含已接管 Agent 的 `AgentStrip`（抽屉打开时仍可见），行尾放来源/传输与测活延迟（1.4s `live` 亮起）；
//! - 原生桌面多选：单击、`⌘+单击`、`Shift+单击`、方向键 `↑↓`、`Enter` 开抽屉、`Esc` 关抽屉；
//! - 468px 右侧 `DetailDrawer`（无遮罩，列表保持可点，原地切换）：
//!   - 单选态：来源/URL/路径、按 Agent 分配清单与 `CapabilityEligibility` 明确不支持原因、MCP 测活、跳转 Diff、二次点击危险删除；
//!   - 多选批量态（`Interaction Convention #2` 绝不预选）：按 Agent 展示「已有 X / 可分配 Y」并单次点击执行，明确列出全部跳过组合及原因。

use std::fmt;

use gpui_kit::component::input::InputState;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, MouseButton, ParentElement as _, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window, actions, div, px,
};
use zenpie_api::McpServerInfo;
use zenpie_decl::LoadMode;

use crate::demo::{AssignmentSyncState, DemoSkillMeta, EligibilityResult};
use crate::matrix::{Capability, MatrixRow, PEER_PREFIX, SEARCH_TOOLS};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentStrip, DetailDrawer, FilterInput, ListRow, PageHead, PageHeadKv, SegmentItem,
    SegmentedUnderline, StatusTone, ZpButton,
};
use crate::ui::state::{
    DangerAction, DesktopModel, DesktopStore, SystemSection, agent_short_label,
};

const CAPABILITIES_KEY_CONTEXT: &str = "ZenPieCapabilities";

actions!(
    zenpie_capabilities,
    [
        SelectNextCapability,
        SelectPrevCapability,
        OpenCapabilityDrawer,
        CloseCapabilityDrawer,
    ]
);

/// 注册能力页快捷键（方向键移动选择、回车打开抽屉、Esc 关闭最上层）。
pub fn bind_capabilities_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("down", SelectNextCapability, Some(CAPABILITIES_KEY_CONTEXT)),
        KeyBinding::new("up", SelectPrevCapability, Some(CAPABILITIES_KEY_CONTEXT)),
        KeyBinding::new(
            "enter",
            OpenCapabilityDrawer,
            Some(CAPABILITIES_KEY_CONTEXT),
        ),
        KeyBinding::new(
            "escape",
            CloseCapabilityDrawer,
            Some(CAPABILITIES_KEY_CONTEXT),
        ),
    ]);
}

/// 能力页分类筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilityFilter {
    /// 全部能力（MCP 与 Skills）。
    #[default]
    All,
    /// 仅 MCP 服务与内置搜索工具。
    Mcp,
    /// 仅本机 Skills。
    Skills,
}

impl CapabilityFilter {
    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcp => "mcp",
            Self::Skills => "skills",
        }
    }

    /// 正式中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Mcp => "MCP",
            Self::Skills => "Skills",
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

    /// 判断一行能力是否满足当前分类筛选。
    pub const fn matches(self, capability: Capability) -> bool {
        match self {
            Self::All => true,
            Self::Mcp => matches!(capability, Capability::Mcp),
            Self::Skills => matches!(capability, Capability::Skills),
        }
    }
}

/// 能力页主视图（观察 `Entity<DesktopStore>`，与工作台共享同一份分配真源）。
pub struct CapabilitiesView {
    store: Entity<DesktopStore>,
    filter: CapabilityFilter,
    search_input: Entity<InputState>,
    focus_handle: FocusHandle,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for CapabilitiesView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CapabilitiesView")
            .field("filter", &self.filter)
            .finish()
    }
}

impl Focusable for CapabilitiesView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl CapabilitiesView {
    /// 创建能力页视图并订阅 `DesktopStore` 与筛选输入框变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("筛选能力名称或标识…"));

        let store_sub = cx.observe(&store, |_, _, cx| {
            cx.notify();
        });
        let input_sub = cx.observe(&search_input, |_, _, cx| {
            cx.notify();
        });

        Self {
            store,
            filter: CapabilityFilter::All,
            search_input,
            focus_handle,
            _subscriptions: vec![store_sub, input_sub],
        }
    }

    /// 当前分类筛选。
    pub const fn filter(&self) -> CapabilityFilter {
        self.filter
    }

    /// 切换分类筛选。
    pub fn set_filter(&mut self, filter: CapabilityFilter, cx: &mut Context<Self>) {
        if self.filter != filter {
            self.filter = filter;
            cx.notify();
        }
    }

    /// 获取筛选输入框实体（便于测试或外部聚焦）。
    pub fn search_input(&self) -> &Entity<InputState> {
        &self.search_input
    }

    /// 清除分类与关键词筛选。
    pub fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = CapabilityFilter::All;
        self.search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        cx.notify();
    }

    /// 计算当前筛选条件下的可见能力行列表（保持原始稳定顺序，绝不因状态变化重排）。
    pub fn visible_rows(&self, cx: &App) -> Vec<MatrixRow> {
        let query = self.search_input.read(cx).value();
        let model = self.store.read(cx).model();
        filter_capability_rows(model, self.filter, query.as_ref())
    }

    /// 返回当前可见能力行的稳定 ID 顺序（用于 Shift 范围选择与方向键移动）。
    pub fn visible_ids(&self, cx: &App) -> Vec<String> {
        self.visible_rows(cx)
            .into_iter()
            .map(|row| row.assignment.id)
            .collect()
    }

    /// 使用方向键按当前显示顺序移动选择（仅移动选择，不主动打开抽屉）。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        let visible = self.visible_ids(cx);
        self.store
            .update(cx, |s, cx| s.move_selection(delta, &visible, cx))
    }

    /// 打开能力详情 / 批量抽屉（回车触发）。
    pub fn open_drawer(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |s, cx| s.open_capabilities_drawer(cx));
    }

    /// 关闭能力详情 / 批量抽屉并归还焦点。
    pub fn close_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled {
            window.focus(&self.focus_handle, cx);
        }
    }

    fn render_page_head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let (assigned_count, total_count) = capability_assigned_counts(model);
        let (managed_agents, total_agents) = model.managed_agent_count();
        let pending_count = model.pending_write_count();

        let mcp_count = model
            .matrix_rows()
            .iter()
            .filter(|r| r.capability == Capability::Mcp)
            .count();
        let skills_count = model
            .matrix_rows()
            .iter()
            .filter(|r| r.capability == Capability::Skills)
            .count();

        let pending_kv = if pending_count > 0 {
            PageHeadKv::new("待写入", format!("{pending_count} 项待同步")).tone(StatusTone::Warn)
        } else {
            PageHeadKv::new("待写入", "0")
        };

        let first_pending_agent = primary_pending_agent_id(model);
        let store_for_diff = self.store.clone();
        let diff_visible = pending_count > 0 && first_pending_agent.is_some();

        let segments = vec![
            SegmentItem::new(CapabilityFilter::All.id(), CapabilityFilter::All.label())
                .count(total_count),
            SegmentItem::new(CapabilityFilter::Mcp.id(), CapabilityFilter::Mcp.label())
                .count(mcp_count),
            SegmentItem::new(
                CapabilityFilter::Skills.id(),
                CapabilityFilter::Skills.label(),
            )
            .count(skills_count),
        ];

        let filter_segment =
            SegmentedUnderline::new("capabilities-category-filter", segments, self.filter.id())
                .on_select(cx.listener(|this, id: &SharedString, _, cx| {
                    this.set_filter(CapabilityFilter::from_id(id.as_ref()), cx);
                }));

        let filter_input = div()
            .w(px_to_rems(184.0))
            .flex_shrink_0()
            .child(FilterInput::filter(
                "capabilities-filter-input",
                &self.search_input,
            ));

        // 遵循 The Fixed Position Rule：预留固定宽度，用透明度显隐，绝不挤动相邻筛选控件
        let diff_button_slot = div()
            .w(px_to_rems(88.0))
            .flex_shrink_0()
            .flex()
            .justify_end()
            .when(!diff_visible, |this| this.opacity(0.0))
            .child(
                ZpButton::new("capabilities-preview-diff")
                    .primary()
                    .small()
                    .label("预览 Diff")
                    .disabled(!diff_visible)
                    .on_click(move |_, _, cx| {
                        if let Some(ref agent_id) = first_pending_agent {
                            store_for_diff.update(cx, |s, cx| s.open_agent_diff(agent_id, cx));
                        }
                    }),
            );

        PageHead::new(format!("{assigned_count}/{total_count}"))
            .readout_unit("已分配能力")
            .kv(PageHeadKv::new(
                "接管的 Agent",
                format!("{managed_agents} / {total_agents}"),
            ))
            .kv(pending_kv)
            .control(filter_segment)
            .control(filter_input)
            .control(diff_button_slot)
    }

    fn render_list_row(
        &self,
        row: &MatrixRow,
        visible_order: &[String],
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let now_ms = model.now_ms();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let display_name = capability_display_name(row, model);
        let type_text = capability_type_label(capability);
        let is_selected = model.is_capability_selected(&tool_id);
        let is_assigned = is_row_assigned_to_any_managed(model, row);
        let chips = model.capability_agent_chips(row);

        let icon_name = capability_icon(row);
        let icon_color = if is_selected {
            c.ink
        } else if !is_assigned {
            c.ink_3
        } else {
            c.ink_2
        };

        let store_for_strip = self.store.clone();
        let tool_id_for_strip = tool_id.clone();
        let strip_id = SharedString::from(format!("cap-strip-{}-{}", capability.slot(), tool_id));

        // 阻止 AgentStrip 内点击事件冒泡到整行 ListRow，避免切换分配时误开/误关抽屉
        let agent_strip = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(AgentStrip::new(strip_id, chips).on_toggle(
                move |agent_id: &SharedString, _, cx| {
                    store_for_strip.update(cx, |s, cx| {
                        s.toggle_tool_assignment(
                            agent_id.as_ref(),
                            capability,
                            &tool_id_for_strip,
                            cx,
                        );
                    });
                },
            ));

        // 行尾次要信息（遵循 The Drawer Zone Rule：抽屉覆盖右侧 468px 时这些信息在抽屉内同样可见）
        let source_summary = capability_trailing_source(row, model);
        let test_result = if capability == Capability::Mcp {
            model.mcp_test_result(&tool_id)
        } else {
            None
        };
        let is_lit = model.is_event_lit(&format!("mcp:{tool_id}"), now_ms);

        let trailing = h_flex()
            .items_center()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .max_w(px_to_rems(200.0))
                    .truncate()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .child(source_summary),
            )
            .when_some(test_result, |this, res| {
                let (latency_text, tone_color, show_dot) = if res.ok {
                    (
                        format!("{}ms", res.latency_ms),
                        if is_lit { c.live } else { c.ink_3 },
                        is_lit,
                    )
                } else {
                    ("失败".to_string(), c.err, true)
                };
                this.child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .when(show_dot, |row_el| {
                            row_el.child(div().size(px(4.0)).bg(tone_color))
                        })
                        .child(
                            div()
                                .text_color(tone_color)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(latency_text),
                        ),
                )
            });

        let row_id = SharedString::from(format!("cap-row-{}-{}", capability.slot(), tool_id));
        let click_tool_id = tool_id;
        let visible_for_click = visible_order.to_vec();
        let store_for_row = self.store.clone();
        let focus_for_row = self.focus_handle.clone();

        ListRow::new(row_id, display_name)
            .subtitle(type_text)
            .selected(is_selected)
            .unused(!is_assigned)
            .leading(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(icon_name)
                            .size(px_to_rems(15.0))
                            .text_color(icon_color),
                    ),
            )
            .middle(agent_strip)
            .trailing(trailing)
            .on_click(move |ev, window, cx| {
                window.focus(&focus_for_row, cx);
                let mods = ev.modifiers();
                store_for_row.update(cx, |s, cx| {
                    if mods.shift {
                        s.select_range(&click_tool_id, &visible_for_click, cx);
                    } else if mods.secondary(cx) || mods.platform || mods.control {
                        s.toggle_select(&click_tool_id, cx);
                    } else {
                        s.click_capability_row(&click_tool_id, cx);
                    }
                });
            })
    }

    fn render_empty_state(&self, has_any_rows: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        if has_any_rows {
            let query = self.search_input.read(cx).value();
            let detail = if !query.trim().is_empty() {
                format!(
                    "在「{}」分类下未找到匹配「{}」的能力",
                    self.filter.label(),
                    query.trim()
                )
            } else {
                format!("「{}」分类下暂无能力条目", self.filter.label())
            };

            v_flex()
                .id("capabilities-empty-filtered")
                .flex_1()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.name, &fonts)
                        .child("没有匹配的能力"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(detail),
                )
                .child(
                    ZpButton::new("capabilities-clear-filter")
                        .label("清除筛选")
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.clear_filters(window, cx);
                        })),
                )
        } else {
            let store_for_plugins = self.store.clone();
            v_flex()
                .id("capabilities-empty-catalog")
                .flex_1()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xxl)
                .items_center()
                .justify_center()
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.name, &fonts)
                        .child("尚未配置任何能力"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("新增能力默认对已有 Agent 不可见，接入后可按 Agent 逐项分配"),
                )
                .child(
                    ZpButton::new("capabilities-open-plugins")
                        .label("管理内置中枢与插件")
                        .on_click(move |_, _, cx| {
                            store_for_plugins.update(cx, |s, cx| {
                                s.open_system_drawer(SystemSection::Plugins, cx);
                            });
                        }),
                )
        }
    }

    fn render_unassigned_notice_bar(
        &self,
        first_row_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let store = self.store.clone();

        h_flex()
            .id("capabilities-unassigned-notice")
            .w_full()
            .h(tokens.height.dense_row)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("新增能力默认对已有 Agent 不可见，点击行内 Agent 图标或打开详情抽屉进行分配"),
            )
            .when_some(first_row_id, |this, row_id| {
                this.child(
                    ZpButton::new("capabilities-inspect-first")
                        .small()
                        .label("打开首项详情")
                        .on_click(move |_, _, cx| {
                            store.update(cx, |s, cx| {
                                s.select_single(&row_id, cx);
                                s.open_capabilities_drawer(cx);
                            });
                        }),
                )
            })
    }

    fn render_single_drawer(&self, row: &MatrixRow, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let now_ms = model.now_ms();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let display_name = capability_display_name(row, model);
        let source_detail = capability_drawer_subtitle(row, model);
        let mcp_server = find_mcp_server(model, &tool_id).cloned();
        let skill_meta = find_skill_meta(model, &tool_id).cloned();
        let test_result = model.mcp_test_result(&tool_id).cloned();
        let is_lit = model.is_event_lit(&format!("mcp:{tool_id}"), now_ms);
        let is_assigned = is_row_assigned_to_any_managed(model, row);

        let load_mode_label = match row.assignment.load_mode {
            LoadMode::Static => "静态常驻",
            LoadMode::Dynamic => "按需加载",
            _ => "静态常驻",
        };

        // 来源与运行元数据区
        let mut meta_section = v_flex()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("来源与状态"),
            )
            .child(kv_line(
                "类型",
                capability_type_label(capability),
                false,
                cx,
            ))
            .child(kv_line("加载方式", load_mode_label, false, cx))
            .child(kv_line("来源", source_detail.clone(), true, cx));

        if let Some(ref server) = mcp_server {
            let auth_summary = if server.auth_headers.is_empty() && server.auth_pool.is_none() {
                "无鉴权头".to_string()
            } else {
                let count = server
                    .auth_headers
                    .len()
                    .max(usize::from(server.auth_pool.is_some()));
                format!("{count} 项凭据头")
            };
            meta_section = meta_section.child(kv_line("鉴权凭据", auth_summary, false, cx));
        }

        if let Some(ref skill) = skill_meta
            && !skill.summary.trim().is_empty()
        {
            meta_section = meta_section.child(kv_line("摘要", skill.summary.clone(), false, cx));
        }

        if let Some(ref res) = test_result {
            let latency_color = if !res.ok {
                c.err
            } else if is_lit {
                c.live
            } else {
                c.ink
            };
            let result_text = if res.ok {
                match res.tool_count {
                    Some(cnt) => format!("连通正常 · {}ms · {} 个工具", res.latency_ms, cnt),
                    None => format!("连通正常 · {}ms", res.latency_ms),
                }
            } else {
                res.message
                    .clone()
                    .unwrap_or_else(|| "连通性探测失败".to_string())
            };
            meta_section = meta_section.child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("最近测活"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .when(is_lit || !res.ok, |this| {
                                this.child(div().size(px(4.0)).bg(latency_color))
                            })
                            .child(
                                div()
                                    .truncate()
                                    .text_color(latency_color)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(result_text),
                            ),
                    ),
            );
        }

        // Agent 分配清单区
        let managed_agents: Vec<_> = model.managed_agents().into_iter().cloned().collect();
        let mut assignment_section = v_flex().gap(tokens.spacing.sm).child(
            div()
                .text_color(c.ink)
                .zp_text(tokens.typography.headline, &fonts)
                .child("Agent 分配"),
        );

        if !is_assigned {
            assignment_section = assignment_section.child(
                div()
                    .py(tokens.spacing.sm)
                    .px(tokens.spacing.md)
                    .bg(c.bench)
                    .rounded(tokens.radius.sm)
                    .border_1()
                    .border_color(c.line)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("新增能力默认对已有 Agent 不可见，按需为下方 Agent 开启分配"),
            );
        }

        if managed_agents.is_empty() {
            assignment_section = assignment_section.child(
                div()
                    .py(tokens.spacing.md)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full().border_t_1().border_color(c.line);
            for agent in managed_agents {
                let (sync_state, unsupported_reason) = model.assignment_state(&agent.agent_id, row);
                let short = agent_short_label(&agent.agent_id, &agent.name);
                let config_path = agent
                    .config_path
                    .clone()
                    .unwrap_or_else(|| format!("~/.config/{}", agent.agent_id));
                let agent_id_click = agent.agent_id.clone();
                let tool_id_click = tool_id.clone();
                let store_click = self.store.clone();

                let right_control = match sync_state {
                    AssignmentSyncState::Unsupported => {
                        let reason_text = unsupported_reason
                            .unwrap_or_else(|| "当前 Agent 不支持该能力".to_string());
                        div()
                            .id(SharedString::from(format!(
                                "cap-drawer-unsupported-{}-{}",
                                tool_id, agent.agent_id
                            )))
                            .max_w(px_to_rems(200.0))
                            .truncate()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(reason_text)
                            .into_any_element()
                    }
                    other => {
                        let (status_label, status_color, has_warn_square, action_label) =
                            match other {
                                AssignmentSyncState::Synced => {
                                    ("已写入", c.ink_3, false, "取消分配")
                                }
                                AssignmentSyncState::Unassigned => {
                                    ("未分配", c.ink_3, false, "分配")
                                }
                                AssignmentSyncState::PendingWrite => {
                                    ("待写入", c.warn, true, "取消分配")
                                }
                                AssignmentSyncState::PendingRemove => {
                                    ("待移除", c.warn, true, "恢复分配")
                                }
                                AssignmentSyncState::Unsupported => unreachable!(),
                            };

                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .when(has_warn_square, |this| {
                                        this.child(div().size(px(4.0)).bg(c.warn))
                                    })
                                    .child(
                                        div()
                                            .text_color(status_color)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child(status_label),
                                    ),
                            )
                            .child(
                                ZpButton::new(SharedString::from(format!(
                                    "cap-drawer-toggle-{}-{}",
                                    tool_id, agent.agent_id
                                )))
                                .small()
                                .label(action_label)
                                .on_click(move |_, _, cx| {
                                    store_click.update(cx, |s, cx| {
                                        s.toggle_tool_assignment(
                                            &agent_id_click,
                                            capability,
                                            &tool_id_click,
                                            cx,
                                        );
                                    });
                                }),
                            )
                            .into_any_element()
                    }
                };

                let agent_badge_bg = match sync_state {
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite => c.slab,
                    _ => c.bench,
                };
                let agent_badge_fg = match sync_state {
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite => c.ink,
                    _ => c.ink_3,
                };

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-drawer-agent-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    div()
                                        .size(tokens.layout.agent_square_size)
                                        .flex_shrink_0()
                                        .rounded(tokens.radius.sm)
                                        .bg(agent_badge_bg)
                                        .border_1()
                                        .border_color(c.line_strong)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(agent_badge_fg)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(short),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink)
                                                .zp_text(tokens.typography.control, &fonts)
                                                .child(agent.name),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(config_path),
                                        ),
                                ),
                        )
                        .child(right_control),
                );
            }
            assignment_section = assignment_section.child(rows_box);
        }

        // 抽屉底部固定操作栏
        let pending_agent_for_tool = model
            .pending_assignments()
            .iter()
            .find(|p| p.capability == capability && p.tool_id == tool_id)
            .map(|p| p.agent_id.clone());

        let mut left_actions = h_flex().items_center().gap(tokens.spacing.sm);
        if let Some(ref server) = mcp_server {
            let server_id = server.id.clone();
            let store_test = self.store.clone();
            left_actions = left_actions.child(
                ZpButton::new(SharedString::from(format!("cap-test-mcp-{server_id}")))
                    .label("测试连通")
                    .on_click(move |_, _, cx| {
                        store_test.update(cx, |s, cx| s.test_mcp_server(&server_id, cx));
                    }),
            );
        }
        if let Some(agent_id) = pending_agent_for_tool {
            let store_diff = self.store.clone();
            left_actions = left_actions.child(
                ZpButton::new(SharedString::from(format!("cap-drawer-diff-{tool_id}")))
                    .primary()
                    .label("预览 Diff")
                    .on_click(move |_, _, cx| {
                        store_diff.update(cx, |s, cx| s.open_agent_diff(&agent_id, cx));
                    }),
            );
        }

        let mut footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(left_actions);

        if let Some(ref server) = mcp_server {
            let danger_action = DangerAction::DeleteMcpServer {
                id: server.id.clone(),
            };
            let armed = model.is_danger_armed(&danger_action);
            let delete_label = if armed {
                danger_action.confirm_label()
            } else {
                "删除服务"
            };
            let store_delete = self.store.clone();
            let server_id = server.id.clone();
            footer = footer.child(
                ZpButton::new(SharedString::from(format!("cap-delete-mcp-{server_id}")))
                    .danger()
                    .confirm_pending(armed)
                    .label(delete_label)
                    .on_click(move |_, _, cx| {
                        store_delete.update(cx, |s, cx| {
                            s.trigger_danger_action(danger_action.clone(), cx);
                        });
                    }),
            );
        }

        DetailDrawer::new(
            SharedString::from(format!("cap-detail-drawer-{tool_id}")),
            display_name,
        )
        .subtitle(source_detail)
        .on_close(cx.listener(|this, _, window, cx| {
            this.close_drawer(window, cx);
        }))
        .child(meta_section)
        .child(assignment_section)
        .footer(footer)
    }

    fn render_batch_drawer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let selected_count = model.capabilities_selected_ids.len();
        let mut mcp_selected = 0usize;
        let mut skills_selected = 0usize;
        for id in &model.capabilities_selected_ids {
            if let Some(row) = model.find_matrix_row_by_id(id) {
                match row.capability {
                    Capability::Mcp => mcp_selected += 1,
                    Capability::Skills => skills_selected += 1,
                }
            }
        }

        let summaries = model.capabilities_batch_summary();
        let mut all_skipped: Vec<(String, String, String)> = Vec::new();
        for summary in &summaries {
            for skip in &summary.eligibility.skipped {
                all_skipped.push((
                    summary.agent_name.clone(),
                    skip.label.clone(),
                    skip.reason.clone(),
                ));
            }
        }

        // 批量分配 Agent 列表（严格遵循 Interaction Convention #2：不预选，逐 Agent 点击执行）
        let mut agent_list = v_flex().gap(tokens.spacing.sm).child(
            div()
                .text_color(c.ink)
                .zp_text(tokens.typography.headline, &fonts)
                .child("批量分配到 Agent"),
        );

        if summaries.is_empty() {
            agent_list = agent_list.child(
                div()
                    .py(tokens.spacing.md)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full().border_t_1().border_color(c.line);
            for summary in summaries {
                let agent_id = summary.agent_id.clone();
                let eligible = summary.eligibility.eligible_count;
                let assigned = summary.eligibility.assigned_count;
                let can_assign = eligible > 0 && assigned < eligible;
                let can_remove = assigned > 0;

                let store_assign = self.store.clone();
                let agent_id_assign = agent_id.clone();
                let store_remove = self.store.clone();
                let agent_id_remove = agent_id.clone();

                let count_text = format!("已有 {assigned} / 可分配 {eligible}");

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!("cap-batch-agent-{agent_id}")))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    div()
                                        .size(tokens.layout.agent_square_size)
                                        .flex_shrink_0()
                                        .rounded(tokens.radius.sm)
                                        .bg(c.bench)
                                        .border_1()
                                        .border_color(c.line_strong)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(summary.short_label),
                                )
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink)
                                                .zp_text(tokens.typography.control, &fonts)
                                                .child(summary.agent_name),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .child(count_text),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "cap-batch-assign-{agent_id}"
                                    )))
                                    .small()
                                    .label("分配")
                                    .disabled(!can_assign)
                                    .on_click(
                                        move |_, _, cx| {
                                            store_assign.update(cx, |s, cx| {
                                                s.batch_assign_selected_to_agent(
                                                    &agent_id_assign,
                                                    true,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "cap-batch-remove-{agent_id}"
                                    )))
                                    .ghost()
                                    .small()
                                    .label("移除")
                                    .disabled(!can_remove)
                                    .on_click(
                                        move |_, _, cx| {
                                            store_remove.update(cx, |s, cx| {
                                                s.batch_assign_selected_to_agent(
                                                    &agent_id_remove,
                                                    false,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ),
                );
            }
            agent_list = agent_list.child(rows_box);
        }

        // 明确列出全部不支持的跳过组合与原因（绝不静默跳过）
        let skipped_section = if all_skipped.is_empty() {
            None
        } else {
            let mut section = v_flex()
                .id("cap-batch-skipped-section")
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(div().size(px(4.0)).bg(c.warn))
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child(format!("将跳过的不兼容组合（{}）", all_skipped.len())),
                        ),
                );
            let mut list = v_flex().w_full().border_t_1().border_color(c.line);
            for (agent_name, tool_label, reason) in all_skipped {
                list = list.child(
                    v_flex()
                        .py(tokens.spacing.sm)
                        .border_b_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xxs)
                        .child(
                            div()
                                .truncate()
                                .text_color(c.ink_2)
                                .zp_text(tokens.typography.control, &fonts)
                                .child(format!("{agent_name} · {tool_label}")),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(reason),
                        ),
                );
            }
            section = section.child(list);
            Some(section)
        };

        let store_clear = self.store.clone();
        let pending_agent = primary_pending_agent_id(model);
        let store_diff = self.store.clone();

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("cap-batch-clear-selection")
                    .ghost()
                    .label("取消多选")
                    .on_click(move |_, _, cx| {
                        store_clear.update(cx, |s, cx| s.clear_capabilities_selection(cx));
                    }),
            )
            .when_some(pending_agent, |this, agent_id| {
                this.child(
                    ZpButton::new("cap-batch-preview-diff")
                        .primary()
                        .label("预览 Diff")
                        .on_click(move |_, _, cx| {
                            store_diff.update(cx, |s, cx| s.open_agent_diff(&agent_id, cx));
                        }),
                )
            });

        let mut drawer =
            DetailDrawer::new("cap-batch-drawer", format!("已选 {selected_count} 项能力"))
                .subtitle(format!("MCP {mcp_selected} · Skills {skills_selected}"))
                .on_close(cx.listener(|this, _, window, cx| {
                    this.close_drawer(window, cx);
                }))
                .child(agent_list)
                .footer(footer);

        if let Some(skipped) = skipped_section {
            drawer = drawer.child(skipped);
        }
        drawer
    }
}

impl Render for CapabilitiesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let visible_rows = self.visible_rows(cx);
        let visible_ids: Vec<String> = visible_rows
            .iter()
            .map(|r| r.assignment.id.clone())
            .collect();

        let (total_rows, assigned_count, drawer_open, selected_ids, single_row) = {
            let model = self.store.read(cx).model();
            let (assigned, total) = capability_assigned_counts(model);
            let single = if model.capabilities_selected_ids.len() == 1 {
                model
                    .find_matrix_row_by_id(&model.capabilities_selected_ids[0])
                    .cloned()
            } else {
                None
            };
            (
                total,
                assigned,
                model.capabilities_drawer_open,
                model.capabilities_selected_ids.clone(),
                single,
            )
        };

        let show_unassigned_banner = total_rows > 0 && assigned_count == 0;
        let first_visible_id = visible_ids.first().cloned();

        let list_body = if visible_rows.is_empty() {
            self.render_empty_state(total_rows > 0, cx)
                .into_any_element()
        } else {
            let mut list_scroll = v_flex()
                .id("capabilities-list-scroll")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scrollbar();
            for row in &visible_rows {
                list_scroll = list_scroll.child(self.render_list_row(row, &visible_ids, cx));
            }
            list_scroll.into_any_element()
        };

        let drawer_overlay = if drawer_open && selected_ids.len() > 1 {
            Some(self.render_batch_drawer(cx).into_any_element())
        } else if drawer_open {
            single_row.map(|row| self.render_single_drawer(&row, cx).into_any_element())
        } else {
            None
        };

        v_flex()
            .id("zenpie-capabilities-page")
            .key_context(CAPABILITIES_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .size_full()
            .bg(c.bench)
            .on_action(cx.listener(|this, _: &SelectNextCapability, _, cx| {
                this.move_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectPrevCapability, _, cx| {
                this.move_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenCapabilityDrawer, _, cx| {
                this.open_drawer(cx);
            }))
            .on_action(cx.listener(|this, _: &CloseCapabilityDrawer, window, cx| {
                this.close_drawer(window, cx);
            }))
            .child(self.render_page_head(cx))
            .child(
                div()
                    .id("capabilities-body-zone")
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    // 点击列表空白处关闭详情抽屉（DESIGN.md Detail Drawer 规范）
                    .on_click(cx.listener(|this, _, window, cx| {
                        let is_open = this.store.read(cx).model().capabilities_drawer_open;
                        if is_open {
                            this.store
                                .update(cx, |s, cx| s.close_capabilities_drawer(cx));
                            window.focus(&this.focus_handle, cx);
                        }
                    }))
                    .when(show_unassigned_banner, |this| {
                        this.child(self.render_unassigned_notice_bar(first_visible_id, cx))
                    })
                    .child(list_body)
                    // 468px 右侧详情/批量抽屉叠在列表右侧，无遮罩，列表保持可点击
                    .when_some(drawer_overlay, |this, drawer| {
                        this.child(
                            div()
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .child(drawer),
                        )
                    }),
            )
    }
}

// ============================================================================
// 纯函数辅助（供视图与单元测试共用）
// ============================================================================

/// 按分类与关键词筛选能力行，严格保留原始列表顺序（状态变化不重排）。
pub fn filter_capability_rows(
    model: &DesktopModel,
    filter: CapabilityFilter,
    raw_query: &str,
) -> Vec<MatrixRow> {
    let query = raw_query.trim().to_lowercase();
    model
        .matrix_rows()
        .iter()
        .filter(|row| {
            if !filter.matches(row.capability) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let name = capability_display_name(row, model).to_lowercase();
            let id = row.assignment.id.to_lowercase();
            let type_label = capability_type_label(row.capability).to_lowercase();
            let source = capability_drawer_subtitle(row, model).to_lowercase();
            name.contains(&query)
                || id.contains(&query)
                || type_label.contains(&query)
                || source.contains(&query)
        })
        .cloned()
        .collect()
}

/// 统计 `(至少被一个已接管 Agent 分配的能力数, 能力总数)`。
pub fn capability_assigned_counts(model: &DesktopModel) -> (usize, usize) {
    let total = model.matrix_rows().len();
    let assigned = model
        .matrix_rows()
        .iter()
        .filter(|row| is_row_assigned_to_any_managed(model, row))
        .count();
    (assigned, total)
}

/// 判断一项能力是否至少分配给了一个已接管且支持该能力的 Agent。
pub fn is_row_assigned_to_any_managed(model: &DesktopModel, row: &MatrixRow) -> bool {
    model.managed_agents().into_iter().any(|agent| {
        matches!(
            model
                .eligibility()
                .check(&agent.agent_id, row.capability, &row.assignment.id),
            EligibilityResult::Eligible
        ) && row.assignment.visible_to(Some(&agent.agent_id))
    })
}

fn primary_pending_agent_id(model: &DesktopModel) -> Option<String> {
    model
        .pending_assignments()
        .first()
        .map(|p| p.agent_id.clone())
        .or_else(|| {
            model
                .managed_agents()
                .into_iter()
                .find(|a| a.pending_sync)
                .map(|a| a.agent_id.clone())
        })
}

fn capability_type_label(capability: Capability) -> &'static str {
    match capability {
        Capability::Mcp => "MCP",
        Capability::Skills => "Skill",
    }
}

fn capability_display_name(row: &MatrixRow, model: &DesktopModel) -> String {
    if !row.assignment.label.trim().is_empty() {
        return row.assignment.label.clone();
    }
    if row.capability == Capability::Skills
        && let Some(skill) = find_skill_meta(model, &row.assignment.id)
        && !skill.name.trim().is_empty()
    {
        return skill.name.clone();
    }
    if row.capability == Capability::Mcp
        && let Some(server) = find_mcp_server(model, &row.assignment.id)
        && !server.label.trim().is_empty()
    {
        return server.label.clone();
    }
    row.assignment.id.clone()
}

fn capability_icon(row: &MatrixRow) -> IconName {
    match row.capability {
        Capability::Skills => IconName::BookOpen,
        Capability::Mcp => {
            if SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id) {
                IconName::Globe
            } else if row.assignment.id.starts_with(PEER_PREFIX) {
                IconName::Network
            } else {
                IconName::HardDrive
            }
        }
    }
}

fn find_mcp_server<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a McpServerInfo> {
    model.mcp_servers().iter().find(|s| s.id == id)
}

fn find_skill_meta<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a DemoSkillMeta> {
    model.skills().iter().find(|s| s.id == id)
}

fn capability_trailing_source(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id) {
                "内置 MCP".to_string()
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("联邦 · {peer}")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                compact_host_or_url(&server.url)
            } else {
                row.plugin_id.clone()
            }
        }
        Capability::Skills => find_skill_meta(model, &row.assignment.id)
            .map(|s| s.source_path.clone())
            .unwrap_or_else(|| format!("~/.zenpie/skills/{}", row.assignment.id)),
    }
}

fn capability_drawer_subtitle(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id) {
                format!("{} · 内置搜索工具", row.plugin_id)
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("peer:{peer} · 联邦导出")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                server.url.clone()
            } else {
                format!("{} · {}", row.plugin_id, row.assignment.id)
            }
        }
        Capability::Skills => find_skill_meta(model, &row.assignment.id)
            .map(|s| s.source_path.clone())
            .unwrap_or_else(|| format!("~/.zenpie/skills/{}/SKILL.md", row.assignment.id)),
    }
}

fn compact_host_or_url(url: &str) -> String {
    let stripped = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    stripped.split('/').next().unwrap_or(stripped).to_string()
}

fn kv_line(
    key: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let value_role = if mono {
        tokens.typography.mono
    } else {
        tokens.typography.control
    };

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(tokens.spacing.md)
        .child(
            div()
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child(key),
        )
        .child(
            div().flex_1().min_w_0().flex().justify_end().child(
                div()
                    .truncate()
                    .text_color(c.ink_2)
                    .zp_text(value_role, &fonts)
                    .child(value.into()),
            ),
        )
}

// ============================================================================
// 单元测试与 GPUI 无头交互集成测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::{Pixels, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode};
    use crate::theme::apply_theme;
    use crate::tokens::{ThemeMode, size as win_size};
    use crate::ui::components::AgentChipState;
    use crate::ui::shell::NavTab;
    use crate::ui::state::{AssignmentToggleOutcome, DangerClickOutcome};

    #[test]
    fn filter_and_counts_preserve_order_and_match_categories() {
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
        let (assigned, total) = capability_assigned_counts(&model);
        assert!(total >= 8);
        assert!(assigned > 0 && assigned < total);

        let all = filter_capability_rows(&model, CapabilityFilter::All, "");
        assert_eq!(all.len(), total);

        let mcp = filter_capability_rows(&model, CapabilityFilter::Mcp, "");
        let skills = filter_capability_rows(&model, CapabilityFilter::Skills, "");
        assert_eq!(mcp.len() + skills.len(), total);
        assert!(mcp.iter().all(|r| r.capability == Capability::Mcp));
        assert!(skills.iter().all(|r| r.capability == Capability::Skills));

        let filtered = filter_capability_rows(&model, CapabilityFilter::All, "context7");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].assignment.id, "context7");

        let miss = filter_capability_rows(&model, CapabilityFilter::All, "__no_such_tool__");
        assert!(miss.is_empty());
    }

    #[gpui_kit::test]
    fn capabilities_view_renders_normal_worst_case_and_min_window_cleanly(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        // 1. Normal 数据集 + 960x640 最小窗口
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let store_for_win = store.clone();
        let min_size = size(
            Pixels::from(win_size::MIN_WINDOW.0),
            Pixels::from(win_size::MIN_WINDOW.1),
        );
        let win = cx.open_window(min_size, |window, cx| {
            CapabilitiesView::new(store_for_win, window, cx)
        });

        let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
        let view = win.root(&mut vcx).expect("capabilities root entity");

        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(view.read(cx).filter(), CapabilityFilter::All);
            assert!(view.read(cx).visible_rows(cx).len() >= 8);
        });

        // 2. WorstCase 压力数据集 + 深色主题
        cx.update(|cx| {
            apply_theme(ThemeMode::Dark, cx);
        });
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
        let (worst_view, worst_vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(worst_store.clone(), window, cx));
        worst_vcx.update(|window, cx| {
            // 打开单选抽屉渲染长 URL / CJK / emoji
            let first_id = worst_view.read(cx).visible_ids(cx)[0].clone();
            worst_store.update(cx, |s, cx| s.click_capability_row(&first_id, cx));
            window.draw(cx).clear(cx);
            assert!(worst_store.read(cx).model().capabilities_drawer_open);
        });
    }

    #[gpui_kit::test]
    fn capabilities_agent_strip_toggle_and_unsupported_reason_sync_with_store(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let (_view, vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

        vcx.update(|window, cx| {
            let initial_pending = store.read(cx).model().pending_write_count();

            // 1. 切换 pi 对 github (MCP) 的分配 -> 进入 PendingWrite，与工作台共享真源
            let toggled = store.update(cx, |s, cx| {
                s.toggle_tool_assignment("pi", Capability::Mcp, "github", cx)
            });
            assert!(matches!(
                toggled,
                AssignmentToggleOutcome::Toggled {
                    assigned: true,
                    sync_state: AssignmentSyncState::PendingWrite,
                    ..
                }
            ));
            assert_eq!(
                store.read(cx).model().pending_write_count(),
                initial_pending + 1
            );

            // 2. Zed 对 Skills 必须显式给出不支持原因（绝不静默禁用/修改）
            let skill_row = store
                .read(cx)
                .model()
                .find_matrix_row_by_id("rust-review")
                .expect("normal 数据集应包含 rust-review")
                .clone();
            let chips = store.read(cx).model().capability_agent_chips(&skill_row);
            let zed_chip = chips
                .iter()
                .find(|chip| chip.id.as_ref() == "zed")
                .expect("已接管 Agent 条应包含 zed");
            match &zed_chip.state {
                AgentChipState::Unsupported(reason) => {
                    assert!(reason.contains("Zed"), "应显式包含 Zed 不支持原因");
                }
                other => panic!("期望 Zed Skill 芯片为 Unsupported，实际为 {other:?}"),
            }
            // 未接管的 dsh 不应占 AgentStrip 位置（Interaction Convention #7）
            assert!(!chips.iter().any(|chip| chip.id.as_ref() == "dsh"));

            // 打开 rust-review 单选抽屉渲染不支持原因
            store.update(cx, |s, cx| s.click_capability_row("rust-review", cx));
            window.draw(cx).clear(cx);
            assert!(store.read(cx).model().capabilities_drawer_open);

            // 3. 测试 MCP 连通点亮 1.4s live 延迟 + 二次点击删除远程 MCP 服务
            store.update(cx, |s, cx| {
                s.click_capability_row("context7", cx);
                s.test_mcp_server("context7", cx);
            });
            {
                let model = store.read(cx).model();
                assert!(model.mcp_test_result("context7").is_some_and(|r| r.ok));
                assert!(model.is_event_lit("mcp:context7", model.now_ms()));
            }
            window.draw(cx).clear(cx);

            let del = DangerAction::DeleteMcpServer {
                id: "context7".to_string(),
            };
            let first = store.update(cx, |s, cx| s.trigger_danger_action(del.clone(), cx));
            assert!(matches!(first, DangerClickOutcome::Armed(_)));
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("context7")
                    .is_some()
            );
            window.draw(cx).clear(cx);

            let second = store.update(cx, |s, cx| s.trigger_danger_action(del, cx));
            assert!(matches!(second, DangerClickOutcome::Confirmed(_)));
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("context7")
                    .is_none()
            );
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    fn capabilities_multi_select_batch_drawer_never_preselects_and_lists_skipped(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let (view, vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

        vcx.update(|window, cx| {
            let visible = view.read(cx).visible_ids(cx);
            let pending_before = store.read(cx).model().pending_write_count();

            // 多选 MCP + Skill 进入批量抽屉：绝不预选或自动改动分配状态
            store.update(cx, |s, cx| {
                s.select_single("context7", cx);
                s.select_range("rust-review", &visible, cx);
            });
            window.draw(cx).clear(cx);

            {
                let model = store.read(cx).model();
                assert!(model.is_capabilities_batch_mode());
                assert!(model.capabilities_drawer_open);
                assert_eq!(
                    model.pending_write_count(),
                    pending_before,
                    "进入批量模式绝不能预选或自动修改任何分配"
                );
                let summaries = model.capabilities_batch_summary();
                let zed = summaries
                    .iter()
                    .find(|row| row.agent_id == "zed")
                    .expect("批量汇总应包含 Zed");
                assert!(
                    !zed.eligibility.skipped.is_empty(),
                    "批量抽屉必须显式列出 Zed 跳过的 Skills 及原因"
                );
            }

            // 显式点击一次后执行批量分配，跳过组合被报告
            let report = store.update(cx, |s, cx| {
                s.batch_assign_selected_to_agent("zed", true, cx)
            });
            assert!(!report.skipped.is_empty());
            window.draw(cx).clear(cx);

            // 点击预览 Diff 跨页跳转至工作台并打开对应 Agent 的 Sync Diff 模态
            let target_agent =
                primary_pending_agent_id(store.read(cx).model()).expect("应存在待写入 Agent");
            store.update(cx, |s, cx| s.open_agent_diff(&target_agent, cx));
            {
                let model = store.read(cx).model();
                assert_eq!(model.active_tab, NavTab::Workbench);
                assert!(model.sync_diff_modal.is_some());
            }
        });
    }

    #[gpui_kit::test]
    fn capabilities_empty_filter_clears_and_empty_dataset_renders(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let (view, vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(store.clone(), window, cx));

        vcx.update(|window, cx| {
            let input = view.read(cx).search_input().clone();
            input.update(cx, |state, cx| {
                state.set_value("zzzz-nonexistent", window, cx);
            });
            view.update(cx, |v, cx| v.set_filter(CapabilityFilter::Skills, cx));
            window.draw(cx).clear(cx);
            assert!(view.read(cx).visible_rows(cx).is_empty());

            // 点击「清除筛选」后恢复全部能力
            view.update(cx, |v, cx| v.clear_filters(window, cx));
            window.draw(cx).clear(cx);
            assert_eq!(view.read(cx).filter(), CapabilityFilter::All);
            assert!(view.read(cx).search_input().read(cx).value().is_empty());
            assert!(!view.read(cx).visible_rows(cx).is_empty());
        });

        // 零数据空状态渲染验证
        let empty_store = cx.new(|cx| {
            DesktopStore::from_demo_dataset(DemoDataset::empty(), NavTab::Capabilities, cx)
        });
        let (empty_view, empty_vcx) =
            cx.add_window_view(|window, cx| CapabilitiesView::new(empty_store.clone(), window, cx));
        empty_vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert!(empty_view.read(cx).visible_rows(cx).is_empty());
        });
    }
}
