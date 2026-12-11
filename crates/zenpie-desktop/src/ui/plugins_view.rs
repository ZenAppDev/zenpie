//! ZenPie 桌面端顶层「插件」页面（`PluginsView`，`NavTab::Plugins`，`⌘4`）。
//!
//! 遵循 `PRODUCT.md`（插件生态优先、双宿主无内核特权、Stage 0 权限门禁）与 `DESIGN.md`：
//! - **86px `PageHead`**：唯一一处 `24px` Geist Pixel Square 已启用插件读数 + `/ N 已安装`、两组键值（`核心槽位`、`待确认 / 可更新`），
//!   右侧就近聚合分类 `SegmentedUnderline`（`全部` / `已安装` / `核心槽位` / `插件目录`）+ `FilterInput` + `同步索引` 按钮；
//! - **全宽列表画布**（`bench` 底 + 56px `ListRow` + 垂直滚动条）：
//!   1. **核心内置与独占槽位**（内置 MCP/Skills Hub 开关、`router / protocol / mcp / skills` 独占槽位切换器、中间件管线与协议转换）；
//!   2. **双宿主已装插件**（确定性排序：待确认/可更新优先 → 已启用 → 已停用；行内放单色图标、版本/宿主、状态标签与 `Switch`，点击行滑出 468px 详情抽屉）；
//!   3. **远端插件目录（`registry.json`）**（带新上架标注与行内 `安装预览` / `已安装` 按钮）；
//! - **468px 右侧动画 `DetailDrawer`**（`Presence` 驱动进出场，退场保留末帧快照零白框，点击列表空白区自动弹回）：
//!   - 承载 Stage 0 双 SHA-256 权限 Diff 审批确认面板；
//!   - 承载 `zenpie-decl 1.1` 声明式插件状态与配置表单（含 `FieldKind::Secret` 掩码输入）、版本锁定/重载/回退，以及底栏幽灵态二次确认 `卸载插件`。

mod drawer;
mod slots_pipeline;

use std::collections::BTreeMap;
use std::fmt;

use gpui_kit::base::{Presence, Transition};
use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, MouseButton, ParentElement as _, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _, Window, actions,
    div, px, svg,
};
use serde_json::Value;
use zenpie_api::PluginUpdateStatus;
use zenpie_decl::FieldKind;

use crate::plugins::{ApprovalDialogModel, InstalledPluginRow};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    FilterInput, ListRow, PageHead, PageHeadKv, SegmentItem, SegmentedUnderline, StatusTone,
    ZpButton, ZpInput,
};
use crate::ui::state::DesktopStore;

const PLUGINS_KEY_CONTEXT: &str = "ZenPiePlugins";

actions!(zenpie_plugins, [ClosePluginsDrawer, FocusPluginsSearch]);

/// 注册顶层插件页快捷键（`Esc` 关闭详情抽屉，`/` 聚焦插件搜索框）。
pub fn bind_plugins_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", ClosePluginsDrawer, Some(PLUGINS_KEY_CONTEXT)),
        KeyBinding::new("/", FocusPluginsSearch, Some("ZenPiePlugins && !Input")),
    ]);
}

/// 将内部槽位标识符映射为面向用户的正式中文名称。
pub(super) fn slot_display_label(slot: &str) -> &str {
    match slot {
        "router" => "模型路由槽位",
        "protocol" => "协议转换槽位",
        "mcp" => "MCP 槽位",
        "skills" => "技能槽位",
        "provider" => "供应商槽位",
        "middleware" => "中间件槽位",
        "observer" => "观测槽位",
        "agent" => "Agent 适配槽位",
        other => other,
    }
}

/// 将槽位标识列表格式化为顿号分隔的正式中文名称。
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

/// 顶层插件页分类筛选维度。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PluginsFilter {
    /// 全部（核心槽位 + 已安装插件 + 远端目录）。
    #[default]
    All,
    /// 仅本地已装插件。
    Installed,
    /// 仅内置中枢、独占能力槽位与中间件/协议管线。
    Slots,
    /// 仅远端 `registry.json` 插件目录。
    Catalog,
}

impl PluginsFilter {
    /// 稳定分段 ID。
    pub const fn id(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Installed => "installed",
            Self::Slots => "slots",
            Self::Catalog => "catalog",
        }
    }

    /// 正式中文标签。
    pub const fn label(self) -> &'static str {
        match self {
            Self::All => "全部",
            Self::Installed => "已安装",
            Self::Slots => "核心槽位",
            Self::Catalog => "插件目录",
        }
    }

    /// 从分段 ID 解析。
    pub fn from_id(id: &str) -> Self {
        match id {
            "installed" => Self::Installed,
            "slots" => Self::Slots,
            "catalog" => Self::Catalog,
            _ => Self::All,
        }
    }
}

