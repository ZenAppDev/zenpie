//! ZenPie 桌面端顶层「插件」页面（`PluginsView`，`NavTab::Plugins`，`⌘4`）。
//!
//! 页面属于 `DESIGN.md` 的「对象列表页」原型：
//! - **86px `PageHead`**：已启用插件读数、`核心组件` 与 `待处理` 两组键值，右侧分类 tab（`全部 · 核心组件 · Agent · 供应商 · 工具 · 请求处理 · 插件目录`，与能力页一致）与筛选框；
//! - **44px 页面内输入条**：粘贴 GitHub 仓库回车安装，右侧 `订阅源` 与 `检查更新`（有可更新时多一个 `安全更新`）；
//! - **按作用分组的列表**：核心组件、接入的 Agent、模型供应商、工具、请求处理。每个插件只出现一次
//!   （The One Object, One Row Rule），所有行同一套列（The One Row Grammar Rule），行内不放开关；
//! - **468px 对象抽屉**：待处理事项固定在顶部，其后是运行、配置、高级，页脚只放卸载。
//!
//! 实测动线与取舍见 `.impeccable/mocks/decision/plugins-flow.html` 与 `DESIGN.md` 的 The Cursor Path Rule。

mod drawer;
mod slots_pipeline;

use std::collections::BTreeMap;
use std::fmt;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    AnyElement, App, AppContext as _, Context, Entity, FocusHandle, Focusable,
    InteractiveElement as _, IntoElement, KeyBinding, MouseButton, ParentElement as _, Render,
    ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled, Subscription,
    TestSupportExt as _, Window, actions, div, px, svg,
};
use serde_json::Value;
use zenpie_api::PluginUpdateStatus;
use zenpie_decl::FieldKind;

use crate::icons::{agent_icon_path, provider_icon_path, tool_icon_path};
use crate::plugins::{ApprovalDialogModel, ExclusiveSlotRow, InstalledPluginRow};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, FilterInput, ListRow, PageHead, PageHeadKv, SegmentItem, SegmentedUnderline,
    StatusTone, ZpButton, ZpInput,
};
use crate::ui::state::DesktopStore;

const PLUGINS_KEY_CONTEXT: &str = "ZenPiePlugins";

/// 独占槽位：同一时刻只有一个实现生效，归入「核心组件」组。
const EXCLUSIVE_SLOTS: [&str; 4] = ["router", "protocol", "mcp", "skills"];

actions!(zenpie_plugins, [ClosePluginsDrawer, FocusPluginsSearch]);

/// 注册顶层插件页快捷键（`Esc` 关闭详情抽屉，`/` 聚焦插件搜索框）。
pub fn bind_plugins_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", ClosePluginsDrawer, Some(PLUGINS_KEY_CONTEXT)),
        KeyBinding::new("/", FocusPluginsSearch, Some("ZenPiePlugins && !Input")),
    ]);
}

/// 将内部槽位标识符映射为面向用户的作用名称。
pub(super) fn slot_display_label(slot: &str) -> &str {
    match slot {
        "router" => "模型路由",
        "protocol" => "协议转换",
        "mcp" => "MCP 服务",
        "skills" => "Skills 服务",
        "provider" => "模型供应商",
        "middleware" => "请求中间件",
        "observer" => "请求观察者",
        "agent" => "Agent 适配",
        other => other,
    }
}

/// 将槽位标识列表格式化为顿号分隔的作用名称。
pub(super) fn format_slots_label(slots: &[String]) -> String {
    slots
        .iter()
        .map(|s| slot_display_label(s.as_str()))
        .collect::<Vec<_>>()
        .join("、")
}

/// 将插件执行形态标识映射为正式中文名称。
pub(super) fn plugin_kind_label(kind: &str) -> &str {
    match kind {
        "wasm" => "Wasm 沙箱",
        "declarative" => "声明式插件",
        "rust-dylib" => "原生动态库",
        other => other,
    }
}

/// 将插件来源标识映射为正式中文名称（自定义仓库源保留原值）。
pub(super) fn plugin_source_label(source: &str) -> &str {
    match source {
        "official" => "官方目录",
        "local" => "本机安装",
        "builtin" => "核心内置",
        other => other,
    }
}

/// 插件在列表中的作用分组，顺序即页面上的分组顺序。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PluginRole {
    Core,
    Agent,
    Provider,
    Tool,
    Pipeline,
}

impl PluginRole {
    const ALL: [Self; 5] = [
        Self::Core,
        Self::Agent,
        Self::Provider,
        Self::Tool,
        Self::Pipeline,
    ];

    fn of(slots: &[String]) -> Self {
        let has = |name: &str| slots.iter().any(|s| s == name);
        if EXCLUSIVE_SLOTS.iter().any(|s| has(s)) {
            Self::Core
        } else if has("agent") {
            Self::Agent
        } else if has("provider") {
            Self::Provider
        } else if has("middleware") || has("observer") {
            Self::Pipeline
        } else {
            Self::Tool
        }
    }

