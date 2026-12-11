//! ZenPie 能力页视图（`CapabilitiesView`）。
//!
//! 严格对齐 `DESIGN.md` 与 `PRODUCT.md`：
//! - 86px 实材质 `PageHead`：分子 24px Geist Pixel Square 读数 + 11px `ink-3` 分母/单位（`/ N 已启用`），
//!   两组键值（`接管的 Agent X / Y`、`待写入 N 处`），右侧 4 档无计数下划线分段（`全部` / `MCP` / `联网搜索` / `Skills`）
//!   与紧凑 24px `FilterInput`；
//! - 页头正下方 44px `bench` 底无边框行内导入条（统一单条底部 `line` 发丝线 + `添加服务` 小按钮；反馈通过非挤动悬浮药丸呈递）；
//! - 虚拟化分组列表（`v_virtual_list` + `Scrollbar::vertical`，`MCP` / `联网搜索` / `Skills`）：32px 分组头 + 56px `ListRow`，
//!   左侧采用 LobeHub / Simple Icons 单色 SVG 图标，副标题展示真实命令 / URL / 紧凑相对技能路径，
//!   名称右侧为无框单色 SVG `AgentStrip`（抽屉打开时仍可见），行尾右对齐 `常驻` / `按需` 与紧凑延迟读数；
//! - 原生桌面多选：单击、`⌘+单击`、`Shift+单击`、方向键 `↑↓`、`Enter` 开抽屉、`Esc` 或点击列表下方兄弟空白区关抽屉；
//! - 468px 右侧动画 `DetailDrawer`（由 `gpui_kit::base::Presence` 驱动可打断进出场，静止零后台计时器，无遮罩列表保持可点）：
//!   - 单选态：顶部横向 3 列 `cp-meta`（24px 等高对齐：类型 | 延迟 + 测试连通 | 加载方式 `常驻`/`按需` 切换）、可点击 36px Agent 行
//!     （无框单色 SVG + 预留 6×6px 透明状态槽 + 悬停显现 `分配`/`移除`）、独立 `写入位置`（智能中部截断路径/尾键 + 固定 76px `已写入`/`预览变更` 槽位）、
//!     内凹 `bench` 底栏固定宽度二次确认 `移除服务`（未武装为幽灵按钮，武装后切换 `err-soft`）；
//!   - 多选批量态（`Interaction Convention #2` 绝不预选）：副标题以顿号列出实际选中工具名、可点击 36px Agent 行
//!     （无框单色 SVG + 等宽 `2 / 4` + 悬停显现 `全部分配`/`全部移除`），明确列出全部跳过原因。

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{
    Icon, IconName, Sizable as _, VirtualListScrollHandle, h_flex, v_flex, v_virtual_list,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, MouseButton, ParentElement as _, Pixels, Render, ScrollStrategy,
    SharedString, Size, StatefulInteractiveElement as _, Styled, Subscription, Window, actions,
    div, px, size, svg,
};
use zenpie_agent::skills_discovery;
use zenpie_api::{AddMcpServerRequest, McpServerInfo, UpdateMcpServerRequest};
use zenpie_decl::LoadMode;

use crate::demo::{AssignmentSyncState, DemoAgent, DemoSkillMeta, EligibilityResult};
use crate::hub::{find_installed_mcp_server, host_from_url};
use crate::icons::{agent_icon_path, tool_icon_path};
use crate::matrix::{Capability, MatrixRow, PEER_PREFIX, SEARCH_TOOLS};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    AgentStrip, DetailDrawer, FilterInput, ListRow, OverflowTooltipText, PageHead, PageHeadKv,
    SegmentItem, SegmentedUnderline, StatusTone, ZpButton, ZpButtonVariant, ZpCheckbox, ZpInput,
    compact_latency_ms, smart_truncate_path,
};
use crate::ui::shell::NavTab;
use crate::ui::state::{DangerAction, DesktopModel, DesktopStore, IntakeDraftState, IntakeTab};
use crate::ui::state_capabilities::{
    DetectedIntake, SearchEngineRowDraft, build_five_engine_search_drafts, expand_local_skill_path,
    parse_auth_header_lines, remote_peer_attribution, reorder_search_engine,
    validate_search_engine_drafts,
};
use crate::ui::state_navigation::GLOBAL_RULES_CAPABILITY_ID;

const CAPABILITIES_KEY_CONTEXT: &str = "ZenPieCapabilities";
const GROUP_HEADER_HEIGHT_PX: f32 = 32.0;
const LIST_BLANK_TAIL_HEIGHT_PX: f32 = 8.0;
const BATCH_SKIPPED_PREVIEW_CAP: usize = 50;

const SMART_PASTE_TEMPLATE_MCP_JSON: &str = "{\n  \"mcpServers\": {\n    \"my-server\": {\n      \"url\": \"https://mcp.example.com/mcp\"\n    }\n  }\n}";
const SMART_PASTE_TEMPLATE_MCP_URL: &str = "https://mcp.example.com/mcp";
const SMART_PASTE_TEMPLATE_GITHUB_SKILL: &str = "ZenAppDev/zenpie-skills";
const SMART_PASTE_TEMPLATE_LOCAL_SKILL: &str = "~/skills/my-skill";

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

/// 能力页分组类别（严格与顶部分类筛选及天体仪环层一致）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CapabilityGroup {
    /// 远程 MCP 服务。
    Mcp,
    /// 内置联网搜索工具（`web_search` / `fetch`）。
    Search,
    /// 本机 Skills。
    Skills,
    /// 跨 Agent 全局指令（`AGENTS.md`）。
    Rules,
}

impl CapabilityGroup {
    /// 矩阵能力分组渲染固定顺序（`Rules` 作为顶层特殊规则分组在视图层追加）。
    pub const ALL: [Self; 3] = [Self::Mcp, Self::Search, Self::Skills];

    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::Mcp => "mcp",
            Self::Search => "search",
            Self::Skills => "skills",
            Self::Rules => "rules",
        }
    }

    /// 正式中文分组标题。
    pub const fn label(self) -> &'static str {
        match self {
            Self::Mcp => "MCP",
            Self::Search => "联网搜索",
            Self::Skills => "Skills",
            Self::Rules => "规则",
        }
    }
}

/// 能力页分类筛选。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum CapabilityFilter {
    /// 全部能力（MCP、联网搜索、Skills 与规则）。
    #[default]
    All,
    /// 仅 MCP 服务。
    Mcp,
    /// 仅联网搜索工具。
    Search,
    /// 仅本机 Skills。
    Skills,
    /// 仅跨 Agent 全局规则（`AGENTS.md`）。
    Rules,
}

impl CapabilityFilter {
    /// 稳定业务标识。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Mcp => "mcp",
            Self::Search => "search",
            Self::Skills => "skills",
            Self::Rules => "rules",
        }
    }

    /// 正式中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Mcp => "MCP",
            Self::Search => "联网搜索",
            Self::Skills => "Skills",
            Self::Rules => "规则",
        }
    }

    /// 从分段标识解析。
    pub fn from_id(id: &str) -> Self {
        match id {
            "mcp" => Self::Mcp,
            "search" => Self::Search,
            "skills" => Self::Skills,
            "rules" => Self::Rules,
            _ => Self::All,
        }
    }

    /// 判断一行能力是否满足当前分类筛选。
    pub fn matches_row(self, row: &MatrixRow) -> bool {
        match self {
            Self::All => true,
            Self::Mcp => capability_group(row) == CapabilityGroup::Mcp,
            Self::Search => capability_group(row) == CapabilityGroup::Search,
            Self::Skills => capability_group(row) == CapabilityGroup::Skills,
            Self::Rules => false,
        }
    }

    /// 判断一等公民全局规则（`AGENTS.md`）是否满足当前分类与关键词筛选。
    pub fn matches_global_rules(self, raw_query: &str, model: &DesktopModel) -> bool {
        match self {
            Self::Mcp | Self::Search | Self::Skills => return false,
            Self::All => {
                if model.matrix_rows().is_empty() && !model.global_rules().exists {
                    return false;
                }
            }
            Self::Rules => {}
        }
        let query = raw_query.trim().to_lowercase();
        if query.is_empty() {
            return true;
        }
        let path_lc = model
            .global_rules()
            .path
            .display()
            .to_string()
            .to_lowercase();
        "全局指令（agents.md）".contains(&query)
            || "agents.md".contains(&query)
            || "规则".contains(&query)
            || "rules".contains(&query)
            || GLOBAL_RULES_CAPABILITY_ID.contains(&query)
            || path_lc.contains(&query)
    }
}

fn register_test_target<E: gpui_kit::TestSupportExt + IntoElement>(el: E) -> gpui_kit::AnyElement {
    el.test_support().into_any_element()
}

#[derive(Debug, Clone)]
enum DrawerSnapshot {
    Single(MatrixRow),
    GlobalRules,
    Batch,
    SearchConfig,
    Intake,
}

#[derive(Debug, Clone)]
enum CapListItem {
    GroupHeader {
        group: CapabilityGroup,
        count: usize,
    },
    Row(MatrixRow),
    GlobalRules,
    BlankTail,
}