/// 插件详情抽屉退场快照（防止 180ms 滑出期间渲染为空白方框）。
#[derive(Clone)]
enum PluginDrawerSnapshot {
    Approval(ApprovalDialogModel),
    Plugin(InstalledPluginRow),
    Sources,
}

/// 顶层「插件」全宽视图。
pub struct PluginsView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    filter: PluginsFilter,
    search_input: Entity<InputState>,
    search_query: String,
    repo_install_input: Entity<InputState>,
    repo_install_error: Option<SharedString>,
    source_id_input: Entity<InputState>,
    source_repo_input: Entity<InputState>,
    source_index_input: Entity<InputState>,
    source_form_error: Option<SharedString>,
    source_filter: Option<String>,
    scroll_handle: ScrollHandle,
    frozen_installed_order: Vec<String>,
    frozen_installed_sig: (String, Vec<String>),
    last_drawer_snapshot: Option<PluginDrawerSnapshot>,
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
        let search_input = cx.new(|cx| InputState::new(window, cx).placeholder("搜索插件或槽位…"));
        let repo_install_input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("输入 GitHub 插件仓库 URL 或 owner/repo 直装单插件…")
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
        let repo_sub = cx.subscribe(&repo_install_input, |this, _, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) && this.repo_install_error.is_some() {
                this.repo_install_error = None;
                cx.notify();
            }
        });

        Self {
            store,
            focus_handle,
            filter: PluginsFilter::All,
            search_input,
            search_query: String::new(),
            repo_install_input,
            repo_install_error: None,
            source_id_input,
            source_repo_input,
            source_index_input,
            source_form_error: None,
            source_filter: None,
            scroll_handle: ScrollHandle::new(),
            frozen_installed_order: Vec::new(),
            frozen_installed_sig: (String::new(), Vec::new()),
            last_drawer_snapshot: None,
            armed_plugin_ui_action: None,
            plugin_ui_bool_drafts: BTreeMap::new(),
            plugin_ui_str_drafts: BTreeMap::new(),
            plugin_ui_text_inputs: BTreeMap::new(),
            _subscriptions: vec![store_obs, search_sub, repo_sub],
        }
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
                FieldKind::Secret { .. } => {
                    self.plugin_ui_text_inputs.entry(key).or_insert_with(|| {
                        let placeholder = field
                            .placeholder
                            .clone()
                            .unwrap_or_else(|| "输入新密钥（留空保持不变）".to_string());
                        cx.new(|cx| {
                            InputState::new(window, cx)
                                .masked(true)
                                .placeholder(placeholder)
                        })
                    });
                }
                _ => {
                    self.plugin_ui_text_inputs.entry(key).or_insert_with(|| {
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
                    });
                }
            }
        }
    }

    fn render_group_header(title: &str, count: usize, cx: &App) -> impl IntoElement {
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

        let (
            installed_raw,
            slots_count,
            catalog_raw,
            sources_count,
            sources_drawer_open,
            syncing,
            approval,
            update_count,
        ) = {
            let model = self.store.read(cx).model();
            (
                model.local_plugins().installed.clone(),
                model.local_plugins().exclusive_slots.len(),
                model.remote_catalog().catalog.clone(),
                model.plugin_sources().len(),
                model.is_plugin_sources_drawer_open(),
                model.is_catalog_syncing(),
                model.pending_approval().cloned(),
                model.local_plugins().update_count,
            )
        };

        let enabled_count = installed_raw.iter().filter(|p| p.enabled).count();
        let total_installed = installed_raw.len();
        let failed_installed_count = installed_raw
            .iter()
            .filter(|p| matches!(p.state_label.as_str(), "加载失败" | "已隔离" | "已拒绝"))
            .count();
        let pending_trust_count = installed_raw
            .iter()
            .filter(|p| !p.pending_reasons.is_empty())
            .count();
        let installed_readout_tone = if failed_installed_count > 0 {
            StatusTone::Err
        } else if pending_trust_count > 0 || enabled_count < total_installed {
            StatusTone::Warn
        } else {
            StatusTone::Neutral
        };
        let attention_count = update_count + pending_trust_count + usize::from(approval.is_some());

        // 遵循 The Fixed Position Rule：仅在搜索词或已安装插件 ID 集合变化时重排，
        // 切换启用/停用 Switch 绝不把另一行滑到指针下方导致误触。
        let needle = self.search_query.trim().to_ascii_lowercase();
        let mut installed: Vec<InstalledPluginRow> = installed_raw
            .into_iter()
            .filter(|p| {
                needle.is_empty()
                    || p.id.to_ascii_lowercase().contains(&needle)
                    || p.name.to_ascii_lowercase().contains(&needle)
                    || p.slots
                        .iter()
                        .any(|s| s.to_ascii_lowercase().contains(&needle))
            })
            .collect();
        let mut id_set: Vec<String> = installed.iter().map(|p| p.id.clone()).collect();
        id_set.sort();
        let cur_sig = (needle.clone(), id_set);
        if self.frozen_installed_sig != cur_sig {
            installed.sort_by(|a, b| {
                let rank = |p: &InstalledPluginRow| -> u8 {
                    if !p.pending_reasons.is_empty() {
                        0
                    } else if matches!(p.update, Some(PluginUpdateStatus::UpdateAvailable { .. })) {
                        1
                    } else if p.enabled {
                        2
                    } else {
                        3
                    }
                };
                rank(a).cmp(&rank(b)).then_with(|| {
                    a.name
                        .to_ascii_lowercase()
                        .cmp(&b.name.to_ascii_lowercase())
                })
            });
            self.frozen_installed_order = installed.iter().map(|p| p.id.clone()).collect();
            self.frozen_installed_sig = cur_sig;
        } else {
            let order_index: std::collections::HashMap<&str, usize> = self
                .frozen_installed_order
                .iter()
                .enumerate()
                .map(|(ix, id)| (id.as_str(), ix))
                .collect();
            installed.sort_by_key(|p| {
                order_index
                    .get(p.id.as_str())
                    .copied()
                    .unwrap_or(usize::MAX)
            });
        }

        let active_source_filter = self.source_filter.as_deref();
        let catalog: Vec<_> = catalog_raw
            .into_iter()
            .filter(|row| {
                active_source_filter.is_none_or(|src| row.source_id == src)
                    && (needle.is_empty()
                        || row.entry.id.to_ascii_lowercase().contains(&needle)
                        || row.entry.name.to_ascii_lowercase().contains(&needle)
                        || row.entry.description.to_ascii_lowercase().contains(&needle)
                        || row
                            .entry
                            .slots
                            .iter()
                            .any(|s| s.slot.to_ascii_lowercase().contains(&needle)))
            })
            .collect();

        // 抽屉快照与 Presence 退场动画
        let active_drawer = if let Some(dialog) = approval.clone() {
            Some(PluginDrawerSnapshot::Approval(dialog))
        } else if sources_drawer_open {
            Some(PluginDrawerSnapshot::Sources)
        } else {
            selected_plugin_id.as_deref().and_then(|pid| {
                self.store
                    .read(cx)
                    .model()
                    .local_plugins()
                    .installed
                    .iter()
                    .find(|p| p.id == pid)
                    .cloned()
                    .map(PluginDrawerSnapshot::Plugin)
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
        let drawer_el = if let Some(ref snap) = active_drawer {
            Some(match snap {
                PluginDrawerSnapshot::Approval(d) => self
                    .render_approval_drawer(d, false, drawer_progress, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Plugin(p) => self
                    .render_plugin_detail_drawer(p, false, drawer_progress, window, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Sources => self
                    .render_sources_drawer(false, drawer_progress, window, cx)
                    .into_any_element(),
            })
        } else if drawer_presence.should_render() {
            self.last_drawer_snapshot.as_ref().map(|snap| match snap {
                PluginDrawerSnapshot::Approval(d) => self
                    .render_approval_drawer(d, true, drawer_progress, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Plugin(p) => self
                    .render_plugin_detail_drawer(p, true, drawer_progress, window, cx)
                    .into_any_element(),
                PluginDrawerSnapshot::Sources => self
                    .render_sources_drawer(true, drawer_progress, window, cx)
                    .into_any_element(),
            })
        } else {
            None
        };

        let store_sync = self.store.clone();
        let store_sources = self.store.clone();
        let store_safe_upd = self.store.clone();
        let filter_items = vec![
            SegmentItem::new(PluginsFilter::All.id(), PluginsFilter::All.label()),
            SegmentItem::new(
                PluginsFilter::Installed.id(),
                PluginsFilter::Installed.label(),
            ),
            SegmentItem::new(PluginsFilter::Slots.id(), PluginsFilter::Slots.label()),
            SegmentItem::new(PluginsFilter::Catalog.id(), PluginsFilter::Catalog.label()),
        ];

        let mut head = PageHead::new(enabled_count.to_string())
            .readout_denominator(total_installed.to_string())
            .readout_unit("已启用插件")
            .readout_tone(installed_readout_tone)
            .kv(PageHeadKv::new("核心槽位", format!("{slots_count} 槽位")))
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
                SegmentedUnderline::new("plugins-filter-tabs", filter_items, self.filter.id())
                    .on_select(cx.listener(|this, id: &SharedString, _, cx| {
                        this.filter = PluginsFilter::from_id(id.as_ref());
                        cx.notify();
                    })),
            )
            .control(div().w(px_to_rems(164.0)).child(
                FilterInput::filter("plugins-search-input", &self.search_input).prefix_icon(None),
            ))
            .control(
                ZpButton::new("plugins-open-sources-drawer")
                    .ghost()
                    .small()
                    .label(format!("订阅源 ({sources_count})"))
                    .on_click(move |_, _, cx| {
                        store_sources.update(cx, |s, cx| s.open_plugin_sources_drawer(cx));
                    }),
            );
        if update_count > 0 {
            head = head.control(
                ZpButton::new("plugins-batch-safe-update")
                    .secondary()
                    .small()
                    .label(format!("安全更新 ({update_count})"))
                    .on_click(move |_, _, cx| {
                        store_safe_upd.update(cx, |s, cx| s.batch_safe_update_plugins_flow(cx));
                    }),
            );
        }
        head = head.control(
            ZpButton::new("plugins-sync-catalog")
                .small()
                .fixed_width(px_to_rems(92.0).to_pixels(window.rem_size()))
                .disabled(syncing)
                .icon(IconName::RefreshCw)
                .label(if syncing {
                    "同步中…"
                } else {
                    "同步索引"
                })
                .on_click(move |_, _, cx| {
                    store_sync.update(cx, |s, cx| s.sync_plugins(true, true, cx));
                }),
        );

        let repo_bar = h_flex()
            .id("plugins-repo-install-bar")
            .w_full()
            .h(px_to_rems(44.0))
            .flex_shrink_0()
            .px(tokens.spacing.xl)
            .bg(c.bench)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        svg()
                            .path("icons/box.svg")
                            .size(px_to_rems(14.0))
                            .text_color(c.ink_3)
                            .flex_shrink_0(),
                    )
                    .child(div().flex_1().min_w_0().child(ZpInput::new(
                        "plugins-repo-install-input",
                        &self.repo_install_input,
                    )))
                    .when_some(self.repo_install_error.clone(), |el, err| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.err_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(err),
                        )
                    })
                    .when_some(self.source_filter.clone(), |el, src| {
                        el.child(
                            ZpButton::new("plugins-clear-source-filter")
                                .ghost()
                                .small()
                                .label(format!("源：{src} ×"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.source_filter = None;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                ZpButton::new("plugins-preview-repo-install")
                    .small()
                    .fixed_width(px_to_rems(108.0).to_pixels(window.rem_size()))
                    .label("仓库直装预览")
                    .on_click(cx.listener(|this, _, window, cx| {
                        let raw = this.repo_install_input.read(cx).value().to_string();
                        let res = this
                            .store
                            .update(cx, |s, cx| s.preview_install_repo_flow(raw, cx));
                        match res {
                            Ok(()) => {
                                this.repo_install_error = None;
                                this.repo_install_input
                                    .update(cx, |st, cx| st.set_value("", window, cx));
                            }
                            Err(err) => {
                                this.repo_install_error = Some(SharedString::from(err));
                            }
                        }
                        cx.notify();
                    })),
            );

        let show_slots =
            matches!(self.filter, PluginsFilter::All | PluginsFilter::Slots) && needle.is_empty();
        let show_installed = matches!(self.filter, PluginsFilter::All | PluginsFilter::Installed);
        let show_catalog = matches!(self.filter, PluginsFilter::All | PluginsFilter::Catalog);

        let mut list_body = v_flex()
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
            );

        if show_slots {
            list_body = list_body.child(self.render_slots_and_pipeline_section(cx));
        }

        if show_installed {
            list_body =
                list_body.child(Self::render_group_header("已安装插件", installed.len(), cx));
            if installed.is_empty() {
                list_body = list_body.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xl)
                        .border_b_1()
                        .border_color(c.line)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if needle.is_empty() {
                            "尚未安装外部插件，可在下方插件目录浏览安装。"
                        } else {
                            "当前筛选条件下没有已安装插件。"
                        }),
                );
            } else {
                for plugin in installed {
                    let pid = plugin.id.clone();
                    let host = plugin.host;
                    let enabled = plugin.enabled;
                    let is_selected = selected_plugin_id.as_deref() == Some(pid.as_str());
                    let has_update = matches!(
                        plugin.update,
                        Some(PluginUpdateStatus::UpdateAvailable { .. })
                    );
                    let needs_trust = !plugin.pending_reasons.is_empty();
                    let store_click = self.store.clone();
                    let pid_click = pid.clone();
                    let store_toggle = self.store.clone();
                    let pid_toggle = pid.clone();

                    let status_badge = if needs_trust {
                        Some(("待信任", c.warn_fg))
                    } else if has_update {
                        Some(("可更新", c.warn_fg))
                    } else if plugin.pinned {
                        Some(("已锁定", c.ink_3))
                    } else {
                        None
                    };

                    let middle = h_flex()
                        .items_center()
                        .gap(tokens.spacing.md)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format!("v{}", plugin.version)),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(host.label()),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(format_slots_label(&plugin.slots)),
                        )
                        .when_some(status_badge, |this, (text, color)| {
                            this.child(
                                div()
                                    .text_color(color)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(text),
                            )
                        });

                    let trailing = h_flex()
                        .items_center()
                        .gap(tokens.spacing.md)
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            Switch::new(SharedString::from(format!("plugins-row-switch-{pid}")))
                                .small()
                                .checked(enabled)
                                .accessibility_label(format!("切换插件 {pid}"))
                                .on_change(move |&next, _, cx| {
                                    store_toggle.update(cx, |s, cx| {
                                        s.set_plugin_enabled_flow(
                                            pid_toggle.clone(),
                                            host,
                                            next,
                                            cx,
                                        );
                                    });
                                }),
                        )
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .size(px_to_rems(13.0))
                                .text_color(c.ink_3),
                        );

                    list_body = list_body.child(
                        ListRow::new(
                            SharedString::from(format!("plugins-installed-row-{pid}")),
                            plugin.name,
                        )
                        .subtitle(pid)
                        .selected(is_selected)
                        .unused(!enabled)
                        .leading(
                            svg()
                                .path("icons/plug.svg")
                                .size(px_to_rems(16.0))
                                .text_color(if enabled { c.ink } else { c.ink_3 })
                                .flex_shrink_0(),
                        )
                        .middle(middle)
                        .trailing(trailing)
                        .on_click(move |_, _, cx| {
                            store_click.update(cx, |s, cx| s.click_plugin_row(&pid_click, cx));
                        }),
                    );
                }
            }
        }

        if show_catalog {
            list_body =
                list_body.child(Self::render_group_header("远端插件目录", catalog.len(), cx));
            if catalog.is_empty() {
                list_body = list_body.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xl)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child(if needle.is_empty() {
                            "暂无可安装的目录插件，点击右上角「同步索引」拉取最新清单。"
                        } else {
                            "未找到匹配的目录插件。"
                        }),
                );
            } else {
                for row in catalog {
                    let entry_id = row.entry.id.clone();
                    let source_id = row.source_id.clone();
                    let host = row.host;
                    let installed_flag = row.installed;
                    let incompatible = row.incompatible.clone();
                    let store_install = self.store.clone();
                    let id_install = entry_id.clone();

                    let desc = incompatible
                        .clone()
                        .unwrap_or_else(|| row.entry.description.clone());
                    let slots_text = row
                        .entry
                        .slots
                        .iter()
                        .map(|s| slot_display_label(s.slot.as_str()))
                        .collect::<Vec<_>>()
                        .join("、");

                    let middle = h_flex()
                        .items_center()
                        .gap(tokens.spacing.md)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format!("v{}", row.entry.version)),
                        )
                        .when(!slots_text.is_empty(), |this| {
                            this.child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(slots_text),
                            )
                        })
                        .when(row.new_in_registry, |this| {
                            this.child(
                                div()
                                    .text_color(c.warn_fg)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("新上架"),
                            )
                        });

                    let trailing = div()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "plugins-catalog-install-{entry_id}"
                            )))
                            .small()
                            .fixed_width(px(80.0))
                            .disabled(installed_flag || incompatible.is_some())
                            .label(if installed_flag {
                                "已安装"
                            } else {
                                "安装预览"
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
                        );

                    list_body = list_body.child(
                        ListRow::new(
                            SharedString::from(format!("plugins-catalog-row-{entry_id}")),
                            row.entry.name,
                        )
                        .subtitle_sans(desc)
                        .leading(
                            svg()
                                .path("icons/box.svg")
                                .size(px_to_rems(16.0))
                                .text_color(c.ink_3)
                                .flex_shrink_0(),
                        )
                        .middle(middle)
                        .trailing(trailing),
                    );
                }
            }
        }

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