    const fn label(self) -> &'static str {
        match self {
            Self::Core => "核心",
            Self::Agent => "Agent",
            Self::Provider => "模型",
            Self::Tool => "工具",
            Self::Pipeline => "中间件",
        }
    }
}

/// 按插件作用解析行首单色图标。
pub(super) fn plugin_icon_path(id: &str, slots: &[String]) -> &'static str {
    let has = |name: &str| slots.iter().any(|s| s == name);
    if has("router") {
        "icons/route.svg"
    } else if has("protocol") {
        "icons/arrow-left-right.svg"
    } else if has("mcp") {
        "icons/mcp.svg"
    } else if has("skills") {
        "icons/book-open.svg"
    } else if has("agent") {
        agent_icon_path(id)
    } else if has("provider") {
        provider_icon_path(id)
    } else if has("observer") {
        "icons/scroll-text.svg"
    } else if has("middleware") {
        if id.contains("redact") {
            "icons/eye-off.svg"
        } else {
            "icons/layers.svg"
        }
    } else {
        tool_icon_path(id, false, id.contains("search"))
    }
}

/// 未安装为独立插件、由内核内置实现的核心组件 ID（如 `router-core`）。
pub(super) fn builtin_core_id(slot: &ExclusiveSlotRow) -> String {
    match slot.active_id.as_deref() {
        Some(id) if !id.is_empty() && id != "builtin" => id.to_string(),
        _ => format!("builtin-{}", slot.slot),
    }
}

/// 顶层插件页的分类 tab：按插件插在 ZenPie 的哪个位置分类（核心、Agent 一端、模型一端、
/// 给 Agent 的工具、请求经过的中间件），新插件总能落进其中一类。没有插件的分类不显示。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginsFilter {
    /// 全部已安装插件与核心组件，按分类平铺。
    #[default]
    All,
    /// ZenPie 自身的核心组件（独占槽位）。
    Core,
    /// 连接 Agent 一端的适配插件。
    Agent,
    /// 连接上游模型一端的插件。
    Provider,
    /// 给 Agent 增加可调用能力的插件。
    Tool,
    /// 请求经过网关时介入的中间件与观察者。
    Pipeline,
}

impl PluginsFilter {
    /// 页头 tab 顺序。
    pub const ALL: [Self; 6] = [
        Self::All,
        Self::Core,
        Self::Agent,
        Self::Provider,
        Self::Tool,
        Self::Pipeline,
    ];

    /// 稳定分段 ID。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Core => "core",
            Self::Agent => "agent",
            Self::Provider => "provider",
            Self::Tool => "tool",
            Self::Pipeline => "pipeline",
        }
    }

    /// 正式中文标签，与列表分组标题一致。
    pub fn label(self) -> &'static str {
        self.role().map_or("全部", PluginRole::label)
    }

    /// 从分段 ID 解析。
    pub fn from_id(id: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|f| f.id() == id)
            .unwrap_or_default()
    }

    /// 该 tab 只显示的分类；`全部` 返回 `None`。
    const fn role(self) -> Option<PluginRole> {
        match self {
            Self::Core => Some(PluginRole::Core),
            Self::Agent => Some(PluginRole::Agent),
            Self::Provider => Some(PluginRole::Provider),
            Self::Tool => Some(PluginRole::Tool),
            Self::Pipeline => Some(PluginRole::Pipeline),
            Self::All => None,
        }
    }
}

/// 插件详情抽屉退场快照（防止 180ms 滑出期间渲染为空白方框）。
#[derive(Clone)]
enum PluginDrawerSnapshot {
    Approval(ApprovalDialogModel),
    Plugin(InstalledPluginRow),
    Builtin(ExclusiveSlotRow),
    Catalog,
    Sources,
}

/// 列表中的一行：已安装插件，或没有独立插件包的内置核心组件。
enum ListItem {
    Installed(Box<InstalledPluginRow>),
    Builtin(ExclusiveSlotRow),
}

impl ListItem {
    fn id(&self) -> String {
        match self {
            Self::Installed(p) => p.id.clone(),
            Self::Builtin(slot) => builtin_core_id(slot),
        }
    }

    fn matches(&self, needle: &str) -> bool {
        if needle.is_empty() {
            return true;
        }
        let hit = |s: &str| s.to_ascii_lowercase().contains(needle);
        match self {
            Self::Installed(p) => {
                hit(&p.id)
                    || hit(&p.name)
                    || p.slots.iter().any(|s| hit(s) || hit(slot_display_label(s)))
            }
            Self::Builtin(slot) => {
                hit(&builtin_core_id(slot))
                    || hit(&slot.slot)
                    || hit(slot_display_label(&slot.slot))
            }
        }
    }