/// 能力页主视图（观察 `Entity<DesktopStore>`，与工作台共享同一份分配真源）。
pub struct CapabilitiesView {
    store: Entity<DesktopStore>,
    filter: CapabilityFilter,
    search_input: Entity<InputState>,
    intake_input: Entity<InputState>,
    intake_feedback: Option<(SharedString, StatusTone)>,
    lit_started_at: HashMap<String, Instant>,
    last_drawer_snapshot: Option<DrawerSnapshot>,
    keyboard_nav_active: bool,
    list_scroll_handle: VirtualListScrollHandle,
    focus_handle: FocusHandle,
    // 远程 MCP 服务可写详情编辑表单
    editing_mcp_server_id: Option<String>,
    mcp_edit_label: Entity<InputState>,
    mcp_edit_url: Entity<InputState>,
    mcp_edit_headers: Entity<TextareaState>,
    mcp_edit_error: Option<SharedString>,
    // 5 引擎内置联网搜索配置抽屉草稿
    search_drafts: Vec<SearchEngineRowDraft>,
    search_url_inputs: HashMap<String, Entity<InputState>>,
    search_key_inputs: HashMap<String, Entity<InputState>>,
    expanded_search_engine_id: Option<String>,
    search_form_error: Option<SharedString>,
    search_drawer_seeded: bool,
    // 智能入库与官方目录抽屉输入状态
    smart_paste_input: Entity<TextareaState>,
    catalog_query_input: Entity<InputState>,
    manual_mcp_label: Entity<InputState>,
    manual_mcp_url: Entity<InputState>,
    manual_mcp_headers: Entity<TextareaState>,
    manual_mcp_seeded_url: Option<String>,
    registry_endpoint_ix: usize,
    registry_header_inputs: HashMap<String, Entity<InputState>>,
    registry_preview_key: Option<String>,
    intake_drawer_error: Option<SharedString>,
    // 批量跳过列表展开态与新增行滚入跟踪
    batch_skipped_expanded: bool,
    last_batch_selection_sig: Vec<String>,
    last_scrolled_highlight_id: Option<String>,
    // 跨 Agent 全局规则（AGENTS.md）抽屉编辑状态
    global_rules_editor: Entity<TextareaState>,
    global_rules_editor_seeded: bool,
    global_rules_last_synced: String,
    // 冻结组内排序键：就地切换 AgentStrip 不跳行，仅在切换筛选/搜索/能力集合变更时重排
    frozen_row_order: Vec<String>,
    frozen_sort_sig: (CapabilityFilter, String, Vec<String>),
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
    /// 创建能力页视图并订阅 `DesktopStore`、筛选输入框与行内导入输入框变化。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选能力"));
        let intake_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴 mcpServers JSON、MCP URL、GitHub owner/repo 或本地技能路径")
        });
        let mcp_edit_label = cx.new(|cx| InputState::new(window, cx).placeholder("服务展示名称"));
        let mcp_edit_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.example.com/mcp"));
        let mcp_edit_headers = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(
                    "Authorization: Bearer <token>\n每行 Header: Value，留空保持现有密钥不变",
                )
                .rows(3)
        });
        let smart_paste_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(
                    "粘贴 mcpServers JSON、Streamable HTTP MCP URL、GitHub owner/repo 或本地技能目录路径…",
                )
                .rows(6)
        });
        let catalog_query_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("搜索目录、输入 owner/repo 或本地技能目录路径")
        });
        let manual_mcp_label = cx.new(|cx| InputState::new(window, cx).placeholder("服务名称"));
        let manual_mcp_url =
            cx.new(|cx| InputState::new(window, cx).placeholder("https://mcp.example.com/mcp"));
        let manual_mcp_headers = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("可选鉴权头（每行 Header: Value）")
                .rows(3)
        });
        let global_rules_editor = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("编写跨 Agent 共享的全局指令（AGENTS.md Markdown）…")
                .rows(14)
        });

        let store_sub = cx.observe(&store, |this, store, cx| {
            this.sync_from_store(&store, cx);
            cx.notify();
        });
        let search_sub = cx.observe(&search_input, |_, _, cx| {
            cx.notify();
        });
        let rules_editor_sub = cx.observe(&global_rules_editor, |_, _, cx| {
            cx.notify();
        });
        let smart_paste_sub = cx.observe(&smart_paste_input, |this, _, cx| {
            if this.intake_drawer_error.is_some() {
                this.intake_drawer_error = None;
            }
            cx.notify();
        });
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
        let catalog_sub = cx.subscribe_in(
            &catalog_query_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    this.submit_catalog_query(window, cx);
                }
            },
        );

        let initial_snapshot = current_drawer_snapshot(store.read(cx).model());

        let mut view = Self {
            store: store.clone(),
            filter: CapabilityFilter::All,
            search_input,
            intake_input,
            intake_feedback: None,
            lit_started_at: HashMap::new(),
            last_drawer_snapshot: initial_snapshot,
            keyboard_nav_active: false,
            list_scroll_handle: VirtualListScrollHandle::new(),
            focus_handle,
            editing_mcp_server_id: None,
            mcp_edit_label,
            mcp_edit_url,
            mcp_edit_headers,
            mcp_edit_error: None,
            search_drafts: Vec::new(),
            search_url_inputs: HashMap::new(),
            search_key_inputs: HashMap::new(),
            expanded_search_engine_id: None,
            search_form_error: None,
            search_drawer_seeded: false,
            smart_paste_input,
            catalog_query_input,
            manual_mcp_label,
            manual_mcp_url,
            manual_mcp_headers,
            manual_mcp_seeded_url: None,
            registry_endpoint_ix: 0,
            registry_header_inputs: HashMap::new(),
            registry_preview_key: None,
            intake_drawer_error: None,
            batch_skipped_expanded: false,
            last_batch_selection_sig: Vec::new(),
            last_scrolled_highlight_id: None,
            global_rules_editor,
            global_rules_editor_seeded: false,
            global_rules_last_synced: String::new(),
            frozen_row_order: Vec::new(),
            frozen_sort_sig: (CapabilityFilter::All, String::new(), Vec::new()),
            _subscriptions: vec![
                store_sub,
                search_sub,
                rules_editor_sub,
                smart_paste_sub,
                intake_sub,
                catalog_sub,
            ],
        };
        view.sync_lit_events(&store, cx);
        view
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

    /// 获取行内导入输入框实体（便于测试或外部聚焦）。
    pub fn intake_input(&self) -> &Entity<InputState> {
        &self.intake_input
    }

    /// 读取最近一次行内导入校验反馈（供测试断言）。
    pub fn intake_feedback(&self) -> Option<(&str, StatusTone)> {
        self.intake_feedback
            .as_ref()
            .map(|(msg, tone)| (msg.as_ref(), *tone))
    }

    /// 智能识别并提交行内输入（支持 `mcpServers` JSON、`http(s)://` MCP URL、GitHub 技能仓库与本地技能目录路径）。
    pub fn submit_intake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.intake_input.read(cx).value();
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            let input_focus = self.intake_input.read(cx).focus_handle(cx);
            window.focus(&input_focus, cx);
            self.intake_feedback = Some((
                SharedString::from("请先粘贴 mcpServers JSON、MCP URL、GitHub 仓库或本地技能路径"),
                StatusTone::Neutral,
            ));
            cx.notify();
            return;
        }

        let outcome = self
            .store
            .update(cx, |s, cx| s.start_smart_intake(&trimmed, cx));
        match outcome {
            Ok(detected) => {
                let msg = match &detected {
                    DetectedIntake::McpJson(reqs) => {
                        let names: Vec<String> =
                            reqs.iter().take(3).map(|r| r.label.clone()).collect();
                        let suffix = if reqs.len() > 3 {
                            format!(" 等 {} 项", reqs.len())
                        } else {
                            String::new()
                        };
                        format!("已识别：{}{suffix}", names.join("、"))
                    }
                    DetectedIntake::McpUrl { label, .. } => {
                        format!("已识别远程 MCP：{label}")
                    }
                    DetectedIntake::GitHubSkillRepo { repository } => {
                        format!("已打开技能仓库审阅：{repository}")
                    }
                    DetectedIntake::LocalSkillPath { raw_path, .. } => {
                        format!("已读取本地技能目录：{raw_path}")
                    }
                };
                self.intake_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                self.intake_drawer_error = None;
                self.intake_feedback = Some((SharedString::from(msg), StatusTone::Live));
                cx.notify();
            }
            Err(err) => {
                self.intake_feedback = Some((SharedString::from(err), StatusTone::Err));
                cx.notify();
            }
        }
    }

    /// 打开 468px 智能入库 / 官方目录抽屉。
    pub fn open_catalog_drawer(&mut self, tab: IntakeTab, cx: &mut Context<Self>) {
        self.intake_drawer_error = None;
        self.store.update(cx, |s, cx| s.open_intake_drawer(tab, cx));
        cx.notify();
    }

    /// 打开 468px 联网搜索引擎配置抽屉。
    pub fn open_search_drawer(&mut self, cx: &mut Context<Self>) {
        self.search_form_error = None;
        self.search_drawer_seeded = false;
        self.store.update(cx, |s, cx| s.open_search_drawer(cx));
        cx.notify();
    }

    /// 主动关闭行内导入反馈悬浮提示。
    pub fn clear_intake_feedback(&mut self, cx: &mut Context<Self>) {
        if self.intake_feedback.take().is_some() {
            cx.notify();
        }
    }

    /// 查询某项能力当前的有效加载方式（直接读取共享状态仓库真源）。
    pub fn effective_load_mode(&self, row: &MatrixRow) -> LoadMode {
        row.assignment.load_mode
    }

    /// 在抽屉 `cp-meta` 中切换指定能力的加载方式（`常驻` / `按需`），同步持久化至 `DesktopStore`。
    pub fn set_load_mode(&mut self, tool_id: &str, mode: LoadMode, cx: &mut Context<Self>) {
        let capability = self
            .store
            .read(cx)
            .model()
            .find_matrix_row_by_id(tool_id)
            .map_or(Capability::Mcp, |r| r.capability);
        self.store.update(cx, |s, cx| {
            s.set_capability_load_mode(capability, tool_id, mode, cx);
        });
        cx.notify();
    }

    /// 保存当前选中远程 MCP 服务的编辑表单（展示名、端点地址与可选 `Header: Value` 鉴权头）。
    pub fn save_mcp_server_edit(
        &mut self,
        server_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(existing_server) =
            find_mcp_server(self.store.read(cx).model(), server_id).cloned()
        else {
            return Err("未找到目标远程 MCP 服务".into());
        };
        let label = self.mcp_edit_label.read(cx).value().trim().to_string();
        let url = self.mcp_edit_url.read(cx).value().trim().to_string();
        let raw_headers = self.mcp_edit_headers.read(cx).value().to_string();

        if label.is_empty() {
            let err = "服务展示名称不能为空".to_string();
            self.mcp_edit_error = Some(SharedString::from(err.clone()));
            cx.notify();
            return Err(err);
        }
        if url.is_empty() || url.chars().any(char::is_whitespace) || host_from_url(&url).is_none() {
            let err = "端点地址必须以 http:// 或 https:// 开头并包含有效主机名".to_string();
            self.mcp_edit_error = Some(SharedString::from(err.clone()));
            cx.notify();
            return Err(err);
        }

        let auth_headers = if raw_headers.trim().is_empty() {
            None
        } else {
            match parse_auth_header_lines(&raw_headers, &existing_server.auth_headers) {
                Ok(parsed) => Some(parsed),
                Err(err) => {
                    self.mcp_edit_error = Some(SharedString::from(err.clone()));
                    cx.notify();
                    return Err(err);
                }
            }
        };

        let req = UpdateMcpServerRequest {
            plugin_id: Some(existing_server.plugin_id),
            label: Some(label),
            url: Some(url),
            auth_headers,
        };
        let res = self
            .store
            .update(cx, |s, cx| s.update_mcp_server(server_id, req, cx));
        match res {
            Ok(()) => {
                self.mcp_edit_error = None;
                self.mcp_edit_headers.update(cx, |ta, cx| {
                    ta.set_value("", window, cx);
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.mcp_edit_error = Some(SharedString::from(err.clone()));
                cx.notify();
                Err(err)
            }
        }
    }

    /// 调整联网搜索抽屉内指定引擎的优先级顺序。
    pub fn move_search_engine(&mut self, index: usize, delta: isize, cx: &mut Context<Self>) {
        if reorder_search_engine(&mut self.search_drafts, index, delta) {
            self.search_form_error = None;
            cx.notify();
        }
    }

    /// 切换联网搜索抽屉内指定引擎的启用状态。
    pub fn toggle_search_engine(&mut self, index: usize, cx: &mut Context<Self>) {
        if let Some(row) = self.search_drafts.get_mut(index) {
            row.source.enabled = !row.source.enabled;
            self.search_form_error = None;
            cx.notify();
        }
    }

    /// 切换联网搜索配置抽屉手风琴的当前展开引擎（任意时刻最多展开 1 项）。
    pub fn toggle_search_engine_expanded(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.expanded_search_engine_id.as_deref() == Some(id) {
            self.expanded_search_engine_id = None;
        } else {
            self.expanded_search_engine_id = Some(id.to_string());
        }
        cx.notify();
    }

    /// 当前手风琴展开的联网搜索引擎 ID（供测试验证）。
    pub fn expanded_search_engine_id(&self) -> Option<&str> {
        self.expanded_search_engine_id.as_deref()
    }

    /// 读取并校验 5 家内置联网搜索引擎表单与内联 API Key，保存至 `DesktopStore`。
    pub fn save_search_drawer_config(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let mut inline_keys = BTreeMap::new();
        for row in &mut self.search_drafts {
            if let Some(url_input) = self.search_url_inputs.get(&row.source.id) {
                row.source.base_url = url_input.read(cx).value().trim().to_string();
            }
            if let Some(key_input) = self.search_key_inputs.get(&row.source.id) {
                let secret = key_input.read(cx).value().trim().to_string();
                if !secret.is_empty() {
                    inline_keys.insert(row.source.id.clone(), secret);
                }
            }
        }

        match validate_search_engine_drafts(&self.search_drafts, &inline_keys) {
            Ok((sources, key_bindings)) => {
                self.search_form_error = None;
                for key_input in self.search_key_inputs.values() {
                    key_input.update(cx, |input, cx| {
                        input.set_value("", window, cx);
                    });
                }
                self.store.update(cx, |s, cx| {
                    s.save_search_sources_with_keys(sources, key_bindings, cx);
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                if let Some(bad) = self
                    .search_drafts
                    .iter()
                    .find(|d| err.contains(d.display_name) || err.contains(&d.source.id))
                {
                    self.expanded_search_engine_id = Some(bad.source.id.clone());
                }
                self.search_form_error = Some(SharedString::from(err.clone()));
                cx.notify();
                Err(err)
            }
        }
    }

    /// 在智能接入抽屉内填充一键示例模板并聚焦多行粘贴框。
    pub fn fill_smart_paste_template(
        &mut self,
        template: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.intake_drawer_error = None;
        self.smart_paste_input.update(cx, |ta, cx| {
            ta.set_value(template, window, cx);
        });
        let focus = self.smart_paste_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// 识别并提交智能接入抽屉内的多行粘贴内容。
    pub fn submit_drawer_smart_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.smart_paste_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            self.intake_drawer_error = Some(SharedString::from(
                "请先粘贴 mcpServers JSON、MCP URL、GitHub owner/repo 或本地技能路径",
            ));
            let focus = self.smart_paste_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        let outcome = self
            .store
            .update(cx, |s, cx| s.start_smart_intake(&raw, cx));
        match outcome {
            Ok(_) => {
                self.intake_drawer_error = None;
                self.smart_paste_input.update(cx, |ta, cx| {
                    ta.set_value("", window, cx);
                });
                cx.notify();
            }
            Err(err) => {
                self.intake_drawer_error = Some(SharedString::from(err));
                cx.notify();
            }
        }
    }

    /// 获取智能接入抽屉内多行粘贴输入框实体（供测试使用）。
    pub fn smart_paste_input(&self) -> &Entity<TextareaState> {
        &self.smart_paste_input
    }

    /// 在智能接入抽屉中提交当前目录搜索 / GitHub 仓库发现 / 本地技能路径检查。
    pub fn submit_catalog_query(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.catalog_query_input.read(cx).value().trim().to_string();
        let tab = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .map_or(IntakeTab::McpRegistry, |d| d.tab);
        self.intake_drawer_error = None;
        match tab {
            IntakeTab::McpRegistry => {
                self.store
                    .update(cx, |s, cx| s.search_mcp_registry(&query, false, cx));
            }
            IntakeTab::SkillHub => {
                if query.contains('/') || query.starts_with("https://github.com/") {
                    self.store
                        .update(cx, |s, cx| s.discover_github_skills(&query, None, cx));
                } else {
                    self.store
                        .update(cx, |s, cx| s.search_skills_hub(&query, false, cx));
                }
            }
            IntakeTab::LocalSkill => {
                if query.is_empty() {
                    self.intake_drawer_error = Some(SharedString::from(
                        "请输入包含 SKILL.md 的本地目录路径（例如 ~/skills/my-skill）",
                    ));
                    cx.notify();
                    return;
                }
                let expanded = expand_local_skill_path(&query);
                self.store.update(cx, |s, cx| {
                    s.inspect_local_skill_path(&query, expanded, cx);
                });
            }
            IntakeTab::Smart => {
                if !query.is_empty() {
                    let res = self
                        .store
                        .update(cx, |s, cx| s.start_smart_intake(&query, cx));
                    if let Err(err) = res {
                        self.intake_drawer_error = Some(SharedString::from(err));
                        cx.notify();
                    }
                }
            }
        }
    }

    /// 确认提交智能入库抽屉中的手动单条 MCP 服务（`McpAddManual`）。
    pub fn confirm_manual_mcp_intake(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let label = self.manual_mcp_label.read(cx).value().trim().to_string();
        let url = self.manual_mcp_url.read(cx).value().trim().to_string();
        let raw_headers = self.manual_mcp_headers.read(cx).value().to_string();
        let auth_headers = if raw_headers.trim().is_empty() {
            Vec::new()
        } else {
            match parse_auth_header_lines(&raw_headers, &[]) {
                Ok(h) => h,
                Err(err) => {
                    self.intake_drawer_error = Some(SharedString::from(err.clone()));
                    cx.notify();
                    return Err(err);
                }
            }
        };
        let initial_id = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .and_then(|d| d.parsed_mcp_batch.first())
            .and_then(|r| r.id.clone());
        let req = AddMcpServerRequest {
            plugin_id: Some("mcp-hub".to_string()),
            id: initial_id,
            label,
            url,
            auth_headers,
            agents: Vec::new(),
        };
        let res = self
            .store
            .update(cx, |s, cx| s.confirm_intake_mcp_manual(req, cx));
        match res {
            Ok(()) => {
                self.intake_drawer_error = None;
                self.manual_mcp_seeded_url = None;
                self.manual_mcp_headers.update(cx, |ta, cx| {
                    ta.set_value("", window, cx);
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.intake_drawer_error = Some(SharedString::from(err.clone()));
                cx.notify();
                Err(err)
            }
        }
    }

    /// 确认添加官方 MCP 目录审阅详情（`McpConfirm`）。
    pub fn confirm_registry_mcp_preview(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(preview) = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .and_then(|d| d.mcp_preview.clone())
        else {
            return Err("当前没有可确认的 MCP 审阅详情".into());
        };
        let Some(endpoint) = preview
            .endpoints
            .get(self.registry_endpoint_ix)
            .or_else(|| preview.endpoints.first())
        else {
            return Err("该 MCP 服务不包含可用的 Streamable HTTP 端点".into());
        };

        let mut headers = BTreeMap::new();
        for field in &endpoint.headers {
            let val = self
                .registry_header_inputs
                .get(&field.name)
                .map(|inp| inp.read(cx).value().trim().to_string())
                .unwrap_or_default();
            if field.required && val.is_empty() {
                let err = format!("请填写必填请求头「{}」", field.name);
                self.intake_drawer_error = Some(SharedString::from(err.clone()));
                cx.notify();
                return Err(err);
            }
            if !val.is_empty() {
                headers.insert(field.name.clone(), val);
            }
        }

        let res = self.store.update(cx, |s, cx| {
            s.confirm_mcp_preview(endpoint.url.clone(), headers, cx)
        });
        if let Err(ref err) = res {
            self.intake_drawer_error = Some(SharedString::from(err.clone()));
        } else {
            self.intake_drawer_error = None;
        }
        cx.notify();
        res
    }

    /// 获取远程 MCP 编辑名称输入框（供测试使用）。
    pub fn mcp_edit_label_input(&self) -> &Entity<InputState> {
        &self.mcp_edit_label
    }

    /// 获取远程 MCP 编辑地址输入框（供测试使用）。
    pub fn mcp_edit_url_input(&self) -> &Entity<InputState> {
        &self.mcp_edit_url
    }

    /// 获取远程 MCP 编辑请求头多行输入框（供测试使用）。
    pub fn mcp_edit_headers_input(&self) -> &Entity<TextareaState> {
        &self.mcp_edit_headers
    }

    /// 获取联网搜索配置草稿快照（供测试验证 5 引擎顺序与开关）。
    #[cfg(test)]
    pub(crate) fn search_drafts(&self) -> &[SearchEngineRowDraft] {
        &self.search_drafts
    }

    /// 获取指定搜索引擎的 URL 输入框实体（供测试验证）。
    pub fn search_url_input(&self, id: &str) -> Option<&Entity<InputState>> {
        self.search_url_inputs.get(id)
    }

    /// 获取指定搜索引擎的 API Key 输入框实体（供测试验证）。
    pub fn search_key_input(&self, id: &str) -> Option<&Entity<InputState>> {
        self.search_key_inputs.get(id)
    }

    /// 获取官方目录 / 技能路径输入框（供测试使用）。
    pub fn catalog_query_input(&self) -> &Entity<InputState> {
        &self.catalog_query_input
    }

    /// 触发指定 MCP 服务的连通性测试，并记录 1.4s `live` 褪色起点（由渲染帧驱动，无后台轮询计时器）。
    pub fn trigger_mcp_test(&mut self, server_id: &str, cx: &mut Context<Self>) {
        self.lit_started_at
            .insert(format!("mcp:{server_id}"), Instant::now());
        self.store
            .update(cx, |s, cx| s.test_mcp_server(server_id, cx));
        cx.notify();
    }

    /// 清除分类与关键词筛选。
    pub fn clear_filters(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.filter = CapabilityFilter::All;
        self.search_input.update(cx, |input, cx| {
            input.set_value("", window, cx);
        });
        cx.notify();
    }

    /// 计算当前筛选条件下的可见能力行列表（与虚拟列表渲染顺序严格一致：组内启用优先、按冻结快照保序）。
    pub fn visible_rows(&self, cx: &App) -> Vec<MatrixRow> {
        let query = self.search_input.read(cx).value();
        let model = self.store.read(cx).model();
        let filtered = filter_capability_rows(model, self.filter, query.as_ref());
        let mut groups = grouped_capability_rows(&filtered);
        let mut id_set: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        id_set.sort();
        let sig = (self.filter, query.trim().to_lowercase(), id_set);
        if self.frozen_sort_sig == sig && !self.frozen_row_order.is_empty() {
            let pos: HashMap<&str, usize> = self
                .frozen_row_order
                .iter()
                .enumerate()
                .map(|(ix, id)| (id.as_str(), ix))
                .collect();
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let pa = pos
                        .get(a.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    let pb = pos
                        .get(b.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    pa.cmp(&pb)
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
            }
        } else {
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let a_on = is_row_assigned_to_any_managed(model, a);
                    let b_on = is_row_assigned_to_any_managed(model, b);
                    b_on.cmp(&a_on)
                        .then_with(|| {
                            capability_display_name(a, model)
                                .to_lowercase()
                                .cmp(&capability_display_name(b, model).to_lowercase())
                        })
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
            }
        }
        groups.into_iter().flat_map(|(_, rows)| rows).collect()
    }

    /// 返回当前可见能力行的稳定 ID 顺序（与界面视觉渲染顺序完全一致，供 Shift 范围选择与方向键使用）。
    pub fn visible_ids(&self, cx: &App) -> Vec<String> {
        self.visible_rows(cx)
            .into_iter()
            .map(|row| row.assignment.id)
            .collect()
    }

    /// 使用方向键按当前显示顺序移动选择（仅移动选择，不主动打开抽屉），并自动滚动目标行入视野。
    pub fn move_selection(&mut self, delta: isize, cx: &mut Context<Self>) -> Option<String> {
        self.keyboard_nav_active = true;
        let query = self.search_input.read(cx).value();
        let groups = {
            let model = self.store.read(cx).model();
            let filtered = filter_capability_rows(model, self.filter, query.as_ref());
            let mut groups = grouped_capability_rows(&filtered);
            self.apply_frozen_sort_order(model, query.as_ref(), &mut groups);
            groups
        };
        let include_rules = self
            .filter
            .matches_global_rules(query.as_ref(), self.store.read(cx).model());
        let mut visible: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        if include_rules {
            visible.push(GLOBAL_RULES_CAPABILITY_ID.to_string());
        }
        let moved = self
            .store
            .update(cx, |s, cx| s.move_selection(delta, &visible, cx));
        if let Some(ref target_id) = moved {
            let mut flat = flatten_capability_items(&groups);
            if include_rules {
                flat.push(CapListItem::GroupHeader {
                    group: CapabilityGroup::Rules,
                    count: 1,
                });
                flat.push(CapListItem::GlobalRules);
            }
            if let Some(ix) = flat.iter().position(|item| match item {
                CapListItem::Row(row) => row.assignment.id == *target_id,
                CapListItem::GlobalRules => target_id == GLOBAL_RULES_CAPABILITY_ID,
                _ => false,
            }) {
                self.list_scroll_handle
                    .scroll_to_item(ix, ScrollStrategy::Top);
            }
        }
        moved
    }

    /// 打开能力详情 / 批量抽屉（回车触发）。
    pub fn open_drawer(&mut self, cx: &mut Context<Self>) {
        self.store
            .update(cx, |s, cx| s.open_capabilities_drawer(cx));
    }

    /// 按 `Topmost First` 响应 `Esc`（优先解除二次确认，否则关闭抽屉并归还焦点）。
    pub fn close_drawer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let handled = self.store.update(cx, |s, cx| s.handle_escape(cx));
        if handled {
            window.focus(&self.focus_handle, cx);
        }
    }

    /// 直接关闭当前打开的右侧抽屉（智能接入 / 联网搜索配置 / 能力详情）并归还焦点。
    pub fn close_drawer_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (intake_open, search_open, cap_open) = {
            let model = self.store.read(cx).model();
            (
                model.intake_drawer().is_some(),
                model.is_search_drawer_open(),
                model.capabilities_drawer_open,
            )
        };
        if intake_open {
            self.store.update(cx, |s, cx| s.close_intake_drawer(cx));
            window.focus(&self.focus_handle, cx);
        } else if search_open {
            self.store.update(cx, |s, cx| s.close_search_drawer(cx));
            window.focus(&self.focus_handle, cx);
        } else if cap_open {
            self.store
                .update(cx, |s, cx| s.close_capabilities_drawer(cx));
            window.focus(&self.focus_handle, cx);
        }
    }

    /// 计算指定事件键当前的 1.4s 褪色强度（`1.0` 刚亮起 → `0.0` 褪回中性色）。
    pub fn event_lit_intensity_for(&self, model: &DesktopModel, key: &str) -> f32 {
        if !model.is_demo() {
            return model.event_lit_intensity(key, model.now_ms());
        }
        let base_now = model.now_ms();
        let effective_now = self.lit_started_at.get(key).map_or(base_now, |started| {
            base_now.saturating_add(started.elapsed().as_millis() as u64)
        });
        model.event_lit_intensity(key, effective_now)
    }

    fn sync_from_store(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let (snapshot, search_open, selected_ids) = {
            let model = store.read(cx).model();
            (
                current_drawer_snapshot(model),
                model.is_search_drawer_open(),
                model.capabilities_selected_ids.clone(),
            )
        };
        if snapshot.is_some() {
            self.last_drawer_snapshot = snapshot;
        }
        if !search_open {
            self.search_drawer_seeded = false;
            self.expanded_search_engine_id = None;
        }
        if self.last_batch_selection_sig != selected_ids {
            self.last_batch_selection_sig = selected_ids;
            self.batch_skipped_expanded = false;
        }
        self.sync_lit_events(store, cx);
    }

    fn sync_drawer_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // 1. 远程 MCP 单选编辑表单同步（仅在切换服务 ID 时重置输入内容，不打断用户输入）
        let selected_mcp = {
            let model = self.store.read(cx).model();
            if model.capabilities_drawer_open && model.capabilities_selected_ids.len() == 1 {
                find_mcp_server(model, &model.capabilities_selected_ids[0]).cloned()
            } else {
                None
            }
        };
        match selected_mcp {
            Some(server) => {
                if self.editing_mcp_server_id.as_deref() != Some(server.id.as_str()) {
                    self.editing_mcp_server_id = Some(server.id.clone());
                    self.mcp_edit_error = None;
                    self.mcp_edit_label.update(cx, |inp, cx| {
                        inp.set_value(server.label.clone(), window, cx);
                    });
                    self.mcp_edit_url.update(cx, |inp, cx| {
                        inp.set_value(server.url.clone(), window, cx);
                    });
                    self.mcp_edit_headers.update(cx, |ta, cx| {
                        ta.set_value("", window, cx);
                    });
                }
            }
            None => {
                self.editing_mcp_server_id = None;
            }
        }

        // 2. 5 引擎内置联网搜索配置抽屉草稿同步
        let search_open = self.store.read(cx).model().is_search_drawer_open();
        if search_open && !self.search_drawer_seeded {
            let search_cfg = self.store.read(cx).model().mcp_search().clone();
            self.search_drafts = build_five_engine_search_drafts(&search_cfg);
            self.search_form_error = None;
            for row in &self.search_drafts {
                let id = row.source.id.clone();
                let base_url = row.source.base_url.clone();
                let url_placeholder = if row.source.kind == "searxng" {
                    "必填：https://searx.example.com".to_string()
                } else {
                    format!("默认：{}", row.source.base_url)
                };
                let url_entity = self
                    .search_url_inputs
                    .entry(id.clone())
                    .or_insert_with(|| {
                        cx.new(|cx| InputState::new(window, cx).placeholder(url_placeholder))
                    })
                    .clone();
                url_entity.update(cx, |inp, cx| {
                    inp.set_value(base_url, window, cx);
                });

                let pool_label = search_pool_display_label(row.display_name);
                let key_placeholder = if row.allows_anonymous {
                    format!("可选 API Key（写入{pool_label}）")
                } else {
                    format!("输入 API Key（写入{pool_label}）")
                };
                let key_entity = self
                    .search_key_inputs
                    .entry(id)
                    .or_insert_with(|| {
                        cx.new(|cx| InputState::new(window, cx).placeholder(key_placeholder))
                    })
                    .clone();
                key_entity.update(cx, |inp, cx| {
                    inp.set_value("", window, cx);
                });
            }
            self.search_drawer_seeded = true;
        }

        // 3. 智能入库 / 官方目录抽屉输入状态同步
        let intake_snap = self.store.read(cx).model().intake_drawer().cloned();
        if let Some(draft) = intake_snap {
            // 手动 URL 单条表单
            if draft.tab == IntakeTab::Smart && draft.parsed_mcp_batch.len() == 1 {
                let req = &draft.parsed_mcp_batch[0];
                if self.manual_mcp_seeded_url.as_deref() != Some(req.url.as_str()) {
                    self.manual_mcp_seeded_url = Some(req.url.clone());
                    self.manual_mcp_label.update(cx, |inp, cx| {
                        inp.set_value(req.label.clone(), window, cx);
                    });
                    self.manual_mcp_url.update(cx, |inp, cx| {
                        inp.set_value(req.url.clone(), window, cx);
                    });
                    self.manual_mcp_headers.update(cx, |ta, cx| {
                        ta.set_value("", window, cx);
                    });
                }
            } else {
                self.manual_mcp_seeded_url = None;
            }

            // 官方 MCP 注册表审阅动态 Header 输入框
            if let Some(ref preview) = draft.mcp_preview {
                let key = format!("{}@{}", preview.listing.name, preview.listing.version);
                if self.registry_preview_key.as_deref() != Some(key.as_str()) {
                    self.registry_preview_key = Some(key);
                    self.registry_endpoint_ix = 0;
                    self.registry_header_inputs.clear();
                    for ep in &preview.endpoints {
                        for field in &ep.headers {
                            self.registry_header_inputs
                                .entry(field.name.clone())
                                .or_insert_with(|| {
                                    let ph = if field.description.is_empty() {
                                        format!("输入 {}", field.name)
                                    } else {
                                        field.description.clone()
                                    };
                                    cx.new(|cx| InputState::new(window, cx).placeholder(ph))
                                });
                        }
                    }
                }
            } else {
                self.registry_preview_key = None;
            }
        } else {
            self.manual_mcp_seeded_url = None;
            self.registry_preview_key = None;
        }

        // 4. 跨 Agent 全局规则（AGENTS.md）抽屉编辑器同步
        let rules_drawer_open = {
            let model = self.store.read(cx).model();
            model.capabilities_drawer_open
                && model.capabilities_selected_ids.len() == 1
                && model.capabilities_selected_ids[0] == GLOBAL_RULES_CAPABILITY_ID
        };
        if rules_drawer_open {
            let content = self.store.read(cx).model().global_rules().content.clone();
            if !self.global_rules_editor_seeded || self.global_rules_last_synced != content {
                self.global_rules_editor.update(cx, |ta, cx| {
                    ta.set_value(content.clone(), window, cx);
                });
                self.global_rules_last_synced = content;
                self.global_rules_editor_seeded = true;
            }
        } else {
            self.global_rules_editor_seeded = false;
        }
    }

    fn sync_lit_events(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let lit_keys: Vec<String> = {
            let model = store.read(cx).model();
            let now_ms = model.now_ms();
            model
                .mcp_servers()
                .iter()
                .map(|s| format!("mcp:{}", s.id))
                .filter(|k| model.is_event_lit(k, now_ms))
                .collect()
        };

        let now_instant = Instant::now();
        for key in lit_keys {
            self.lit_started_at.entry(key).or_insert(now_instant);
        }
    }

    fn has_any_active_lit(&self, cx: &App) -> bool {
        let model = self.store.read(cx).model();
        model
            .mcp_servers()
            .iter()
            .any(|s| self.event_lit_intensity_for(model, &format!("mcp:{}", s.id)) > 0.0)
    }

    fn prune_finished_lit(&mut self, cx: &App) {
        if self.lit_started_at.is_empty() {
            return;
        }
        let model = self.store.read(cx).model();
        let now_ms = model.now_ms();
        if model.is_demo() {
            // 演示模式下模型时钟静止：保留已褪完的本地起始时间戳以维持 0.0，仅清理已移除的服务键
            self.lit_started_at
                .retain(|key, _| model.is_event_lit(key, now_ms));
        } else {
            self.lit_started_at
                .retain(|key, _| model.event_lit_intensity(key, now_ms) > 0.0);
        }
    }

    // ---------------------------------------------------------------- 1. PageHead (86px)

    fn render_page_head(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let (assigned_count, total_count) = capability_assigned_counts(model);
        let (managed_agents, total_agents) = model.managed_agent_count();
        let nav_return_label = model.nav_return_label().map(ToString::to_string);

        let nav_back_btn = nav_return_label.map(|src| {
            let store_back = self.store.clone();
            register_test_target(
                div().id("cap-nav-back-wrap").flex_shrink_0().child(
                    ZpButton::new("cap-nav-back")
                        .ghost()
                        .small()
                        .icon(IconName::ArrowLeft)
                        .label(format!("返回{src}"))
                        .tooltip("返回跳转前页面（⌘[）")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_back.update(cx, |s, cx| {
                                let _ = s.navigate_back(cx);
                            });
                        }),
                ),
            )
        });

        let segments = vec![
            SegmentItem::new(CapabilityFilter::All.id(), CapabilityFilter::All.label()),
            SegmentItem::new(CapabilityFilter::Mcp.id(), CapabilityFilter::Mcp.label()),
            SegmentItem::new(
                CapabilityFilter::Search.id(),
                CapabilityFilter::Search.label(),
            ),
            SegmentItem::new(
                CapabilityFilter::Skills.id(),
                CapabilityFilter::Skills.label(),
            ),
            SegmentItem::new(
                CapabilityFilter::Rules.id(),
                CapabilityFilter::Rules.label(),
            ),
        ];

        let filter_segment =
            SegmentedUnderline::new("capabilities-category-filter", segments, self.filter.id())
                .on_select(cx.listener(|this, id: &SharedString, _, cx| {
                    this.set_filter(CapabilityFilter::from_id(id.as_ref()), cx);
                }));

        let filter_input = div()
            .w(px_to_rems(156.0))
            .flex_shrink_0()
            .child(FilterInput::filter(
                "capabilities-filter-input",
                &self.search_input,
            ));

        let search_config_btn = register_test_target(
            div()
                .id("capabilities-open-search-config-wrap")
                .flex_shrink_0()
                .child(
                    ZpButton::new("capabilities-open-search-config")
                        .ghost()
                        .small()
                        .icon(IconName::Settings2)
                        .label("配置搜索源")
                        .on_click(cx.listener(|this, _, _, cx| {
                            cx.stop_propagation();
                            this.open_search_drawer(cx);
                        })),
                ),
        );

        PageHead::new(format!("{assigned_count}"))
            .readout_denominator(format!("{total_count}"))
            .readout_unit("已启用")
            .kv(PageHeadKv::new(
                "接管的 Agent",
                format!("{managed_agents} / {total_agents}"),
            ))
            .when_some(nav_back_btn, |ph, btn| ph.control(btn))
            .control(filter_segment)
            .control(filter_input)
            .control(search_config_btn)
    }

    // ---------------------------------------------------------------- 2. 44px Borderless Inline Intake Bar

    fn render_intake_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let intake_has_text = !self.intake_input.read(cx).value().trim().is_empty();
        let any_drawer_open = self.store.read(cx).model().has_any_right_drawer_open();
        let submit_variant = if intake_has_text && !any_drawer_open {
            ZpButtonVariant::Primary
        } else {
            ZpButtonVariant::Default
        };

        h_flex()
            .id("capabilities-intake-bar")
            .w_full()
            .h(tokens.height.topbar)
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(register_test_target(
                div()
                    .id("capabilities-intake-input-wrap")
                    .flex_1()
                    .min_w_0()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(Input::new(&self.intake_input).xsmall().appearance(false)),
            ))
            .child(register_test_target(
                div()
                    .id("capabilities-intake-catalog-wrap")
                    .flex_shrink_0()
                    .child(
                        ZpButton::new("capabilities-intake-catalog-btn")
                            .ghost()
                            .small()
                            .icon(IconName::Globe)
                            .label("浏览官方目录")
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                this.open_catalog_drawer(IntakeTab::McpRegistry, cx);
                            })),
                    ),
            ))
            .child(register_test_target(
                div()
                    .id("capabilities-intake-submit-wrap")
                    .flex_shrink_0()
                    .child(
                        ZpButton::new("capabilities-intake-submit")
                            .with_variant(submit_variant)
                            .small()
                            .label("添加服务")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.submit_intake(window, cx);
                            })),
                    ),
            ))
    }

    fn render_intake_feedback_overlay(
        &self,
        cx: &mut Context<Self>,
    ) -> Option<gpui_kit::AnyElement> {
        let (msg, tone) = self.intake_feedback.as_ref()?;
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let dot_color = match tone {
            StatusTone::Err => Some(c.err),
            StatusTone::Warn => Some(c.warn),
            StatusTone::Live => Some(c.live),
            StatusTone::Neutral => None,
        };

        Some(register_test_target(
            h_flex()
                .id("capabilities-intake-feedback")
                .absolute()
                .top(tokens.height.page_head + tokens.height.topbar + tokens.spacing.xs)
                .right(tokens.spacing.xl)
                .max_w(px_to_rems(420.0))
                .h(tokens.height.control)
                .px(tokens.spacing.md)
                .rounded(tokens.radius.md)
                .bg(c.ink)
                .shadow(tokens.shadow.overlay_shadows())
                .items_center()
                .gap(tokens.spacing.sm)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(|this, _, _, cx| {
                    cx.stop_propagation();
                    this.clear_intake_feedback(cx);
                }))
                .when_some(dot_color, |this, dc| {
                    this.child(
                        div()
                            .size(tokens.layout.status_dot_size)
                            .flex_shrink_0()
                            .rounded(tokens.radius.full)
                            .bg(dc),
                    )
                })
                .child(
                    OverflowTooltipText::new("capabilities-intake-feedback-text", msg.clone())
                        .role(tokens.typography.control)
                        .color(c.ink_inv)
                        .flex_1(),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_inv.opacity(0.68))
                        .zp_text(tokens.typography.label, &fonts)
                        .child("关闭"),
                ),
        ))
    }

    // ---------------------------------------------------------------- 3. Grouped List & Rows

    fn render_group_header(
        &self,
        group: CapabilityGroup,
        count: usize,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let (mcp_enabled, skills_enabled) = {
            let model = self.store.read(cx).model();
            (model.is_mcp_enabled(), model.is_skills_enabled())
        };
        let store_toggle = self.store.clone();

        let right_action = match group {
            CapabilityGroup::Mcp => {
                let next = !mcp_enabled;
                let (dot_color, text_color, label) = if mcp_enabled {
                    (c.ink_3, c.ink_3, "内置 MCP 已启用")
                } else {
                    (c.warn, c.warn_fg, "内置 MCP 已停用")
                };
                Some(register_test_target(
                    h_flex()
                        .id("cap-toggle-mcp-hub")
                        .h(px_to_rems(22.0))
                        .px(tokens.spacing.xs)
                        .rounded(tokens.radius.sm)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .hover(move |s| s.bg(c.hover_on(c.bench)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_toggle.update(cx, |s, cx| s.set_mcp_enabled(next, cx));
                        })
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(text_color)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(label),
                        ),
                ))
            }
            CapabilityGroup::Search => Some(register_test_target(
                h_flex()
                    .id("cap-group-config-search")
                    .h(px_to_rems(22.0))
                    .px(tokens.spacing.xs)
                    .rounded(tokens.radius.sm)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .hover(move |s| s.bg(c.hover_on(c.bench)))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(|this, _, _, cx| {
                        cx.stop_propagation();
                        this.open_search_drawer(cx);
                    }))
                    .child(
                        Icon::new(IconName::Settings2)
                            .size(px_to_rems(11.0))
                            .text_color(c.ink_3),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("配置搜索源"),
                    ),
            )),
            CapabilityGroup::Skills => {
                let next = !skills_enabled;
                let (dot_color, text_color, label) = if skills_enabled {
                    (c.ink_3, c.ink_3, "内置 Skills 已启用")
                } else {
                    (c.warn, c.warn_fg, "内置 Skills 已停用")
                };
                Some(register_test_target(
                    h_flex()
                        .id("cap-toggle-skills-hub")
                        .h(px_to_rems(22.0))
                        .px(tokens.spacing.xs)
                        .rounded(tokens.radius.sm)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .hover(move |s| s.bg(c.hover_on(c.bench)))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_toggle.update(cx, |s, cx| s.set_skills_enabled(next, cx));
                        })
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(dot_color),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(text_color)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(label),
                        ),
                ))
            }
            CapabilityGroup::Rules => None,
        };

        register_test_target(
            h_flex()
                .id(SharedString::from(format!("cap-group-{}", group.id())))
                .w_full()
                .h(px_to_rems(GROUP_HEADER_HEIGHT_PX))
                .flex_shrink_0()
                .px(tokens.spacing.xl)
                .bg(c.bench)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(group.label()),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(count.to_string()),
                        ),
                )
                .when_some(right_action, |this, el| this.child(el)),
        )
    }

    fn render_list_row(
        &self,
        row: &MatrixRow,
        visible_order: &[String],
        max_visible_chips: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let is_search = is_search_capability(row);
        let peer_attr = remote_peer_attribution(row, model);
        let display_name = capability_display_name(row, model);
        let subtitle = capability_row_subtitle(row, model);
        let is_selected = model.is_capability_selected(&tool_id);
        let is_assigned = is_row_assigned_to_any_managed(model, row);
        let is_newly_added = model.newly_added_highlight_id() == Some(tool_id.as_str());

        // 为 AgentStrip 芯片挂载无框单色 LobeHub SVG 路径
        let chips: Vec<_> = model
            .capability_agent_chips(row)
            .into_iter()
            .map(|chip| {
                let path = agent_icon_path(chip.id.as_ref());
                chip.icon_path(path)
            })
            .collect();

        // 遵循 The Status-Only Color Rule：远程节点工具（peer:<id>）固定使用单色服务器图标，绝不着色
        let icon_path = if let Some(ref attr) = peer_attr {
            attr.icon_path
        } else {
            tool_icon_path(&tool_id, capability == Capability::Skills, is_search)
        };

        let store_for_strip = self.store.clone();
        let tool_id_for_strip = tool_id.clone();
        let strip_id = SharedString::from(format!("cap-strip-{}-{}", capability.slot(), tool_id));

        // 阻止 AgentStrip 内点击事件冒泡到整行 ListRow，避免切换分配时误开/误关抽屉
        let agent_strip = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                AgentStrip::new(strip_id, chips)
                    .max_visible(max_visible_chips)
                    .on_toggle(move |agent_id: &SharedString, _, cx| {
                        store_for_strip.update(cx, |s, cx| {
                            if s.model().newly_added_highlight_id()
                                == Some(tool_id_for_strip.as_str())
                            {
                                s.set_newly_added_highlight(None, cx);
                            }
                            s.toggle_tool_assignment(
                                agent_id.as_ref(),
                                capability,
                                &tool_id_for_strip,
                                cx,
                            );
                        });
                    }),
            );

        // 远程节点归属标记：单色服务器图标 + 等宽节点名（带 min_w_0 + max_w + OverflowTooltipText 防溢出），严禁彩色来源药丸
        let middle_slot = h_flex()
            .min_w_0()
            .items_center()
            .gap(tokens.spacing.md)
            .child(agent_strip)
            .when(is_newly_added, |el| {
                el.child(register_test_target(
                    h_flex()
                        .id(SharedString::from(format!("cap-new-highlight-{tool_id}")))
                        .flex_shrink_0()
                        .px(tokens.spacing.xs)
                        .py(tokens.spacing.xxs)
                        .rounded(tokens.radius.sm)
                        .bg(c.live_soft)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(c.live),
                        )
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.live_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("新增"),
                        ),
                ))
            })
            .when_some(peer_attr.as_ref(), |el, attr| {
                let peer_id_text = attr.peer_id.clone();
                el.child(register_test_target(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-peer-marker-{peer_id_text}"
                        )))
                        .min_w_0()
                        .max_w(px_to_rems(136.0))
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div().flex_shrink_0().child(
                                Icon::new(IconName::HardDrive)
                                    .size(px_to_rems(12.0))
                                    .text_color(c.ink_3),
                            ),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("cap-peer-marker-text-{peer_id_text}")),
                                peer_id_text,
                            )
                            .role(tokens.typography.mono)
                            .color(c.ink_3)
                            .max_w(px_to_rems(116.0)),
                        ),
                ))
            })
            .into_any_element();

        // 行尾：固定列宽加载方式（常驻 / 按需）+ 紧凑延迟读数（固定左侧圆点预留位，零横向挤动，永不截断数字）
        let load_mode_text = load_mode_short_label(self.effective_load_mode(row));
        let test_result = if capability == Capability::Mcp {
            model.mcp_test_result(&tool_id)
        } else {
            None
        };
        let trace_latency = if capability == Capability::Mcp && test_result.is_none() {
            latest_mcp_trace_latency_ms(model, &tool_id)
        } else {
            None
        };
        let lit_intensity = if capability == Capability::Mcp {
            self.event_lit_intensity_for(model, &format!("mcp:{tool_id}"))
        } else {
            0.0
        };
        let lit_alpha = ease_out_cubic(lit_intensity);

        let latency_slot = {
            let base = h_flex()
                .w(px_to_rems(68.0))
                .flex_shrink_0()
                .items_baseline()
                .justify_end();
            if let Some(res) = test_result {
                if res.ok {
                    let fg = if lit_alpha > 0.01 {
                        c.ink_3.blend(c.live_fg.opacity(lit_alpha))
                    } else {
                        c.ink_3
                    };
                    let formatted =
                        compact_latency_ms(u32::try_from(res.latency_ms).unwrap_or(u32::MAX));
                    base.child(
                        div()
                            .relative()
                            .pl(px(9.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(6.0))
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.live)
                                    .opacity(lit_alpha),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(fg)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(formatted),
                            ),
                    )
                } else {
                    base.child(
                        div()
                            .relative()
                            .pl(px(9.0))
                            .flex_shrink_0()
                            .child(
                                div()
                                    .absolute()
                                    .left_0()
                                    .top(px(5.0))
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("失败"),
                            ),
                    )
                }
            } else if let Some(ms) = trace_latency {
                let formatted = compact_latency_ms(u32::try_from(ms).unwrap_or(u32::MAX));
                base.child(
                    div()
                        .relative()
                        .pl(px(9.0))
                        .flex_shrink_0()
                        .child(
                            div()
                                .absolute()
                                .left_0()
                                .top(px(6.0))
                                .size(tokens.layout.status_dot_size)
                                .rounded(tokens.radius.full)
                                .bg(c.live)
                                .opacity(0.0),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(formatted),
                        ),
                )
            } else {
                base
            }
        };

        let trailing = h_flex()
            .items_baseline()
            .gap(tokens.spacing.lg)
            .child(
                div()
                    .w(px_to_rems(32.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(load_mode_text),
            )
            .child(latency_slot);

        let row_test_id = SharedString::from(format!("cap-row-{}-{}", capability.slot(), tool_id));
        let list_row_id =
            SharedString::from(format!("cap-list-row-{}-{}", capability.slot(), tool_id));
        let click_tool_id = tool_id;
        let visible_for_click = visible_order.to_vec();
        let store_for_row = self.store.clone();
        let focus_for_row = self.focus_handle.clone();
        let weak_for_row = cx.weak_entity();

        let list_row = ListRow::new(list_row_id, display_name)
            .subtitle(subtitle)
            .leading_icon_path(icon_path)
            .selected(is_selected)
            .unused(!is_assigned)
            .middle(middle_slot)
            .trailing(trailing)
            .on_click(move |ev, window, cx| {
                cx.stop_propagation();
                let _ = weak_for_row.update(cx, |view, _| {
                    view.keyboard_nav_active = false;
                });
                window.focus(&focus_for_row, cx);
                let mods = ev.modifiers();
                store_for_row.update(cx, |s, cx| {
                    if s.model().newly_added_highlight_id().is_some() {
                        s.set_newly_added_highlight(None, cx);
                    }
                    if mods.shift {
                        s.select_range(&click_tool_id, &visible_for_click, cx);
                    } else if mods.secondary(cx) || mods.platform || mods.control {
                        s.toggle_select(&click_tool_id, cx);
                    } else if is_search {
                        s.select_single(&click_tool_id, cx);
                        s.open_search_drawer(cx);
                    } else {
                        s.close_search_drawer(cx);
                        s.close_intake_drawer(cx);
                        s.click_capability_row(&click_tool_id, cx);
                    }
                });
            });

        register_test_target(
            div()
                .id(row_test_id)
                .relative()
                .w_full()
                .h(tokens.height.list_row)
                .child(list_row)
                .when(is_newly_added, |el| {
                    el.child(
                        div()
                            .absolute()
                            .left_0()
                            .top_0()
                            .bottom_0()
                            .w(px_to_rems(2.0))
                            .bg(c.live),
                    )
                }),
        )
    }

    fn apply_frozen_sort_order(
        &mut self,
        model: &DesktopModel,
        raw_query: &str,
        groups: &mut [(CapabilityGroup, Vec<MatrixRow>)],
    ) {
        let mut id_set: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        id_set.sort();
        let sig = (self.filter, raw_query.trim().to_lowercase(), id_set);

        if self.frozen_sort_sig != sig {
            let mut ordered = Vec::new();
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let a_on = is_row_assigned_to_any_managed(model, a);
                    let b_on = is_row_assigned_to_any_managed(model, b);
                    b_on.cmp(&a_on)
                        .then_with(|| {
                            capability_display_name(a, model)
                                .to_lowercase()
                                .cmp(&capability_display_name(b, model).to_lowercase())
                        })
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
                ordered.extend(rows.iter().map(|r| r.assignment.id.clone()));
            }
            self.frozen_row_order = ordered;
            self.frozen_sort_sig = sig;
        } else {
            let pos: HashMap<&str, usize> = self
                .frozen_row_order
                .iter()
                .enumerate()
                .map(|(ix, id)| (id.as_str(), ix))
                .collect();
            for (_, rows) in groups.iter_mut() {
                rows.sort_by(|a, b| {
                    let pa = pos
                        .get(a.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    let pb = pos
                        .get(b.assignment.id.as_str())
                        .copied()
                        .unwrap_or(usize::MAX);
                    pa.cmp(&pb)
                        .then_with(|| a.assignment.id.cmp(&b.assignment.id))
                });
            }
        }
    }

    fn render_global_rules_row(
        &self,
        max_visible_chips: usize,
        cx: &mut Context<Self>,
    ) -> gpui_kit::AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let rules = model.global_rules();
        let subtitle = if rules.exists {
            smart_truncate_path(&rules.path.display().to_string(), 48)
        } else {
            "~/.zenpie/config/AGENTS.md（尚未创建）".to_string()
        };
        let is_selected = model.is_capability_selected(GLOBAL_RULES_CAPABILITY_ID);
        let chips: Vec<_> = model
            .global_rules_agent_chips()
            .into_iter()
            .map(|chip| {
                let path = agent_icon_path(chip.id.as_ref());
                chip.icon_path(path)
            })
            .collect();
        let any_synced = model
            .managed_agents()
            .into_iter()
            .any(|a| a.policy.sync_rules);

        let store_for_strip = self.store.clone();
        let agent_strip = div()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                AgentStrip::new("cap-strip-rules-global-rules", chips)
                    .max_visible(max_visible_chips)
                    .on_toggle(move |agent_id: &SharedString, _, cx| {
                        store_for_strip.update(cx, |s, cx| {
                            let _ = s.toggle_agent_global_rules_sync(agent_id.as_ref(), cx);
                        });
                    }),
            );

        let size_label = if rules.exists {
            if rules.bytes >= 1024 {
                format!("{:.1} KB", rules.bytes as f64 / 1024.0)
            } else {
                format!("{} B", rules.bytes)
            }
        } else {
            "未创建".to_string()
        };

        let trailing = h_flex()
            .items_baseline()
            .gap(tokens.spacing.lg)
            .child(
                div()
                    .w(px_to_rems(32.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("常驻"),
            )
            .child(
                div()
                    .w(px_to_rems(60.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .whitespace_nowrap()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(size_label),
            );

        let store_for_row = self.store.clone();
        let focus_for_row = self.focus_handle.clone();
        let weak_for_row = cx.weak_entity();
        let list_row = ListRow::new("cap-list-row-rules-global-rules", "全局指令（AGENTS.md）")
            .subtitle(subtitle)
            .leading_icon_path("icons/book-open.svg")
            .selected(is_selected)
            .unused(!any_synced)
            .middle(agent_strip)
            .trailing(trailing)
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                let _ = weak_for_row.update(cx, |view, _| {
                    view.keyboard_nav_active = false;
                });
                window.focus(&focus_for_row, cx);
                store_for_row.update(cx, |s, cx| {
                    s.close_search_drawer(cx);
                    s.close_intake_drawer(cx);
                    s.click_capability_row(GLOBAL_RULES_CAPABILITY_ID, cx);
                });
            });

        register_test_target(
            div()
                .id("cap-row-rules-global-rules")
                .relative()
                .w_full()
                .h(tokens.height.list_row)
                .child(list_row),
        )
    }

    fn render_global_rules_drawer(
        &self,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let rules = model.global_rules().clone();
        let path_display = rules.path.display().to_string();
        let managed = model.managed_agents();
        let synced_count = managed.iter().filter(|a| a.policy.sync_rules).count();
        let current_draft = self.global_rules_editor.read(cx).value().to_string();
        let has_unsaved = current_draft != rules.content;

        let mut agent_rows = v_flex().w_full();
        for agent in &managed {
            let aid = agent.agent_id.clone();
            let aname = agent.name.clone();
            let enabled = agent.policy.sync_rules;
            let store_sw = self.store.clone();
            let icon = agent_icon_path(&aid);
            agent_rows = agent_rows.child(
                h_flex()
                    .id(SharedString::from(format!("cap-rules-agent-{aid}")))
                    .w_full()
                    .h(px_to_rems(36.0))
                    .px(tokens.spacing.sm)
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
                                svg()
                                    .path(icon)
                                    .size(px_to_rems(14.0))
                                    .text_color(if enabled { c.ink } else { c.ink_3 })
                                    .flex_shrink_0(),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_color(if enabled { c.ink } else { c.ink_2 })
                                    .zp_text(tokens.typography.body, &fonts)
                                    .child(aname),
                            ),
                    )
                    .child(
                        Switch::new(SharedString::from(format!("cap-rules-switch-{aid}")))
                            .small()
                            .checked(enabled)
                            .accessibility_label("切换同步全局指令")
                            .on_change(move |_, _, cx| {
                                store_sw.update(cx, |s, cx| {
                                    let _ = s.toggle_agent_global_rules_sync(&aid, cx);
                                });
                            }),
                    ),
            );
        }

        let store_save = self.store.clone();
        let editor_for_save = self.global_rules_editor.clone();
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(if has_unsaved { c.warn_fg } else { c.ink_3 })
                    .zp_text(tokens.typography.label, &fonts)
                    .child(if has_unsaved {
                        "有未保存修改；保存后可在底部暂存条预览 Diff"
                    } else {
                        "已与本机 AGENTS.md 一致"
                    }),
            )
            .child(register_test_target(
                div().id("cap-save-global-rules-wrap").child(
                    ZpButton::new("cap-save-global-rules")
                        .primary()
                        .label("保存规则")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let next_content = editor_for_save.read(cx).value().to_string();
                            store_save.update(cx, |s, cx| {
                                s.save_global_rules(next_content, cx);
                            });
                        }),
                ),
            ));

        let body = v_flex()
            .id("cap-global-rules-body")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .gap(tokens.spacing.lg)
            .child(
                h_flex()
                    .w_full()
                    .py(tokens.spacing.sm)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(format!(
                                "{} 字节 · 已同步 {synced_count} / {} 个 Agent",
                                rules.bytes,
                                managed.len()
                            )),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("同步至 Agent"),
                    )
                    .child(
                        div()
                            .w_full()
                            .rounded(tokens.radius.md)
                            .border_1()
                            .border_color(c.line)
                            .overflow_hidden()
                            .child(agent_rows),
                    ),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("Markdown 正文"),
                    )
                    .child(
                        div()
                            .id("cap-global-rules-editor-wrap")
                            .w_full()
                            .p(tokens.spacing.sm)
                            .rounded(tokens.radius.md)
                            .bg(c.slab)
                            .border_1()
                            .border_color(c.line_strong)
                            .child(Textarea::new(&self.global_rules_editor)),
                    ),
            );

        DetailDrawer::new("cap-global-rules-drawer", "全局指令（AGENTS.md）")
            .icon_path("icons/book-open.svg")
            .subtitle(smart_truncate_path(&path_display, 54))
            .content_key("global-rules")
            .instant_swap(self.keyboard_nav_active)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(body)
            .footer(footer)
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
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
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
                            cx.stop_propagation();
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
                .on_click(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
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
                        .child("新增能力默认不自动分配，可在上方粘贴配置或通过插件添加"),
                )
                .child(
                    ZpButton::new("capabilities-open-plugins")
                        .label("前往插件页")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_for_plugins.update(cx, |s, cx| {
                                s.set_active_tab(NavTab::Plugins, cx);
                            });
                        }),
                )
        }
    }

    // ---------------------------------------------------------------- 4. Single DetailDrawer (468px)

    fn render_single_drawer(
        &self,
        row: &MatrixRow,
        closing: bool,
        rem_size: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let tool_id = row.assignment.id.clone();
        let capability = row.capability;
        let is_search = is_search_capability(row);
        let peer_attr = remote_peer_attribution(row, model);
        let display_name = capability_display_name(row, model);
        let source_detail = capability_drawer_subtitle(row, model);
        let icon_path = if let Some(ref attr) = peer_attr {
            attr.icon_path
        } else {
            tool_icon_path(&tool_id, capability == Capability::Skills, is_search)
        };
        let mcp_server = find_mcp_server(model, &tool_id).cloned();
        let skill_meta = find_skill_meta(model, &tool_id).cloned();
        let test_result = model.mcp_test_result(&tool_id).cloned();
        let trace_latency = if capability == Capability::Mcp && test_result.is_none() {
            latest_mcp_trace_latency_ms(model, &tool_id)
        } else {
            None
        };
        let lit_intensity = if capability == Capability::Mcp {
            self.event_lit_intensity_for(model, &format!("mcp:{tool_id}"))
        } else {
            0.0
        };
        let lit_alpha = ease_out_cubic(lit_intensity);
        let load_mode = self.effective_load_mode(row);

        // ---- A. 横向 cp-meta 条（统一 24px 值行对齐：类型 | 延迟 + 测活/来源 | 加载方式: 常驻/按需） ----
        let type_label = if peer_attr.is_some() {
            "远程节点"
        } else {
            capability_group(row).label()
        };
        let type_col = v_flex()
            .gap(tokens.spacing.xs)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("类型"),
            )
            .child(
                h_flex().h(tokens.height.control).items_center().child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.control, &fonts)
                        .child(type_label),
                ),
            );

        let latency_col = if let Some(ref attr) = peer_attr {
            v_flex()
                .min_w_0()
                .max_w(px_to_rems(180.0))
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("来源节点"),
                )
                .child(
                    h_flex()
                        .min_w_0()
                        .h(tokens.height.control)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div().flex_shrink_0().child(
                                Icon::new(IconName::HardDrive)
                                    .size(px_to_rems(13.0))
                                    .text_color(c.ink_3),
                            ),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("cap-single-peer-id-{}", attr.peer_id)),
                                attr.peer_id.clone(),
                            )
                            .role(tokens.typography.mono)
                            .color(c.ink_2)
                            .max_w(px_to_rems(156.0)),
                        ),
                )
        } else if is_search {
            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("搜索源"),
                )
                .child(
                    h_flex()
                        .h(tokens.height.control)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            ZpButton::new("cap-single-open-search-config")
                                .ghost()
                                .small()
                                .icon(IconName::Settings2)
                                .label("配置搜索源")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.open_search_drawer(cx);
                                })),
                        ),
                )
        } else if capability == Capability::Mcp {
            let (value_text, value_color, show_err_dot, tool_count_text) = match &test_result {
                Some(res) if res.ok => {
                    let fg = if lit_alpha > 0.01 {
                        c.ink.blend(c.live_fg.opacity(lit_alpha))
                    } else {
                        c.ink
                    };
                    let tools = res.tool_count.map(|n| format!("{n} 个工具"));
                    (
                        compact_latency_ms(u32::try_from(res.latency_ms).unwrap_or(u32::MAX)),
                        fg,
                        false,
                        tools,
                    )
                }
                Some(_) => ("不可达".to_string(), c.err_fg, true, None),
                None => match trace_latency {
                    Some(ms) => (
                        compact_latency_ms(u32::try_from(ms).unwrap_or(u32::MAX)),
                        c.ink_2,
                        false,
                        None,
                    ),
                    None => ("—".to_string(), c.ink_3, false, None),
                },
            };
            let test_btn = mcp_server.as_ref().map(|server| {
                let server_id = server.id.clone();
                ZpButton::new(SharedString::from(format!("cap-meta-probe-{server_id}")))
                    .ghost()
                    .small()
                    .label("测活")
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.trigger_mcp_test(&server_id, cx);
                    }))
            });

            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("连通性"),
                )
                .child(
                    h_flex()
                        .h(tokens.height.control)
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(value_color)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(value_text),
                        )
                        // 遵循 The Fixed Position Rule：5×5px 状态点永久挂载于数值之后，
                        // 仅驱动透明度显隐，保证「连通性」与数值左缘严格对齐且零位移闪烁
                        .child(
                            div()
                                .size(tokens.layout.status_dot_size)
                                .flex_shrink_0()
                                .rounded(tokens.radius.full)
                                .bg(if show_err_dot { c.err } else { c.live })
                                .opacity(if show_err_dot { 1.0 } else { lit_alpha }),
                        )
                        .when_some(tool_count_text, |el, count_label| {
                            el.child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child(count_label),
                            )
                        })
                        .when_some(test_btn, |el, btn| el.child(btn)),
                )
        } else {
            v_flex()
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("来源"),
                )
                .child(
                    h_flex().h(tokens.height.control).items_center().child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.control, &fonts)
                            .child("本机技能库"),
                    ),
                )
        };

        let tool_id_for_mode = tool_id.clone();
        let active_load_mode = if load_mode == LoadMode::Dynamic {
            "dynamic"
        } else {
            "static"
        };
        let load_mode_col = v_flex()
            .gap(tokens.spacing.xs)
            .items_end()
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("加载方式"),
            )
            .child(
                SegmentedUnderline::new(
                    SharedString::from(format!("cap-load-mode-{tool_id}")),
                    vec![
                        SegmentItem::new("static", "常驻"),
                        SegmentItem::new("dynamic", "按需"),
                    ],
                    active_load_mode,
                )
                .on_select(cx.listener(
                    move |this, selected: &SharedString, _, cx| {
                        let next = if selected.as_ref() == "dynamic" {
                            LoadMode::Dynamic
                        } else {
                            LoadMode::Static
                        };
                        this.set_load_mode(&tool_id_for_mode, next, cx);
                    },
                )),
            );

        let mut meta_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_start()
                    .justify_between()
                    .gap(tokens.spacing.md)
                    .child(type_col)
                    .child(latency_col)
                    .child(load_mode_col),
            );

        if let Some(ref skill) = skill_meta
            && !skill.summary.trim().is_empty()
        {
            meta_section = meta_section.child(
                div()
                    .w_full()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(skill.summary.clone()),
            );
        }

        if let Some(ref res) = test_result
            && !res.ok
            && let Some(ref msg) = res.message
        {
            meta_section = meta_section.child(
                div()
                    .w_full()
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(msg.clone()),
            );
        }

        // ---- B. Agent 分配（全宽可点击 36px 行，无框单色 SVG + 悬停显现 分配/移除） ----
        let managed_agents: Vec<DemoAgent> = model.managed_agents().into_iter().cloned().collect();
        let eligible_count = managed_agents
            .iter()
            .filter(|a| {
                model
                    .eligibility()
                    .check(&a.agent_id, capability, &tool_id)
                    .is_eligible()
            })
            .count();
        let assigned_agents_count = managed_agents
            .iter()
            .filter(|a| {
                matches!(
                    model.assignment_state(&a.agent_id, row).0,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                )
            })
            .count();

        let mut assignment_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .items_baseline()
                .justify_between()
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("Agent 分配"),
                )
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(format!("{assigned_agents_count} / {eligible_count}")),
                ),
        );

        if managed_agents.is_empty() {
            assignment_section = assignment_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full();
            for agent in &managed_agents {
                let (sync_state, unsupported_reason) = model.assignment_state(&agent.agent_id, row);
                let agent_svg = agent_icon_path(&agent.agent_id);
                let is_unsupported = sync_state == AssignmentSyncState::Unsupported;
                let is_active = matches!(
                    sync_state,
                    AssignmentSyncState::Synced | AssignmentSyncState::PendingWrite
                );
                let icon_color = if is_active {
                    c.ink
                } else {
                    c.ink_3.opacity(0.45)
                };
                let name_color = if is_unsupported {
                    c.ink_3
                } else if is_active {
                    c.ink
                } else {
                    c.ink_2
                };

                let agent_id_click = agent.agent_id.clone();
                let tool_id_click = tool_id.clone();
                let store_click = self.store.clone();
                let row_group = SharedString::from(format!("cap-agent-{}", agent.agent_id));

                let right_el = if is_unsupported {
                    let reason_text =
                        unsupported_reason.unwrap_or_else(|| "当前 Agent 不支持该能力".to_string());
                    OverflowTooltipText::new(
                        SharedString::from(format!(
                            "cap-drawer-unsupported-{}-{}",
                            tool_id, agent.agent_id
                        )),
                        reason_text,
                    )
                    .role(tokens.typography.label)
                    .color(c.ink_3)
                    .max_w(px_to_rems(220.0))
                    .into_any_element()
                } else {
                    let (status_label, status_color, has_warn_dot, hover_action) = match sync_state
                    {
                        AssignmentSyncState::Synced => ("已写入", c.ink_3, false, "移除"),
                        AssignmentSyncState::Unassigned => ("未分配", c.ink_3, false, "分配"),
                        AssignmentSyncState::PendingWrite => ("待写入", c.warn_fg, true, "移除"),
                        AssignmentSyncState::PendingRemove => ("待移除", c.warn_fg, true, "恢复"),
                        AssignmentSyncState::Unsupported => ("不支持", c.ink_3, false, ""),
                    };

                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.md)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                // 预留永久 6×6px 透明圆点槽位，切换同步态零条件插入偏移
                                .child(
                                    div()
                                        .size(px(6.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .size(px(4.0))
                                                .bg(c.warn)
                                                .opacity(if has_warn_dot { 1.0 } else { 0.0 }),
                                        ),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(status_color)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(status_label),
                                ),
                        )
                        .child(
                            div()
                                .w(px_to_rems(32.0))
                                .flex_shrink_0()
                                .flex()
                                .justify_end()
                                .whitespace_nowrap()
                                .opacity(0.0)
                                .group_hover(row_group.clone(), |s| s.opacity(1.0))
                                .text_color(c.ink)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(hover_action),
                        )
                        .into_any_element()
                };

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-drawer-agent-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .group(row_group)
                        .w_full()
                        .h(px_to_rems(36.0))
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .when(!is_unsupported, |el| {
                            el.hover(move |s| s.bg(c.hover_on(c.slab)))
                                .active(move |s| s.bg(c.pressed_on(c.slab)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_click.update(cx, |s, cx| {
                                        s.toggle_tool_assignment(
                                            &agent_id_click,
                                            capability,
                                            &tool_id_click,
                                            cx,
                                        );
                                    });
                                })
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    svg()
                                        .path(agent_svg)
                                        .size(px_to_rems(14.0))
                                        .text_color(icon_color)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-drawer-agent-name-{}-{}",
                                            tool_id, agent.agent_id
                                        )),
                                        agent.name.clone(),
                                    )
                                    .role(tokens.typography.control)
                                    .color(name_color)
                                    .flex_1(),
                                ),
                        )
                        .child(right_el),
                );
            }
            assignment_section = assignment_section.child(rows_box);
        }

        // ---- C. 写入位置（智能保留文件名与末级键名 + 固定 76px 右对齐 已写入/预览变更 槽位） ----
        let write_targets: Vec<(&DemoAgent, AssignmentSyncState)> = managed_agents
            .iter()
            .filter_map(|agent| {
                let (state, _) = model.assignment_state(&agent.agent_id, row);
                match state {
                    AssignmentSyncState::Synced
                    | AssignmentSyncState::PendingWrite
                    | AssignmentSyncState::PendingRemove => Some((agent, state)),
                    AssignmentSyncState::Unassigned | AssignmentSyncState::Unsupported => None,
                }
            })
            .collect();

        let mut write_section = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child("写入位置"),
            );

        if write_targets.is_empty() {
            write_section = write_section.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("尚未分配给任何 Agent"),
            );
        } else {
            let mut locations = v_flex().w_full().gap(tokens.spacing.sm);
            for (agent, state) in write_targets {
                let (file_path, key_path) = agent_write_location(agent, row);
                let display_file = smart_truncate_path(&file_path, 38);
                let display_key = smart_truncate_key_path(&key_path, 36);
                let is_pending = matches!(
                    state,
                    AssignmentSyncState::PendingWrite | AssignmentSyncState::PendingRemove
                );
                let agent_id_diff = agent.agent_id.clone();
                let store_diff = self.store.clone();

                let trailing_status = div()
                    .w(px_to_rems(76.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_end()
                    .child(if is_pending {
                        div()
                            .id(SharedString::from(format!(
                                "cap-write-diff-{}-{}",
                                tool_id, agent.agent_id
                            )))
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .rounded(tokens.radius.sm)
                            .whitespace_nowrap()
                            .text_color(c.warn_fg)
                            .zp_text(tokens.typography.label, &fonts)
                            .hover(move |s| s.bg(c.warn_soft))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_diff
                                    .update(cx, |s, cx| s.open_agent_diff(&agent_id_diff, cx));
                            })
                            .child("预览变更")
                            .into_any_element()
                    } else {
                        div()
                            .px(tokens.spacing.xs)
                            .py(tokens.spacing.xxs)
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("已写入")
                            .into_any_element()
                    });

                locations = locations.child(
                    h_flex()
                        .id(SharedString::from(format!(
                            "cap-write-loc-{}-{}",
                            tool_id, agent.agent_id
                        )))
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    h_flex()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            svg()
                                                .path(agent_icon_path(&agent.agent_id))
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_2)
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-write-file-{}-{}",
                                                    tool_id, agent.agent_id
                                                )),
                                                display_file,
                                            )
                                            .full_text(file_path)
                                            .role(tokens.typography.mono)
                                            .color(c.ink_2)
                                            .flex_1(),
                                        ),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-write-key-{}-{}",
                                            tool_id, agent.agent_id
                                        )),
                                        display_key,
                                    )
                                    .full_text(key_path)
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .pl(px_to_rems(16.0))
                                    .w_full(),
                                ),
                        )
                        .child(trailing_status),
                );
            }
            write_section = write_section.child(locations);
        }

        // ---- A2. 远程 MCP 服务可写配置分区（展示名、端点 URL、Header: Value 鉴权头） ----
        let mcp_edit_section = mcp_server.as_ref().map(|server| {
            let server_id = server.id.clone();
            let existing_headers_summary: Vec<String> = server
                .auth_headers
                .iter()
                .map(|h| {
                    let mode = if h.bearer { "Bearer" } else { "Header" };
                    let mask = h
                        .keys
                        .first()
                        .map(|k| k.masked.as_str())
                        .unwrap_or("未配置密钥");
                    format!("{}（{mode} · {mask}）", h.name)
                })
                .collect();

            v_flex()
                .id(SharedString::from(format!("cap-mcp-edit-{server_id}")))
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child("服务配置"),
                        )
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!("cap-save-mcp-wrap-{server_id}")))
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "cap-save-mcp-{server_id}"
                                    )))
                                    .small()
                                    .label("保存配置")
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        cx.stop_propagation();
                                        let _ = this.save_mcp_server_edit(&server_id, window, cx);
                                    })),
                                ),
                        )),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("展示名称"),
                        )
                        .child(ZpInput::new("cap-mcp-edit-label", &self.mcp_edit_label)),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("端点地址（Streamable HTTP）"),
                        )
                        .child(ZpInput::new("cap-mcp-edit-url", &self.mcp_edit_url)),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("鉴权请求头（每行 Header: Value）"),
                        )
                        .when(!existing_headers_summary.is_empty(), |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(format!(
                                        "已存：{}",
                                        existing_headers_summary.join("、")
                                    )),
                            )
                        })
                        .child(
                            div()
                                .w_full()
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(
                                    Textarea::new(&self.mcp_edit_headers)
                                        .h(px_to_rems(72.0))
                                        .bordered(true)
                                        .appearance(true),
                                ),
                        ),
                )
                .when_some(self.mcp_edit_error.clone(), |el, err| {
                    el.child(
                        div()
                            .w_full()
                            .text_color(c.err_fg)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(err),
                    )
                })
        });

        // ---- D. 内凹 bench 底栏（幽灵「移除服务」→ 武装后切 err_soft，固定宽度不挤动） ----
        let mut drawer = DetailDrawer::new("cap-detail-drawer", display_name)
            .icon_path(icon_path)
            .subtitle(source_detail)
            .content_key(SharedString::from(format!("single:{tool_id}")))
            .instant_swap(self.keyboard_nav_active)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(meta_section);

        if let Some(edit_sec) = mcp_edit_section {
            drawer = drawer.child(edit_sec);
        }

        drawer = drawer.child(assignment_section).child(write_section);

        if let Some(ref server) = mcp_server {
            let danger_action = DangerAction::DeleteMcpServer {
                id: server.id.clone(),
            };
            let armed = model.is_danger_armed(&danger_action);
            let delete_label = if armed {
                "确认移除"
            } else {
                "移除服务"
            };
            let footer_note = if armed {
                "再次点击将从网关配置中移除该服务"
            } else if !server.auth_headers.is_empty() || server.auth_pool.is_some() {
                "密钥由本机密钥池保管"
            } else {
                "由内置 MCP Hub 托管"
            };
            let note_color = if armed { c.err_fg } else { c.ink_3 };
            let store_delete = self.store.clone();
            let server_id = server.id.clone();

            let footer = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    OverflowTooltipText::new(
                        SharedString::from(format!("cap-footer-note-{server_id}")),
                        footer_note,
                    )
                    .role(tokens.typography.label)
                    .color(note_color)
                    .flex_1(),
                )
                .child(
                    ZpButton::new(SharedString::from(format!("cap-delete-mcp-{server_id}")))
                        .with_variant(if armed {
                            ZpButtonVariant::Danger
                        } else {
                            ZpButtonVariant::Ghost
                        })
                        .fixed_width(px_to_rems(84.0).to_pixels(rem_size))
                        .label(delete_label)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_delete.update(cx, |s, cx| {
                                s.trigger_danger_action(danger_action.clone(), cx);
                            });
                        }),
                );
            drawer = drawer.footer(footer);
        }

        drawer
    }

    // ---------------------------------------------------------------- 5. Batch DetailDrawer (468px)

    fn render_batch_drawer(&self, closing: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let selected_ids = &model.capabilities_selected_ids;
        let selected_count = selected_ids.len();
        let subtitle = format_batch_subtitle(selected_ids);

        let summaries = model.capabilities_batch_summary();
        let mut all_skipped: Vec<(String, String, String, String)> = Vec::new();
        for summary in &summaries {
            for skip in &summary.eligibility.skipped {
                all_skipped.push((
                    summary.agent_id.clone(),
                    summary.agent_name.clone(),
                    skip.label.clone(),
                    skip.reason.clone(),
                ));
            }
        }

        // 批量分配 Agent 列表（严格遵循 Interaction Convention #2：不预选，点击整行单次执行，无常驻按钮）
        let mut agent_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            div()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .text_color(c.ink)
                .zp_text(tokens.typography.headline, &fonts)
                .child("批量分配到 Agent"),
        );

        if summaries.is_empty() {
            agent_section = agent_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
        } else {
            let mut rows_box = v_flex().w_full();
            for summary in summaries {
                let agent_id = summary.agent_id.clone();
                let agent_svg = agent_icon_path(&agent_id);
                let eligible = summary.eligibility.eligible_count;
                let assigned = summary.eligibility.assigned_count;
                let interactive = eligible > 0;
                let assign_next = assigned < eligible;
                let hover_action = if assign_next {
                    "全部分配"
                } else {
                    "全部移除"
                };

                let store_click = self.store.clone();
                let agent_id_click = agent_id.clone();
                let row_group = SharedString::from(format!("cap-batch-row-{agent_id}"));
                let icon_color = if assigned > 0 {
                    c.ink
                } else {
                    c.ink_3.opacity(0.45)
                };
                let name_color = if interactive { c.ink } else { c.ink_3 };

                rows_box = rows_box.child(
                    h_flex()
                        .id(SharedString::from(format!("cap-batch-agent-{agent_id}")))
                        .group(row_group.clone())
                        .w_full()
                        .h(px_to_rems(36.0))
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .when(interactive, |el| {
                            el.hover(move |s| s.bg(c.hover_on(c.slab)))
                                .active(move |s| s.bg(c.pressed_on(c.slab)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_click.update(cx, |s, cx| {
                                        s.batch_assign_selected_to_agent(
                                            &agent_id_click,
                                            assign_next,
                                            cx,
                                        );
                                    });
                                })
                        })
                        .child(
                            h_flex()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(
                                    svg()
                                        .path(agent_svg)
                                        .size(px_to_rems(14.0))
                                        .text_color(icon_color)
                                        .flex_shrink_0(),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-batch-agent-name-{agent_id}"
                                        )),
                                        summary.agent_name,
                                    )
                                    .role(tokens.typography.control)
                                    .color(name_color)
                                    .flex_1(),
                                ),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_baseline()
                                .gap(tokens.spacing.md)
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(if assigned > 0 { c.ink_2 } else { c.ink_3 })
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("{assigned} / {eligible}")),
                                )
                                .child(
                                    div()
                                        .w(px_to_rems(52.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .whitespace_nowrap()
                                        .map(|el| {
                                            if interactive {
                                                el.opacity(0.0)
                                                    .group_hover(row_group, |s| s.opacity(1.0))
                                                    .text_color(c.ink)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child(hover_action)
                                            } else {
                                                el.text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child("不支持")
                                            }
                                        }),
                                ),
                        ),
                );
            }
            agent_section = agent_section.child(rows_box);
        }

        // 明确列出全部不支持的跳过组合与原因（绝不静默跳过；超过 50 项时先展示 50 项并提供展开全部开关）
        let skipped_section = if all_skipped.is_empty() {
            None
        } else {
            let total_skipped = all_skipped.len();
            let expanded = self.batch_skipped_expanded;
            let visible_skipped = if expanded {
                total_skipped
            } else {
                total_skipped.min(BATCH_SKIPPED_PREVIEW_CAP)
            };
            let toggle_label = if expanded {
                format!("收起至前 {BATCH_SKIPPED_PREVIEW_CAP} 项")
            } else {
                format!("展开全部（共 {total_skipped} 项）")
            };

            let mut section = v_flex()
                .id("cap-batch-skipped-section")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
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
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .size(tokens.layout.status_dot_size)
                                        .flex_shrink_0()
                                        .rounded(tokens.radius.full)
                                        .bg(c.warn),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(c.ink)
                                        .zp_text(tokens.typography.headline, &fonts)
                                        .zp_tabular_nums()
                                        .child(format!("已跳过（{total_skipped} 项不支持）")),
                                ),
                        )
                        .when(total_skipped > BATCH_SKIPPED_PREVIEW_CAP, |el| {
                            el.child(register_test_target(
                                div()
                                    .id("cap-batch-skipped-toggle-wrap")
                                    .flex_shrink_0()
                                    .child(
                                        ZpButton::new("cap-batch-skipped-toggle")
                                            .ghost()
                                            .small()
                                            .label(toggle_label.clone())
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                cx.stop_propagation();
                                                this.batch_skipped_expanded =
                                                    !this.batch_skipped_expanded;
                                                cx.notify();
                                            })),
                                    ),
                            ))
                        }),
                );
            let mut list = v_flex().w_full().gap(tokens.spacing.sm);
            for (ix, (agent_id, agent_name, tool_label, reason)) in
                all_skipped.into_iter().take(visible_skipped).enumerate()
            {
                list = list.child(register_test_target(
                    v_flex()
                        .id(SharedString::from(format!("cap-batch-skip-row-{ix}")))
                        .w_full()
                        .gap(tokens.spacing.xxs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_baseline()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    h_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            svg()
                                                .path(agent_icon_path(&agent_id))
                                                .size(px_to_rems(12.0))
                                                .text_color(c.ink_3)
                                                .flex_shrink_0(),
                                        )
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-batch-skip-agent-{ix}-{agent_id}"
                                                )),
                                                agent_name,
                                            )
                                            .role(tokens.typography.control)
                                            .color(c.ink_2)
                                            .flex_1(),
                                        ),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!(
                                            "cap-batch-skip-tool-{ix}-{agent_id}"
                                        )),
                                        tool_label,
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .max_w(px_to_rems(180.0)),
                                ),
                        )
                        .child(
                            div()
                                .pl(px_to_rems(16.0))
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(reason),
                        ),
                ));
            }
            if total_skipped > BATCH_SKIPPED_PREVIEW_CAP {
                list = list.child(
                    h_flex()
                        .w_full()
                        .pt(tokens.spacing.xs)
                        .justify_center()
                        .child(
                            ZpButton::new("cap-batch-skipped-bottom-toggle")
                                .ghost()
                                .small()
                                .label(toggle_label)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.batch_skipped_expanded = !this.batch_skipped_expanded;
                                    cx.notify();
                                })),
                        ),
                );
            }
            section = section.child(list);
            Some(section)
        };

        let store_clear = self.store.clone();
        let pending_agent = primary_pending_agent_id(model);
        let has_pending = pending_agent.is_some();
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
                        cx.stop_propagation();
                        store_clear.update(cx, |s, cx| s.clear_capabilities_selection(cx));
                    }),
            )
            // 遵循 The Fixed Position Rule：预留固定占位宽度，用透明度显隐
            .child(
                div()
                    .w(px_to_rems(88.0))
                    .flex_shrink_0()
                    .flex()
                    .justify_end()
                    .when(!has_pending, |el| el.opacity(0.0))
                    .child(
                        ZpButton::new("cap-batch-preview-diff")
                            .primary()
                            .label("预览变更")
                            .disabled(!has_pending)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                if let Some(ref agent_id) = pending_agent {
                                    store_diff.update(cx, |s, cx| s.open_agent_diff(agent_id, cx));
                                }
                            }),
                    ),
            );

        let content_key = SharedString::from("batch");
        let mut drawer =
            DetailDrawer::new("cap-detail-drawer", format!("已选 {selected_count} 项能力"))
                .subtitle(subtitle)
                .content_key(content_key)
                .instant_swap(self.keyboard_nav_active)
                .closing(closing)
                .on_close(cx.listener(|this, _, window, cx| {
                    this.close_drawer_direct(window, cx);
                }))
                .child(agent_section)
                .footer(footer);

        if let Some(skipped) = skipped_section {
            drawer = drawer.child(skipped);
        }
        drawer
    }

    // ---------------------------------------------------------------- 6. Built-in 5-Engine WebSearch Drawer (468px)

    fn render_search_config_drawer(
        &self,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let enabled_count = self
            .search_drafts
            .iter()
            .filter(|d| d.source.enabled)
            .count();
        let total_count = self.search_drafts.len();

        let mut list = v_flex().id("cap-search-engines-list").w_full();
        for (ix, row) in self.search_drafts.iter().enumerate() {
            let id = row.source.id.clone();
            let id_for_toggle = id.clone();
            let is_searxng = row.source.kind == "searxng";
            let is_enabled = row.source.enabled;
            let is_expanded = self.expanded_search_engine_id.as_deref() == Some(id.as_str());
            let pool_name = row
                .source
                .required_or_effective_pool()
                .unwrap_or(&row.source.id);
            let pool_label = search_pool_display_label(row.display_name);
            let configured_keys = model.mcp_hub_pool_key_count(pool_name);
            let url_val = self
                .search_url_inputs
                .get(&id)
                .map(|inp| inp.read(cx).value().trim().to_string())
                .unwrap_or_else(|| row.source.base_url.clone());
            let searxng_missing_url = is_searxng && is_enabled && url_val.is_empty();

            let key_status = if searxng_missing_url {
                ("需填写 URL".to_string(), c.warn_fg)
            } else if configured_keys > 0 {
                (format!("已配置 {configured_keys} 把密钥"), c.ink_3)
            } else if row.allows_anonymous {
                ("支持免密钥".to_string(), c.ink_3)
            } else if is_enabled {
                ("需配置 API Key".to_string(), c.warn_fg)
            } else {
                ("未配置密钥".to_string(), c.ink_3)
            };

            let cap_note = if row.supports_extract {
                "支持联网搜索与网页抓取"
            } else {
                "仅支持联网搜索"
            };

            let url_input_el = is_expanded
                .then(|| {
                    self.search_url_inputs.get(&id).map(|inp| {
                        ZpInput::new(SharedString::from(format!("cap-search-url-{id}")), inp)
                    })
                })
                .flatten();
            let key_input_el = is_expanded
                .then(|| {
                    self.search_key_inputs.get(&id).map(|inp| {
                        ZpInput::new(SharedString::from(format!("cap-search-key-{id}")), inp)
                    })
                })
                .flatten();

            let summary_row = register_test_target(
                h_flex()
                    .id(SharedString::from(format!(
                        "cap-search-engine-summary-{id}"
                    )))
                    .w_full()
                    .h(px_to_rems(48.0))
                    .px(tokens.spacing.xl)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .hover(move |s| s.bg(c.hover_on(c.slab)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        cx.stop_propagation();
                        this.toggle_search_engine_expanded(&id_for_toggle, cx);
                    }))
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                div().flex_shrink_0().child(
                                    Icon::new(if is_expanded {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(px_to_rems(12.0))
                                    .text_color(c.ink_3),
                                ),
                            )
                            .child(
                                div()
                                    .w(px_to_rems(20.0))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("#{}", ix + 1)),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .text_color(if is_enabled { c.ink } else { c.ink_3 })
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child(row.display_name),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("cap-search-status-{id}")),
                                    key_status.0.clone(),
                                )
                                .role(tokens.typography.label)
                                .color(key_status.1)
                                .tabular_nums(true)
                                .flex_1(),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .child(
                                ZpButton::new(SharedString::from(format!("cap-search-up-{id}")))
                                    .ghost()
                                    .icon_only()
                                    .icon(IconName::ChevronUp)
                                    .disabled(ix == 0)
                                    .tooltip("提高优先级")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.move_search_engine(ix, -1, cx);
                                    })),
                            )
                            .child(
                                ZpButton::new(SharedString::from(format!("cap-search-down-{id}")))
                                    .ghost()
                                    .icon_only()
                                    .icon(IconName::ChevronDown)
                                    .disabled(ix + 1 >= total_count)
                                    .tooltip("降低优先级")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.move_search_engine(ix, 1, cx);
                                    })),
                            )
                            .child(
                                ZpCheckbox::new(
                                    SharedString::from(format!("cap-search-toggle-{id}")),
                                    is_enabled,
                                )
                                .accessibility_label(format!("启用 {}", row.display_name))
                                .on_toggle(cx.listener(
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_search_engine(ix, cx);
                                    },
                                )),
                            ),
                    ),
            );

            let expanded_panel = is_expanded.then(|| {
                register_test_target(
                    v_flex()
                        .id(SharedString::from(format!("cap-search-engine-detail-{id}")))
                        .w_full()
                        .px(tokens.spacing.xl)
                        .pt(tokens.spacing.xs)
                        .pb(tokens.spacing.md)
                        .bg(c.bench)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(cap_note),
                        )
                        // 自定义接口地址（SearXNG 启用时高亮必填提示，图标使用 WCAG AA 合规 c.warn_fg）
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_color(if searxng_missing_url {
                                                    c.warn_fg
                                                } else {
                                                    c.ink_3
                                                })
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(if is_searxng {
                                                    "自建实例地址（必填）"
                                                } else {
                                                    "自定义接口地址（可选）"
                                                }),
                                        )
                                        .when(searxng_missing_url, |el| {
                                            el.child(
                                                h_flex()
                                                    .items_center()
                                                    .gap(tokens.spacing.xs)
                                                    .child(
                                                        Icon::new(IconName::TriangleAlert)
                                                            .size(px_to_rems(11.0))
                                                            .text_color(c.warn_fg),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_color(c.warn_fg)
                                                            .zp_text(
                                                                tokens.typography.label,
                                                                &fonts,
                                                            )
                                                            .child("启用 SearXNG 必须填写 URL"),
                                                    ),
                                            )
                                        }),
                                )
                                .when_some(url_input_el, |el, inp| el.child(inp)),
                        )
                        // 内联 API Key（用户可读密钥池标签）
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(pool_label),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(key_status.1)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(key_status.0),
                                        ),
                                )
                                .when_some(key_input_el, |el, inp| el.child(inp)),
                        ),
                )
            });

            list = list.child(
                v_flex()
                    .id(SharedString::from(format!("cap-search-engine-{id}")))
                    .w_full()
                    .border_b_1()
                    .border_color(c.line)
                    .child(summary_row)
                    .when_some(expanded_panel, |el, panel| el.child(panel)),
            );
        }

        let footer_note = self.search_form_error.clone().unwrap_or_else(|| {
            SharedString::from(format!("已启用 {enabled_count} / {total_count} 家搜索引擎"))
        });
        let footer_note_color = if self.search_form_error.is_some() {
            c.err_fg
        } else {
            c.ink_3
        };

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                OverflowTooltipText::new("cap-search-footer-note", footer_note)
                    .role(tokens.typography.label)
                    .color(footer_note_color)
                    .flex_1(),
            )
            .child(register_test_target(
                div().id("cap-search-save-wrap").flex_shrink_0().child(
                    ZpButton::new("cap-search-save")
                        .primary()
                        .label("保存搜索源")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            let _ = this.save_search_drawer_config(window, cx);
                        })),
                ),
            ));

        DetailDrawer::new("cap-search-drawer", "联网搜索配置")
            .icon_path("icons/search.svg")
            .subtitle("按优先级顺序自动故障转移 · 点击引擎展开详情")
            .content_key("search-config")
            .instant_swap(self.keyboard_nav_active)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(list)
            .footer(footer)
    }

    // ---------------------------------------------------------------- 7. Smart Intake & Official Catalog Drawer (468px)

    fn render_intake_agent_selector(
        &self,
        capability: Capability,
        tool_id: &str,
        draft: &IntakeDraftState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let managed: Vec<DemoAgent> = model.managed_agents().into_iter().cloned().collect();
        let origin_hint = model
            .intake_origin_agent()
            .filter(|aid| draft.selected_agents.contains(*aid))
            .and_then(|aid| model.find_agent(aid))
            .map(|a| format!("已预选 {}", a.name));

        let mut box_el = v_flex().w_full().gap(tokens.spacing.xs).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.control, &fonts)
                        .child("分配目标 Agent"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(match origin_hint {
                            Some(hint) => {
                                format!("{hint} · 已选 {} 项", draft.selected_agents.len())
                            }
                            None => format!("已选 {} 项", draft.selected_agents.len()),
                        }),
                ),
        );

        if managed.is_empty() {
            box_el = box_el.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
            return box_el;
        }

        for agent in managed {
            let elig = model
                .eligibility()
                .check(&agent.agent_id, capability, tool_id);
            let unsupported_reason = match elig {
                EligibilityResult::Eligible => None,
                EligibilityResult::Unsupported { reason } => Some(reason),
            };
            let checked =
                unsupported_reason.is_none() && draft.selected_agents.contains(&agent.agent_id);
            let agent_id = agent.agent_id.clone();
            let store_toggle = self.store.clone();

            box_el = box_el.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "cap-intake-agent-{}-{}",
                        capability.slot(),
                        agent.agent_id
                    )))
                    .w_full()
                    .h(px_to_rems(32.0))
                    .px(tokens.spacing.sm)
                    .rounded(tokens.radius.sm)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .when(unsupported_reason.is_none(), |el| {
                        el.hover(move |s| s.bg(c.hover_on(c.slab)))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_toggle
                                    .update(cx, |s, cx| s.toggle_intake_agent(&agent_id, cx));
                            })
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                ZpCheckbox::new(
                                    SharedString::from(format!(
                                        "cap-intake-agent-chk-{}",
                                        agent.agent_id
                                    )),
                                    checked,
                                )
                                .focusable(false)
                                .disabled(unsupported_reason.is_some()),
                            )
                            .child(
                                svg()
                                    .path(agent_icon_path(&agent.agent_id))
                                    .size(px_to_rems(13.0))
                                    .text_color(if unsupported_reason.is_some() {
                                        c.ink_4
                                    } else {
                                        c.ink_2
                                    })
                                    .flex_shrink_0(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "cap-intake-agent-name-{}",
                                        agent.agent_id
                                    )),
                                    agent.name,
                                )
                                .role(tokens.typography.control)
                                .color(if unsupported_reason.is_some() {
                                    c.ink_3
                                } else {
                                    c.ink
                                })
                                .flex_1(),
                            ),
                    )
                    .when_some(unsupported_reason, |el, reason| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(reason),
                        )
                    }),
            );
        }

        box_el
    }

    fn render_skill_review_panel(
        &self,
        review: &skills_discovery::Review,
        draft: &IntakeDraftState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let skill_md_raw = review.file("SKILL.md").unwrap_or("");
        let skill_md_safe = skills_discovery::review_text(skill_md_raw);
        let file_paths: Vec<String> = review.paths().map(ToString::to_string).collect();
        let short_commit: String = review.commit().chars().take(12).collect();
        let short_sha: String = review.sha256().chars().take(16).collect();
        let findings = review.findings();
        let store_back = self.store.clone();

        v_flex()
            .id("cap-skill-review-panel")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.md)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                OverflowTooltipText::new(
                                    "cap-skill-review-name",
                                    review.name().to_string(),
                                )
                                .role(tokens.typography.headline)
                                .color(c.ink)
                                .w_full(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    "cap-skill-review-repo",
                                    format!("{} · {short_commit}", review.repository()),
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink_3)
                                .w_full(),
                            ),
                    )
                    .child(
                        ZpButton::new("cap-skill-review-back")
                            .ghost()
                            .small()
                            .label("返回")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_back.update(cx, |s, cx| s.clear_intake_skill_review(cx));
                            }),
                    ),
            )
            // 摘要与文件列表
            .child(
                v_flex().w_full().gap(tokens.spacing.xs).child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(format!(
                            "SHA-256 {short_sha}… · {} 个文件：{}",
                            file_paths.len(),
                            file_paths.join("、")
                        )),
                ),
            )
            // 静态安全审计发现
            .child(if findings.is_empty() {
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                    )
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("静态审计未发现脚本、敏感路径或隐藏字符"),
                    )
                    .into_any_element()
            } else {
                let mut warn_box = v_flex()
                    .w_full()
                    .p(tokens.spacing.sm)
                    .rounded(tokens.radius.md)
                    .bg(c.warn_soft)
                    .border_1()
                    .border_color(c.warn_line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .size(px_to_rems(13.0))
                                    .text_color(c.warn_fg),
                            )
                            .child(
                                div()
                                    .text_color(c.warn_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("静态审计提示（{} 项）", findings.len())),
                            ),
                    );
                for f in findings.iter().take(6) {
                    let loc = match f.line {
                        Some(ln) => format!("{}:{ln}", f.path),
                        None => f.path.clone(),
                    };
                    warn_box = warn_box.child(
                        div()
                            .text_color(c.warn_fg)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(format!("{loc} · {}", f.reason)),
                    );
                }
                warn_box.into_any_element()
            })
            // 完整 SKILL.md 审阅正文
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("SKILL.md 全文审阅"),
                    )
                    .child(
                        div()
                            .id("cap-skill-md-content")
                            .w_full()
                            .max_h(px_to_rems(220.0))
                            .p(tokens.spacing.md)
                            .rounded(tokens.radius.md)
                            .bg(c.bench)
                            .border_1()
                            .border_color(c.line)
                            .overflow_y_scroll()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(skill_md_safe),
                    ),
            )
            // 目标 Agent 勾选（主确认按钮已提升至吸底 DetailDrawer::footer）
            .child(self.render_intake_agent_selector(Capability::Skills, review.name(), draft, cx))
    }

    fn render_intake_drawer(&self, closing: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let draft = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .cloned()
            .unwrap_or_default();

        let tab_id = match draft.tab {
            IntakeTab::Smart => "smart",
            IntakeTab::McpRegistry => "mcp-registry",
            IntakeTab::SkillHub => "skill-hub",
            IntakeTab::LocalSkill => "local-skill",
        };
        let store_tab = self.store.clone();
        let tabs_bar = div()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .border_b_1()
            .border_color(c.line)
            .child(
                SegmentedUnderline::new(
                    "cap-intake-tabs",
                    vec![
                        SegmentItem::new("smart", "智能导入"),
                        SegmentItem::new("mcp-registry", "MCP 目录"),
                        SegmentItem::new("skill-hub", "Skills 发现"),
                        SegmentItem::new("local-skill", "本地技能"),
                    ],
                    tab_id,
                )
                .on_select(move |selected: &SharedString, _, cx| {
                    let next = match selected.as_ref() {
                        "mcp-registry" => IntakeTab::McpRegistry,
                        "skill-hub" => IntakeTab::SkillHub,
                        "local-skill" => IntakeTab::LocalSkill,
                        _ => IntakeTab::Smart,
                    };
                    store_tab.update(cx, |s, cx| s.set_intake_tab(next, cx));
                }),
            );

        let combined_error = self
            .intake_drawer_error
            .clone()
            .or_else(|| draft.error.clone().map(SharedString::from));

        let (body_el, footer_el): (gpui_kit::AnyElement, Option<gpui_kit::AnyElement>) = match draft
            .tab
        {
            IntakeTab::Smart => {
                if let Some(ref review) = draft.skill_review {
                    let store_back = self.store.clone();
                    let store_confirm = self.store.clone();
                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-skill-review-footer-back")
                                .ghost()
                                .label("返回")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_back.update(cx, |s, cx| s.clear_intake_skill_review(cx));
                                }),
                        )
                        .child(register_test_target(
                            div().id("cap-intake-confirm-skill-wrap").child(
                                ZpButton::new("cap-intake-confirm-skill")
                                    .primary()
                                    .label("确认导入技能")
                                    .disabled(draft.loading)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = store_confirm
                                            .update(cx, |s, cx| s.confirm_skill_review(cx));
                                    }),
                            ),
                        ))
                        .into_any_element();
                    (
                        self.render_skill_review_panel(review, &draft, cx)
                            .into_any_element(),
                        Some(footer),
                    )
                } else if draft.parsed_mcp_batch.len() == 1 {
                    let store_reset = self.store.clone();
                    let body = v_flex()
                        .id("cap-intake-manual-mcp")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .gap(tokens.spacing.md)
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child("添加 Streamable HTTP 远程 MCP"),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("服务名称"),
                                )
                                .child(ZpInput::new(
                                    "cap-intake-manual-label",
                                    &self.manual_mcp_label,
                                )),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("端点地址"),
                                )
                                .child(ZpInput::new("cap-intake-manual-url", &self.manual_mcp_url)),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("鉴权请求头（可选，每行 Header: Value）"),
                                )
                                .child(
                                    div()
                                        .w_full()
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(
                                            Textarea::new(&self.manual_mcp_headers)
                                                .h(px_to_rems(68.0))
                                                .bordered(true)
                                                .appearance(true),
                                        ),
                                ),
                        )
                        .child(
                            self.render_intake_agent_selector(
                                Capability::Mcp,
                                draft.parsed_mcp_batch[0]
                                    .id
                                    .as_deref()
                                    .unwrap_or("custom-mcp"),
                                &draft,
                                cx,
                            ),
                        )
                        .into_any_element();
                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-intake-manual-back")
                                .ghost()
                                .label("重新粘贴")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_reset.update(cx, |s, cx| s.clear_intake_parsed_batch(cx));
                                }),
                        )
                        .child(register_test_target(
                            div().id("cap-intake-confirm-manual-wrap").child(
                                ZpButton::new("cap-intake-confirm-manual")
                                    .primary()
                                    .label("添加远程 MCP")
                                    .disabled(draft.loading)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        let _ = this.confirm_manual_mcp_intake(window, cx);
                                    })),
                            ),
                        ))
                        .into_any_element();
                    (body, Some(footer))
                } else if !draft.parsed_mcp_batch.is_empty() {
                    let installed = self.store.read(cx).model().mcp_servers().to_vec();
                    let store_batch = self.store.clone();
                    let store_reset = self.store.clone();
                    let mut list = v_flex()
                        .id("cap-intake-batch-mcp")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .gap(tokens.spacing.md)
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .zp_tabular_nums()
                                .child(format!(
                                    "批量导入 {} 个远程 MCP 服务",
                                    draft.parsed_mcp_batch.len()
                                )),
                        );
                    for (ix, req) in draft.parsed_mcp_batch.iter().enumerate() {
                        let dup = find_installed_mcp_server(
                            &installed,
                            req.id.as_deref(),
                            Some(&req.url),
                            None,
                            Some(&req.label),
                        )
                        .is_some();
                        list = list.child(
                            v_flex()
                                .id(SharedString::from(format!("cap-intake-batch-item-{ix}")))
                                .w_full()
                                .py(tokens.spacing.sm)
                                .border_b_1()
                                .border_color(c.line)
                                .gap(tokens.spacing.xxs)
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-intake-batch-label-{ix}"
                                                )),
                                                req.label.clone(),
                                            )
                                            .role(tokens.typography.name)
                                            .color(c.ink)
                                            .flex_1(),
                                        )
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .text_color(if dup { c.warn_fg } else { c.ink_3 })
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(if dup {
                                                    "已存在（将更新）"
                                                } else if req.auth_headers.is_empty() {
                                                    "无鉴权头"
                                                } else {
                                                    "含鉴权头"
                                                }),
                                        ),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("cap-intake-batch-url-{ix}")),
                                        req.url.clone(),
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .w_full(),
                                ),
                        );
                    }
                    list = list.child(self.render_intake_agent_selector(
                        Capability::Mcp,
                        "batch-mcp",
                        &draft,
                        cx,
                    ));
                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-intake-batch-back")
                                .ghost()
                                .label("重新粘贴")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_reset.update(cx, |s, cx| s.clear_intake_parsed_batch(cx));
                                }),
                        )
                        .child(register_test_target(
                            div().id("cap-intake-confirm-batch-wrap").child(
                                ZpButton::new("cap-intake-confirm-batch")
                                    .primary()
                                    .label("确认批量导入")
                                    .disabled(draft.loading)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = store_batch
                                            .update(cx, |s, cx| s.confirm_intake_mcp_batch(cx));
                                    }),
                            ),
                        ))
                        .into_any_element();
                    (list.into_any_element(), Some(footer))
                } else {
                    let smart_paste_has_text =
                        !self.smart_paste_input.read(cx).value().trim().is_empty();
                    let templates = h_flex()
                        .w_full()
                        .flex_wrap()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(register_test_target(
                            div().id("cap-intake-tpl-mcp-json-wrap").child(
                                ZpButton::new("cap-intake-tpl-mcp-json")
                                    .secondary()
                                    .small()
                                    .label("MCP JSON")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.fill_smart_paste_template(
                                            SMART_PASTE_TEMPLATE_MCP_JSON,
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                        ))
                        .child(register_test_target(
                            div().id("cap-intake-tpl-mcp-url-wrap").child(
                                ZpButton::new("cap-intake-tpl-mcp-url")
                                    .secondary()
                                    .small()
                                    .label("MCP URL")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.fill_smart_paste_template(
                                            SMART_PASTE_TEMPLATE_MCP_URL,
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                        ))
                        .child(register_test_target(
                            div().id("cap-intake-tpl-github-skill-wrap").child(
                                ZpButton::new("cap-intake-tpl-github-skill")
                                    .secondary()
                                    .small()
                                    .label("GitHub Skill")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.fill_smart_paste_template(
                                            SMART_PASTE_TEMPLATE_GITHUB_SKILL,
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                        ))
                        .child(register_test_target(
                            div().id("cap-intake-tpl-local-skill-wrap").child(
                                ZpButton::new("cap-intake-tpl-local-skill")
                                    .secondary()
                                    .small()
                                    .label("本地目录")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.fill_smart_paste_template(
                                            SMART_PASTE_TEMPLATE_LOCAL_SKILL,
                                            window,
                                            cx,
                                        );
                                    })),
                            ),
                        ));

                    let body = v_flex()
                        .id("cap-intake-smart-paste-panel")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .gap(tokens.spacing.md)
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .text_color(c.ink)
                                        .zp_text(tokens.typography.headline, &fonts)
                                        .child("粘贴配置或来源地址"),
                                )
                                .child(register_test_target(
                                    div()
                                        .id("cap-intake-smart-paste-wrap")
                                        .w_full()
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(
                                            Textarea::new(&self.smart_paste_input)
                                                .h(px_to_rems(136.0))
                                                .bordered(true)
                                                .appearance(true),
                                        ),
                                )),
                        )
                        .child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("点击填入示例模板"),
                                )
                                .child(templates),
                        )
                        .into_any_element();

                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-intake-smart-cancel")
                                .ghost()
                                .label("取消")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_drawer_direct(window, cx);
                                })),
                        )
                        .child(register_test_target(
                            div().id("cap-intake-drawer-submit-wrap").child(
                                ZpButton::new("cap-intake-drawer-submit")
                                    .with_variant(if smart_paste_has_text {
                                        ZpButtonVariant::Primary
                                    } else {
                                        ZpButtonVariant::Default
                                    })
                                    .label("识别并继续")
                                    .disabled(draft.loading)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.submit_drawer_smart_paste(window, cx);
                                    })),
                            ),
                        ))
                        .into_any_element();

                    (body, Some(footer))
                }
            }
            IntakeTab::McpRegistry => {
                if let Some(ref preview) = draft.mcp_preview {
                    let store_back = self.store.clone();
                    let store_footer_back = self.store.clone();
                    let active_ep = preview
                        .endpoints
                        .get(self.registry_endpoint_ix)
                        .or_else(|| preview.endpoints.first())
                        .cloned();
                    let short_sha: String = preview.sha256.chars().take(16).collect();

                    let mut panel = v_flex()
                        .id("cap-catalog-mcp-preview")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .gap(tokens.spacing.md)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            div()
                                                .text_color(c.ink)
                                                .zp_text(tokens.typography.headline, &fonts)
                                                .child(preview.listing.title.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .child(format!(
                                                    "{} @ {} · {short_sha}…",
                                                    preview.listing.name, preview.listing.version
                                                )),
                                        ),
                                )
                                .child(
                                    ZpButton::new("cap-catalog-mcp-back")
                                        .ghost()
                                        .small()
                                        .label("返回列表")
                                        .on_click(move |_, _, cx| {
                                            cx.stop_propagation();
                                            store_back.update(cx, |s, cx| {
                                                s.clear_intake_mcp_preview(cx);
                                            });
                                        }),
                                ),
                        );

                    if let Some(ref ep) = active_ep {
                        panel = panel.child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(format!(
                                            "Streamable HTTP 端点（主机：{}）",
                                            ep.host
                                        )),
                                )
                                .child(
                                    OverflowTooltipText::new("cap-catalog-ep-url", ep.url.clone())
                                        .role(tokens.typography.mono)
                                        .color(c.ink_2)
                                        .w_full(),
                                ),
                        );
                        for field in &ep.headers {
                            if let Some(inp) = self.registry_header_inputs.get(&field.name) {
                                panel = panel.child(
                                    v_flex()
                                        .w_full()
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(if field.required {
                                                    format!("{}（必填）", field.name)
                                                } else {
                                                    format!("{}（可选）", field.name)
                                                }),
                                        )
                                        .child(ZpInput::new(
                                            SharedString::from(format!(
                                                "cap-catalog-hdr-{}",
                                                field.name
                                            )),
                                            inp,
                                        )),
                                );
                            }
                        }
                    }

                    let body = panel
                        .child(self.render_intake_agent_selector(
                            Capability::Mcp,
                            &preview.listing.name,
                            &draft,
                            cx,
                        ))
                        .into_any_element();
                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-catalog-mcp-footer-back")
                                .ghost()
                                .label("返回列表")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_footer_back.update(cx, |s, cx| {
                                        s.clear_intake_mcp_preview(cx);
                                    });
                                }),
                        )
                        .child(register_test_target(
                            div().id("cap-catalog-mcp-confirm-wrap").child(
                                ZpButton::new("cap-catalog-mcp-confirm")
                                    .primary()
                                    .label("确认添加 MCP")
                                    .disabled(draft.loading || active_ep.is_none())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.stop_propagation();
                                        let _ = this.confirm_registry_mcp_preview(cx);
                                    })),
                            ),
                        ))
                        .into_any_element();
                    (body, Some(footer))
                } else {
                    let installed = self.store.read(cx).model().mcp_servers().to_vec();
                    let mut sec = v_flex()
                        .id("cap-catalog-mcp-list")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.md)
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(div().flex_1().min_w_0().child(ZpInput::new(
                                    "cap-catalog-mcp-query",
                                    &self.catalog_query_input,
                                )))
                                .child(
                                    ZpButton::new("cap-catalog-mcp-search-btn")
                                        .small()
                                        .label("搜索")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.submit_catalog_query(window, cx);
                                        })),
                                ),
                        );

                    if draft.mcp_search_results.is_empty() {
                        sec = sec.child(
                            div()
                                .py(tokens.spacing.md)
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(if draft.loading {
                                    "正在查询官方 MCP 注册表…"
                                } else {
                                    "未找到匹配的官方 MCP 服务"
                                }),
                        );
                    } else {
                        for (ix, item) in draft.mcp_search_results.iter().enumerate() {
                            let is_installed = find_installed_mcp_server(
                                &installed,
                                None,
                                None,
                                Some(&item.name),
                                Some(&item.title),
                            )
                            .is_some();
                            let store_prev = self.store.clone();
                            let name_for_prev = item.name.clone();
                            let ver_for_prev = item.version.clone();
                            sec = sec.child(
                                h_flex()
                                    .id(SharedString::from(format!("cap-catalog-mcp-row-{ix}")))
                                    .w_full()
                                    .py(tokens.spacing.sm)
                                    .border_b_1()
                                    .border_color(c.line)
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(tokens.spacing.xxs)
                                            .child(
                                                h_flex()
                                                    .min_w_0()
                                                    .items_center()
                                                    .gap(tokens.spacing.xs)
                                                    .child(
                                                        OverflowTooltipText::new(
                                                            SharedString::from(format!(
                                                                "cap-catalog-mcp-title-{ix}"
                                                            )),
                                                            item.title.clone(),
                                                        )
                                                        .role(tokens.typography.name)
                                                        .color(c.ink),
                                                    )
                                                    .when(is_installed, |el| {
                                                        el.child(
                                                            div()
                                                                .flex_shrink_0()
                                                                .whitespace_nowrap()
                                                                .text_color(c.ink_3)
                                                                .zp_text(
                                                                    tokens.typography.label,
                                                                    &fonts,
                                                                )
                                                                .child("已安装"),
                                                        )
                                                    }),
                                            )
                                            .child(
                                                OverflowTooltipText::new(
                                                    SharedString::from(format!(
                                                        "cap-catalog-mcp-desc-{ix}"
                                                    )),
                                                    format!("{} · {}", item.name, item.description),
                                                )
                                                .role(tokens.typography.label)
                                                .color(c.ink_3)
                                                .w_full(),
                                            ),
                                    )
                                    .child(register_test_target(
                                        div()
                                            .id(SharedString::from(format!(
                                                "cap-catalog-mcp-preview-wrap-{ix}"
                                            )))
                                            .flex_shrink_0()
                                            .child(
                                                ZpButton::new(SharedString::from(format!(
                                                    "cap-catalog-mcp-preview-{ix}"
                                                )))
                                                .small()
                                                .label("审阅")
                                                .on_click(move |_, _, cx| {
                                                    cx.stop_propagation();
                                                    store_prev.update(cx, |s, cx| {
                                                        s.preview_mcp_listing(
                                                            &name_for_prev,
                                                            &ver_for_prev,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                            ),
                                    )),
                            );
                        }
                    }
                    (sec.into_any_element(), None)
                }
            }
            IntakeTab::SkillHub => {
                if let Some(ref review) = draft.skill_review {
                    let store_back = self.store.clone();
                    let store_confirm = self.store.clone();
                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-skill-review-footer-back")
                                .ghost()
                                .label("返回")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_back.update(cx, |s, cx| s.clear_intake_skill_review(cx));
                                }),
                        )
                        .child(register_test_target(
                            div().id("cap-intake-confirm-skill-wrap").child(
                                ZpButton::new("cap-intake-confirm-skill")
                                    .primary()
                                    .label("确认导入技能")
                                    .disabled(draft.loading)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = store_confirm
                                            .update(cx, |s, cx| s.confirm_skill_review(cx));
                                    }),
                            ),
                        ))
                        .into_any_element();
                    (
                        self.render_skill_review_panel(review, &draft, cx)
                            .into_any_element(),
                        Some(footer),
                    )
                } else if let Some(ref repo) = draft.skill_candidates {
                    let short_commit: String = repo.commit().chars().take(12).collect();
                    let mut cand_box = v_flex()
                        .id("cap-catalog-skill-candidates")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child("选择要审阅的技能目录"),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(format!("{} @ {short_commit}", repo.repository())),
                        );
                    for (ix, path) in repo.candidates().iter().enumerate() {
                        let label = if path.is_empty() {
                            "仓库根目录（SKILL.md）".to_string()
                        } else {
                            path.clone()
                        };
                        let repo_clone = repo.clone();
                        let path_clone = path.clone();
                        let store_rev = self.store.clone();
                        cand_box = cand_box.child(
                            h_flex()
                                .id(SharedString::from(format!("cap-catalog-skill-cand-{ix}")))
                                .w_full()
                                .h(px_to_rems(36.0))
                                .px(tokens.spacing.sm)
                                .border_b_1()
                                .border_color(c.line)
                                .items_center()
                                .justify_between()
                                .hover(move |s| s.bg(c.hover_on(c.slab)))
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_rev.update(cx, |s, cx| {
                                        s.review_skill_candidate(
                                            repo_clone.clone(),
                                            path_clone.clone(),
                                            cx,
                                        );
                                    });
                                })
                                .child(
                                    div()
                                        .text_color(c.ink)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(label),
                                )
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("审阅 SKILL.md"),
                                ),
                        );
                    }
                    (cand_box.into_any_element(), None)
                } else {
                    let mut sec = v_flex()
                        .id("cap-catalog-skill-list")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.md)
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(div().flex_1().min_w_0().child(ZpInput::new(
                                    "cap-catalog-skill-query",
                                    &self.catalog_query_input,
                                )))
                                .child(
                                    ZpButton::new("cap-catalog-skill-search-btn")
                                        .small()
                                        .label("搜索 / 拉取")
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            cx.stop_propagation();
                                            this.submit_catalog_query(window, cx);
                                        })),
                                ),
                        );

                    if draft.skill_search_results.is_empty() {
                        sec = sec.child(
                            div()
                                .py(tokens.spacing.md)
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(if draft.loading {
                                    "正在搜索技能目录…"
                                } else {
                                    "输入关键词搜索 skills.sh，或直接输入 owner/repo 拉取仓库"
                                }),
                        );
                    } else {
                        for (ix, hit) in draft.skill_search_results.iter().enumerate() {
                            let store_disc = self.store.clone();
                            let repo = hit.repository.clone();
                            let sid = hit.skill_id.clone();
                            sec = sec.child(
                                h_flex()
                                    .id(SharedString::from(format!("cap-catalog-skill-hit-{ix}")))
                                    .w_full()
                                    .py(tokens.spacing.sm)
                                    .border_b_1()
                                    .border_color(c.line)
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .gap(tokens.spacing.xxs)
                                            .child(
                                                div()
                                                    .text_color(c.ink)
                                                    .zp_text(tokens.typography.name, &fonts)
                                                    .child(hit.name.clone()),
                                            )
                                            .child(
                                                OverflowTooltipText::new(
                                                    SharedString::from(format!(
                                                        "cap-catalog-skill-repo-{ix}"
                                                    )),
                                                    hit.repository.clone(),
                                                )
                                                .role(tokens.typography.mono)
                                                .color(c.ink_3)
                                                .w_full(),
                                            ),
                                    )
                                    .child(
                                        ZpButton::new(SharedString::from(format!(
                                            "cap-catalog-skill-review-btn-{ix}"
                                        )))
                                        .small()
                                        .label("审阅")
                                        .on_click(
                                            move |_, _, cx| {
                                                cx.stop_propagation();
                                                store_disc.update(cx, |s, cx| {
                                                    s.discover_github_skills(
                                                        &repo,
                                                        Some(sid.clone()),
                                                        cx,
                                                    );
                                                });
                                            },
                                        ),
                                    ),
                            );
                        }
                    }
                    (sec.into_any_element(), None)
                }
            }
            IntakeTab::LocalSkill => {
                if let Some(ref review) = draft.skill_review {
                    let store_back = self.store.clone();
                    let store_confirm = self.store.clone();
                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-skill-review-footer-back")
                                .ghost()
                                .label("返回")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_back.update(cx, |s, cx| s.clear_intake_skill_review(cx));
                                }),
                        )
                        .child(register_test_target(
                            div().id("cap-intake-confirm-skill-wrap").child(
                                ZpButton::new("cap-intake-confirm-skill")
                                    .primary()
                                    .label("确认导入技能")
                                    .disabled(draft.loading)
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        let _ = store_confirm
                                            .update(cx, |s, cx| s.confirm_skill_review(cx));
                                    }),
                            ),
                        ))
                        .into_any_element();
                    (
                        self.render_skill_review_panel(review, &draft, cx)
                            .into_any_element(),
                        Some(footer),
                    )
                } else {
                    let body = v_flex()
                        .id("cap-catalog-local-skill")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.lg)
                        .gap(tokens.spacing.md)
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child("从本地目录导入技能"),
                        )
                        .child(
                            div().w_full().child(ZpInput::new(
                                "cap-catalog-local-path",
                                &self.catalog_query_input,
                            )),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("支持 ~/... 或绝对目录路径；将完整展示 SKILL.md 与静态审计结果后再确认导入"),
                        )
                        .into_any_element();
                    let footer = h_flex()
                        .w_full()
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            ZpButton::new("cap-catalog-local-cancel")
                                .ghost()
                                .label("取消")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.close_drawer_direct(window, cx);
                                })),
                        )
                        .child(register_test_target(
                            div().id("cap-catalog-local-inspect-wrap").child(
                                ZpButton::new("cap-catalog-local-inspect-btn")
                                    .primary()
                                    .label("读取 SKILL.md")
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        cx.stop_propagation();
                                        this.submit_catalog_query(window, cx);
                                    })),
                            ),
                        ))
                        .into_any_element();
                    (body, Some(footer))
                }
            }
        };

        let mut drawer = DetailDrawer::new("cap-intake-drawer", "智能接入与目录")
            .icon_path("icons/globe.svg")
            .subtitle("JSON / MCP URL / GitHub / 本地 SKILL.md")
            .content_key(SharedString::from(format!("intake:{tab_id}")))
            .instant_swap(self.keyboard_nav_active)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .sub_header(tabs_bar);

        if let Some(err) = combined_error {
            drawer = drawer.child(
                div()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.sm)
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(err),
            );
        } else if let Some(ref msg) = draft.status_message {
            drawer = drawer.child(
                div()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.sm)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(msg.clone()),
            );
        }

        drawer = drawer.child(body_el);
        if let Some(footer) = footer_el {
            drawer = drawer.footer(footer);
        }
        drawer
    }
}

