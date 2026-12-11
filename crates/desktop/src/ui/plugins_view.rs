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
use zenpie_api::{PluginUpdateStatus, ProtocolConfig, ProtocolLossyMode};
use zenpie_decl::{ActionStyle, FieldKind, StatusTone as DeclStatusTone};

use crate::plugins::{ApprovalDialogModel, InstalledPluginRow};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, FilterInput, ListRow, OverflowTooltipText, PageHead, PageHeadKv, SegmentItem,
    SegmentedUnderline, StatusTone, ZpButton, ZpInput, smart_truncate_path, truncate_sha_safe,
};
use crate::ui::state::{DangerAction, DangerClickOutcome, DesktopStore};

const PLUGINS_KEY_CONTEXT: &str = "ZenPiePlugins";

actions!(zenpie_plugins, [ClosePluginsDrawer, FocusPluginsSearch]);

/// 注册顶层插件页快捷键（`Esc` 关闭详情抽屉，`/` 聚焦插件搜索框）。
pub fn bind_plugins_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new("escape", ClosePluginsDrawer, Some(PLUGINS_KEY_CONTEXT)),
        KeyBinding::new("/", FocusPluginsSearch, Some("ZenPiePlugins && !Input")),
    ]);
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
}

/// 顶层「插件」全宽视图。
pub struct PluginsView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    filter: PluginsFilter,
    search_input: Entity<InputState>,
    search_query: String,
    scroll_handle: ScrollHandle,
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

        let store_obs = cx.observe(&store, |_, _, cx| cx.notify());
        let search_sub = cx.subscribe(&search_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });

        Self {
            store,
            focus_handle,
            filter: PluginsFilter::All,
            search_input,
            search_query: String::new(),
            scroll_handle: ScrollHandle::new(),
            last_drawer_snapshot: None,
            armed_plugin_ui_action: None,
            plugin_ui_bool_drafts: BTreeMap::new(),
            plugin_ui_str_drafts: BTreeMap::new(),
            plugin_ui_text_inputs: BTreeMap::new(),
            _subscriptions: vec![store_obs, search_sub],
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
                    .text_color(c.ink_4)
                    .zp_text(tokens.typography.mono, &fonts)
                    .zp_tabular_nums()
                    .child(count.to_string()),
            )
    }

    fn render_slots_and_pipeline_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let (mcp_enabled, skills_enabled, slots, pipeline, protocol) = {
            let model = self.store.read(cx).model();
            (
                model.is_mcp_enabled(),
                model.is_skills_enabled(),
                model.local_plugins().exclusive_slots.clone(),
                model.effective_pipeline_status(),
                model.protocol_status().clone(),
            )
        };

        let store_mcp = self.store.clone();
        let store_skills = self.store.clone();
        let mut root = v_flex()
            .id("plugins-slots-section")
            .w_full()
            .child(Self::render_group_header(
                "核心内置与独占槽位",
                2 + slots.len(),
                cx,
            ))
            .child(
                h_flex()
                    .id("plugins-hub-mcp")
                    .w_full()
                    .h(tokens.height.list_row)
                    .px(tokens.spacing.xl)
                    .bg(c.bench)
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
                            .gap(tokens.spacing.md)
                            .child(
                                svg()
                                    .path("icons/box.svg")
                                    .size(px_to_rems(16.0))
                                    .text_color(if mcp_enabled { c.ink } else { c.ink_3 })
                                    .flex_shrink_0(),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(tokens.spacing.xxs)
                                    .child(
                                        div()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.name, &fonts)
                                            .child("内置 MCP Hub"),
                                    )
                                    .child(
                                        div()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("统一代理远程 MCP 服务与内置联网搜索工具"),
                                    ),
                            ),
                    )
                    .child(
                        Switch::new("plugins-hub-mcp-switch")
                            .small()
                            .checked(mcp_enabled)
                            .accessibility_label("切换内置 MCP Hub")
                            .on_change(move |&next, _, cx| {
                                store_mcp.update(cx, |s, cx| s.set_mcp_enabled(next, cx));
                            }),
                    ),
            )
            .child(
                h_flex()
                    .id("plugins-hub-skills")
                    .w_full()
                    .h(tokens.height.list_row)
                    .px(tokens.spacing.xl)
                    .bg(c.bench)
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
                            .gap(tokens.spacing.md)
                            .child(
                                Icon::new(IconName::BookOpen)
                                    .size(px_to_rems(16.0))
                                    .text_color(if skills_enabled { c.ink } else { c.ink_3 }),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(tokens.spacing.xxs)
                                    .child(
                                        div()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.name, &fonts)
                                            .child("内置 Skills Hub"),
                                    )
                                    .child(
                                        div()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child("管理本机技能索引与按 Agent 隔离落盘"),
                                    ),
                            ),
                    )
                    .child(
                        Switch::new("plugins-hub-skills-switch")
                            .small()
                            .checked(skills_enabled)
                            .accessibility_label("切换内置 Skills Hub")
                            .on_change(move |&next, _, cx| {
                                store_skills.update(cx, |s, cx| s.set_skills_enabled(next, cx));
                            }),
                    ),
            );

        for slot in slots {
            let slot_name = slot.slot.clone();
            let slot_host = slot.host;
            let active_id = slot
                .active_id
                .clone()
                .unwrap_or_else(|| "内置默认".to_string());
            let mut right_el = h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(tokens.spacing.xs);
            if slot.candidates.len() > 1 {
                for cand in slot.candidates {
                    let is_cur = slot.active_id.as_deref() == Some(cand.as_str());
                    let store_sw = self.store.clone();
                    let cand_id = cand.clone();
                    let sname = slot_name.clone();
                    right_el = right_el.child(
                        ZpButton::new(SharedString::from(format!(
                            "plugins-slot-{slot_name}-{cand}"
                        )))
                        .small()
                        .ghost()
                        .selected(is_cur)
                        .label(cand)
                        .on_click(move |_, _, cx| {
                            store_sw.update(cx, |s, cx| {
                                s.switch_exclusive_slot_flow(
                                    cand_id.clone(),
                                    sname.clone(),
                                    slot_host,
                                    cx,
                                );
                            });
                        }),
                    );
                }
            } else {
                right_el = right_el.child(
                    div()
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(active_id),
                );
            }

            root = root.child(
                h_flex()
                    .id(SharedString::from(format!("plugins-slot-row-{slot_name}")))
                    .w_full()
                    .h(tokens.height.dense_row)
                    .px(tokens.spacing.xl)
                    .bg(c.bench)
                    .border_b_1()
                    .border_color(c.line)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.lg)
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(format!("slot:{slot_name}")),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child(slot_host.label()),
                            ),
                    )
                    .child(right_el),
            );
        }

        // 中间件管线与协议转换
        let mw_len = pipeline.middlewares.len();
        for (ix, mw) in pipeline.middlewares.iter().enumerate() {
            let pid = mw.plugin_id.clone();
            let enabled = mw.enabled;
            let store_up = self.store.clone();
            let store_down = self.store.clone();
            let store_toggle = self.store.clone();
            let pid_toggle = pid.clone();
            let status_text = if mw.requests_processed > 0 {
                format!("已处理 {} 次", mw.requests_processed)
            } else if mw.active {
                "运行中".to_string()
            } else {
                "未启用".to_string()
            };

            root = root.child(
                h_flex()
                    .id(SharedString::from(format!("plugins-mw-{pid}")))
                    .w_full()
                    .h(tokens.height.dense_row)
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
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("中间件"),
                            )
                            .child(
                                div()
                                    .text_color(c.ink)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .child(pid.clone()),
                            )
                            .child(
                                div()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .zp_tabular_nums()
                                    .child(status_text),
                            ),
                    )
                    .child(
                        h_flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new(SharedString::from(format!("plugins-mw-up-{pid}")))
                                    .ghost()
                                    .small()
                                    .disabled(ix == 0)
                                    .label("上移")
                                    .on_click(move |_, _, cx| {
                                        store_up.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                |cfg| {
                                                    if ix > 0 && ix < cfg.middlewares.len() {
                                                        cfg.middlewares.swap(ix - 1, ix);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                ZpButton::new(SharedString::from(format!("plugins-mw-down-{pid}")))
                                    .ghost()
                                    .small()
                                    .disabled(ix + 1 >= mw_len)
                                    .label("下移")
                                    .on_click(move |_, _, cx| {
                                        store_down.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                |cfg| {
                                                    if ix + 1 < cfg.middlewares.len() {
                                                        cfg.middlewares.swap(ix, ix + 1);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Switch::new(SharedString::from(format!("plugins-mw-toggle-{pid}")))
                                    .small()
                                    .checked(enabled)
                                    .accessibility_label(format!("切换中间件 {pid}"))
                                    .on_change(move |&next, _, cx| {
                                        store_toggle.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                |cfg| {
                                                    if let Some(m) = cfg
                                                        .middlewares
                                                        .iter_mut()
                                                        .find(|m| m.plugin_id == pid_toggle)
                                                    {
                                                        m.enabled = next;
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ),
            );
        }

        // 协议转换策略行
        let cur_proto = protocol.config.clone();
        let store_lossy = self.store.clone();
        let cfg_lossy = cur_proto.clone();
        let store_hdr = self.store.clone();
        let cfg_hdr = cur_proto.clone();
        root.child(
            h_flex()
                .id("plugins-protocol-row")
                .w_full()
                .h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .bg(c.bench)
                .border_b_1()
                .border_color(c.line)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.md)
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("协议转换"),
                        )
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(
                                    protocol
                                        .active_plugin
                                        .unwrap_or_else(|| "内置四协议转换".to_string()),
                                ),
                        ),
                )
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.lg)
                        .child(
                            SegmentedUnderline::new(
                                "plugins-protocol-lossy",
                                vec![
                                    SegmentItem::new("best_effort", "尽力兼容"),
                                    SegmentItem::new("strict", "严格校验"),
                                ],
                                cur_proto.lossy_mode.as_str(),
                            )
                            .on_select(
                                move |val: &SharedString, _, cx| {
                                    let mut next = cfg_lossy.clone();
                                    next.lossy_mode = ProtocolLossyMode::parse(val.as_ref())
                                        .unwrap_or(ProtocolLossyMode::BestEffort);
                                    store_lossy.update(cx, |s, cx| s.save_protocol_flow(next, cx));
                                },
                            ),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("告警头"),
                                )
                                .child(
                                    Switch::new("plugins-protocol-warn-header")
                                        .small()
                                        .checked(cur_proto.expose_warning_header)
                                        .accessibility_label("响应头暴露降级告警")
                                        .on_change(move |&next, _, cx| {
                                            let mut cfg: ProtocolConfig = cfg_hdr.clone();
                                            cfg.expose_warning_header = next;
                                            store_hdr
                                                .update(cx, |s, cx| s.save_protocol_flow(cfg, cx));
                                        }),
                                ),
                        ),
                ),
        )
    }

    fn render_approval_drawer(
        &self,
        dialog: &ApprovalDialogModel,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let store_confirm = self.store.clone();
        let store_cancel = self.store.clone();
        let store_close = self.store.clone();

        let version_transition = match &dialog.from_version {
            Some(from) => format!("v{from} → v{}", dialog.to_version),
            None => format!("首次安装 v{}", dialog.to_version),
        };
        let mut body = vec![
            v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .border_b_1()
                .border_color(if dialog.high_risk_amber {
                    c.warn_line
                } else {
                    c.line
                })
                .bg(if dialog.high_risk_amber {
                    c.warn_soft
                } else {
                    c.bench
                })
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(if dialog.high_risk_amber {
                            c.warn_fg
                        } else {
                            c.ink
                        })
                        .zp_text(tokens.typography.name, &fonts)
                        .child(dialog.permission_summary()),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(format!("{version_transition} · {}", dialog.kind)),
                )
                .into_any_element(),
            v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.xs)
                .child(detail_kv(
                    "联合校验（SHA-256）",
                    truncate_sha_safe(&dialog.new_combined_sha256),
                    true,
                    cx,
                ))
                .child(detail_kv(
                    "安装包校验（SHA-256）",
                    truncate_sha_safe(&dialog.package_sha256),
                    true,
                    cx,
                ))
                .child(detail_kv("来源仓库", dialog.repository.clone(), true, cx))
                .into_any_element(),
        ];

        if !dialog.permission_diffs.is_empty() {
            let mut diff_box = v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .gap(tokens.spacing.xs)
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("新增权限清单"),
                );
            for (ix, line) in dialog.permission_diffs.iter().enumerate() {
                diff_box = diff_box.child(
                    h_flex()
                        .w_full()
                        .items_baseline()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(format!("+ {}", line.category)),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("plugins-approval-diff-{ix}")),
                                smart_truncate_path(&line.value, 40),
                            )
                            .full_text(line.value.clone())
                            .role(tokens.typography.mono)
                            .color(c.ink)
                            .flex_1(),
                        ),
                );
            }
            body.push(diff_box.into_any_element());
        }

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_end()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("plugins-approval-cancel")
                    .ghost()
                    .label("取消")
                    .on_click(move |_, _, cx| {
                        store_cancel.update(cx, |s, cx| {
                            let _ = s.handle_escape(cx);
                        });
                    }),
            )
            .child(
                ZpButton::new("plugins-approval-confirm")
                    .primary()
                    .label(dialog.primary_action)
                    .on_click(move |_, _, cx| {
                        store_confirm.update(cx, |s, cx| s.apply_plugin_approval_flow(cx));
                    }),
            );

        let mut drawer = DetailDrawer::new("plugins-approval-drawer", "插件权限确认")
            .subtitle(dialog.plugin_id.clone())
            .content_key(format!("approval:{}", dialog.plugin_id))
            .closing(closing)
            .footer(footer)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| {
                    let _ = s.handle_escape(cx);
                });
            });
        for item in body {
            drawer = drawer.child(item);
        }
        drawer
    }

    fn render_plugin_detail_drawer(
        &self,
        plugin: &InstalledPluginRow,
        closing: bool,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let plugin_id = plugin.id.clone();
        let host = plugin.host;
        let enabled = plugin.enabled;
        let pinned = plugin.pinned;
        let has_update = matches!(
            plugin.update,
            Some(PluginUpdateStatus::UpdateAvailable { .. })
        );
        let pending_sha = if !plugin.pending_reasons.is_empty() {
            plugin.sha256.clone()
        } else {
            None
        };
        let danger = DangerAction::RemovePlugin {
            id: plugin_id.clone(),
            host,
        };
        let armed = self.store.read(cx).model().is_danger_armed(&danger);
        let entry = self.store.read(cx).model().plugin_ui(&plugin_id).cloned();

        let store_close = self.store.clone();
        let store_toggle = self.store.clone();
        let id_toggle = plugin_id.clone();
        let store_pin = self.store.clone();
        let id_pin = plugin_id.clone();
        let store_reload = self.store.clone();
        let id_reload = plugin_id.clone();
        let store_rollback = self.store.clone();
        let id_rollback = plugin_id.clone();
        let store_upd = self.store.clone();
        let id_upd = plugin_id.clone();
        let store_confirm = self.store.clone();
        let id_confirm = plugin_id.clone();
        let store_remove = self.store.clone();

        // 顶部元信息与快捷生命周期操作
        let mut sections: Vec<gpui_kit::AnyElement> = vec![
            v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .border_b_1()
                .border_color(c.line)
                .gap(tokens.spacing.sm)
                .child(detail_kv("运行宿主", host.label().to_string(), false, cx))
                .child(detail_kv(
                    "当前版本",
                    format!("v{}", plugin.version),
                    true,
                    cx,
                ))
                .child(detail_kv("执行形态", plugin.kind.clone(), true, cx))
                .child(detail_kv("能力槽位", plugin.slots.join(", "), true, cx))
                .child(detail_kv("来源", plugin.source.clone(), true, cx))
                .child(
                    h_flex()
                        .w_full()
                        .pt(tokens.spacing.xs)
                        .flex_wrap()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .child(
                                    Switch::new(SharedString::from(format!(
                                        "plugins-drawer-toggle-{plugin_id}"
                                    )))
                                    .small()
                                    .checked(enabled)
                                    .accessibility_label(format!("切换插件 {plugin_id}"))
                                    .on_change(
                                        move |&next, _, cx| {
                                            store_toggle.update(cx, |s, cx| {
                                                s.set_plugin_enabled_flow(
                                                    id_toggle.clone(),
                                                    host,
                                                    next,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    div()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.control, &fonts)
                                        .child(if enabled { "已启用" } else { "已停用" }),
                                ),
                        )
                        .when_some(pending_sha, |this, sha| {
                            this.child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-trust-{plugin_id}"
                                )))
                                .primary()
                                .small()
                                .label("确认信任")
                                .on_click(move |_, _, cx| {
                                    store_confirm.update(cx, |s, cx| {
                                        s.confirm_pending_plugin_flow(
                                            id_confirm.clone(),
                                            host,
                                            sha.clone(),
                                            cx,
                                        );
                                    });
                                }),
                            )
                        })
                        .when(has_update, |this| {
                            this.child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-update-{plugin_id}"
                                )))
                                .small()
                                .label("预览更新")
                                .on_click(move |_, _, cx| {
                                    store_upd.update(cx, |s, cx| {
                                        s.preview_plugin_update_flow(id_upd.clone(), host, cx);
                                    });
                                }),
                            )
                        })
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "plugins-drawer-pin-{plugin_id}"
                            )))
                            .ghost()
                            .small()
                            .label(if pinned {
                                "解锁版本"
                            } else {
                                "锁定版本"
                            })
                            .on_click(move |_, _, cx| {
                                store_pin.update(cx, |s, cx| {
                                    s.set_plugin_pinned_flow(id_pin.clone(), host, !pinned, cx);
                                });
                            }),
                        )
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "plugins-drawer-reload-{plugin_id}"
                            )))
                            .ghost()
                            .small()
                            .label("重载")
                            .on_click(move |_, _, cx| {
                                store_reload.update(cx, |s, cx| {
                                    s.reload_plugin_flow(id_reload.clone(), host, cx);
                                });
                            }),
                        )
                        .when(plugin.can_rollback, |this| {
                            this.child(
                                ZpButton::new(SharedString::from(format!(
                                    "plugins-drawer-rollback-{plugin_id}"
                                )))
                                .ghost()
                                .small()
                                .label("回退版本")
                                .on_click(move |_, _, cx| {
                                    store_rollback.update(cx, |s, cx| {
                                        s.rollback_plugin_flow(id_rollback.clone(), host, cx);
                                    });
                                }),
                            )
                        }),
                )
                .into_any_element(),
        ];

        // 声明式状态与配置表单（zenpie-decl 1.1）
        if let Some(entry) = entry {
            let mut ui_sec = v_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("运行状态与配置"),
                );

            if entry.loading {
                ui_sec = ui_sec.child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("正在加载插件声明与状态…"),
                );
            } else if let Some(err) = entry.error {
                ui_sec = ui_sec.child(
                    div()
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.control, &fonts)
                        .child(err),
                );
            } else {
                let describe = entry.describe.clone();
                let status_view = entry
                    .status_view
                    .clone()
                    .or_else(|| describe.as_ref().and_then(|d| d.status.clone()));
                if let Some(sv) = status_view {
                    if let Some(summary) = sv.summary {
                        let tone_color = match sv.tone {
                            DeclStatusTone::Warn => c.warn_fg,
                            DeclStatusTone::Error => c.err_fg,
                            _ => c.ink_2,
                        };
                        ui_sec = ui_sec.child(
                            div()
                                .text_color(tone_color)
                                .zp_text(tokens.typography.control, &fonts)
                                .child(summary),
                        );
                    }
                    for item in sv.items {
                        ui_sec = ui_sec.child(detail_kv(&item.label, item.value, item.mono, cx));
                    }
                }
                if let Some(schema) = describe.as_ref().and_then(|d| d.config_schema.as_ref()) {
                    let module = schema
                        .module
                        .clone()
                        .unwrap_or_else(|| "default".to_string());
                    for field in &schema.fields {
                        let fkey = field.key.clone();
                        let flabel = if field.label.is_empty() {
                            field.key.clone()
                        } else {
                            field.label.clone()
                        };
                        let mk = (plugin_id.clone(), fkey.clone());
                        match &field.kind {
                            FieldKind::Bool => {
                                let checked = self
                                    .plugin_ui_bool_drafts
                                    .get(&mk)
                                    .copied()
                                    .unwrap_or(false);
                                let mk_c = mk.clone();
                                ui_sec = ui_sec.child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            div()
                                                .text_color(c.ink_2)
                                                .zp_text(tokens.typography.control, &fonts)
                                                .child(flabel.clone()),
                                        )
                                        .child(
                                            Switch::new(SharedString::from(format!(
                                                "plugins-pui-bool-{plugin_id}-{fkey}"
                                            )))
                                            .small()
                                            .checked(checked)
                                            .accessibility_label(flabel)
                                            .on_change(cx.listener(move |this, &next, _, cx| {
                                                this.plugin_ui_bool_drafts
                                                    .insert(mk_c.clone(), next);
                                                cx.notify();
                                            })),
                                        ),
                                );
                            }
                            FieldKind::Select { options } => {
                                let active_val = self
                                    .plugin_ui_str_drafts
                                    .get(&mk)
                                    .cloned()
                                    .or_else(|| options.first().map(|o| o.value.clone()))
                                    .unwrap_or_default();
                                let seg_items: Vec<SegmentItem> = options
                                    .iter()
                                    .map(|o| {
                                        SegmentItem::new(
                                            o.value.clone(),
                                            if o.label.is_empty() {
                                                o.value.clone()
                                            } else {
                                                o.label.clone()
                                            },
                                        )
                                    })
                                    .collect();
                                let mk_c = mk.clone();
                                ui_sec = ui_sec.child(
                                    v_flex()
                                        .w_full()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            div()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(flabel),
                                        )
                                        .child(
                                            SegmentedUnderline::new(
                                                SharedString::from(format!(
                                                    "plugins-pui-sel-{plugin_id}-{fkey}"
                                                )),
                                                seg_items,
                                                active_val,
                                            )
                                            .on_select(cx.listener(
                                                move |this, sel: &SharedString, _, cx| {
                                                    this.plugin_ui_str_drafts
                                                        .insert(mk_c.clone(), sel.to_string());
                                                    cx.notify();
                                                },
                                            )),
                                        ),
                                );
                            }
                            _ => {
                                if let Some(inp) = self.plugin_ui_text_inputs.get(&mk) {
                                    ui_sec = ui_sec.child(
                                        v_flex()
                                            .w_full()
                                            .gap(tokens.spacing.xs)
                                            .child(
                                                div()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child(flabel),
                                            )
                                            .child(ZpInput::new(
                                                SharedString::from(format!(
                                                    "plugins-pui-in-{plugin_id}-{fkey}"
                                                )),
                                                inp,
                                            )),
                                    );
                                }
                            }
                        }
                    }

                    let pid_save = plugin_id.clone();
                    let fields_save = schema.fields.clone();
                    ui_sec = ui_sec.child(
                        h_flex().w_full().justify_end().child(
                            ZpButton::new(SharedString::from(format!(
                                "plugins-pui-save-{plugin_id}"
                            )))
                            .primary()
                            .small()
                            .label("保存插件设置")
                            .on_click(cx.listener(
                                move |this, _, window, cx| {
                                    let mut map = serde_json::Map::new();
                                    let mut secrets = Vec::new();
                                    for f in &fields_save {
                                        let mk = (pid_save.clone(), f.key.clone());
                                        match f.kind {
                                            FieldKind::Bool => {
                                                let val = this
                                                    .plugin_ui_bool_drafts
                                                    .get(&mk)
                                                    .copied()
                                                    .unwrap_or(false);
                                                map.insert(f.key.clone(), Value::Bool(val));
                                            }
                                            FieldKind::Select { .. } => {
                                                if let Some(val) =
                                                    this.plugin_ui_str_drafts.get(&mk)
                                                {
                                                    map.insert(
                                                        f.key.clone(),
                                                        Value::String(val.clone()),
                                                    );
                                                }
                                            }
                                            FieldKind::Secret { .. } => {
                                                if let Some(inp) =
                                                    this.plugin_ui_text_inputs.get(&mk)
                                                {
                                                    let s = inp.read(cx).value().trim().to_string();
                                                    if !s.is_empty() {
                                                        map.insert(f.key.clone(), Value::String(s));
                                                        secrets.push(inp.clone());
                                                    }
                                                }
                                            }
                                            _ => {
                                                if let Some(inp) =
                                                    this.plugin_ui_text_inputs.get(&mk)
                                                {
                                                    map.insert(
                                                        f.key.clone(),
                                                        Value::String(
                                                            inp.read(cx).value().to_string(),
                                                        ),
                                                    );
                                                }
                                            }
                                        }
                                    }
                                    this.store.update(cx, |s, cx| {
                                        s.save_plugin_ui_settings(
                                            pid_save.clone(),
                                            host,
                                            module.clone(),
                                            Value::Object(map),
                                            cx,
                                        );
                                    });
                                    for inp in secrets {
                                        inp.update(cx, |st, cx| st.set_value("", window, cx));
                                    }
                                },
                            )),
                        ),
                    );
                }

                // 声明式动作按钮
                let mut actions_all = Vec::new();
                if let Some(desc) = describe.as_ref() {
                    if let Some(schema) = &desc.config_schema {
                        actions_all.extend(schema.actions.clone());
                    }
                    actions_all.extend(desc.actions.clone());
                }
                if !actions_all.is_empty() {
                    let mut row = h_flex().w_full().flex_wrap().gap(tokens.spacing.sm);
                    for act in actions_all {
                        let aid = act.id.clone();
                        let pid_act = plugin_id.clone();
                        let is_danger = matches!(act.style, ActionStyle::Danger);
                        let act_armed = is_danger
                            && self.armed_plugin_ui_action.as_ref()
                                == Some(&(pid_act.clone(), aid.clone()));
                        let lbl = if act.label.is_empty() {
                            aid.clone()
                        } else {
                            act.label.clone()
                        };
                        let mut btn = ZpButton::new(SharedString::from(format!(
                            "plugins-pui-act-{plugin_id}-{aid}"
                        )))
                        .small()
                        .label(if act_armed {
                            format!("再次点击{lbl}")
                        } else {
                            lbl
                        });
                        btn = match act.style {
                            ActionStyle::Primary => btn.primary(),
                            ActionStyle::Danger if act_armed => btn.danger().confirm_pending(true),
                            ActionStyle::Danger => btn.ghost(),
                            _ => btn,
                        };
                        row = row.child(btn.on_click(cx.listener(move |this, _, _, cx| {
                            let key = (pid_act.clone(), aid.clone());
                            if is_danger && this.armed_plugin_ui_action.as_ref() != Some(&key) {
                                this.armed_plugin_ui_action = Some(key);
                                cx.notify();
                                return;
                            }
                            this.armed_plugin_ui_action = None;
                            this.store.update(cx, |s, cx| {
                                s.invoke_plugin_ui_action(
                                    pid_act.clone(),
                                    aid.clone(),
                                    serde_json::json!({}),
                                    cx,
                                );
                            });
                            cx.notify();
                        })));
                    }
                    ui_sec = ui_sec.child(row);
                }
            }
            sections.push(ui_sec.into_any_element());
        }

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(if armed {
                        "卸载将立即停止插件并移除安装包。"
                    } else {
                        "停用或卸载均不留后台残留进程。"
                    }),
            )
            .child(
                ZpButton::new(SharedString::from(format!(
                    "plugins-drawer-remove-{plugin_id}"
                )))
                .when(armed, |b| b.danger().confirm_pending(true))
                .when(!armed, ZpButton::ghost)
                .small()
                .label(if armed {
                    danger.confirm_label()
                } else {
                    "卸载插件"
                })
                .on_click(move |_, _, cx| {
                    let outcome = store_remove
                        .update(cx, |s, cx| s.trigger_danger_action(danger.clone(), cx));
                    if matches!(outcome, DangerClickOutcome::Confirmed(_)) {
                        store_remove.update(cx, |s, cx| s.close_plugin_drawer(cx));
                    }
                }),
            );

        let mut drawer = DetailDrawer::new("plugins-detail-drawer", plugin.name.clone())
            .subtitle(format!("{} · v{}", plugin.id, plugin.version))
            .content_key(format!("plugin:{}", plugin.id))
            .closing(closing)
            .footer(footer)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_plugin_drawer(cx));
            });
        for sec in sections {
            drawer = drawer.child(sec);
        }
        drawer
    }
}