    /// 是否需要用户处理（加载失败、待确认信任、可更新）。
    fn needs_attention(&self) -> bool {
        self.status()
            .is_some_and(|(_, tone)| matches!(tone, StatusTone::Warn | StatusTone::Err))
    }

    /// 行尾状态位：只在需要处理或与默认不同的状态下出现。
    fn status(&self) -> Option<(String, StatusTone)> {
        let Self::Installed(p) = self else {
            return None;
        };
        if matches!(p.state_label.as_str(), "加载失败" | "已隔离" | "已拒绝") {
            Some((p.state_label.clone(), StatusTone::Err))
        } else if !p.pending_reasons.is_empty() {
            Some(("待确认信任".into(), StatusTone::Warn))
        } else if let Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) = &p.update {
            Some((format!("可更新 v{latest}"), StatusTone::Warn))
        } else if !p.enabled {
            Some(("已停用".into(), StatusTone::Neutral))
        } else if p.pinned {
            Some(("已锁定版本".into(), StatusTone::Neutral))
        } else {
            None
        }
    }
}

/// 顶层「插件」全宽视图。
pub struct PluginsView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    filter: PluginsFilter,
    search_input: Entity<InputState>,
    search_query: String,
    catalog_search_input: Entity<InputState>,
    catalog_query: String,
    repo_install_input: Entity<InputState>,
    repo_install_error: Option<SharedString>,
    source_id_input: Entity<InputState>,
    source_repo_input: Entity<InputState>,
    source_index_input: Entity<InputState>,
    source_form_error: Option<SharedString>,
    source_filter: Option<String>,
    scroll_handle: ScrollHandle,
    last_drawer_snapshot: Option<PluginDrawerSnapshot>,
    /// 当前展开「高级」分区的抽屉对象 ID（换一个对象自动收起）。
    advanced_open_for: Option<String>,
    armed_plugin_ui_action: Option<(String, String)>,
    plugin_ui_bool_drafts: BTreeMap<(String, String), bool>,
    plugin_ui_str_drafts: BTreeMap<(String, String), String>,
    plugin_ui_text_inputs: BTreeMap<(String, String), Entity<InputState>>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for PluginsView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl fmt::Debug for PluginsView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PluginsView")
            .field("filter", &self.filter)
            .finish()
    }
}