impl Render for CapabilitiesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let rem_size = window.rem_size();

        // 双入口上下文总线：处理 `⌘K` 粘贴直通与工作台「+ 添加能力」自动聚焦 44px 智能输入条
        if self.store.read(cx).model().active_tab == NavTab::Capabilities {
            let queued_payload = if self.store.read(cx).model().queued_paste_payload().is_some() {
                self.store.update(cx, |s, cx| {
                    let _ = s.take_focus_intake_for(NavTab::Capabilities, cx);
                    s.take_queued_paste_payload(cx)
                })
            } else {
                None
            };
            if let Some(payload) = queued_payload {
                self.intake_input.update(cx, |inp, cx| {
                    inp.set_value(payload, window, cx);
                });
                self.submit_intake(window, cx);
            } else if self.store.update(cx, |s, cx| {
                s.take_focus_intake_for(NavTab::Capabilities, cx)
            }) {
                let input_focus = self.intake_input.read(cx).focus_handle(cx);
                window.focus(&input_focus, cx);
            }
        }

        // 同步各可写抽屉输入控件（仅在切换对象或打开抽屉瞬间初始化，不覆盖用户输入）
        self.sync_drawer_inputs(window, cx);

        // 仅在 1.4s 事件褪色窗口内由渲染帧平滑驱动，静止零后台计时器
        self.prune_finished_lit(cx);
        if self.has_any_active_lit(cx) && !cx.reduce_motion() {
            window.request_animation_frame();
        }

        let query = self.search_input.read(cx).value();
        let (total_rows, filtered_rows, include_rules, active_snapshot, highlight_id) = {
            let model = self.store.read(cx).model();
            let total = model.matrix_rows().len();
            let filtered = filter_capability_rows(model, self.filter, query.as_ref());
            let rules_match = self.filter.matches_global_rules(query.as_ref(), model);
            let snap = current_drawer_snapshot(model);
            let hl = model.newly_added_highlight_id().map(ToString::to_string);
            (total, filtered, rules_match, snap, hl)
        };

        let mut groups = grouped_capability_rows(&filtered_rows);
        {
            let model = self.store.read(cx).model().clone();
            self.apply_frozen_sort_order(&model, query.as_ref(), &mut groups);
        }
        let mut visible_ids_vec: Vec<String> = groups
            .iter()
            .flat_map(|(_, rows)| rows.iter().map(|r| r.assignment.id.clone()))
            .collect();
        if include_rules {
            visible_ids_vec.push(GLOBAL_RULES_CAPABILITY_ID.to_string());
        }
        let visible_ids = Rc::new(visible_ids_vec);

        let drawer_open_now = active_snapshot.is_some();
        let max_visible_chips =
            responsive_agent_strip_cap(f32::from(window.viewport_size().width), drawer_open_now);

        let list_body = if groups.is_empty() && !include_rules {
            if highlight_id.is_none() {
                self.last_scrolled_highlight_id = None;
            }
            self.render_empty_state(total_rows > 0, cx)
                .into_any_element()
        } else {
            let mut flat_items = flatten_capability_items(&groups);
            if include_rules {
                flat_items.push(CapListItem::GroupHeader {
                    group: CapabilityGroup::Rules,
                    count: 1,
                });
                flat_items.push(CapListItem::GlobalRules);
            }
            flat_items.push(CapListItem::BlankTail);

            match highlight_id {
                Some(ref hl) => {
                    if self.last_scrolled_highlight_id.as_deref() != Some(hl.as_str()) {
                        if let Some(ix) = flat_items.iter().position(|item| {
                            matches!(item, CapListItem::Row(row) if row.assignment.id == *hl)
                        }) {
                            self.list_scroll_handle
                                .scroll_to_item(ix, ScrollStrategy::Top);
                        }
                        self.last_scrolled_highlight_id = Some(hl.clone());
                    }
                }
                None => {
                    self.last_scrolled_highlight_id = None;
                }
            }

            let header_h = px_to_rems(GROUP_HEADER_HEIGHT_PX).to_pixels(rem_size);
            let row_h = tokens.height.list_row.to_pixels(rem_size);
            let tail_h = px_to_rems(LIST_BLANK_TAIL_HEIGHT_PX).to_pixels(rem_size);

            let mut total_list_height = px(0.0);
            let item_sizes: Vec<Size<Pixels>> = flat_items
                .iter()
                .map(|item| {
                    let h = match item {
                        CapListItem::GroupHeader { .. } => header_h,
                        CapListItem::Row(_) | CapListItem::GlobalRules => row_h,
                        CapListItem::BlankTail => tail_h,
                    };
                    total_list_height += h;
                    size(px(0.0), h)
                })
                .collect();

            let items_rc = Rc::new(flat_items);
            let visible_ids_rc = visible_ids.clone();
            let item_sizes_rc = Rc::new(item_sizes);

            v_flex()
                .id("capabilities-list-host")
                .flex_1()
                .min_h_0()
                .w_full()
                .child(
                    div()
                        .relative()
                        .w_full()
                        .h(total_list_height)
                        .flex_shrink(1.0)
                        .min_h_0()
                        .child(
                            v_virtual_list(
                                cx.entity(),
                                "capabilities-list",
                                item_sizes_rc,
                                move |this, range, _window, cx| {
                                    range
                                        .filter_map(|ix| items_rc.get(ix))
                                        .map(|item| match item {
                                            CapListItem::GroupHeader { group, count } => this
                                                .render_group_header(*group, *count, cx)
                                                .into_any_element(),
                                            CapListItem::Row(row) => this.render_list_row(
                                                row,
                                                &visible_ids_rc,
                                                max_visible_chips,
                                                cx,
                                            ),
                                            CapListItem::GlobalRules => {
                                                this.render_global_rules_row(max_visible_chips, cx)
                                            }
                                            CapListItem::BlankTail => register_test_target(
                                                div()
                                                    .id("capabilities-list-tail-blank")
                                                    .w_full()
                                                    .h(px_to_rems(LIST_BLANK_TAIL_HEIGHT_PX))
                                                    .on_click(cx.listener(
                                                        |this, _, window, cx| {
                                                            this.close_drawer_direct(window, cx);
                                                        },
                                                    )),
                                            ),
                                        })
                                        .collect::<Vec<_>>()
                                },
                            )
                            .track_scroll(&self.list_scroll_handle)
                            .size_full(),
                        )
                        .child(div().absolute().inset_0().child(
                            Scrollbar::vertical(&self.list_scroll_handle).viewport_from_layout(),
                        )),
                )
                // 列表下方兄弟空白区：点击关闭抽屉（绝不作为行的祖先，彻底杜绝冒泡吞并）
                .child(register_test_target(
                    div()
                        .id("capabilities-list-blank-area")
                        .flex_1()
                        .min_h(px(0.0))
                        .w_full()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.close_drawer_direct(window, cx);
                        })),
                ))
                .into_any_element()
        };

        // 由 gpui_kit::base::Presence 驱动抽屉进出场生命周期，彻底移除手动 background_executor timer
        let drawer_present = active_snapshot.is_some();
        if drawer_present {
            self.last_drawer_snapshot = active_snapshot.clone();
        }
        let drawer_dur = if drawer_present {
            tokens.motion.drawer_enter
        } else {
            tokens.motion.drawer_exit
        };
        let drawer_presence = Presence::new("cap-detail-drawer-host", drawer_present)
            .transition(Transition::new(drawer_dur).easing(tokens.motion.gpui_ease_drawer()))
            .sample(window, cx);

        let drawer_overlay = if drawer_present {
            match active_snapshot {
                Some(DrawerSnapshot::Batch) => {
                    Some(self.render_batch_drawer(false, cx).into_any_element())
                }
                Some(DrawerSnapshot::Single(row)) => Some(
                    self.render_single_drawer(&row, false, rem_size, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::GlobalRules) => Some(
                    self.render_global_rules_drawer(false, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::SearchConfig) => Some(
                    self.render_search_config_drawer(false, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::Intake) => {
                    Some(self.render_intake_drawer(false, cx).into_any_element())
                }
                None => None,
            }
        } else if drawer_presence.should_render() {
            match self.last_drawer_snapshot.clone() {
                Some(DrawerSnapshot::Batch) => {
                    Some(self.render_batch_drawer(true, cx).into_any_element())
                }
                Some(DrawerSnapshot::Single(row)) => Some(
                    self.render_single_drawer(&row, true, rem_size, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::GlobalRules) => {
                    Some(self.render_global_rules_drawer(true, cx).into_any_element())
                }
                Some(DrawerSnapshot::SearchConfig) => Some(
                    self.render_search_config_drawer(true, cx)
                        .into_any_element(),
                ),
                Some(DrawerSnapshot::Intake) => {
                    Some(self.render_intake_drawer(true, cx).into_any_element())
                }
                None => None,
            }
        } else {
            self.last_drawer_snapshot = None;
            None
        };

        let intake_feedback_overlay = self.render_intake_feedback_overlay(cx);

        v_flex()
            .id("zenpie-capabilities-page")
            .relative()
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
            .child(self.render_intake_bar(cx))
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
                    .child(list_body)
                    // 468px 右侧详情/批量抽屉叠在列表右侧，无遮罩，列表保持可点击
                    .when_some(drawer_overlay, |this, drawer| {
                        this.child(register_test_target(
                            div()
                                .id("cap-drawer-host")
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .child(drawer),
                        ))
                    }),
            )
            .when_some(intake_feedback_overlay, |this, pill| this.child(pill))
    }
}

// ============================================================================
// 纯函数辅助（供视图与单元测试共用）
// ============================================================================

/// 判断一行能力是否属于内置联网搜索分组（与天体仪及矩阵判定保持一致）。
pub fn is_search_capability(row: &MatrixRow) -> bool {
    row.capability == Capability::Mcp && SEARCH_TOOLS.iter().any(|(id, _)| *id == row.assignment.id)
}

/// 将矩阵行归类到 `MCP` / `联网搜索` / `Skills` 分组。
pub fn capability_group(row: &MatrixRow) -> CapabilityGroup {
    match row.capability {
        Capability::Skills => CapabilityGroup::Skills,
        Capability::Mcp if is_search_capability(row) => CapabilityGroup::Search,
        Capability::Mcp => CapabilityGroup::Mcp,
    }
}

/// 按 `MCP` / `联网搜索` / `Skills` 分组整理可见行（严格保留组内原始稳定顺序，过滤空组）。
pub fn grouped_capability_rows(rows: &[MatrixRow]) -> Vec<(CapabilityGroup, Vec<MatrixRow>)> {
    let mut out = Vec::new();
    for group in CapabilityGroup::ALL {
        let items: Vec<MatrixRow> = rows
            .iter()
            .filter(|row| capability_group(row) == group)
            .cloned()
            .collect();
        if !items.is_empty() {
            out.push((group, items));
        }
    }
    out
}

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
            if !filter.matches_row(row) {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            let name = capability_display_name(row, model).to_lowercase();
            let id = row.assignment.id.to_lowercase();
            let group_label = capability_group(row).label().to_lowercase();
            let source = capability_drawer_subtitle(row, model).to_lowercase();
            let row_sub = capability_row_subtitle(row, model).to_lowercase();
            name.contains(&query)
                || id.contains(&query)
                || group_label.contains(&query)
                || source.contains(&query)
                || row_sub.contains(&query)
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

/// 生成某项能力在目标 Agent 原生配置中的 `(配置文件路径, 写入键路径)`。
pub fn agent_write_location(agent: &DemoAgent, row: &MatrixRow) -> (String, String) {
    match row.capability {
        Capability::Mcp => {
            let file = agent
                .config_path
                .clone()
                .unwrap_or_else(|| format!("~/.config/{}/settings.json", agent.agent_id));
            let key = match agent.agent_id.as_str() {
                "zed" => format!("context_servers.{}", row.assignment.id),
                "codex" => format!("mcp_servers.{}", row.assignment.id),
                "opencode" => format!("mcp.{}", row.assignment.id),
                _ => format!("mcpServers.{}", row.assignment.id),
            };
            (file, key)
        }
        Capability::Skills => {
            let skills_root = agent
                .private_state
                .skills_dir
                .clone()
                .unwrap_or_else(|| format!("~/.{}/skills", agent.agent_id));
            let file = format!("{skills_root}/{}", row.assignment.id);
            (file, "SKILL.md".to_string())
        }
    }
}

/// 将本机 Skill 完整路径压缩为清晰可区分的相对路径（如 `skills/rust-review`）。
pub fn compact_skill_path(raw: &str) -> String {
    let trimmed = raw.trim();
    let without_manifest = trimmed
        .strip_suffix("/SKILL.md")
        .or_else(|| trimmed.strip_suffix("/skill.md"))
        .unwrap_or(trimmed);
    if let Some(idx) = without_manifest.find("skills/") {
        return without_manifest[idx..].to_string();
    }
    without_manifest.to_string()
}

/// 智能截断 JSON / TOML 键路径：优先完整保留末级键名（如 `….my-unique-server`），
/// 极端超长单段则中部截断并保留可区分的尾部字符，绝不从末尾硬切掉末级键名。
#[must_use]
pub fn smart_truncate_key_path(key_path: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if key_path.chars().count() <= max_chars {
        return key_path.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }

    if let Some((prefix, tail)) = key_path.rsplit_once('.')
        && !tail.is_empty()
    {
        let tail_chars = tail.chars().count();
        // 优先保留尽量多的前缀字符 + `….` + 完整末级键
        if tail_chars + 2 <= max_chars {
            let head_budget = max_chars - tail_chars - 2;
            if head_budget >= 3 {
                let head: String = prefix.chars().take(head_budget).collect();
                return format!("{head}….{tail}");
            }
            return format!("….{tail}");
        }
    }

    // 单段超长或末级键本身超过预算：保留约 2/3 尾部区分后缀
    let chars: Vec<char> = key_path.chars().collect();
    let budget = max_chars - 1;
    let head_len = if budget >= 4 { budget / 3 } else { 0 };
    let tail_len = budget - head_len;
    let mut out = String::with_capacity(key_path.len());
    for &ch in &chars[..head_len] {
        out.push(ch);
    }
    out.push('…');
    for &ch in &chars[chars.len() - tail_len..] {
        out.push(ch);
    }
    out
}

fn flatten_capability_items(groups: &[(CapabilityGroup, Vec<MatrixRow>)]) -> Vec<CapListItem> {
    let cap = groups.iter().map(|(_, rows)| 1 + rows.len()).sum();
    let mut out = Vec::with_capacity(cap);
    for (group, rows) in groups {
        out.push(CapListItem::GroupHeader {
            group: *group,
            count: rows.len(),
        });
        for row in rows {
            out.push(CapListItem::Row(row.clone()));
        }
    }
    out
}

fn responsive_agent_strip_cap(viewport_w: f32, drawer_open: bool) -> usize {
    let eff = if drawer_open {
        (viewport_w - 468.0).max(400.0)
    } else {
        viewport_w
    };
    if eff >= 1320.0 {
        8
    } else if eff >= 1120.0 {
        6
    } else {
        4
    }
}

fn current_drawer_snapshot(model: &DesktopModel) -> Option<DrawerSnapshot> {
    if model.intake_drawer().is_some() {
        return Some(DrawerSnapshot::Intake);
    }
    if model.is_search_drawer_open() {
        return Some(DrawerSnapshot::SearchConfig);
    }
    if !model.capabilities_drawer_open {
        return None;
    }
    if model.capabilities_selected_ids.len() > 1 {
        Some(DrawerSnapshot::Batch)
    } else if model.capabilities_selected_ids.len() == 1 {
        if model.capabilities_selected_ids[0] == GLOBAL_RULES_CAPABILITY_ID {
            Some(DrawerSnapshot::GlobalRules)
        } else {
            model
                .find_matrix_row_by_id(&model.capabilities_selected_ids[0])
                .cloned()
                .map(DrawerSnapshot::Single)
        }
    } else {
        None
    }
}

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

fn load_mode_short_label(mode: LoadMode) -> &'static str {
    match mode {
        LoadMode::Static => "常驻",
        LoadMode::Dynamic => "按需",
        _ => "常驻",
    }
}

fn format_batch_subtitle(selected_ids: &[String]) -> String {
    const MAX_LISTED: usize = 5;
    if selected_ids.len() <= MAX_LISTED {
        selected_ids.join("、")
    } else {
        let head = selected_ids[..MAX_LISTED].join("、");
        format!("{head} 等 {} 项", selected_ids.len())
    }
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

fn find_mcp_server<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a McpServerInfo> {
    model.mcp_servers().iter().find(|s| s.id == id)
}

fn find_skill_meta<'a>(model: &'a DesktopModel, id: &str) -> Option<&'a DemoSkillMeta> {
    model.skills().iter().find(|s| s.id == id)
}