fn detail_kv(label: &str, value: String, is_mono: bool, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    h_flex()
        .w_full()
        .min_w_0()
        .items_baseline()
        .justify_between()
        .gap(tokens.spacing.md)
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child(label.to_string()),
        )
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_color(c.ink_2)
                .zp_text(
                    if is_mono {
                        tokens.typography.mono
                    } else {
                        tokens.typography.control
                    },
                    &fonts,
                )
                .zp_tabular_nums()
                .child(value),
        )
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

        let (installed_raw, slots_count, catalog_raw, syncing, approval, update_count) = {
            let model = self.store.read(cx).model();
            (
                model.local_plugins().installed.clone(),
                model.local_plugins().exclusive_slots.len(),
                model.remote_catalog().catalog.clone(),
                model.is_catalog_syncing(),
                model.pending_approval().cloned(),
                model.local_plugins().update_count,
            )
        };

        let enabled_count = installed_raw.iter().filter(|p| p.enabled).count();
        let total_installed = installed_raw.len();
        let pending_trust_count = installed_raw
            .iter()
            .filter(|p| !p.pending_reasons.is_empty())
            .count();
        let attention_count = update_count + pending_trust_count + usize::from(approval.is_some());

        // 确定性排序：待信任/可更新优先 -> 已启用 -> 名称字典序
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

        let catalog: Vec<_> = catalog_raw
            .into_iter()
            .filter(|row| {
                needle.is_empty()
                    || row.entry.id.to_ascii_lowercase().contains(&needle)
                    || row.entry.name.to_ascii_lowercase().contains(&needle)
                    || row.entry.description.to_ascii_lowercase().contains(&needle)
                    || row
                        .entry
                        .slots
                        .iter()
                        .any(|s| s.slot.to_ascii_lowercase().contains(&needle))
            })
            .collect();

        // 抽屉快照与 Presence 退场动画
        let active_drawer = if let Some(dialog) = approval.clone() {
            Some(PluginDrawerSnapshot::Approval(dialog))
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
        let drawer_el = if let Some(ref snap) = active_drawer {
            Some(match snap {
                PluginDrawerSnapshot::Approval(d) => {
                    self.render_approval_drawer(d, false, cx).into_any_element()
                }
                PluginDrawerSnapshot::Plugin(p) => self
                    .render_plugin_detail_drawer(p, false, cx)
                    .into_any_element(),
            })
        } else if drawer_presence.should_render() {
            self.last_drawer_snapshot.as_ref().map(|snap| match snap {
                PluginDrawerSnapshot::Approval(d) => {
                    self.render_approval_drawer(d, true, cx).into_any_element()
                }
                PluginDrawerSnapshot::Plugin(p) => self
                    .render_plugin_detail_drawer(p, true, cx)
                    .into_any_element(),
            })
        } else {
            None
        };

        let store_sync = self.store.clone();
        let filter_items = vec![
            SegmentItem::new(PluginsFilter::All.id(), PluginsFilter::All.label()),
            SegmentItem::new(
                PluginsFilter::Installed.id(),
                PluginsFilter::Installed.label(),
            ),
            SegmentItem::new(PluginsFilter::Slots.id(), PluginsFilter::Slots.label()),
            SegmentItem::new(PluginsFilter::Catalog.id(), PluginsFilter::Catalog.label()),
        ];

        let head = PageHead::new(enabled_count.to_string())
            .readout_denominator(total_installed.to_string())
            .readout_unit("已启用插件")
            .readout_tone(if attention_count > 0 {
                StatusTone::Warn
            } else {
                StatusTone::Neutral
            })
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
                ZpButton::new("plugins-sync-catalog")
                    .small()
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
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(plugin.slots.join(", ")),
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
                                .text_color(c.ink_4),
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
                        .map(|s| s.slot.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");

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
                                    .zp_text(tokens.typography.mono, &fonts)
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
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .overflow_hidden()
                    .child(list_body)
                    .child(Scrollbar::vertical(&self.scroll_handle).viewport_from_layout()),
            )
            .when_some(drawer_el, |this, drawer| {
                this.child(
                    div()
                        .id("plugins-drawer-overlay")
                        .absolute()
                        .top_0()
                        .right_0()
                        .bottom_0()
                        .flex()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .child(drawer),
                )
            })
    }
}