impl PluginsView {
    /// 构建顶层插件视图。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("筛选插件"));
        let catalog_search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索目录"));
        let repo_install_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("粘贴 GitHub 仓库地址或 owner/repo 安装插件，回车确认")
        });
        let source_id_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("如 team-plugins"));
        let source_repo_input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("https://github.com/org/zenpie-plugins")
        });
        let source_index_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("可选：自定义 registry.json URL"));

        let store_obs = cx.observe(&store, |_, _, cx| cx.notify());
        let search_sub = cx.subscribe(&search_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });
        let catalog_sub =
            cx.subscribe(&catalog_search_input, |this, state, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.catalog_query = state.read(cx).value().to_string();
                    cx.notify();
                }
            });
        let repo_sub = cx.subscribe_in(
            &repo_install_input,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change if this.repo_install_error.is_some() => {
                    this.repo_install_error = None;
                    cx.notify();
                }
                InputEvent::PressEnter { .. } => this.submit_repo_install(window, cx),
                _ => {}
            },
        );

        Self {
            store,
            focus_handle,
            filter: PluginsFilter::All,
            search_input,
            search_query: String::new(),
            catalog_search_input,
            catalog_query: String::new(),
            repo_install_input,
            repo_install_error: None,
            source_id_input,
            source_repo_input,
            source_index_input,
            source_form_error: None,
            source_filter: None,
            scroll_handle: ScrollHandle::new(),
            last_drawer_snapshot: None,
            advanced_open_for: None,
            armed_plugin_ui_action: None,
            plugin_ui_bool_drafts: BTreeMap::new(),
            plugin_ui_str_drafts: BTreeMap::new(),
            plugin_ui_text_inputs: BTreeMap::new(),
            _subscriptions: vec![store_obs, search_sub, catalog_sub, repo_sub],
        }
    }

    /// 输入条回车：生成仓库直装的权限确认面板，结果（错误）写在输入条内。
    fn submit_repo_install(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.repo_install_input.read(cx).value().to_string();
        if raw.trim().is_empty() {
            return;
        }
        let res = self
            .store
            .update(cx, |s, cx| s.preview_install_repo_flow(raw, cx));
        match res {
            Ok(()) => {
                self.repo_install_error = None;
                self.repo_install_input
                    .update(cx, |st, cx| st.set_value("", window, cx));
            }
            Err(err) => self.repo_install_error = Some(SharedString::from(err)),
        }
        cx.notify();
    }

    fn sync_plugin_ui_inputs(
        &mut self,
        plugin_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let describe = self
            .store
            .read(cx)
            .model()
            .plugin_ui(plugin_id)
            .and_then(|e| e.describe.clone());
        let Some(schema) = describe.and_then(|d| d.config_schema) else {
            return;
        };
        for field in schema.fields {
            let key = (plugin_id.to_string(), field.key.clone());
            match field.kind {
                FieldKind::Bool => {
                    self.plugin_ui_bool_drafts.entry(key).or_insert_with(|| {
                        field
                            .default
                            .as_ref()
                            .and_then(Value::as_bool)
                            .unwrap_or(false)
                    });
                }
                FieldKind::Select { ref options } => {
                    self.plugin_ui_str_drafts.entry(key).or_insert_with(|| {
                        field
                            .default
                            .as_ref()
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .or_else(|| options.first().map(|o| o.value.clone()))
                            .unwrap_or_default()
                    });
                }
                _ if self.plugin_ui_text_inputs.contains_key(&key) => {}
                ref kind => {
                    let input = if matches!(kind, FieldKind::Secret { .. }) {
                        let placeholder = field
                            .placeholder
                            .clone()
                            .unwrap_or_else(|| "输入新密钥，留空保持不变".to_string());
                        cx.new(|cx| {
                            InputState::new(window, cx)
                                .masked(true)
                                .placeholder(placeholder)
                        })
                    } else {
                        let initial = field
                            .default
                            .as_ref()
                            .map(|v| match v {
                                Value::String(s) => s.clone(),
                                Value::Array(arr) => arr
                                    .iter()
                                    .filter_map(Value::as_str)
                                    .collect::<Vec<_>>()
                                    .join(", "),
                                other => other.to_string(),
                            })
                            .unwrap_or_default();
                        let placeholder = field.placeholder.clone().unwrap_or_default();
                        cx.new(|cx| {
                            let mut st = InputState::new(window, cx).placeholder(placeholder);
                            if !initial.is_empty() {
                                st.set_value(initial, window, cx);
                            }
                            st
                        })
                    };
                    // 设置行的输入框在回车或失焦时提交（DESIGN.md Setting Row），不设分区保存按钮。
                    let pid = plugin_id.to_string();
                    let sub = cx.subscribe_in(
                        &input,
                        window,
                        move |this, _, ev: &InputEvent, window, cx| {
                            if matches!(ev, InputEvent::PressEnter { .. } | InputEvent::Blur) {
                                this.commit_plugin_ui(&pid, window, cx);
                            }
                        },
                    );
                    self._subscriptions.push(sub);
                    self.plugin_ui_text_inputs.insert(key, input);
                }
            }
        }
    }

    fn render_group_header(
        title: &str,
        count: usize,
        status: Option<String>,
        cx: &App,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        h_flex()
            .w_full()
            .h(px_to_rems(32.0))
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(title.to_string()),
            )
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(count.to_string()),
            )
            .when_some(status, |this, text| {
                this.child(
                    div()
                        .ml_auto()
                        .text_color(c.warn_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(text),
                )
            })
    }

    /// 一行插件或核心组件：图标、名称与标识、版本、运行位置、状态位、行尾箭头。
    fn render_item_row(&self, item: ListItem, selected: bool, cx: &App) -> AnyElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let id = item.id();
        let status = item.status();
        let (name, version, host, slots, enabled) = match &item {
            ListItem::Installed(p) => (
                p.name.clone(),
                format!("v{}", p.version),
                p.host,
                p.slots.clone(),
                p.enabled,
            ),
            ListItem::Builtin(slot) => (
                slot_display_label(&slot.slot).to_string(),
                "内置".to_string(),
                slot.host,
                vec![slot.slot.clone()],
                true,
            ),
        };
        let icon = plugin_icon_path(&id, &slots);
        let store = self.store.clone();
        let id_click = id.clone();

        let middle = h_flex()
            .items_center()
            .gap(tokens.spacing.lg)
            .child(
                div()
                    .w(px_to_rems(64.0))
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(version),
            )
            .child(
                div()
                    .w(px_to_rems(40.0))
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(host.label()),
            );

        let trailing = h_flex()
            .items_center()
            .gap(tokens.spacing.md)
            .child(h_flex().w(px_to_rems(112.0)).justify_end().when_some(
                status,
                |this, (text, tone)| {
                    let color = match tone {
                        StatusTone::Err => c.err_fg,
                        StatusTone::Warn => c.warn_fg,
                        StatusTone::Live => c.live_fg,
                        StatusTone::Neutral => c.ink_3,
                    };
                    this.child(
                        div()
                            .whitespace_nowrap()
                            .text_color(color)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(text),
                    )
                },
            ))
            .child(
                Icon::new(IconName::ChevronRight)
                    .size(px_to_rems(13.0))
                    .text_color(c.ink_3),
            );

        ListRow::new(SharedString::from(format!("plugins-row-{id}")), name)
            .title_width(px_to_rems(240.0))
            .subtitle(id)
            .selected(selected)
            .unused(!enabled)
            .leading_icon_path(icon)
            .middle(middle)
            .trailing(trailing)
            .on_click(move |_, _, cx| {
                store.update(cx, |s, cx| s.click_plugin_row(&id_click, cx));
            })
            .into_any_element()
    }

    /// 把已安装插件与内置核心组件按作用分组。
    fn installed_groups(&self, cx: &App) -> BTreeMap<PluginRole, Vec<ListItem>> {
        let (installed, exclusive, pipeline) = {
            let model = self.store.read(cx).model();
            (
                model.local_plugins().installed.clone(),
                model.local_plugins().exclusive_slots.clone(),
                model.effective_pipeline_status(),
            )
        };

        // 核心组件按槽位固定顺序；没有独立插件包的槽位以内置实现占一行。
        let mut groups: BTreeMap<PluginRole, Vec<ListItem>> = BTreeMap::new();
        let mut shown_core: Vec<String> = Vec::new();
        for slot in &exclusive {
            let active = slot.active_id.as_deref().unwrap_or_default();
            if let Some(p) = installed.iter().find(|p| p.id == active) {
                shown_core.push(p.id.clone());
                groups
                    .entry(PluginRole::Core)
                    .or_default()
                    .push(ListItem::Installed(Box::new(p.clone())));
            } else {
                groups
                    .entry(PluginRole::Core)
                    .or_default()
                    .push(ListItem::Builtin(slot.clone()));
            }
        }
        let pipeline_rank = |id: &str| -> usize {
            pipeline
                .middlewares
                .iter()
                .map(|m| m.plugin_id.as_str())
                .chain(pipeline.observers.iter().map(|o| o.plugin_id.as_str()))
                .position(|pid| pid == id)
                .unwrap_or(usize::MAX)
        };
        let mut rest: Vec<InstalledPluginRow> = installed
            .into_iter()
            .filter(|p| !shown_core.contains(&p.id))
            .collect();
        // 组内顺序只取决于名称或管线顺序，启用、停用都不会让行跳位（The Fixed Position Rule）。
        rest.sort_by(|a, b| {
            pipeline_rank(&a.id)
                .cmp(&pipeline_rank(&b.id))
                .then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
        });
        for p in rest {
            groups
                .entry(PluginRole::of(&p.slots))
                .or_default()
                .push(ListItem::Installed(Box::new(p)));
        }
        groups
    }

    /// 已安装视图：按作用分组平铺；`only` 不为空时只显示该组（分类 tab）。
    fn render_installed_groups(
        &self,
        mut groups: BTreeMap<PluginRole, Vec<ListItem>>,
        only: Option<PluginRole>,
        needle: &str,
        selected: Option<&str>,
        cx: &App,
    ) -> Vec<AnyElement> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let mut out = Vec::new();
        for role in PluginRole::ALL {
            if only.is_some_and(|r| r != role) {
                continue;
            }
            let items: Vec<ListItem> = groups
                .remove(&role)
                .unwrap_or_default()
                .into_iter()
                .filter(|item| item.matches(needle))
                .collect();
            if items.is_empty() {
                continue;
            }
            let attention = items.iter().filter(|item| item.needs_attention()).count();
            out.push(
                Self::render_group_header(
                    role.label(),
                    items.len(),
                    (attention > 0).then(|| format!("待处理 {attention}")),
                    cx,
                )
                .into_any_element(),
            );
            for item in items {
                let is_selected = selected == Some(item.id().as_str());
                out.push(self.render_item_row(item, is_selected, cx));
            }
        }
        if out.is_empty() {
            out.push(
                div()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xl)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(if !needle.is_empty() {
                        "没有匹配的插件"
                    } else {
                        "这一类还没有安装插件，可以在“插件目录”里找"
                    })
                    .into_any_element(),
            );
        }
        out
    }

    /// 「官方目录」抽屉：远端 `registry.json` 中可安装的插件，与能力页的“浏览官方目录”同一种入口。
    fn render_catalog_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let needle = self.catalog_query.trim().to_ascii_lowercase();
        let (catalog_raw, sources_count) = {
            let model = self.store.read(cx).model();
            (
                model.remote_catalog().catalog.clone(),
                model.plugin_sources().len(),
            )
        };
        let total = catalog_raw.len();
        let active_source_filter = self.source_filter.as_deref();
        let catalog: Vec<_> = catalog_raw
            .into_iter()
            .filter(|row| {
                active_source_filter.is_none_or(|src| row.source_id == src)
                    && (needle.is_empty()
                        || row.entry.id.to_ascii_lowercase().contains(&needle)
                        || row.entry.name.to_ascii_lowercase().contains(&needle)
                        || row.entry.description.to_ascii_lowercase().contains(&needle))
            })
            .collect();

        let store_sources = self.store.clone();
        let store_close = self.store.clone();
        let sub_header = h_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .pb(tokens.spacing.sm)
            .items_center()
            .gap(tokens.spacing.sm)
            .child(div().flex_1().min_w_0().child(FilterInput::filter(
                "plugins-catalog-search",
                &self.catalog_search_input,
            )))
            .when_some(self.source_filter.clone(), |el, src| {
                el.child(
                    ZpButton::new("plugins-clear-source-filter")
                        .ghost()
                        .small()
                        .label(format!("仅看 {src} ×"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.source_filter = None;
                            cx.notify();
                        })),
                )
            })
            .child(
                ZpButton::new("plugins-open-sources-drawer")
                    .ghost()
                    .small()
                    .label(format!("订阅源 {sources_count}"))
                    .on_click(move |_, _, cx| {
                        store_sources.update(cx, |s, cx| s.open_plugin_sources_drawer(cx));
                    }),
            );

        let mut drawer = DetailDrawer::new("plugins-detail-drawer", "官方目录")
            .subtitle(format!("{total} 个可安装插件"))
            .content_key("plugins:catalog")
            .presence_progress(presence_progress)
            .closing(closing)
            .sub_header(sub_header)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
            });

        if catalog.is_empty() {
            return drawer.child(
                div()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.xl)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child(if total == 0 {
                        "目录为空。点击“检查更新”拉取最新清单。"
                    } else {
                        "没有匹配的目录插件"
                    }),
            );
        }
        for row in catalog {
            let entry_id = row.entry.id.clone();
            let source_id = row.source_id.clone();
            let host = row.host;
            let installed_flag = row.installed;
            let incompatible = row.incompatible.clone();
            let store_install = self.store.clone();
            let id_install = entry_id.clone();
            let slots: Vec<String> = row.entry.slots.iter().map(|s| s.slot.clone()).collect();
            let desc = incompatible
                .clone()
                .unwrap_or_else(|| row.entry.description.clone());
            drawer = drawer.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "plugins-catalog-row-{entry_id}"
                    )))
                    .w_full()
                    .h(tokens.height.list_row)
                    .flex_shrink_0()
                    .px(tokens.spacing.xl)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .gap(tokens.spacing.md)
                    .child(
                        svg()
                            .path(plugin_icon_path(&entry_id, &slots))
                            .size(px_to_rems(17.0))
                            .text_color(c.ink)
                            .flex_shrink_0(),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(tokens.spacing.xxs)
                            .child(
                                h_flex()
                                    .items_baseline()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.name, &fonts)
                                            .child(row.entry.name),
                                    )
                                    .child(
                                        div()
                                            .flex_shrink_0()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.mono, &fonts)
                                            .zp_tabular_nums()
                                            .child(format!("v{}", row.entry.version)),
                                    )
                                    .when(row.new_in_registry, |el| {
                                        el.child(
                                            div()
                                                .flex_shrink_0()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child("新上架"),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_color(if incompatible.is_some() {
                                        c.warn_fg
                                    } else {
                                        c.ink_3
                                    })
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(desc),
                            ),
                    )
                    .child(
                        ZpButton::new(SharedString::from(format!(
                            "plugins-catalog-install-{entry_id}"
                        )))
                        .small()
                        .fixed_width(px(72.0))
                        .disabled(installed_flag || incompatible.is_some())
                        .label(if installed_flag {
                            "已安装"
                        } else {
                            "安装"
                        })
                        .on_click(move |_, _, cx| {
                            store_install.update(cx, |s, cx| {
                                s.preview_plugin_install_flow(
                                    id_install.clone(),
                                    Some(source_id.clone()),
                                    host,
                                    cx,
                                );
                            });
                        }),
                    ),
            );
        }
        drawer
    }
}