fn latest_mcp_trace_latency_ms(model: &DesktopModel, tool_id: &str) -> Option<u64> {
    model
        .trace_rows()
        .iter()
        .filter(|tr| tr.kind == "mcp" && tr.total_ms > 0)
        .filter(|tr| {
            tr.target == tool_id
                || tr.target.starts_with(&format!("{tool_id}/"))
                || tr.hops.iter().any(|h| {
                    h.target == "mcp"
                        && h.model
                            .as_deref()
                            .is_some_and(|m| m == tool_id || m.starts_with(&format!("{tool_id}/")))
                })
        })
        .max_by_key(|tr| tr.started_at_ms)
        .map(|tr| tr.total_ms)
}

/// 将内置搜索引擎密钥池翻译为用户可读标签（避免暴露 `mcp-hub/<pool>` 内部 ID）。
pub(crate) fn search_pool_display_label(display_name: &str) -> String {
    format!("{display_name} 密钥池")
}

/// 列表行副标题：展示真实命令 / URL / 紧凑相对技能路径（不再重复无意义的 `MCP` / `Skill` 标签）。
pub fn capability_row_subtitle(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if is_search_capability(row) {
                if row.assignment.id == "web_search" {
                    let sources: Vec<&str> = model
                        .mcp_search()
                        .sources
                        .iter()
                        .filter(|s| s.enabled)
                        .map(|s| s.id.as_str())
                        .collect();
                    if !sources.is_empty() {
                        return format!("web_search · {}", sources.join(", "));
                    }
                }
                row.assignment.id.clone()
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("peer:{peer}")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                strip_url_scheme(&server.url)
            } else {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            }
        }
        Capability::Skills => {
            let full = find_skill_meta(model, &row.assignment.id)
                .map(|s| s.source_path.as_str())
                .unwrap_or("");
            if full.is_empty() {
                format!("skills/{}", row.assignment.id)
            } else {
                compact_skill_path(full)
            }
        }
    }
}