impl Render for PluginsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let m = tokens.motion;

        let selected_plugin_id = self
            .store
            .read(cx)
            .model()
            .plugins_drawer_id()
            .map(ToString::to_string);
        if let Some(ref pid) = selected_plugin_id {
            self.sync_plugin_ui_inputs(pid, window, cx);
        }
        if self.advanced_open_for.is_some() && self.advanced_open_for != selected_plugin_id {
            self.advanced_open_for = None;
        }

        let (
            installed_raw,
            exclusive,
            catalog_drawer_open,
            sources_drawer_open,
            syncing,
            approval,
            update_count,
        ) = {
            let model = self.store.read(cx).model();
            (
                model.local_plugins().installed.clone(),
                model.local_plugins().exclusive_slots.clone(),
                model.is_plugin_catalog_drawer_open(),
                model.is_plugin_sources_drawer_open(),
                model.is_catalog_syncing(),
                model.pending_approval().cloned(),
                model.local_plugins().update_count,
            )
        };

        let enabled_count = installed_raw.iter().filter(|p| p.enabled).count();
        let total_installed = installed_raw.len();
        let failed_count = installed_raw
            .iter()
            .filter(|p| matches!(p.state_label.as_str(), "加载失败" | "已隔离" | "已拒绝"))
            .count();
        let pending_trust_count = installed_raw
            .iter()
            .filter(|p| !p.pending_reasons.is_empty())
            .count();
        let readout_tone = if failed_count > 0 {
            StatusTone::Err
        } else {
            StatusTone::Neutral
        };
        let attention_count = update_count + pending_trust_count + failed_count;

        // 抽屉快照与 Presence 退场动画
        let active_drawer = if let Some(dialog) = approval {
            Some(PluginDrawerSnapshot::Approval(dialog))
        } else if sources_drawer_open {
            Some(PluginDrawerSnapshot::Sources)
        } else if catalog_drawer_open {
            Some(PluginDrawerSnapshot::Catalog)
        } else {
            selected_plugin_id.as_deref().and_then(|pid| {
                installed_raw
                    .iter()
                    .find(|p| p.id == pid)
                    .cloned()
                    .map(PluginDrawerSnapshot::Plugin)
                    .or_else(|| {
                        exclusive
                            .iter()
                            .find(|slot| builtin_core_id(slot) == pid)
                            .cloned()
                            .map(PluginDrawerSnapshot::Builtin)
                    })
            })
        };
        let drawer_open = active_drawer.is_some();
        let drawer_presence = Presence::new("plugins-drawer-presence", drawer_open)
            .transition(
                Transition::new(if drawer_open {
                    m.drawer_enter
                } else {
                    m.drawer_exit
                })
                .easing(m.gpui_ease_drawer()),
            )
            .sample(window, cx);
        if let Some(ref snap) = active_drawer {
            self.last_drawer_snapshot = Some(snap.clone());
        } else if !drawer_presence.should_render() {
            self.last_drawer_snapshot = None;
        }
        let drawer_progress = drawer_presence.progress.clamp(0.0, 1.0);
        let closing = active_drawer.is_none();
        let drawer_el = active_drawer
            .or_else(|| {
                drawer_presence
                    .should_render()
                    .then(|| self.last_drawer_snapshot.clone())
                    .flatten()
            })
            .map(|snap| match snap {
                PluginDrawerSnapshot::Approval(d) => self
                    .render_approval_drawer(&d, closing, drawer_progress, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Plugin(p) => self
                    .render_plugin_detail_drawer(&p, closing, drawer_progress, window, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Builtin(slot) => self
                    .render_builtin_drawer(&slot, closing, drawer_progress, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Catalog => self
                    .render_catalog_drawer(closing, drawer_progress, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Sources => self
                    .render_sources_drawer(closing, drawer_progress, window, cx)
                    .into_any_element(),
            });

        // 分类 tab：没有插件的分类不显示（装了第一个才出现）；有待处理事项的分类带一个状态点。
        let groups = self.installed_groups(cx);
        let has_items = |f: PluginsFilter| {
            f.role()
                .is_none_or(|role| groups.get(&role).is_some_and(|items| !items.is_empty()))
        };
        // 当前分类被卸空时回到「全部」，不让页头停在一个已经不显示的 tab 上。
        let filter = if has_items(self.filter) {
            self.filter
        } else {
            PluginsFilter::All
        };
        let tab_items: Vec<SegmentItem> = PluginsFilter::ALL
            .into_iter()
            .filter(|&f| has_items(f))
            .map(|f| {
                let item = SegmentItem::new(f.id(), f.label());
                let attention = f.role().is_some_and(|role| {
                    groups
                        .get(&role)
                        .is_some_and(|items| items.iter().any(ListItem::needs_attention))
                });
                if attention {
                    item.status_dot(StatusTone::Warn)
                } else {
                    item
                }
            })
            .collect();
        let core_count = exclusive.len();
        let head = PageHead::new(enabled_count.to_string())
            .readout_denominator(total_installed.to_string())
            .readout_unit("已启用插件")
            .readout_tone(readout_tone)
            .kv(PageHeadKv::new("核心", format!("{core_count} 个")))
            .kv(PageHeadKv::new(
                "待处理",
                if attention_count > 0 {
                    format!("{attention_count} 项")
                } else {
                    "无".to_string()
                },
            )
            .tone(if attention_count > 0 {
                StatusTone::Warn
            } else {
                StatusTone::Neutral
            }))
            .control(
                SegmentedUnderline::new("plugins-filter-tabs", tab_items, filter.id()).on_select(
                    cx.listener(|this, id: &SharedString, _, cx| {
                        this.filter = PluginsFilter::from_id(id.as_ref());
                        cx.notify();
                    }),
                ),
            )
            .control(div().w(px_to_rems(164.0)).child(
                FilterInput::filter("plugins-search-input", &self.search_input).prefix_icon(None),
            ));

        let store_sync = self.store.clone();
        let store_catalog = self.store.clone();
        let store_safe_upd = self.store.clone();
        // 页面内输入条：回车安装；右侧常驻 `浏览官方目录`、`检查更新`，有可更新时在它们左侧多一个 `安全更新`，
        // 常驻按钮的位置不随之移动（The Fixed Position Rule）。
        let repo_bar = h_flex()
            .id("plugins-repo-install-bar")
            .w_full()
            .h(px_to_rems(44.0))
            .flex_shrink_0()
            .pr(tokens.spacing.xl)
            .bg(c.slab)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .gap(tokens.spacing.md)
            .child(
                div().flex_1().min_w_0().child(
                    ZpInput::inline("plugins-repo-install-input", &self.repo_install_input)
                        .prefix_icon(None),
                ),
            )
            .when_some(self.repo_install_error.clone(), |el, err| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            })
            .when(update_count > 0, |el| {
                el.child(
                    ZpButton::new("plugins-batch-safe-update")
                        .small()
                        .label(format!("安全更新 {update_count}"))
                        .tooltip("更新所有未新增权限的插件；新增权限的插件需在各自抽屉里确认")
                        .on_click(move |_, _, cx| {
                            store_safe_upd.update(cx, |s, cx| s.batch_safe_update_plugins_flow(cx));
                        }),
                )
            })
            .child(
                ZpButton::new("plugins-open-catalog-drawer")
                    .ghost()
                    .small()
                    .icon(IconName::Globe)
                    .label("浏览官方目录")
                    .on_click(move |_, _, cx| {
                        store_catalog.update(cx, |s, cx| s.open_plugin_catalog_drawer(cx));
                    }),
            )
            .child(
                ZpButton::new("plugins-sync-catalog")
                    .small()
                    .fixed_width(px_to_rems(92.0).to_pixels(window.rem_size()))
                    .disabled(syncing)
                    .icon(IconName::RefreshCw)
                    .label(if syncing {
                        "检查中…"
                    } else {
                        "检查更新"
                    })
                    .on_click(move |_, _, cx| {
                        store_sync.update(cx, |s, cx| s.sync_plugins(true, true, cx));
                    }),
            );

        let needle = self.search_query.trim().to_ascii_lowercase();
        let rows = self.render_installed_groups(
            groups,
            filter.role(),
            &needle,
            selected_plugin_id.as_deref(),
            cx,
        );
        let list_body = v_flex()
            .id("plugins-list-scroll")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll_handle)
            .pb(px_to_rems(72.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.store.update(cx, |s, cx| s.close_plugin_drawer(cx));
                }),
            )
            .children(rows);

        v_flex()
            .id("zenpie-plugins-view")
            .test_support()
            .key_context(PLUGINS_KEY_CONTEXT)
            .track_focus(&self.focus_handle)
            .relative()
            .size_full()
            .overflow_hidden()
            .bg(c.bench)
            .on_action(cx.listener(|this, _: &ClosePluginsDrawer, _, cx| {
                this.store.update(cx, |s, cx| s.close_plugin_drawer(cx));
            }))
            .on_action(cx.listener(|this, _: &FocusPluginsSearch, window, cx| {
                this.search_input.update(cx, |st, cx| st.focus(window, cx));
            }))
            .child(head)
            .child(repo_bar)
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(list_body)
                    .child(Scrollbar::vertical(&self.scroll_handle).viewport_from_layout())
                    .when_some(drawer_el, |this, drawer| {
                        this.child(
                            div()
                                .id("plugins-drawer-overlay")
                                .absolute()
                                .top_0()
                                .right_0()
                                .bottom_0()
                                .flex()
                                .when(drawer_open, |el| {
                                    el.on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                })
                                .child(drawer),
                        )
                    }),
            )
    }
}

/// 抽屉中的一个分区：可选标题加若干设置行，底部一条发丝线。
pub(super) fn drawer_section(
    title: Option<&'static str>,
    rows: Vec<AnyElement>,
    cx: &App,
) -> AnyElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    v_flex()
        .w_full()
        .py(tokens.spacing.sm)
        .border_b_1()
        .border_color(c.line)
        .when_some(title, |el, t| {
            el.child(
                div()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.sm)
                    .pb(tokens.spacing.xs)
                    .text_color(c.ink)
                    .zp_text(tokens.typography.headline, &fonts)
                    .child(t),
            )
        })
        .children(rows)
        .into_any_element()
}