fn capability_drawer_subtitle(row: &MatrixRow, model: &DesktopModel) -> String {
    match row.capability {
        Capability::Mcp => {
            if is_search_capability(row) {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            } else if let Some(peer) = row.assignment.id.strip_prefix(PEER_PREFIX) {
                format!("peer:{peer}")
            } else if let Some(server) = find_mcp_server(model, &row.assignment.id) {
                server.url.clone()
            } else {
                format!("{}/{}", row.plugin_id, row.assignment.id)
            }
        }
        Capability::Skills => find_skill_meta(model, &row.assignment.id)
            .map(|s| s.source_path.clone())
            .unwrap_or_else(|| format!("~/.zenpie/skills/{}/SKILL.md", row.assignment.id)),
    }
}

fn strip_url_scheme(url: &str) -> String {
    let trimmed = url.trim().trim_end_matches('/');
    trimmed
        .strip_prefix("https://")
        .or_else(|| trimmed.strip_prefix("http://"))
        .unwrap_or(trimmed)
        .to_string()
}

// ============================================================================
// 单元测试与 GPUI 无头交互集成测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::test::{ClickOptions, TestWindowExt as _};
    use gpui_kit::{Bounds, Modifiers, Pixels, WindowBounds, WindowOptions, point, size};

    use super::*;
    use crate::demo::{DemoDataset, DemoMode};
    use crate::theme::{apply_theme, register_fonts};
    use crate::tokens::{ThemeMode, size as win_size};
    use crate::ui::components::AgentChipState;
    use crate::ui::state::{AssignmentToggleOutcome, DangerClickOutcome};

    #[test]
    fn filter_groups_and_subtitles_preserve_order_and_distinguish_paths() {
        let model = DesktopModel::from_demo(DemoMode::Normal, NavTab::Capabilities);
        let (assigned, total) = capability_assigned_counts(&model);
        assert!(total >= 8);
        assert!(assigned > 0 && assigned < total);

        let all = filter_capability_rows(&model, CapabilityFilter::All, "");
        assert_eq!(all.len(), total);

        let mcp = filter_capability_rows(&model, CapabilityFilter::Mcp, "");
        let search = filter_capability_rows(&model, CapabilityFilter::Search, "");
        let skills = filter_capability_rows(&model, CapabilityFilter::Skills, "");
        assert!(!mcp.is_empty());
        assert!(!search.is_empty());
        assert!(!skills.is_empty());
        assert_eq!(mcp.len() + search.len() + skills.len(), total);
        assert!(
            mcp.iter()
                .all(|r| capability_group(r) == CapabilityGroup::Mcp)
        );
        assert!(
            search
                .iter()
                .all(|r| capability_group(r) == CapabilityGroup::Search)
        );
        assert!(
            skills
                .iter()
                .all(|r| capability_group(r) == CapabilityGroup::Skills)
        );

        // 分组顺序固定为 MCP -> 联网搜索 -> Skills
        let groups = grouped_capability_rows(&all);
        let group_kinds: Vec<CapabilityGroup> = groups.iter().map(|(g, _)| *g).collect();
        assert_eq!(
            group_kinds,
            vec![
                CapabilityGroup::Mcp,
                CapabilityGroup::Search,
                CapabilityGroup::Skills
            ]
        );

        // 技能路径压缩后保留唯一目录名，避免截断成相同前缀
        assert_eq!(
            compact_skill_path("~/.zenpie/data/skills/rust-review/SKILL.md"),
            "skills/rust-review"
        );
        let skill_sub = capability_row_subtitle(&skills[0], &model);
        assert!(skill_sub.starts_with("skills/"), "实际副标题: {skill_sub}");

        // 写入位置准确映射不同 Agent 的配置键
        let claude = model.find_agent("claude").expect("claude agent");
        let zed = model.find_agent("zed").expect("zed agent");
        let codex = model.find_agent("codex").expect("codex agent");
        let ctx_row = model.find_matrix_row_by_id("context7").expect("context7");
        assert_eq!(
            agent_write_location(claude, ctx_row).1,
            "mcpServers.context7"
        );
        assert_eq!(
            agent_write_location(zed, ctx_row).1,
            "context_servers.context7"
        );
        assert_eq!(
            agent_write_location(codex, ctx_row).1,
            "mcp_servers.context7"
        );

        let filtered = filter_capability_rows(&model, CapabilityFilter::All, "context7");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].assignment.id, "context7");

        let miss = filter_capability_rows(&model, CapabilityFilter::All, "__no_such_tool__");
        assert!(miss.is_empty());

        // 批量副标题使用顿号分隔（绝不出现 `·` 中点拼接）
        let sub_short = format_batch_subtitle(&["context7".into(), "github".into()]);
        assert_eq!(sub_short, "context7、github");
        assert!(!sub_short.contains('·'));
        let sub_long = format_batch_subtitle(&[
            "a".into(),
            "b".into(),
            "c".into(),
            "d".into(),
            "e".into(),
            "f".into(),
        ]);
        assert_eq!(sub_long, "a、b、c、d、e 等 6 项");
        assert!(!sub_long.contains('·'));

        // 键路径智能截断：保留完整末级键名，绝不截掉尾部标识
        assert_eq!(
            smart_truncate_key_path("mcpServers.context7", 36),
            "mcpServers.context7"
        );
        let long_key = "context_servers.acme-enterprise-observability-server-042";
        let truncated_key = smart_truncate_key_path(long_key, 36);
        assert!(truncated_key.chars().count() <= 36);
        assert!(
            truncated_key.ends_with("-042"),
            "截断后应保留尾部区分标识，实际: {truncated_key}"
        );
        let dotted_key = "very_long_section_namespace.my-target-mcp";
        let truncated_dotted = smart_truncate_key_path(dotted_key, 24);
        assert!(truncated_dotted.chars().count() <= 24);
        assert!(
            truncated_dotted.ends_with(".my-target-mcp"),
            "点分键路径应保留完整末级键名，实际: {truncated_dotted}"
        );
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
            let first_id = worst_view.read(cx).visible_ids(cx)[0].clone();
            worst_store.update(cx, |s, cx| s.click_capability_row(&first_id, cx));
            window.draw(cx).clear(cx);
            assert!(worst_store.read(cx).model().capabilities_drawer_open);
        });
    }

    #[gpui_kit::test]
    fn capabilities_inline_intake_load_mode_and_fade_intensity_work(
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
            // 1. 行内 JSON 导入校验：无效 JSON 给出错误反馈，合法 mcpServers JSON 识别并清空输入框
            let intake = view.read(cx).intake_input().clone();
            intake.update(cx, |state, cx| {
                state.set_value("{invalid", window, cx);
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            assert_eq!(
                view.read(cx).intake_feedback().map(|(_, t)| t),
                Some(StatusTone::Err)
            );
            window.draw(cx).clear(cx);

            intake.update(cx, |state, cx| {
                state.set_value(
                    r#"{"mcpServers":{"notion":{"url":"https://mcp.notion.com/mcp"}}}"#,
                    window,
                    cx,
                );
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            assert_eq!(
                view.read(cx).intake_feedback().map(|(_, t)| t),
                Some(StatusTone::Live)
            );
            assert!(view.read(cx).intake_input().read(cx).value().is_empty());

            // 2. 加载方式（常驻 / 按需）交互切换
            let ctx_row = store
                .read(cx)
                .model()
                .find_matrix_row_by_id("context7")
                .expect("context7")
                .clone();
            assert_eq!(
                view.read(cx).effective_load_mode(&ctx_row),
                LoadMode::Static
            );
            view.update(cx, |v, cx| {
                v.set_load_mode("context7", LoadMode::Dynamic, cx)
            });
            let ctx_row_after = store
                .read(cx)
                .model()
                .find_matrix_row_by_id("context7")
                .expect("context7")
                .clone();
            assert_eq!(
                view.read(cx).effective_load_mode(&ctx_row_after),
                LoadMode::Dynamic
            );

            // 3. 测试连通点亮 1.4s 褪色强度读数
            store.update(cx, |s, cx| s.click_capability_row("context7", cx));
            view.update(cx, |v, cx| v.trigger_mcp_test("context7", cx));
            let initial_intensity = {
                let model = store.read(cx).model();
                view.read(cx).event_lit_intensity_for(model, "mcp:context7")
            };
            assert!(
                initial_intensity > 0.8,
                "刚测试连通时亮起强度应接近 1.0，实际 {initial_intensity}"
            );
            window.draw(cx).clear(cx);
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

            // 点击预览变更跨页跳转至工作台并打开对应 Agent 的 Sync Diff 模态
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

    #[gpui_kit::test]
    async fn capabilities_real_click_opens_drawer_supports_multiselect_and_blank_area_closes(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(960.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open capabilities real-click test window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            assert!(!store.read(cx).model().capabilities_drawer_open);
            assert!(window.try_find("cap-drawer-host").is_none());
            // 静止态零活跃褪色事件，不会请求持续动画帧或后台计时器
            assert!(!view.read(cx).has_any_active_lit(cx));

            // 1. 真实鼠标点击渲染出的 cap-row-mcp-context7：必须打开 468px 详情抽屉，严禁冒泡到空白区自杀关闭
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            {
                let model = store.read(cx).model();
                assert!(
                    model.capabilities_drawer_open,
                    "真实点击能力行后抽屉必须保持打开（不得被父容器冒泡关闭）"
                );
                assert_eq!(model.capabilities_selected_ids, vec!["context7"]);
            }
            assert!(
                window.try_find("cap-drawer-host").is_some(),
                "468px 抽屉宿主元素应在点击后渲染"
            );

            // 2. 抽屉打开状态下真实点击另一行：原地切换且抽屉继续保持打开
            window.click_at("cap-row-mcp-github", point(px(80.0), px(28.0)), cx);
            {
                let model = store.read(cx).model();
                assert!(model.capabilities_drawer_open);
                assert_eq!(model.capabilities_selected_ids, vec!["github"]);
            }

            // 3. Shift + 真实点击第三行：进入多选批量抽屉，抽屉仍保持打开
            window.click_with_options(
                "cap-row-mcp-postgres-ro",
                ClickOptions::new()
                    .with_offset(point(px(80.0), px(28.0)))
                    .with_modifiers(Modifiers::shift()),
                cx,
            );
            {
                let model = store.read(cx).model();
                assert!(
                    model.capabilities_drawer_open,
                    "Shift 多选真实点击后批量抽屉必须保持打开"
                );
                assert!(model.is_capabilities_batch_mode());
                assert!(model.capabilities_selected_ids.len() >= 2);
            }

            // 4. 真实点击列表下方兄弟空白区：干净关闭抽屉并将焦点归还视图
            window.click_at(
                "capabilities-list-blank-area",
                point(px(80.0), px(20.0)),
                cx,
            );
            assert!(
                !store.read(cx).model().capabilities_drawer_open,
                "点击列表空白区后抽屉应关闭"
            );
            assert!(view.read(cx).focus_handle(cx).is_focused(window));

            // 5. 再次单击打开，再单击同一行可原地切换关闭
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            assert!(store.read(cx).model().capabilities_drawer_open);
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            assert!(!store.read(cx).model().capabilities_drawer_open);

            // 6. 分组头严格对齐 4px 网格 32px，且行内导入反馈悬浮药丸绝不挤动输入框宽度（Fixed Position P10）
            let mcp_group_bounds = window.find("cap-group-mcp").bounds();
            assert_eq!(
                mcp_group_bounds.size.height,
                px(GROUP_HEADER_HEIGHT_PX),
                "分组头高度应对齐 4px 网格 32px"
            );
            let input_width_before = window
                .find("capabilities-intake-input-wrap")
                .bounds()
                .size
                .width;
            window.click("capabilities-intake-submit-wrap", cx);
            assert!(view.read(cx).intake_feedback().is_some());
            assert!(window.try_find("capabilities-intake-feedback").is_some());
            let input_width_after = window
                .find("capabilities-intake-input-wrap")
                .bounds()
                .size
                .width;
            assert_eq!(
                input_width_before, input_width_after,
                "展示导入反馈悬浮药丸前后输入框宽度不得变化"
            );
            window.click("capabilities-intake-feedback", cx);
            assert!(view.read(cx).intake_feedback().is_none());
            assert!(window.try_find("capabilities-intake-feedback").is_none());

            // 7. Cmd/Ctrl + 真实点击多选增减，批量抽屉保持打开
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            assert!(store.read(cx).model().capabilities_drawer_open);
            window.click_with_options(
                "cap-row-mcp-linear-docs",
                ClickOptions::new()
                    .with_offset(point(px(80.0), px(28.0)))
                    .with_modifiers(Modifiers::secondary_key(cx)),
                cx,
            );
            {
                let model = store.read(cx).model();
                assert!(model.capabilities_drawer_open);
                assert!(model.is_capabilities_batch_mode());
                assert_eq!(model.capabilities_selected_ids.len(), 2);
            }
            window.click_at(
                "capabilities-list-blank-area",
                point(px(80.0), px(20.0)),
                cx,
            );
            assert!(!store.read(cx).model().capabilities_drawer_open);
        })
        .expect("run capabilities real-click integration test");

        // 8. WorstCase（210+ 项）虚拟化验证：仅挂载可见视口行，尾部离屏行不渲染，且首行真实点击打开抽屉
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
        let worst_store_clone = worst_store.clone();
        let (worst_handle, worst_view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1200.0), px(720.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| {
                        cx.new(|cx| CapabilitiesView::new(worst_store_clone, window, cx))
                    },
                )
            })
            .await
            .expect("open worst-case virtualized capabilities window");

        cx.update_window(worst_handle, |_, window, cx| {
            window.render_frame(cx);
            let rows = worst_view.read(cx).visible_rows(cx);
            assert!(rows.len() > 100, "WorstCase 应包含 100+ 项能力以验证虚拟化");
            let first = &rows[0];
            let last = rows.last().expect("non-empty worst-case rows");
            let first_id = format!(
                "cap-row-{}-{}",
                first.capability.slot(),
                first.assignment.id
            );
            let last_id = format!("cap-row-{}-{}", last.capability.slot(), last.assignment.id);
            assert!(
                window
                    .try_find(SharedString::from(first_id.clone()))
                    .is_some(),
                "可见首行应挂载在虚拟列表中"
            );
            assert!(
                window.try_find(SharedString::from(last_id)).is_none(),
                "离屏尾行不应被虚拟列表提前渲染"
            );

            window.click_at(SharedString::from(first_id), point(px(80.0), px(28.0)), cx);
            assert!(
                worst_store.read(cx).model().capabilities_drawer_open,
                "虚拟化列表真实点击首行后抽屉应打开"
            );
        })
        .expect("run worst-case virtualization real-click test");
    }

    #[gpui_kit::test]
    fn capabilities_smart_intake_all_four_formats_and_official_catalog_flow(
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
            // (a) mcpServers JSON -> 预览 2 个服务并批量确认导入
            let intake = view.read(cx).intake_input().clone();
            intake.update(cx, |inp, cx| {
                inp.set_value(
                    r#"{"mcpServers":{"stripe":{"url":"https://mcp.stripe.example.com/mcp"},"figma":{"url":"https://mcp.figma.example.com/mcp"}}}"#,
                    window,
                    cx,
                );
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            window.draw(cx).clear(cx);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("intake drawer should open");
                assert_eq!(draft.parsed_mcp_batch.len(), 2);
            }
            let imported = store
                .update(cx, |s, cx| s.confirm_intake_mcp_batch(cx))
                .expect("confirm batch");
            assert_eq!(imported, 2);
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("stripe")
                    .is_some()
            );
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("figma")
                    .is_some()
            );
            assert!(store.read(cx).model().intake_drawer().is_none());

            // (b) Streamable HTTP MCP URL -> 手动预览 & 添加
            intake.update(cx, |inp, cx| {
                inp.set_value("https://mcp.vercel.example.com/mcp", window, cx);
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            window.draw(cx).clear(cx);
            view.update(cx, |v, cx| v.confirm_manual_mcp_intake(window, cx))
                .expect("confirm manual mcp");
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("vercel")
                    .is_some()
            );

            // (c) GitHub Skill 仓库 -> 展示完整 SKILL.md 审阅、拒绝空 Agent 勾选、勾选 claude 后确认导入
            intake.update(cx, |inp, cx| {
                inp.set_value("ZenAppDev/zenpie-skills", window, cx);
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            window.draw(cx).clear(cx);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("skill review drawer");
                let review = draft.skill_review.as_ref().expect("demo review ready");
                assert!(review.file("SKILL.md").is_some_and(|s| s.contains("Security Audit")));
            }
            // 未勾选任何 Agent 时确认必须被拒绝
            assert!(
                store
                    .update(cx, |s, cx| s.confirm_skill_review(cx))
                    .is_err()
            );
            // 仅勾选不支持 Skills 的 Zed 仍应被拒绝
            store.update(cx, |s, cx| s.toggle_intake_agent("zed", cx));
            assert!(
                store
                    .update(cx, |s, cx| s.confirm_skill_review(cx))
                    .is_err()
            );
            // 勾选支持 Skills 的 Claude Code 后成功导入
            store.update(cx, |s, cx| s.toggle_intake_agent("claude", cx));
            let installed_skill = store
                .update(cx, |s, cx| s.confirm_skill_review(cx))
                .expect("confirm github skill");
            assert_eq!(installed_skill, "security-audit");
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("security-audit")
                    .is_some()
            );

            // (d) 本地真实技能目录 -> 读取真实 SKILL.md 并确认导入
            let tmp = tempfile::tempdir().expect("temp skill dir");
            std::fs::write(
                tmp.path().join("SKILL.md"),
                "---\nname: local-review-check\ndescription: Verify local skill intake.\n---\n# Local Review\n",
            )
            .expect("write SKILL.md");
            intake.update(cx, |inp, cx| {
                inp.set_value(tmp.path().display().to_string(), window, cx);
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            window.draw(cx).clear(cx);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("local skill review drawer");
                let review = draft.skill_review.as_ref().expect("local review");
                assert_eq!(review.name(), "local-review-check");
            }
            store.update(cx, |s, cx| s.toggle_intake_agent("opencode", cx));
            let local_id = store
                .update(cx, |s, cx| s.confirm_skill_review(cx))
                .expect("confirm local skill");
            assert_eq!(local_id, "local-review-check");
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("local-review-check")
                    .is_some()
            );

            // (e) 官方目录浏览器：McpSearch -> McpPreview -> McpConfirm，以及 SkillsSearch
            view.update(cx, |v, cx| {
                v.open_catalog_drawer(IntakeTab::McpRegistry, cx);
            });
            window.draw(cx).clear(cx);
            store.update(cx, |s, cx| s.search_mcp_registry("sentry", false, cx));
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("catalog open");
                assert_eq!(draft.mcp_search_results.len(), 1);
                assert_eq!(draft.mcp_search_results[0].name, "io.sentry/sentry-mcp");
            }
            store.update(cx, |s, cx| {
                s.preview_mcp_listing("io.sentry/sentry-mcp", "0.9.3", cx);
            });
            window.draw(cx).clear(cx);
            view.update(cx, |v, cx| v.confirm_registry_mcp_preview(cx))
                .expect("confirm official registry mcp");
            assert!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("sentry")
                    .is_some()
            );

            view.update(cx, |v, cx| v.open_catalog_drawer(IntakeTab::SkillHub, cx));
            store.update(cx, |s, cx| s.search_skills_hub("gpui", false, cx));
            window.draw(cx).clear(cx);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("skill hub open");
                assert_eq!(draft.skill_search_results.len(), 1);
                assert_eq!(draft.skill_search_results[0].skill_id, "gpui-polish");
            }
        });
    }

    #[gpui_kit::test]
    fn capabilities_five_engine_websearch_drawer_reorder_validate_and_save(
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
            // 打开 5 引擎联网搜索配置抽屉
            view.update(cx, |v, cx| v.open_search_drawer(cx));
            window.draw(cx).clear(cx);
            assert!(store.read(cx).model().is_search_drawer_open());
            assert_eq!(view.read(cx).search_drafts().len(), 5);
            assert_eq!(view.read(cx).search_drafts()[0].source.kind, "anysearch");
            assert_eq!(view.read(cx).search_drafts()[1].source.kind, "tavily");

            // 调整优先级：将 Tavily 移到首位
            view.update(cx, |v, cx| v.move_search_engine(1, -1, cx));
            assert_eq!(view.read(cx).search_drafts()[0].source.kind, "tavily");

            // 启用 SearXNG 但清空 URL -> 保存必须拦截报错
            let searx_idx = view
                .read(cx)
                .search_drafts()
                .iter()
                .position(|d| d.source.kind == "searxng")
                .expect("searxng");
            view.update(cx, |v, cx| v.toggle_search_engine(searx_idx, cx));
            let searx_url = view
                .read(cx)
                .search_url_input("searxng")
                .expect("searxng url input")
                .clone();
            searx_url.update(cx, |inp, cx| inp.set_value("", window, cx));
            window.draw(cx).clear(cx);
            assert!(
                view.update(cx, |v, cx| v.save_search_drawer_config(window, cx))
                    .is_err()
            );

            // 填写合法 SearXNG URL 与 Tavily 内联 API Key -> 保存成功并写入 KeyPool
            searx_url.update(cx, |inp, cx| {
                inp.set_value("https://searx.corp.example.com", window, cx);
            });
            let tavily_key = view
                .read(cx)
                .search_key_input("tavily")
                .expect("tavily key input")
                .clone();
            tavily_key.update(cx, |inp, cx| {
                inp.set_value("tvly-demo-secret-9999", window, cx);
            });
            view.update(cx, |v, cx| v.save_search_drawer_config(window, cx))
                .expect("save search config");
            window.draw(cx).clear(cx);

            let model = store.read(cx).model();
            assert_eq!(model.mcp_search().sources[0].id, "tavily");
            assert_eq!(model.mcp_hub_pool_key_count("tavily"), 1);
            assert!(model.mcp_search().sources.iter().any(|s| s.id == "searxng"
                && s.enabled
                && s.base_url.as_deref() == Some("https://searx.corp.example.com")));
            // 保存后敏感 API Key 输入框自动清空
            assert!(tavily_key.read(cx).value().is_empty());
        });
    }

    #[gpui_kit::test]
    async fn capabilities_mcp_writable_loop_hub_toggles_and_monochrome_remote_node(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
        let store_clone = store.clone();
        let (handle, view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(1400.0), px(960.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open capabilities writable loop window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 1. 远程节点行（peer:hk-gpu）必须渲染单色节点标记（无彩色来源徽标）
            assert!(
                window.try_find("cap-peer-marker-hk-gpu").is_some(),
                "远程节点工具应展示单色服务器图标与节点名"
            );

            // 2. 点击内置 MCP Hub 与 Skills Hub 总控开关（SetMcpEnabled / SetSkillsEnabled）
            assert!(store.read(cx).model().is_mcp_enabled());
            window.click("cap-toggle-mcp-hub", cx);
            assert!(!store.read(cx).model().is_mcp_enabled());
            window.click("cap-toggle-mcp-hub", cx);
            assert!(store.read(cx).model().is_mcp_enabled());

            assert!(store.read(cx).model().is_skills_enabled());
            window.click("cap-toggle-skills-hub", cx);
            assert!(!store.read(cx).model().is_skills_enabled());
            window.click("cap-toggle-skills-hub", cx);
            assert!(store.read(cx).model().is_skills_enabled());

            // 3. 点击 Web Search 行直接打开联网搜索 5 引擎配置抽屉
            window.click_at("cap-row-mcp-web_search", point(px(80.0), px(28.0)), cx);
            assert!(
                store.read(cx).model().is_search_drawer_open(),
                "点击 Web Search 行应直接打开联网搜索配置抽屉"
            );
            window.click_at(
                "capabilities-list-blank-area",
                point(px(80.0), px(20.0)),
                cx,
            );
            assert!(!store.read(cx).model().is_search_drawer_open());

            // 4. 打开 context7 单选抽屉：编辑名称、URL 与 Header: Value 鉴权头 -> 保存更新
            window.click_at("cap-row-mcp-context7", point(px(80.0), px(28.0)), cx);
            window.render_frame(cx);

            let label_inp = view.read(cx).mcp_edit_label_input().clone();
            let url_inp = view.read(cx).mcp_edit_url_input().clone();
            let headers_inp = view.read(cx).mcp_edit_headers_input().clone();
            label_inp.update(cx, |i, cx| i.set_value("Context7 Docs", window, cx));
            url_inp.update(cx, |i, cx| {
                i.set_value("https://mcp.context7.example.com/v2/mcp", window, cx);
            });
            headers_inp.update(cx, |ta, cx| {
                ta.set_value("Authorization: Bearer ctx7-new-token-9876", window, cx);
            });
            view.update(cx, |v, cx| v.save_mcp_server_edit("context7", window, cx))
                .expect("save mcp edit");
            window.render_frame(cx);

            {
                let model = store.read(cx).model();
                let updated = find_mcp_server(model, "context7").expect("context7");
                assert_eq!(updated.label, "Context7 Docs");
                assert_eq!(updated.url, "https://mcp.context7.example.com/v2/mcp");
                assert_eq!(updated.auth_headers.len(), 1);
                assert!(updated.auth_headers[0].bearer);
                assert!(headers_inp.read(cx).value().is_empty());
            }

            // 5. 测活展示延迟与工具数，并验证不可达报错展示路径
            view.update(cx, |v, cx| v.trigger_mcp_test("context7", cx));
            window.render_frame(cx);
            {
                let res = store
                    .read(cx)
                    .model()
                    .mcp_test_result("context7")
                    .expect("test result");
                assert!(res.ok);
                assert!(res.tool_count.is_some());
                assert!(res.latency_ms > 0);
            }

            // 6. 切换按需加载持久落入 DesktopModel
            view.update(cx, |v, cx| {
                v.set_load_mode("context7", LoadMode::Dynamic, cx)
            });
            assert_eq!(
                store
                    .read(cx)
                    .model()
                    .find_matrix_row_by_id("context7")
                    .expect("context7 row")
                    .assignment
                    .load_mode,
                LoadMode::Dynamic
            );
        })
        .expect("run capabilities writable loop test");
    }

    #[gpui_kit::test]
    fn capabilities_worst_case_long_urls_and_names_render_cleanly_in_all_drawers(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Dark, cx);
            bind_capabilities_keys(cx);
        });

        let store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
        let store_for_win = store.clone();
        let min_size = size(
            Pixels::from(win_size::MIN_WINDOW.0),
            Pixels::from(win_size::MIN_WINDOW.1),
        );
        let win = cx.open_window(min_size, |window, cx| {
            CapabilitiesView::new(store_for_win, window, cx)
        });
        let mut vcx = gpui_kit::VisualTestContext::from_window(win.into(), cx);
        let view = win.root(&mut vcx).expect("root");

        vcx.update(|window, cx| {
            // 1. 极端超长不可断行 URL MCP 详情抽屉
            let first_id = view.read(cx).visible_ids(cx)[0].clone();
            store.update(cx, |s, cx| s.click_capability_row(&first_id, cx));
            window.draw(cx).clear(cx);

            // 2. 5 引擎搜索配置抽屉
            view.update(cx, |v, cx| v.open_search_drawer(cx));
            window.draw(cx).clear(cx);

            // 3. 超长 URL 智能入库预览抽屉
            let intake = view.read(cx).intake_input().clone();
            intake.update(cx, |inp, cx| {
                inp.set_value(crate::demo::WORST_CASE_UNBREAKABLE_MCP_URL, window, cx);
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            window.draw(cx).clear(cx);
            assert!(store.read(cx).model().intake_drawer().is_some());
        });
    }

    #[gpui_kit::test]
    async fn capabilities_intake_drawer_sticky_footer_and_inline_smart_paste_at_1400_and_960(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        for (win_w, win_h) in [(1400.0_f32, 880.0_f32), (960.0_f32, 640.0_f32)] {
            let store =
                cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
            let store_clone = store.clone();
            let (handle, view) = cx
                .update(|cx| {
                    gpui_kit::open_window(
                        WindowOptions {
                            window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                                Default::default(),
                                size(px(win_w), px(win_h)),
                            ))),
                            ..Default::default()
                        },
                        cx,
                        move |window, cx| {
                            cx.new(|cx| CapabilitiesView::new(store_clone, window, cx))
                        },
                    )
                })
                .await
                .expect("open intake sticky footer window");

            cx.update_window(handle, |_, window, cx| {
                // 1. 打开智能导入空态：抽屉内自带多行粘贴框 + 4 个一键格式模板
                view.update(cx, |v, cx| v.open_catalog_drawer(IntakeTab::Smart, cx));
                window.render_frame(cx);
                assert!(window.try_find("cap-intake-smart-paste-wrap").is_some());
                assert!(window.try_find("cap-intake-tpl-mcp-json-wrap").is_some());
                assert!(window.try_find("cap-intake-tpl-mcp-url-wrap").is_some());
                assert!(window.try_find("cap-intake-tpl-github-skill-wrap").is_some());
                assert!(window.try_find("cap-intake-tpl-local-skill-wrap").is_some());

                // 2. 点击「GitHub Skill」模板并点击吸底「识别并继续」进入 SKILL.md 审阅
                window.click("cap-intake-tpl-github-skill-wrap", cx);
                assert_eq!(
                    view.read(cx).smart_paste_input().read(cx).value().as_ref(),
                    SMART_PASTE_TEMPLATE_GITHUB_SKILL
                );
                window.click("cap-intake-drawer-submit-wrap", cx);
                window.render_frame(cx);

                // 3. 断言「确认导入技能」吸底按钮无需滚动即可完整落于视口内
                let confirm_bounds = window.find("cap-intake-confirm-skill-wrap").bounds();
                assert!(
                    confirm_bounds.bottom() <= px(win_h),
                    "视口 {win_w}x{win_h} 下「确认导入技能」必须吸底可见（bottom={:?}）",
                    confirm_bounds.bottom()
                );
                assert!(
                    confirm_bounds.origin.y >= px(0.0),
                    "吸底按钮纵坐标必须非负（y={:?}）",
                    confirm_bounds.origin.y
                );

                // 4. 批量 MCP 导入确认按钮同样吸底可见
                store
                    .update(cx, |s, cx| {
                        s.start_smart_intake(
                            r#"{"mcpServers":{"s1":{"url":"https://s1.example.com/mcp"},"s2":{"url":"https://s2.example.com/mcp"}}}"#,
                            cx,
                        )
                    })
                    .expect("batch mcp");
                window.render_frame(cx);
                let batch_bounds = window.find("cap-intake-confirm-batch-wrap").bounds();
                assert!(
                    batch_bounds.bottom() <= px(win_h),
                    "视口 {win_w}x{win_h} 下「确认批量导入」必须吸底可见"
                );

                // 5. 单条手动 MCP 添加确认按钮吸底可见
                store
                    .update(cx, |s, cx| {
                        s.start_smart_intake("https://mcp.single.example.com/mcp", cx)
                    })
                    .expect("single mcp");
                window.render_frame(cx);
                let manual_bounds = window.find("cap-intake-confirm-manual-wrap").bounds();
                assert!(
                    manual_bounds.bottom() <= px(win_h),
                    "视口 {win_w}x{win_h} 下「添加远程 MCP」必须吸底可见"
                );

                // 6. MCP 官方目录审阅确认按钮吸底可见
                store.update(cx, |s, cx| {
                    s.open_intake_drawer(IntakeTab::McpRegistry, cx);
                    s.preview_mcp_listing("io.sentry/sentry-mcp", "0.9.3", cx);
                });
                window.render_frame(cx);
                let reg_bounds = window.find("cap-catalog-mcp-confirm-wrap").bounds();
                assert!(
                    reg_bounds.bottom() <= px(win_h),
                    "视口 {win_w}x{win_h} 下「确认添加 MCP」必须吸底可见"
                );
            })
            .expect("verify intake sticky footer");
        }
    }

    #[gpui_kit::test]
    async fn capabilities_dual_entry_loops_clickable_page_head_diff_and_zero_shift(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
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
                    move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open dual entry loop window");

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);

            // 1. 能力页页头不再重复渲染局部「预览 Diff」按钮（已收敛至 AppShell 全局悬浮暂存条）
            assert!(
                window.try_find("capabilities-pending-diff-btn").is_none(),
                "能力页页头不得再重复渲染局部预览 Diff 按钮"
            );

            // 2. 双入口 Loop A：从工作台 claude 的「+ 添加能力」跳入能力页 -> 自动聚焦 44px 输入条
            store.update(cx, |s, cx| {
                s.jump_to_intake_for_agent("claude", NavTab::Capabilities, cx);
            });
            window.render_frame(cx);
            assert!(
                view.read(cx)
                    .intake_input()
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window),
                "从工作台跳入能力页后必须自动聚焦 44px 智能输入条"
            );

            // 提交 MCP URL -> 仅预选 claude -> 确认后写入待同步并高亮新行
            let intake = view.read(cx).intake_input().clone();
            intake.update(cx, |inp, cx| {
                inp.set_value("https://mcp.linear.example.com/mcp", window, cx);
            });
            view.update(cx, |v, cx| v.submit_intake(window, cx));
            window.render_frame(cx);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("intake drawer");
                assert_eq!(draft.selected_agents.len(), 1);
                assert!(draft.selected_agents.contains("claude"));
            }
            view.update(cx, |v, cx| v.confirm_manual_mcp_intake(window, cx))
                .expect("confirm manual mcp");
            window.render_frame(cx);
            assert!(store.read(cx).model().intake_origin_agent().is_none());
            assert_eq!(
                store.read(cx).model().newly_added_highlight_id(),
                Some("linear")
            );
            assert!(
                window.try_find("cap-new-highlight-linear").is_some(),
                "新增服务行应展示高亮标记"
            );

            // 全局暂存模型准确汇聚待写入 Agent，调用统一入口直接弹出 SyncDiffModal
            assert!(
                !store.read(cx).model().dirty_agents_summary().is_empty(),
                "新增服务分配后全局暂存汇总应包含待同步 Agent"
            );
            store.update(cx, |s, cx| {
                s.open_pending_sync_diff(None, cx);
            });
            assert!(
                store.read(cx).model().sync_diff_modal.is_some(),
                "调用统一待同步 Diff 入口必须弹出 SyncDiffModal"
            );
            store.update(cx, |s, cx| s.close_sync_diff_modal(cx));

            // 3. 双入口 Loop B：⌘K 粘贴直通 -> 自动填充并立即触发识别，且保持 0 预选
            store.update(cx, |s, cx| {
                s.queue_paste_payload(
                    r#"{"mcpServers":{"stripe-k":{"url":"https://mcp.stripe.example.com/mcp"}}}"#
                        .into(),
                    NavTab::Capabilities,
                    cx,
                );
            });
            window.render_frame(cx);
            {
                let draft = store
                    .read(cx)
                    .model()
                    .intake_drawer()
                    .expect("⌘K 粘贴直通应立即打开智能入库抽屉");
                assert_eq!(draft.parsed_mcp_batch.len(), 1);
                assert_eq!(draft.parsed_mcp_batch[0].id.as_deref(), Some("stripe-k"));
                assert!(
                    draft.selected_agents.is_empty(),
                    "⌘K 直接进货必须保持 0 预选"
                );
            }
        })
        .expect("verify dual entry loops and clickable page head diff");
    }

    #[gpui_kit::test]
    async fn capabilities_search_accordion_five_compact_rows_and_batch_skipped_cap(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            cx.set_reduce_motion(true);
            register_fonts(cx);
            apply_theme(ThemeMode::Light, cx);
            bind_capabilities_keys(cx);
        });

        assert_eq!(search_pool_display_label("Tavily"), "Tavily 密钥池");

        // 1. 5 引擎搜索手风琴：默认全部折叠（5 行 48px 摘要），点击单行仅展开该 1 家
        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Capabilities, cx));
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
                    move |window, cx| cx.new(|cx| CapabilitiesView::new(store_clone, window, cx)),
                )
            })
            .await
            .expect("open search accordion window");

        cx.update_window(handle, |_, window, cx| {
            view.update(cx, |v, cx| v.open_search_drawer(cx));
            window.render_frame(cx);

            for id in ["anysearch", "tavily", "exa", "brave", "searxng"] {
                let summary_bounds = window
                    .find(SharedString::from(format!(
                        "cap-search-engine-summary-{id}"
                    )))
                    .bounds();
                assert_eq!(
                    summary_bounds.size.height,
                    px(48.0),
                    "搜索手风琴摘要行 {id} 必须为紧凑 48px"
                );
                assert!(
                    window
                        .try_find(SharedString::from(format!("cap-search-engine-detail-{id}")))
                        .is_none(),
                    "搜索手风琴初始应折叠 {id} 详情表单"
                );
            }

            // 点击 Tavily 摘要行 -> 仅展开 Tavily
            window.click_at(
                "cap-search-engine-summary-tavily",
                point(px(80.0), px(24.0)),
                cx,
            );
            assert_eq!(view.read(cx).expanded_search_engine_id(), Some("tavily"));
            assert!(window.try_find("cap-search-engine-detail-tavily").is_some());
            assert!(window.try_find("cap-search-engine-detail-exa").is_none());

            // 点击 Exa 摘要行 -> 自动折叠 Tavily 并仅展开 Exa
            window.click_at(
                "cap-search-engine-summary-exa",
                point(px(80.0), px(24.0)),
                cx,
            );
            assert_eq!(view.read(cx).expanded_search_engine_id(), Some("exa"));
            assert!(window.try_find("cap-search-engine-detail-exa").is_some());
            assert!(window.try_find("cap-search-engine-detail-tavily").is_none());
        })
        .expect("verify search config accordion");

        // 2. WorstCase 批量跳过列表 > 50 项时封顶 50 行并提供「展开全部」切换按钮
        let worst_store =
            cx.new(|cx| DesktopStore::new_demo(DemoMode::WorstCase, NavTab::Capabilities, cx));
        let worst_store_clone = worst_store.clone();
        let (worst_handle, worst_view) = cx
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
                    move |window, cx| {
                        cx.new(|cx| CapabilitiesView::new(worst_store_clone, window, cx))
                    },
                )
            })
            .await
            .expect("open worst-case batch skipped window");

        cx.update_window(worst_handle, |_, window, cx| {
            let all_visible = worst_view.read(cx).visible_ids(cx);
            assert!(all_visible.len() > 100);
            let first = all_visible[0].clone();
            let last = all_visible.last().expect("last").clone();
            worst_store.update(cx, |s, cx| {
                s.select_single(&first, cx);
                s.select_range(&last, &all_visible, cx);
            });
            window.render_frame(cx);
            let skipped_total: usize = worst_store
                .read(cx)
                .model()
                .capabilities_batch_summary()
                .iter()
                .map(|s| s.eligibility.skipped.len())
                .sum();
            assert!(
                skipped_total > BATCH_SKIPPED_PREVIEW_CAP,
                "WorstCase 全选跳过项应超过 50 项（实际 {skipped_total}）"
            );
            assert!(
                window.try_find("cap-batch-skip-row-49").is_some(),
                "默认应挂载第 50 项跳过记录"
            );
            assert!(
                window.try_find("cap-batch-skip-row-50").is_none(),
                "未展开前应严格封顶 50 项跳过记录"
            );
            assert!(
                window.try_find("cap-batch-skipped-toggle-wrap").is_some(),
                "超过 50 项跳过原因时必须提供「展开全部」切换按钮"
            );
            assert!(!worst_view.read(cx).batch_skipped_expanded);
            window.click("cap-batch-skipped-toggle-wrap", cx);
            assert!(worst_view.read(cx).batch_skipped_expanded);
            assert!(
                window.try_find("cap-batch-skip-row-50").is_some(),
                "点击「展开全部」后应展开第 51 项及后续跳过记录"
            );
        })
        .expect("verify batch skipped cap");
    }
}
