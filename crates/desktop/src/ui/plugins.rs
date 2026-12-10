//! Google Material 3 Plugins Center (`插件管理`):
//! - Connected category sub-tabs (`全部` / `模型源` / `AI 工具` / `请求处理` / `数据统计` / `插件市场`)
//!   with live counts, synced with `ShellView::plugin_filter_tab()` and `set_plugin_tab(...)`.
//! - Clean stacked tonal plugin rows with enable switches, version/status metadata, per-tab
//!   wheel-only scroll containers (preventing Flexbox `overflow: hidden` collapse),
//!   and `配置与详情` opening a smooth `animate_sheet_enter` 520px Plugin Inspector Sheet.
//! - Generic `zenpie-decl 1.1` native renderer (`StatusView`, `ConfigSchema`, `ActionSpec`,
//!   and read-only `DeclNode`) with encrypted `Secret { pool }` integration, native `AllowHosts`,
//!   action confirmation flows, a jump to the plugin's native settings page, and a collapsed
//!   `原始设置（开发者选项）` raw editor kept last as an escape hatch.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName};
use serde_json::{Map, Value};
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{PluginUpdateStatus, PoolStatus, SourceInfo};
use zenpie_decl::{
    ActionSpec, ActionStyle, ConfigSchema, DeclNode, FieldKind, FieldSpec, PluginUiDescribe,
    StatusTone, StatusView, VisibleWhen,
};

use super::components::{
    c, dot, empty_state_card, hairline_h, mask_account, mono, page_header_bar, section_heading,
    status_pill, text, tonal_section, weight,
};
use super::key_sheet::{open_add_key_sheet, open_edit_key_sheet};
use super::models::{RoutingSection, select_provider_group, select_routing_section};
use super::motion::{animate_sheet_enter, state_layer_hover};
use super::state::{LiveMatrix, format_synced_ago};
use super::*;
use crate::plugins::{
    ApprovalDialogModel, EXCLUSIVE_SLOTS, InstalledPluginRow, PluginDrawerRequest,
    PluginDrawerResponse, PluginHost, PluginUpdateDiagnostic, RemoveConfirmModel,
};
use crate::session::Command;

const DETAIL_ACTION_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(15);

/// Waits for a drawer reply; `None` means the timer fired first.
///
/// The UI timeout does not cancel the request: the session loop may still apply a queued save
/// afterwards, so callers must treat a timed-out save as "result unknown".
async fn await_detail_reply(
    reply_rx: oneshot::Receiver<Result<PluginDrawerResponse, String>>,
    timer: impl std::future::Future<Output = ()>,
) -> Option<Result<PluginDrawerResponse, String>> {
    let mut reply_rx = std::pin::pin!(reply_rx);
    let mut timer = std::pin::pin!(timer);
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(res) = reply_rx.as_mut().poll(cx) {
            return std::task::Poll::Ready(Some(
                res.unwrap_or_else(|_| Err("操作响应中断".into())),
            ));
        }
        if timer.as_mut().poll(cx).is_ready() {
            return std::task::Poll::Ready(None);
        }
        std::task::Poll::Pending
    })
    .await
}

const LOAD_TIMEOUT_MSG: &str = "读取设置超时，请点右上角的刷新按钮重试。";
const SAVE_TIMEOUT_MSG: &str =
    "保存结果未知：等待超时，设置可能已经写入。请点右上角的刷新按钮核对后再修改。";
const SAVE_BLOCKED_NOT_LOADED: &str =
    "还没读到当前设置，为避免覆盖已有内容，暂时不能保存。请点右上角的刷新按钮。";
const SAVE_BLOCKED_EMPTY: &str = "内容为空，不能保存。请点右上角的刷新按钮，读回当前设置。";

#[cfg(test)]
fn with_test_selector(el: Div, selector: impl Fn() -> String + 'static) -> Div {
    el.debug_selector(selector)
}

#[cfg(not(test))]
fn with_test_selector(el: Div, _selector: impl Fn() -> String + 'static) -> Div {
    el
}

/// Stable per-tab scroll element ID so each category tab keeps an isolated scroll position.
fn plugin_tab_scroll_id(tab: PluginTab) -> SharedString {
    SharedString::from(format!("live-plugins-scroll-{}", tab.as_key()))
}

/// Stable per-plugin inspector scroll element ID so switching inspected plugins resets to top.
fn plugin_inspector_scroll_id(plugin_id: &str) -> SharedString {
    SharedString::from(format!("plugin-inspector-scroll-{plugin_id}"))
}

/// Vertical wheel-only scroll area for Plugins Center views with non-shrinking content.
fn plugins_scroll_column(id: impl Into<ElementId>) -> Stateful<Div> {
    div()
        .id(id)
        .flex_1()
        .min_h_0()
        .w_full()
        .min_w_0()
        .pb(px(32.))
        .flex()
        .flex_col()
        .overflow_y_scroll()
}

/// Root container for `PluginInspectorView` ensuring height constraints propagate from the
/// 520px sheet container down into `plugins_scroll_column` instead of clipping overflow.
fn plugin_inspector_root() -> Div {
    div()
        .flex_1()
        .size_full()
        .min_h_0()
        .overflow_hidden()
        .flex()
        .flex_col()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum InspectorSection {
    Status,
    Guide,
    SchemaForm,
    RawJson,
    Actions,
    DeclNodes,
    Permissions,
}

/// Section display order inside the plugin inspector body.
///
/// `Guide` keeps the settings entry findable at the top: a jump to the native page, or a pointer
/// to the developer section for plugins whose only settings entry is the raw editor. The raw
/// editor (`RawJson`) stays last and collapsed, so its scrollable text box never sits under the
/// pointer while users scroll past tables.
const INSPECTOR_SECTION_ORDER: [InspectorSection; 7] = [
    InspectorSection::Status,
    InspectorSection::Guide,
    InspectorSection::SchemaForm,
    InspectorSection::Actions,
    InspectorSection::DeclNodes,
    InspectorSection::Permissions,
    InspectorSection::RawJson,
];

/// Native page that manages a plugin's everyday settings, matched by slot.
#[derive(Debug, Clone, PartialEq, Eq)]
struct NativeSettingsPage {
    page: PageId,
    /// Sub-section to open on `PageId::Routing`.
    routing_section: Option<RoutingSection>,
    title: &'static str,
    button: &'static str,
}

fn native_settings_page(slots: &[String]) -> Option<NativeSettingsPage> {
    slots.iter().find_map(|slot| {
        let (page, routing_section, title, button) = match slot.as_str() {
            "router" => (
                PageId::Routing,
                Some(RoutingSection::Routes),
                "路由与限制",
                "在路由与限制中编辑",
            ),
            // The protocol-translation engine and its slot switch live on the routing page.
            "protocol" => (
                PageId::Routing,
                Some(RoutingSection::Protocol),
                "路由与限制",
                "在路由与限制中管理",
            ),
            "middleware" => (
                PageId::Routing,
                Some(RoutingSection::Pipeline),
                "路由与限制",
                "在路由与限制中管理",
            ),
            "observer" => (PageId::Usage, None, "用量与额度", "在用量与额度中管理"),
            "provider" => (PageId::Providers, None, "模型供应商", "在模型供应商中管理"),
            "agent" => (PageId::Agents, None, "AI 工具", "在 AI 工具中管理"),
            "mcp" => (PageId::Mcp, None, "MCP 工具", "在 MCP 工具中管理"),
            "skills" => (PageId::Skills, None, "技能库", "在技能库中管理"),
            _ => return None,
        };
        Some(NativeSettingsPage {
            page,
            routing_section,
            title,
            button,
        })
    })
}

/// Rows a read-only `DeclNode::Table` renders before summarising the rest.
const DECL_TABLE_ROW_LIMIT: usize = 40;
/// Fixed width of a read-only table's first column; the other columns share the rest.
const DECL_TABLE_FIRST_COL_W: f32 = 96.;

/// Rounded tonal list container that clips row hover layers to the 12px radius without letting
/// Flexbox shrink the list to fit a scroll viewport (`flex_shrink_0` overrides Taffy's `0px`
/// automatic minimum size for `overflow: hidden` items).
fn plugin_list_section(p: &Palette) -> Div {
    tonal_section(p).flex_shrink_0().overflow_hidden()
}

/// Read-only `DeclNode::KeyValue` row bounded to its parent drawer width so long Chinese values
/// wrap cleanly onto multiple lines instead of overflowing past the 520px inspector edge.
fn decl_key_value_row(p: &Palette, label: String, value: String) -> Div {
    with_test_selector(
        div()
            .w_full()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(12.))
            .child(div().w(px(108.)).flex_none().child(text(
                type_scale::SUB,
                p.text_secondary,
                label,
            )))
            .child(with_test_selector(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(text(type_scale::BODY, p.text_primary, value)),
                || "inspector-decl-kv-value".to_string(),
            )),
        || "inspector-decl-kv-row".to_string(),
    )
}

/// Save button row; `blocked` explains beside the button why saving is unavailable.
fn save_row(p: &Palette, blocked: Option<&'static str>, button: impl IntoElement) -> Div {
    div()
        .pt(px(4.))
        .flex()
        .items_center()
        .justify_end()
        .gap(px(10.))
        .when_some(blocked, |d, msg| {
            d.child(with_test_selector(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(text(type_scale::SUB, p.text_secondary, msg)),
                || "inspector-save-blocked".to_string(),
            ))
        })
        .child(div().flex_none().child(button))
}

fn exclusive_slot_of(slots: &[String]) -> Option<&str> {
    slots
        .iter()
        .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()))
        .map(String::as_str)
}

fn parse_hosts_text(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in raw.split(['\n', '\r', ',']) {
        let host = part.trim();
        if !host.is_empty() && !out.iter().any(|h| h == host) {
            out.push(host.to_string());
        }
    }
    out
}

fn parse_string_list(raw: &str) -> Vec<String> {
    raw.lines()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect()
}

/// Classify whether an installed plugin belongs to a given [`PluginTab`] category.
fn plugin_matches_tab(row: &InstalledPluginRow, tab: PluginTab) -> bool {
    match tab {
        PluginTab::All => true,
        PluginTab::Provider => row.slots.iter().any(|s| s == "provider"),
        PluginTab::Agent => row.slots.iter().any(|s| s == "agent"),
        PluginTab::Middleware => row
            .slots
            .iter()
            .any(|s| matches!(s.as_str(), "middleware" | "protocol" | "router")),
        PluginTab::Observer => row.slots.iter().any(|s| s == "observer"),
        PluginTab::Catalog => false,
    }
}

/// Everyday Chinese category label for a plugin based on its declared capabilities.
fn plugin_category_label(slots: &[String]) -> &'static str {
    if slots.iter().any(|s| s == "provider") {
        "模型源"
    } else if slots.iter().any(|s| s == "agent") {
        "AI 工具"
    } else if slots.iter().any(|s| s == "observer") {
        "数据统计"
    } else if slots
        .iter()
        .any(|s| matches!(s.as_str(), "middleware" | "protocol" | "router"))
    {
        "请求处理"
    } else if slots.iter().any(|s| s == "mcp") {
        "MCP 工具"
    } else if slots.iter().any(|s| s == "skills") {
        "技能库"
    } else {
        "扩展插件"
    }
}

/// Everyday Chinese status label (no internal jargon).
fn friendly_plugin_status(row: &InstalledPluginRow) -> (Status, &'static str) {
    if !row.pending_reasons.is_empty() {
        return (Status::Warn, "待确认");
    }
    if row.state_label.contains("拒绝") || row.state_label.contains("隔离") {
        return (Status::Error, "已隔离");
    }
    if row.state_label.contains("失败") {
        return (Status::Error, "加载异常");
    }
    if row.active {
        (Status::Ok, "运行中")
    } else if row.enabled {
        (Status::Ok, "已验证")
    } else {
        (Status::Idle, "已停用")
    }
}

fn format_capability_summary(caps: &Value) -> Vec<(&'static str, String)> {
    let mut rows = Vec::new();
    let list = |key: &str| -> Vec<String> {
        caps.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default()
    };
    let hosts = list("http_allow_hosts");
    if !hosts.is_empty() {
        rows.push(("声明出站域名", hosts.join(", ")));
    }
    if caps.get("allow_private_network").and_then(Value::as_bool) == Some(true) {
        rows.push((
            "内网访问",
            "允许 provider 访问 RFC1918 私网与 IPv6 ULA；回环和链路本地地址仍拒绝".into(),
        ));
    }
    let use_slots = list("use_slots");
    if !use_slots.is_empty() {
        rows.push(("总线槽位", use_slots.join(", ")));
    }
    if caps.get("storage").and_then(Value::as_bool) == Some(true) {
        rows.push(("独立存储", "已开启（仅访问插件自有目录）".into()));
    }
    let agent_paths = list("agent_paths");
    if !agent_paths.is_empty() {
        rows.push(("读取本机配置路径", agent_paths.join(", ")));
    }
    let probe_bins = list("probe_binaries");
    if !probe_bins.is_empty() {
        rows.push(("检测本机命令", probe_bins.join(", ")));
    }
    rows
}

fn status_tone_to_status(tone: StatusTone) -> Status {
    match tone {
        StatusTone::Ok => Status::Ok,
        StatusTone::Warn => Status::Warn,
        StatusTone::Error => Status::Error,
        StatusTone::Neutral | StatusTone::Unknown | _ => Status::Idle,
    }
}

/// Evaluate a [`VisibleWhen`] predicate against a settings draft map.
fn is_field_visible(field: &FieldSpec, values: &Map<String, Value>) -> bool {
    let Some(VisibleWhen {
        field: dep_key,
        equals,
    }) = &field.visible_when
    else {
        return true;
    };
    match values.get(dep_key) {
        Some(actual) => actual == equals,
        None => {
            equals.is_null()
                || equals == &Value::Bool(false)
                || equals == &Value::String(String::new())
        }
    }
}

/// Merge schema-typed values into the existing JSON settings object without dropping unknown keys.
fn merge_schema_values(
    base: &Value,
    schema: &ConfigSchema,
    bool_values: &BTreeMap<String, bool>,
    select_values: &BTreeMap<String, String>,
    multi_values: &BTreeMap<String, BTreeSet<String>>,
    text_values: &BTreeMap<String, String>,
) -> Result<Value, String> {
    let mut obj = base.as_object().cloned().unwrap_or_default();

    // First pass: build a preview map for `visible_when` checks.
    let mut preview = obj.clone();
    for field in &schema.fields {
        match &field.kind {
            FieldKind::Bool => {
                if let Some(&v) = bool_values.get(&field.key) {
                    preview.insert(field.key.clone(), Value::Bool(v));
                }
            }
            FieldKind::Select { .. } => {
                if let Some(v) = select_values.get(&field.key) {
                    preview.insert(field.key.clone(), Value::String(v.clone()));
                }
            }
            _ => {}
        }
    }

    for field in &schema.fields {
        if !is_field_visible(field, &preview) {
            continue;
        }
        let label = if field.label.trim().is_empty() {
            field.key.as_str()
        } else {
            field.label.as_str()
        };
        match &field.kind {
            FieldKind::Secret { .. } | FieldKind::AllowHosts | FieldKind::Unknown => {
                // Secrets live in encrypted key storage; AllowHosts saves via granted_hosts.
            }
            FieldKind::Bool => {
                let v = bool_values.get(&field.key).copied().unwrap_or(false);
                obj.insert(field.key.clone(), Value::Bool(v));
            }
            FieldKind::Select { .. } => {
                let v = select_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if field.required && v.is_empty() {
                    return Err(format!("请选择「{label}」"));
                }
                if !v.is_empty() {
                    obj.insert(field.key.clone(), Value::String(v));
                } else {
                    obj.remove(&field.key);
                }
            }
            FieldKind::MultiSelect { .. } => {
                let vals: Vec<Value> = multi_values
                    .get(&field.key)
                    .map(|set| set.iter().cloned().map(Value::String).collect())
                    .unwrap_or_default();
                if field.required && vals.is_empty() {
                    return Err(format!("请至少选择一项「{label}」"));
                }
                obj.insert(field.key.clone(), Value::Array(vals));
            }
            FieldKind::Text | FieldKind::MultilineText => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if field.required && raw.is_empty() {
                    return Err(format!("请填写「{label}」"));
                }
                if raw.is_empty() && !field.required {
                    obj.remove(&field.key);
                } else {
                    obj.insert(field.key.clone(), Value::String(raw));
                }
            }
            FieldKind::Integer { min, max } => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let n = raw
                    .parse::<i64>()
                    .map_err(|_| format!("「{label}」需要填写整数"))?;
                if let Some(lo) = min
                    && n < *lo
                {
                    return Err(format!("「{label}」不能小于 {lo}"));
                }
                if let Some(hi) = max
                    && n > *hi
                {
                    return Err(format!("「{label}」不能大于 {hi}"));
                }
                obj.insert(field.key.clone(), Value::from(n));
            }
            FieldKind::Number { min, max } => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let n = raw
                    .parse::<f64>()
                    .map_err(|_| format!("「{label}」需要填写数字"))?;
                if !n.is_finite() {
                    return Err(format!("「{label}」必须是有效数字"));
                }
                if let Some(lo) = min
                    && n < *lo
                {
                    return Err(format!("「{label}」不能小于 {lo}"));
                }
                if let Some(hi) = max
                    && n > *hi
                {
                    return Err(format!("「{label}」不能大于 {hi}"));
                }
                obj.insert(field.key.clone(), Value::from(n));
            }
            FieldKind::StringList => {
                let raw = text_values
                    .get(&field.key)
                    .map(String::as_str)
                    .unwrap_or_default();
                let items = parse_string_list(raw);
                if field.required && items.is_empty() {
                    return Err(format!("请至少填写一项「{label}」"));
                }
                obj.insert(
                    field.key.clone(),
                    Value::Array(items.into_iter().map(Value::String).collect()),
                );
            }
            FieldKind::JsonObject => {
                let raw = text_values
                    .get(&field.key)
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if raw.is_empty() {
                    if field.required {
                        return Err(format!("请填写「{label}」"));
                    }
                    obj.remove(&field.key);
                    continue;
                }
                let parsed: Value = serde_json::from_str(&raw)
                    .map_err(|e| format!("「{label}」JSON 格式有误：{e}"))?;
                if !parsed.is_object() {
                    return Err(format!("「{label}」需要填写 JSON 对象（{{ ... }}）"));
                }
                obj.insert(field.key.clone(), parsed);
            }
            _ => {}
        }
    }

    Ok(Value::Object(obj))
}

impl ShellView {
    /// Navigate to `PageId::Plugins` on a specific category tab (triggering SWR catalog sync for `Catalog`).
    pub(super) fn open_plugins_tab(&mut self, tab: PluginTab, cx: &mut Context<Self>) {
        self.set_plugin_tab(tab, cx);
        if tab == PluginTab::Catalog
            && let Some(live) = &mut self.live
        {
            let _ = live.tx.send(Command::SyncPlugins {
                force: false,
                mark_seen: true,
            });
        }
        self.goto(PageId::Plugins);
        cx.notify();
    }

    pub(super) fn open_plugin_inspector(&self, plugin_id: String) {
        *self.inspected_plugin_id.borrow_mut() = Some(plugin_id);
    }

    pub(super) fn clear_plugin_inspector(&self) {
        *self.inspected_plugin_id.borrow_mut() = None;
        self.plugin_inspector.borrow_mut().take();
    }

    /// Material 3 Plugins Center (`插件管理`): category sub-tabs + stacked rows + 520px Inspector Sheet.
    pub(super) fn live_plugins(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let active_tab = self.plugin_filter_tab();
        let tx_sources = live.tx.clone();

        let installed = live
            .local_plugins
            .as_ref()
            .map(|s| s.installed.as_slice())
            .unwrap_or(&[]);
        let catalog_count = live.remote_catalog.as_ref().map_or(0, |s| s.catalog.len());

        let tab_labels: Vec<String> = PluginTab::ALL
            .iter()
            .map(|&tab| {
                let count = match tab {
                    PluginTab::All => installed.len() + 2,
                    PluginTab::Catalog => catalog_count,
                    other => installed
                        .iter()
                        .filter(|r| plugin_matches_tab(r, other))
                        .count(),
                };
                if count > 0 {
                    format!("{} ({count})", tab.label())
                } else {
                    tab.label().to_string()
                }
            })
            .collect();
        let selected_idx = PluginTab::ALL
            .iter()
            .position(|&t| t == active_tab)
            .unwrap_or(0);

        let tabs = self.segmented(
            "plugin-category-tabs",
            &tab_labels,
            selected_idx,
            |this, idx, _, cx| {
                if let Some(&tab) = PluginTab::ALL.get(idx) {
                    this.set_plugin_tab(tab, cx);
                    if tab == PluginTab::Catalog
                        && let Some(live) = &mut this.live
                    {
                        let _ = live.tx.send(Command::SyncPlugins {
                            force: false,
                            mark_seen: true,
                        });
                    }
                }
            },
            cx,
        );

        let sync_status = if live.catalog_syncing {
            "正在检查更新…".to_string()
        } else if let Some(remote) = &live.remote_catalog {
            let offline = remote.sources.iter().any(|s| s.outcome == "offline");
            if offline {
                format!("离线缓存 · {}", format_synced_ago(remote.last_synced_at))
            } else {
                format_synced_ago(remote.last_synced_at)
            }
        } else {
            "本地就绪".to_string()
        };

        let header = page_header_bar(
            p,
            "插件管理",
            Some("按类型管理已安装的扩展插件，或从官方与社区插件市场安装新功能".into()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, sync_status))
                    .child(
                        Button::new("open-plugin-sources")
                            .label("来源与仓库安装")
                            .icon(IconName::Globe)
                            .outline()
                            .compact()
                            .on_click(move |_, window, cx| {
                                open_sources_drawer(window, cx, tx_sources.clone());
                            }),
                    )
                    .child(
                        Button::new("sync-remote-plugins")
                            .label(if live.catalog_syncing {
                                "同步中…"
                            } else {
                                "刷新市场"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .disabled(live.catalog_syncing)
                            .on_click(cx.listener(|this, _, _, cx| {
                                let mark_seen = this.plugin_filter_tab() == PluginTab::Catalog;
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SyncPlugins {
                                        force: true,
                                        mark_seen,
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
        );

        let inspected_id = self.inspected_plugin_id.borrow().clone();
        let inspected_row = inspected_id
            .as_deref()
            .and_then(|id| installed.iter().find(|r| r.id == id))
            .cloned();
        if inspected_row.is_none() {
            self.plugin_inspector.borrow_mut().take();
        }

        let auto_update_plugins = live
            .ota
            .as_ref()
            .is_some_and(|o| o.prefs.auto_update_plugins);

        let auto_update_toggle = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .child(text(type_scale::SUB, p.text_primary, "自动更新安全插件"))
                    .child(text(
                        (11., 400, 14.),
                        p.text_tertiary(),
                        "权限变更仍需手动确认",
                    )),
            )
            .child(
                Switch::new("plugins-auto-update-safe")
                    .checked(auto_update_plugins)
                    .on_click(cx.listener(|this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            let mut next = live
                                .ota
                                .as_ref()
                                .map(|o| o.prefs.clone())
                                .unwrap_or_default();
                            next.auto_update_plugins = *checked;
                            let _ = live.tx.send(Command::SetUpdatePrefs(next));
                        }
                        cx.notify();
                    })),
            );

        let tabs_bar = div()
            .flex_shrink_0()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(tabs)
            .child(auto_update_toggle);

        let update_banner = live
            .local_plugins
            .as_ref()
            .filter(|l| l.update_count > 0)
            .map(|local| {
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(10.))
                    .bg(c(p.primary_container()))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                Icon::new(IconName::Info)
                                    .size(px(15.))
                                    .text_color(c(p.on_primary_container())),
                            )
                            .child(
                                div().flex_1().min_w_0().child(text(
                                    type_scale::SUB,
                                    p.on_primary_container(),
                                    format!(
                                        "发现 {} 个插件有可用更新；无权限扩张的补丁可直接升级，涉及权限变更或原生扩展升格时会弹出确认框。",
                                        local.update_count
                                    ),
                                )),
                            ),
                    )
                    .child(
                        Button::new("plugins-apply-safe-updates")
                            .label("更新安全插件")
                            .icon(IconName::RefreshCw)
                            .primary()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::ApplySafePluginUpdates);
                                    live.message = Some("正在检查并更新安全插件…".into());
                                }
                                cx.notify();
                            })),
                    )
            });

        let list_content: AnyElement = if active_tab == PluginTab::Catalog {
            self.plugin_catalog_list(live, cx)
        } else {
            self.installed_plugins_list(live, active_tab, inspected_id.as_deref(), cx)
        };

        let left_main = self
            .padded()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap(px(14.))
            .child(header.flex_shrink_0())
            .child(tabs_bar)
            .when_some(update_banner, |col, b| col.child(b))
            .child(plugins_scroll_column(plugin_tab_scroll_id(active_tab)).child(list_content));

        let inspector_sheet = inspected_row.map(|row| self.plugin_inspector_sheet(live, row, cx));

        let approval_modal = live
            .approval
            .as_ref()
            .map(|dialog| self.approval_modal(dialog, cx));
        let remove_modal = live
            .pending_remove
            .as_ref()
            .map(|rm| self.remove_confirm_modal(rm, cx));

        div()
            .relative()
            .flex_1()
            .min_h_0()
            .size_full()
            .overflow_hidden()
            .flex()
            .child(left_main)
            .when_some(inspector_sheet, |wrap, sheet| wrap.child(sheet))
            .when_some(approval_modal, |wrap, m| wrap.child(m))
            .when_some(remove_modal, |wrap, m| wrap.child(m))
            .into_any_element()
    }

    #[inline(never)]
    fn builtin_core_plugins_section(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let mcp_enabled = live.mcp_enabled;
        let skills_enabled = live.skills_enabled;

        let make_row = |id_key: &'static str,
                        title: &'static str,
                        desc: &'static str,
                        enabled: bool,
                        target_page: PageId,
                        is_second: bool,
                        make_cmd: fn(bool) -> Command| {
            let st = if enabled { Status::Ok } else { Status::Idle };
            let status_text = if enabled { "已启用" } else { "已停用" };

            div()
                .flex_shrink_0()
                .px(px(16.))
                .py(px(12.))
                .when(is_second, |d| {
                    d.border_t_1().border_color(c(p.outline_variant()))
                })
                .hover(move |d| d.bg(hover_bg))
                .flex()
                .justify_between()
                .items_center()
                .gap(px(16.))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(dot(p, st))
                                .child(
                                    text(type_scale::BODY, p.text_primary, title)
                                        .font_weight(weight(600))
                                        .whitespace_nowrap()
                                        .overflow_hidden()
                                        .text_ellipsis(),
                                )
                                .child(status_pill(p, st, status_text)),
                        )
                        .child(
                            div().pl(px(15.)).child(
                                text(type_scale::SUB, p.text_secondary, desc)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                        ),
                )
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .when(enabled, |d| {
                            let page = target_page.clone();
                            d.child(
                                Button::new(SharedString::from(format!("builtin-open-{id_key}")))
                                    .label("打开")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.goto(page.clone());
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            Button::new(SharedString::from(format!("builtin-act-{id_key}")))
                                .label(if enabled {
                                    "停用/移除"
                                } else {
                                    "重新启用"
                                })
                                .compact()
                                .when(enabled, |b| b.outline())
                                .when(!enabled, |b| b.primary())
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(make_cmd(!enabled));
                                    }
                                    cx.notify();
                                })),
                        )
                        .child(
                            Switch::new(SharedString::from(format!("builtin-sw-{id_key}")))
                                .checked(enabled)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(make_cmd(*checked));
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        };

        let mcp_row = make_row(
            "mcp",
            "MCP 工具（内置预装）",
            "集中管理外部工具连接与联网搜索来源，支持一键分发给各 AI 工具",
            mcp_enabled,
            PageId::Mcp,
            false,
            Command::SetMcpEnabled,
        );

        let skills_row = make_row(
            "skills",
            "技能库 Skills（内置预装）",
            "统一维护常用工作流技能包，按需分配并同步到已接入的 AI 工具",
            skills_enabled,
            PageId::Skills,
            true,
            Command::SetSkillsEnabled,
        );

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(p, IconName::Frame, "预装核心功能", None))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                "默认预装、开箱即用；停用或移除后，侧边栏和托盘中对应界面会立即隐藏，随时可在此重新启用。",
            ))
            .child(plugin_list_section(p).child(mcp_row).child(skills_row))
            .into_any_element()
    }

    #[inline(never)]
    fn installed_plugins_list(
        &self,
        live: &LiveMatrix,
        tab: PluginTab,
        inspected_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let builtin_block =
            (tab == PluginTab::All).then(|| self.builtin_core_plugins_section(live, cx));

        let Some(local) = &live.local_plugins else {
            let loading = empty_state_card(
                p,
                IconName::GalleryVerticalEnd,
                "正在读取已安装插件…",
                "正在从本地服务收集扩展插件列表。",
                None,
            );
            return div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(18.))
                .when_some(builtin_block, |d, b| d.child(b))
                .child(loading)
                .into_any_element();
        };

        let rows: Vec<&InstalledPluginRow> = local
            .installed
            .iter()
            .filter(|r| plugin_matches_tab(r, tab))
            .collect();

        let ext_block: AnyElement = if rows.is_empty() {
            let (title, desc) = if local.installed.is_empty() {
                (
                    "尚未安装额外扩展插件",
                    "切换到「插件市场」，按需挑选并安装模型源、AI 工具或数据统计插件。",
                )
            } else {
                (
                    "该分类下暂无已安装插件",
                    "可切换到「全部」查看已有插件，或在「插件市场」中安装新插件。",
                )
            };
            empty_state_card(
                p,
                IconName::GalleryVerticalEnd,
                title,
                desc,
                Some(
                    Button::new("plugins-empty-market")
                        .label("逛逛插件市场")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_plugin_tab(PluginTab::Catalog, cx);
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncPlugins {
                                    force: false,
                                    mark_seen: true,
                                });
                            }
                        }))
                        .into_any_element(),
                ),
            )
            .into_any_element()
        } else {
            let mut list = plugin_list_section(p);
            for (idx, row) in rows.iter().enumerate() {
                let selected = inspected_id == Some(row.id.as_str());
                list = list.child(self.installed_plugin_row(idx, live, row, selected, cx));
            }
            if tab == PluginTab::All {
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section_heading(
                        p,
                        IconName::GalleryVerticalEnd,
                        format!("已安装扩展插件（{}）", rows.len()),
                        None,
                    ))
                    .child(list)
                    .into_any_element()
            } else {
                list.into_any_element()
            }
        };

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(18.))
            .when_some(builtin_block, |d, b| d.child(b))
            .child(ext_block)
            .into_any_element()
    }

    #[inline(never)]
    fn installed_plugin_row(
        &self,
        idx: usize,
        live: &LiveMatrix,
        row: &InstalledPluginRow,
        selected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let host = row.host;
        let id_upd = row.id.clone();
        let id_toggle = row.id.clone();
        let id_confirm = row.id.clone();
        let id_inspect = row.id.clone();
        let confirm_sha = row.sha256.clone();
        let is_pending = !row.pending_reasons.is_empty();
        let is_broken = row.state_label.contains("拒绝") || row.state_label.contains("隔离");
        let excl_slot = exclusive_slot_of(&row.slots).map(str::to_string);
        let diagnostic = live
            .local_plugins
            .as_ref()
            .and_then(|snap| snap.diagnostic(&row.id))
            .cloned();
        let avail_ver = match &row.update {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !row.pinned => {
                Some(latest.clone())
            }
            _ => None,
        };
        let (update_badge, update_hint) = match &row.update {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. })
                if !row.pinned && is_broken =>
            {
                (
                    Some((Status::Warn, format!("可升级 v{latest}"))),
                    Some((
                        Status::Warn,
                        format!("当前版本不兼容，请更新至 v{latest} 以恢复运行"),
                    )),
                )
            }
            Some(PluginUpdateStatus::UpdateIncompatible { latest, reason, .. }) => (
                Some((Status::Warn, format!("v{latest} 需升级客户端"))),
                Some((Status::Warn, format!("新版 v{latest} 不兼容：{reason}"))),
            ),
            Some(PluginUpdateStatus::LocalOnly { .. }) => {
                if diagnostic
                    .as_ref()
                    .and_then(|d| d.switchable_source_id.as_deref())
                    .is_some()
                {
                    (
                        Some((Status::Warn, "本地来源".into())),
                        Some((
                            Status::Warn,
                            "当前以单仓库/本地来源安装，可一键切换到已订阅的官方索引接收更新"
                                .into(),
                        )),
                    )
                } else {
                    (Some((Status::Idle, "仅本地".into())), None)
                }
            }
            Some(PluginUpdateStatus::SourceUnavailable { reason, .. }) => {
                if let Some(rep_id) = diagnostic
                    .as_ref()
                    .and_then(|d| d.replacement_id.as_deref())
                {
                    let rep_name = diagnostic
                        .as_ref()
                        .and_then(|d| d.replacement_name.as_deref())
                        .filter(|s| !s.trim().is_empty())
                        .unwrap_or(rep_id);
                    (
                        Some((Status::Warn, format!("已更名为 {rep_id}"))),
                        Some((
                            Status::Warn,
                            format!("该插件已由「{rep_name}」替代，可一键安装替代插件"),
                        )),
                    )
                } else {
                    (
                        Some((Status::Warn, "索引不可用".into())),
                        Some((Status::Warn, reason.clone())),
                    )
                }
            }
            Some(PluginUpdateStatus::Rejected { reason, .. }) => (
                Some((Status::Error, "更新被拒".into())),
                Some((Status::Error, reason.clone())),
            ),
            _ => (None, None),
        };
        let (st, status_text) = friendly_plugin_status(row);
        let display_name = if row.name.trim().is_empty() {
            row.id.clone()
        } else {
            row.name.clone()
        };
        let category = plugin_category_label(&row.slots);
        let subtitle = if row.pinned {
            format!("{category} · {} · 已锁定版本", row.source)
        } else {
            format!("{category} · {}", row.source)
        };
        let hover_bg = state_layer_hover(p, selected);
        let ui_cached = live.plugin_ui_cache.contains_key(&row.id);
        let ui_loading = live.plugin_ui_loading.contains(&row.id);

        let mut left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, st))
                    .child(
                        text(
                            type_scale::BODY,
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_primary
                            },
                            display_name,
                        )
                        .font_weight(weight(600))
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(
                        mono(
                            if selected {
                                p.on_primary_container()
                            } else {
                                p.text_secondary
                            },
                            format!("v{}", row.version),
                            cx,
                        )
                        .flex_none(),
                    )
                    .child(status_pill(p, st, status_text))
                    .when_some(update_badge, |d, (bst, btext)| {
                        d.child(status_pill(p, bst, btext))
                    }),
            )
            .child(
                div().pl(px(15.)).child(
                    text(
                        type_scale::SUB,
                        if selected {
                            p.on_primary_container()
                        } else {
                            p.text_secondary
                        },
                        subtitle,
                    )
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
                ),
            );

        if is_pending {
            left = left.child(
                div().pl(px(15.)).child(
                    text(
                        type_scale::SUB,
                        p.warn,
                        format!("需要确认：{}", row.pending_reasons.join("；")),
                    )
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
                ),
            );
        } else if let Some((hst, htext)) = update_hint {
            left = left.child(
                div().pl(px(15.)).child(
                    text(
                        type_scale::SUB,
                        if hst == Status::Error {
                            p.error
                        } else {
                            p.warn
                        },
                        htext,
                    )
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
                ),
            );
        }

        let mut actions = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.));

        if is_pending && let Some(sha) = confirm_sha {
            actions = actions.child(
                Button::new(SharedString::from(format!("confirm-{}", row.id)))
                    .label("确认信任")
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::ConfirmPlugin {
                                id: id_confirm.clone(),
                                host,
                                expected_sha256: sha.clone(),
                            });
                        }
                        cx.notify();
                    })),
            );
        }

        if let Some(latest) = avail_ver {
            actions = actions.child(
                Button::new(SharedString::from(format!("upd-{}", row.id)))
                    .label(format!("更新 v{latest}"))
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PreviewUpdate {
                                id: id_upd.clone(),
                                host,
                            });
                            live.message = Some(format!("正在检查并更新 {id_upd}…"));
                        }
                        cx.notify();
                    })),
            );
        } else if matches!(&row.update, Some(PluginUpdateStatus::LocalOnly { .. }))
            && diagnostic
                .as_ref()
                .and_then(|d| d.switchable_source_id.as_deref())
                .is_some()
        {
            let id_sw = row.id.clone();
            actions = actions.child(
                Button::new(SharedString::from(format!("switch-src-{}", row.id)))
                    .label("切换官方源")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SwitchPluginToRegistrySource {
                                id: id_sw.clone(),
                                host,
                            });
                            live.message = Some(format!("正在将 {id_sw} 切换至已订阅插件源…"));
                        }
                        cx.notify();
                    })),
            );
        } else if matches!(
            &row.update,
            Some(PluginUpdateStatus::SourceUnavailable { .. })
        ) && let Some(diag) = &diagnostic
            && let Some(rep_id) = diag.replacement_id.clone()
        {
            let rep_name = diag
                .replacement_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| rep_id.clone());
            let rep_src = diag.replacement_source_id.clone();
            let rep_host = if diag.replacement_is_local {
                PluginHost::Local
            } else {
                PluginHost::Gateway
            };
            actions = actions.child(
                Button::new(SharedString::from(format!("replace-{}", row.id)))
                    .label(format!("安装 {rep_name}"))
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::PreviewInstall {
                                id: rep_id.clone(),
                                source: rep_src.clone(),
                                host: rep_host,
                            });
                            live.message = Some(format!("正在加载替代插件 {rep_id}…"));
                        }
                        cx.notify();
                    })),
            );
        } else if matches!(
            &row.update,
            Some(PluginUpdateStatus::UpdateIncompatible { .. })
        ) {
            actions = actions.child(
                Button::new(SharedString::from(format!("upd-app-{}", row.id)))
                    .label("升级客户端")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.goto(PageId::Settings(SettingsSection::Storage));
                        cx.notify();
                    })),
            );
        }

        actions = actions
            .child(
                Button::new(SharedString::from(format!("inspect-{}", row.id)))
                    .label("配置与详情")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.open_plugin_inspector(id_inspect.clone());
                        if !ui_cached
                            && !ui_loading
                            && let Some(live) = &mut this.live
                        {
                            let _ = live.tx.send(Command::LoadPluginUi(id_inspect.clone()));
                        }
                        cx.notify();
                    })),
            )
            .child(
                Switch::new(SharedString::from(format!("plugin-en-{}", row.id)))
                    .checked(row.enabled)
                    .disabled(is_pending || is_broken)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            if *checked && let Some(slot_name) = &excl_slot {
                                let _ = live.tx.send(Command::SwitchExclusive {
                                    id: id_toggle.clone(),
                                    slot: slot_name.clone(),
                                    host,
                                });
                            } else {
                                let _ = live.tx.send(Command::SetPluginEnabled {
                                    id: id_toggle.clone(),
                                    host,
                                    enabled: *checked,
                                });
                            }
                        }
                        cx.notify();
                    })),
            );

        div()
            .id(SharedString::from(format!("plugin-row-{idx}-{}", row.id)))
            .flex_shrink_0()
            .px(px(16.))
            .py(px(12.))
            .when(idx > 0, |d| {
                d.border_t_1().border_color(c(p.outline_variant()))
            })
            .when(selected, |d| {
                d.bg(c(p.primary_container()).opacity(if p.is_dark() { 0.55 } else { 0.62 }))
            })
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(left)
            .child(actions)
            .into_any_element()
    }

    #[inline(never)]
    fn plugin_catalog_list(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let Some(remote) = &live.remote_catalog else {
            let (title, hint) = if live.catalog_syncing {
                (
                    "正在加载插件市场目录",
                    "已安装的插件不受影响，可随时正常使用；目录同步完成后将自动显示。",
                )
            } else {
                (
                    "尚未拉取插件市场目录",
                    "点击右上角「刷新市场」获取官方与社区扩展插件，或通过「来源与仓库安装」直接添加。",
                )
            };
            return empty_state_card(p, IconName::Globe, title, hint, None).into_any_element();
        };

        if remote.catalog.is_empty() {
            return empty_state_card(
                p,
                IconName::Globe,
                "当前市场暂无可展示插件",
                "点击右上角「刷新市场」重试，或通过「来源与仓库安装」添加新的插件源。",
                None,
            )
            .into_any_element();
        }

        let hover_bg = state_layer_hover(p, false);
        let mut list = plugin_list_section(p);

        for (idx, item) in remote.catalog.iter().enumerate() {
            let id = item.entry.id.clone();
            let src = item.source_id.clone();
            let host = item.host;
            let slots: Vec<String> = item.entry.slots.iter().map(|s| s.slot.clone()).collect();
            let category = plugin_category_label(&slots);
            let display_name = if item.entry.name.trim().is_empty() {
                item.entry.id.clone()
            } else {
                item.entry.name.clone()
            };
            let installed_row = live
                .local_plugins
                .as_ref()
                .and_then(|l| l.installed.iter().find(|r| r.id == item.entry.id));

            let right_slot: AnyElement = if item.installed {
                let remove_model = match installed_row {
                    Some(r) => RemoveConfirmModel {
                        id: r.id.clone(),
                        name: r.name.clone(),
                        version: r.version.clone(),
                        host: r.host,
                        slots: r.slots.clone(),
                        active: r.active,
                    },
                    None => RemoveConfirmModel {
                        id: item.entry.id.clone(),
                        name: item.entry.name.clone(),
                        version: item.entry.version.clone(),
                        host,
                        slots: slots.clone(),
                        active: false,
                    },
                };
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(status_pill(p, Status::Ok, "已安装"))
                    .child(
                        Button::new(SharedString::from(format!("cat-rm-{}", item.entry.id)))
                            .label("卸载")
                            .danger()
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.pending_remove = Some(remove_model.clone());
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            } else if let Some(reason) = &item.incompatible {
                status_pill(p, Status::Warn, reason.clone()).into_any_element()
            } else {
                Button::new(SharedString::from(format!("inst-{id}")))
                    .label("查看并安装")
                    .primary()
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
            };

            let subtitle = if item.entry.description.trim().is_empty() {
                format!("{category} · 来源 {}", item.source_id)
            } else {
                format!("{category} · {}", item.entry.description)
            };

            list = list.child(
                div()
                    .flex_shrink_0()
                    .px(px(16.))
                    .py(px(12.))
                    .when(idx > 0, |d| {
                        d.border_t_1().border_color(c(p.outline_variant()))
                    })
                    .hover(move |d| d.bg(hover_bg))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(4.))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        text(type_scale::BODY, p.text_primary, display_name)
                                            .font_weight(weight(600))
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                    )
                                    .child(
                                        mono(
                                            p.text_secondary,
                                            format!("v{}", item.entry.version),
                                            cx,
                                        )
                                        .flex_none(),
                                    )
                                    .when(item.new_in_registry, |d| {
                                        d.child(
                                            text(type_scale::SUB, p.accent_text(), "新上架")
                                                .flex_none(),
                                        )
                                    }),
                            )
                            .child(
                                text(type_scale::SUB, p.text_secondary, subtitle)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    )
                    .child(div().flex_none().child(right_slot)),
            );
        }

        list.into_any_element()
    }

    #[inline(never)]
    fn plugin_inspector_sheet(
        &self,
        live: &LiveMatrix,
        row: InstalledPluginRow,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = *self.palette();
        let hide_accounts = self.hide_accounts();
        let reduce_motion = self.reduce_motion();
        let plugin_id = row.id.clone();

        let describe = live.plugin_ui_cache.get(&plugin_id).cloned();
        let status_view = live
            .plugin_status_views
            .get(&plugin_id)
            .cloned()
            .or_else(|| describe.as_ref().and_then(|d| d.status.clone()));
        let ui_loading = live.plugin_ui_loading.contains(&plugin_id);
        let ui_error = live.plugin_ui_errors.get(&plugin_id).cloned();
        let keypools = live.keypools.clone();
        let diagnostic = live
            .local_plugins
            .as_ref()
            .and_then(|snap| snap.diagnostic(&plugin_id))
            .cloned();
        let shell_entity = cx.entity().downgrade();

        let inspector = {
            let mut slot = self.plugin_inspector.borrow_mut();
            if let Some(existing) = slot.as_ref() {
                existing.clone()
            } else {
                let created = cx.new(|_| {
                    PluginInspectorView::new(
                        p,
                        hide_accounts,
                        live.tx.clone(),
                        shell_entity.clone(),
                        row.clone(),
                    )
                });
                *slot = Some(created.clone());
                created
            }
        };

        inspector.update(cx, |v, _cx| {
            v.sync(
                p,
                hide_accounts,
                live.tx.clone(),
                shell_entity,
                row,
                describe,
                status_view,
                ui_loading,
                ui_error,
                keypools,
            );
            v.diagnostic = diagnostic;
        });

        let panel = div()
            .occlude()
            .w(px(520.))
            .flex_none()
            .h_full()
            .min_h_0()
            .overflow_hidden()
            .bg(c(p.elevated).opacity(p.elevated_alpha))
            .border_l_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .flex_col()
            .child(inspector);

        animate_sheet_enter(
            panel,
            SharedString::from(format!("plugin-inspector-{plugin_id}")),
            reduce_motion,
        )
    }

    fn remove_confirm_modal(&self, model: &RemoveConfirmModel, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let id = model.id.clone();
        let host = model.host;
        let display_name = if model.name.trim().is_empty() {
            model.id.clone()
        } else {
            model.name.clone()
        };

        let mut body = div()
            .id("remove-plugin-modal-scroll")
            .flex_1()
            .min_h_0()
            .flex()
            .flex_col()
            .gap(px(10.))
            .overflow_y_scroll()
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(4.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{display_name}  v{}", model.version),
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!(
                            "类型：{} · 标识：{}",
                            plugin_category_label(&model.slots),
                            model.id
                        ),
                    )),
            )
            .child(
                text(
                    type_scale::BODY,
                    p.text_secondary,
                    "卸载后会立即停用该插件并清理其安装目录，你已保存的密钥、技能库与 AI 工具配置备份会保留。",
                )
                .flex_shrink_0(),
            );

        if model.active {
            let active_warn = if model.host == PluginHost::Local {
                "该插件当前正在启用中，卸载后将从列表中移除，已生成的外部工具配置文件保持不变。"
            } else {
                "该插件当前正在运行，卸载前会先平滑完成处理中的请求。"
            };
            body = body.child(
                div()
                    .flex_shrink_0()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .child(text(type_scale::SUB, p.warn, active_warn)),
            );
        }

        let card = div()
            .occlude()
            .w(px(500.))
            .max_w(px(540.))
            .max_h_full()
            .overflow_hidden()
            .p(px(22.))
            .rounded(px(14.))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.error).opacity(0.45))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(18.))
                            .text_color(c(p.error)),
                    )
                    .child(text(type_scale::H1, p.text_primary, "确认卸载插件")),
            )
            .child(body)
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("remove-plugin-cancel")
                            .label("取消")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.pending_remove = None;
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("remove-plugin-confirm")
                            .label("确认卸载")
                            .danger()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::RemovePlugin {
                                        id: id.clone(),
                                        host,
                                    });
                                    live.pending_remove = None;
                                    live.message = Some(format!("正在卸载插件 {id}…"));
                                }
                                if this.inspected_plugin_id.borrow().as_deref() == Some(id.as_str())
                                {
                                    this.clear_plugin_inspector();
                                }
                                cx.notify();
                            })),
                    ),
            );

        div()
            .occlude()
            .absolute()
            .inset_0()
            .p(px(24.))
            .bg(Hsla::black().opacity(if p.is_dark() { 0.56 } else { 0.35 }))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }

    fn approval_modal(&self, dialog: &ApprovalDialogModel, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let ver_text = match &dialog.from_version {
            Some(from) => format!("v{from} → v{}", dialog.to_version),
            None => format!("首次安装 v{}", dialog.to_version),
        };
        let dialog_clone = dialog.clone();
        let sha_clone = dialog.new_combined_sha256.clone();

        let mut body = div()
            .id("approval-modal-scroll")
            .flex_1()
            .min_h_0()
            .max_h(px(420.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .overflow_y_scroll()
            .child(
                tonal_section(p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .gap(px(6.))
                    .child(
                        mono(p.text_secondary, format!("来源：{}", dialog.repository), cx)
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .child(
                        mono(
                            p.text_secondary,
                            format!("安装包校验值：{}", dialog.package_sha256),
                            cx,
                        )
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(
                        mono(
                            p.text_secondary,
                            format!("完整校验值：{}", dialog.new_combined_sha256),
                            cx,
                        )
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
            )
            .child(hairline_h(p))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(if dialog.high_risk_amber {
                            IconName::TriangleAlert
                        } else {
                            IconName::CircleCheck
                        })
                        .size(px(16.))
                        .text_color(c(if dialog.high_risk_amber { p.warn } else { p.ok })),
                    )
                    .child(text(
                        type_scale::BODY,
                        if dialog.high_risk_amber {
                            p.warn
                        } else {
                            p.text_primary
                        },
                        dialog.permission_summary(),
                    )),
            );

        for line in &dialog.permission_diffs {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(8.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .child(mono(
                        p.warn,
                        format!("+ [{}] {}", line.category, line.value),
                        cx,
                    )),
            );
        }

        let card = div()
            .occlude()
            .w(px(580.))
            .max_w(px(620.))
            .max_h_full()
            .overflow_hidden()
            .p(px(22.))
            .rounded(px(14.))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(if dialog.high_risk_amber {
                p.warn
            } else {
                p.border_strong()
            }))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::H1,
                        p.text_primary,
                        format!("{} · {}", dialog.plugin_id, ver_text),
                    )),
            )
            .child(body)
            .child(
                div()
                    .flex_shrink_0()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.outline_variant()))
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
                                    live.message = Some("正在安装并启用插件…".into());
                                }
                                cx.notify();
                            })),
                    ),
            );

        div()
            .occlude()
            .absolute()
            .inset_0()
            .p(px(24.))
            .bg(Hsla::black().opacity(if p.is_dark() { 0.56 } else { 0.35 }))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }
}

// ------------------------------------------------------------------ 520px Plugin Inspector Sheet (`zenpie-decl 1.1`)

struct PendingActionState {
    action: ActionSpec,
    text_inputs: BTreeMap<String, Entity<InputState>>,
    bool_inputs: BTreeMap<String, bool>,
    select_inputs: BTreeMap<String, String>,
}

pub(super) struct PluginInspectorView {
    palette: Palette,
    hide_accounts: bool,
    tx: UnboundedSender<Command>,
    shell: WeakEntity<ShellView>,
    row: InstalledPluginRow,
    loaded_plugin_id: String,
    describe: Option<PluginUiDescribe>,
    status_view: Option<StatusView>,
    ui_loading: bool,
    ui_error: Option<String>,
    keypools: Vec<PoolStatus>,
    /// Loaded JSON settings for the active module.
    raw_settings: Value,
    /// Schema form field states (rebuilt when plugin or schema changes).
    schema_signature: Option<String>,
    text_fields: BTreeMap<String, Entity<InputState>>,
    multiline_fields: BTreeMap<String, Entity<TextareaState>>,
    bool_fields: BTreeMap<String, bool>,
    select_fields: BTreeMap<String, String>,
    multi_fields: BTreeMap<String, BTreeSet<String>>,
    /// Collapsible states.
    show_advanced_fields: bool,
    show_raw_json: bool,
    /// Shows the settings-group (module) picker inside the developer section.
    show_module_picker: bool,
    /// Pending confirmation / input flow for `ActionSpec`.
    pending_action: Option<PendingActionState>,
    /// Pending external link confirmation (from `DeclNode::Link`).
    pending_link: Option<(String, String)>,
    /// Shared inputs for AllowHosts & legacy raw JSON escape hatch.
    module_input: Option<Entity<InputState>>,
    hosts_input: Option<Entity<TextareaState>>,
    settings_input: Option<Entity<TextareaState>>,
    diagnostic: Option<PluginUpdateDiagnostic>,
    loaded_module: Option<String>,
    needs_detail_load: bool,
    /// Whether the current settings were read back successfully; saving is blocked otherwise so
    /// an empty or stale editor never overwrites the stored settings.
    detail_loaded: bool,
    busy: bool,
    busy_saving: bool,
    action_seq: u64,
    error: Option<String>,
    notice: Option<String>,
    _task: Option<Task<()>>,
}

impl PluginInspectorView {
    fn new(
        palette: Palette,
        hide_accounts: bool,
        tx: UnboundedSender<Command>,
        shell: WeakEntity<ShellView>,
        row: InstalledPluginRow,
    ) -> Self {
        let loaded_plugin_id = row.id.clone();
        Self {
            palette,
            hide_accounts,
            tx,
            shell,
            row,
            loaded_plugin_id,
            describe: None,
            status_view: None,
            ui_loading: false,
            ui_error: None,
            keypools: Vec::new(),
            raw_settings: Value::Object(Map::new()),
            schema_signature: None,
            text_fields: BTreeMap::new(),
            multiline_fields: BTreeMap::new(),
            bool_fields: BTreeMap::new(),
            select_fields: BTreeMap::new(),
            multi_fields: BTreeMap::new(),
            show_advanced_fields: false,
            show_raw_json: false,
            show_module_picker: false,
            pending_action: None,
            pending_link: None,
            module_input: None,
            hosts_input: None,
            settings_input: None,
            diagnostic: None,
            loaded_module: None,
            needs_detail_load: true,
            detail_loaded: false,
            busy: false,
            busy_saving: false,
            action_seq: 0,
            error: None,
            notice: None,
            _task: None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn sync(
        &mut self,
        palette: Palette,
        hide_accounts: bool,
        tx: UnboundedSender<Command>,
        shell: WeakEntity<ShellView>,
        row: InstalledPluginRow,
        describe: Option<PluginUiDescribe>,
        status_view: Option<StatusView>,
        ui_loading: bool,
        ui_error: Option<String>,
        keypools: Vec<PoolStatus>,
    ) {
        let switched = self.loaded_plugin_id != row.id;
        self.palette = palette;
        self.hide_accounts = hide_accounts;
        self.tx = tx;
        self.shell = shell;
        self.row = row;
        self.describe = describe;
        self.status_view = status_view;
        self.ui_loading = ui_loading;
        self.ui_error = ui_error;
        self.keypools = keypools;

        if switched {
            self.action_seq = self.action_seq.wrapping_add(1);
            self._task = None;
            self.loaded_plugin_id = self.row.id.clone();
            self.raw_settings = Value::Object(Map::new());
            self.schema_signature = None;
            self.text_fields.clear();
            self.multiline_fields.clear();
            self.bool_fields.clear();
            self.select_fields.clear();
            self.multi_fields.clear();
            self.show_advanced_fields = false;
            self.show_raw_json = false;
            self.show_module_picker = false;
            self.pending_action = None;
            self.pending_link = None;
            self.module_input = None;
            self.hosts_input = None;
            self.settings_input = None;
            self.diagnostic = None;
            self.loaded_module = None;
            self.needs_detail_load = true;
            self.detail_loaded = false;
            self.busy = false;
            self.busy_saving = false;
            self.error = None;
            self.notice = None;
        }
    }

    fn target_module(&self) -> String {
        self.describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .and_then(|s| s.module.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string()
    }

    fn ensure_base_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.module_input.is_none() {
            let default_mod = self.target_module();
            self.module_input = Some(cx.new(|cx| {
                InputState::new(window, cx)
                    .default_value(default_mod)
                    .placeholder("default")
            }));
        }
        if self.hosts_input.is_none() {
            self.hosts_input = Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(4)
                    .placeholder("每行填写一个允许访问的域名，例如：\napi.example.com")
            }));
        }
        if self.settings_input.is_none() {
            self.settings_input = Some(cx.new(|cx| {
                TextareaState::new(window, cx)
                    .rows(9)
                    .placeholder("还没有读到当前设置，请点右上角的刷新按钮")
            }));
        }
    }

    fn ensure_schema_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(schema) = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .cloned()
        else {
            return;
        };
        let sig = format!(
            "{}:{}",
            self.row.id,
            schema
                .fields
                .iter()
                .map(|f| format!("{}:{}", f.key, f.kind.kind_str()))
                .collect::<Vec<_>>()
                .join(",")
        );
        if self.schema_signature.as_deref() == Some(sig.as_str()) {
            return;
        }
        self.schema_signature = Some(sig);
        self.text_fields.clear();
        self.multiline_fields.clear();
        self.bool_fields.clear();
        self.select_fields.clear();
        self.multi_fields.clear();
        self.populate_schema_fields(&schema, window, cx);
    }

    fn populate_schema_fields(
        &mut self,
        schema: &ConfigSchema,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let obj = self.raw_settings.as_object();
        for field in &schema.fields {
            let current = obj
                .and_then(|m| m.get(&field.key))
                .or(field.default.as_ref());
            let placeholder = field.placeholder.clone().unwrap_or_default();

            match &field.kind {
                FieldKind::Text | FieldKind::Integer { .. } | FieldKind::Number { .. } => {
                    let initial = match current {
                        Some(Value::String(s)) => s.clone(),
                        Some(Value::Number(n)) => n.to_string(),
                        Some(Value::Bool(b)) => b.to_string(),
                        _ => String::new(),
                    };
                    if let Some(existing) = self.text_fields.get(&field.key) {
                        existing.update(cx, |s, cx| s.set_value(initial, window, cx));
                    } else {
                        let ph = placeholder.clone();
                        let init = initial.clone();
                        let ent = cx.new(|cx| {
                            InputState::new(window, cx)
                                .default_value(init)
                                .placeholder(ph)
                        });
                        self.text_fields.insert(field.key.clone(), ent);
                    }
                }
                FieldKind::MultilineText | FieldKind::StringList | FieldKind::JsonObject => {
                    let initial = match (&field.kind, current) {
                        (FieldKind::StringList, Some(Value::Array(arr))) => arr
                            .iter()
                            .filter_map(Value::as_str)
                            .collect::<Vec<_>>()
                            .join("\n"),
                        (FieldKind::JsonObject, Some(v)) if v.is_object() => {
                            serde_json::to_string_pretty(v).unwrap_or_else(|_| "{}".into())
                        }
                        (_, Some(Value::String(s))) => s.clone(),
                        _ => String::new(),
                    };
                    if let Some(existing) = self.multiline_fields.get(&field.key) {
                        existing.update(cx, |s, cx| s.set_value(initial, window, cx));
                    } else {
                        let ph = if matches!(field.kind, FieldKind::StringList)
                            && placeholder.is_empty()
                        {
                            "每行填写一项".to_string()
                        } else {
                            placeholder.clone()
                        };
                        let init = initial.clone();
                        let ent = cx.new(|cx| {
                            TextareaState::new(window, cx)
                                .rows(4)
                                .default_value(init)
                                .placeholder(ph)
                        });
                        self.multiline_fields.insert(field.key.clone(), ent);
                    }
                }
                FieldKind::Bool => {
                    let v = current.and_then(Value::as_bool).unwrap_or(false);
                    self.bool_fields.insert(field.key.clone(), v);
                }
                FieldKind::Select { options } => {
                    let v = current
                        .and_then(Value::as_str)
                        .map(str::to_string)
                        .or_else(|| options.first().map(|o| o.value.clone()))
                        .unwrap_or_default();
                    self.select_fields.insert(field.key.clone(), v);
                }
                FieldKind::MultiSelect { .. } => {
                    let set: BTreeSet<String> = current
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect()
                        })
                        .unwrap_or_default();
                    self.multi_fields.insert(field.key.clone(), set);
                }
                _ => {}
            }
        }
    }

    fn load_module(&mut self, module: String, window: &mut Window, cx: &mut Context<Self>) {
        self.loaded_module = Some(module.clone());
        if let Some(mod_in) = &self.module_input {
            let cur = mod_in.read(cx).value().to_string();
            if cur != module {
                mod_in.update(cx, |s, cx| s.set_value(module.clone(), window, cx));
            }
        }
        let req = PluginDrawerRequest::LoadDetail {
            id: self.row.id.clone(),
            host: self.row.host,
            module,
        };
        self.run_detail_action(req, None, window, cx);
    }

    fn run_detail_action(
        &mut self,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.action_seq = self.action_seq.wrapping_add(1);
        let seq = self.action_seq;
        let saving = matches!(request, PluginDrawerRequest::SaveDetail { .. });
        self.busy = true;
        self.busy_saving = saving;
        if !saving {
            // A reload replaces the editor contents; block saves until it succeeds.
            self.detail_loaded = false;
        }
        self.error = None;
        self.notice = None;
        let tx = self.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(Command::PluginAction {
                    request: Box::new(request),
                    reply: reply_tx,
                })
                .is_err()
            {
                let _ = this.update_in(cx, |view, _, cx| {
                    if view.action_seq != seq {
                        return;
                    }
                    view.busy = false;
                    view.busy_saving = false;
                    view.error = Some("本地服务连接已关闭".into());
                    cx.notify();
                });
                return;
            }
            let res = await_detail_reply(
                reply_rx,
                cx.background_executor().timer(DETAIL_ACTION_TIMEOUT),
            )
            .await;
            let _ = this.update_in(cx, |view, window, cx| {
                if view.action_seq != seq {
                    return;
                }
                view.busy = false;
                view.busy_saving = false;
                match res {
                    Some(Ok(PluginDrawerResponse::Detail(detail))) => {
                        view.detail_loaded = true;
                        view.raw_settings = detail.settings.clone();
                        let hosts_text = detail.granted_hosts.join("\n");
                        let settings_text = serde_json::to_string_pretty(&detail.settings)
                            .unwrap_or_else(|_| "{}".into());
                        if let Some(h) = &view.hosts_input {
                            h.update(cx, |s, cx| s.set_value(hosts_text, window, cx));
                        }
                        if let Some(s_in) = &view.settings_input {
                            s_in.update(cx, |s, cx| s.set_value(settings_text, window, cx));
                        }
                        if let Some(schema) = view
                            .describe
                            .as_ref()
                            .and_then(|d| d.config_schema.as_ref())
                            .cloned()
                        {
                            view.populate_schema_fields(&schema, window, cx);
                        }
                        view.notice = success_notice;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(err)) => {
                        view.error = Some(err);
                    }
                    None if saving => {
                        // The queued save may still land later; force a re-read before editing.
                        view.detail_loaded = false;
                        view.error = Some(SAVE_TIMEOUT_MSG.into());
                    }
                    None => {
                        view.error = Some(LOAD_TIMEOUT_MSG.into());
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn close_inspector(&self, cx: &mut Context<Self>) {
        if let Some(shell) = self.shell.upgrade() {
            shell.update(cx, |shell, cx| {
                shell.clear_plugin_inspector();
                cx.notify();
            });
        }
    }

    fn current_draft_preview_map(&self, cx: &App) -> Map<String, Value> {
        let mut preview = self.raw_settings.as_object().cloned().unwrap_or_default();
        for (k, &v) in &self.bool_fields {
            preview.insert(k.clone(), Value::Bool(v));
        }
        for (k, v) in &self.select_fields {
            preview.insert(k.clone(), Value::String(v.clone()));
        }
        for (k, ent) in &self.text_fields {
            preview.insert(k.clone(), Value::String(ent.read(cx).value().to_string()));
        }
        preview
    }

    /// Why saving the raw settings editor is blocked right now (`None` = allowed).
    fn raw_save_blocked(&self, cx: &App) -> Option<&'static str> {
        if !self.detail_loaded {
            return Some(SAVE_BLOCKED_NOT_LOADED);
        }
        let empty = self
            .settings_input
            .as_ref()
            .is_none_or(|s| s.read(cx).value().trim().is_empty());
        empty.then_some(SAVE_BLOCKED_EMPTY)
    }

    fn save_schema_form(&mut self, schema: &ConfigSchema, window: &Window, cx: &mut Context<Self>) {
        // The form merges into `raw_settings`; without a successful read that would drop every
        // field the form does not show.
        if !self.detail_loaded {
            self.error = Some(SAVE_BLOCKED_NOT_LOADED.into());
            cx.notify();
            return;
        }
        let mut text_vals = BTreeMap::new();
        for (k, ent) in &self.text_fields {
            text_vals.insert(k.clone(), ent.read(cx).value().to_string());
        }
        for (k, ent) in &self.multiline_fields {
            text_vals.insert(k.clone(), ent.read(cx).value().to_string());
        }
        let merged = match merge_schema_values(
            &self.raw_settings,
            schema,
            &self.bool_fields,
            &self.select_fields,
            &self.multi_fields,
            &text_vals,
        ) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err);
                cx.notify();
                return;
            }
        };
        let is_gateway = self.row.host == PluginHost::Gateway;
        let granted_hosts = if is_gateway {
            self.hosts_input
                .as_ref()
                .map(|h| parse_hosts_text(&h.read(cx).value()))
        } else {
            None
        };
        let module = schema
            .module
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("default")
            .to_string();
        self.run_detail_action(
            PluginDrawerRequest::SaveDetail {
                id: self.row.id.clone(),
                host: self.row.host,
                module,
                granted_hosts,
                settings: merged,
            },
            Some("配置已保存并立即生效".into()),
            window,
            cx,
        );
    }

    fn save_raw_json(&mut self, window: &Window, cx: &mut Context<Self>) {
        if let Some(reason) = self.raw_save_blocked(cx) {
            self.error = Some(reason.into());
            cx.notify();
            return;
        }
        let module = self
            .module_input
            .as_ref()
            .map(|m| m.read(cx).value().trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "default".to_string());
        let raw_json = self
            .settings_input
            .as_ref()
            .map(|s| s.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let parsed: Value = match serde_json::from_str(&raw_json) {
            Ok(v) => v,
            Err(e) => {
                self.error = Some(format!("原始设置格式有误：{e}"));
                cx.notify();
                return;
            }
        };
        if !parsed.is_object() {
            self.error = Some("原始设置最外层必须是 { … } 形式的对象".into());
            cx.notify();
            return;
        }
        let granted_hosts = if self.row.host == PluginHost::Gateway {
            self.hosts_input
                .as_ref()
                .map(|h| parse_hosts_text(&h.read(cx).value()))
        } else {
            None
        };
        self.run_detail_action(
            PluginDrawerRequest::SaveDetail {
                id: self.row.id.clone(),
                host: self.row.host,
                module,
                granted_hosts,
                settings: parsed,
            },
            Some("配置已保存并立即生效".into()),
            window,
            cx,
        );
    }

    fn start_action_or_invoke(
        &mut self,
        action: ActionSpec,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if action.confirm.is_some() || !action.inputs.is_empty() {
            let mut text_inputs = BTreeMap::new();
            let mut bool_inputs = BTreeMap::new();
            let mut select_inputs = BTreeMap::new();
            for f in &action.inputs {
                match &f.kind {
                    FieldKind::Bool => {
                        let def = f.default.as_ref().and_then(Value::as_bool).unwrap_or(false);
                        bool_inputs.insert(f.key.clone(), def);
                    }
                    FieldKind::Select { options } => {
                        let def = f
                            .default
                            .as_ref()
                            .and_then(Value::as_str)
                            .map(str::to_string)
                            .or_else(|| options.first().map(|o| o.value.clone()))
                            .unwrap_or_default();
                        select_inputs.insert(f.key.clone(), def);
                    }
                    _ => {
                        let def = match f.default.as_ref() {
                            Some(Value::String(s)) => s.clone(),
                            Some(Value::Number(n)) => n.to_string(),
                            _ => String::new(),
                        };
                        let ph = f.placeholder.clone().unwrap_or_default();
                        let ent = cx.new(|cx| {
                            InputState::new(window, cx)
                                .default_value(def)
                                .placeholder(ph)
                        });
                        text_inputs.insert(f.key.clone(), ent);
                    }
                }
            }
            self.pending_action = Some(PendingActionState {
                action,
                text_inputs,
                bool_inputs,
                select_inputs,
            });
            cx.notify();
            return;
        }
        let _ = self.tx.send(Command::InvokePluginAction {
            plugin_id: self.row.id.clone(),
            action_id: action.id,
            payload: serde_json::json!({}),
        });
        self.notice = Some(format!(
            "已执行「{}」",
            if action.label.trim().is_empty() {
                "操作"
            } else {
                action.label.as_str()
            }
        ));
        cx.notify();
    }

    fn render_status_view(&self, sv: &StatusView, cx: &App) -> AnyElement {
        let p = &self.palette;
        let overall = status_tone_to_status(sv.tone);
        let mut box_el = tonal_section(p)
            .w_full()
            .min_w_0()
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(8.));

        if let Some(summary) = sv.summary.as_deref().filter(|s| !s.trim().is_empty()) {
            box_el = box_el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(dot(p, overall))
                    .child(
                        div().flex_1().min_w_0().child(
                            text(type_scale::BODY, p.text_primary, summary.to_string())
                                .font_weight(weight(600)),
                        ),
                    ),
            );
        }

        for (idx, item) in sv.items.iter().enumerate() {
            let st = status_tone_to_status(item.tone);
            let show_dot = !matches!(item.tone, StatusTone::Neutral | StatusTone::Unknown);
            let val_text = mask_account(&item.value, self.hide_accounts);
            box_el = box_el.child(
                div()
                    .w_full()
                    .min_w_0()
                    .when(idx > 0 || sv.summary.is_some(), |d| {
                        d.pt(px(6.))
                            .border_t_1()
                            .border_color(c(p.outline_variant()))
                    })
                    .flex()
                    .items_start()
                    .gap(px(12.))
                    .child(div().max_w(px(136.)).flex_none().child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        item.label.clone(),
                    )))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .items_start()
                            .justify_end()
                            .gap(px(6.))
                            .when(show_dot, |d| d.child(div().pt(px(5.)).child(dot(p, st))))
                            .child(div().flex_1().min_w_0().child(if item.mono {
                                mono(p.text_primary, val_text, cx)
                            } else {
                                text(type_scale::SUB, p.text_primary, val_text)
                            })),
                    ),
            );
        }

        for notice in &sv.notices {
            if !notice.trim().is_empty() {
                box_el = box_el.child(text(type_scale::SUB, p.warn, notice.clone()));
            }
        }

        box_el.into_any_element()
    }

    fn render_field(&self, field: &FieldSpec, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        let label = if field.label.trim().is_empty() {
            field.key.clone()
        } else {
            field.label.clone()
        };
        let label_display = if field.required {
            format!("{label} *")
        } else {
            label.clone()
        };

        let header = div()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(text(type_scale::BODY, p.text_primary, label_display).font_weight(weight(500)))
            .when_some(
                field
                    .description
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(ToString::to_string),
                |d, desc| d.child(text(type_scale::SUB, p.text_secondary, desc)),
            );

        match &field.kind {
            FieldKind::Bool => {
                let checked = self.bool_fields.get(&field.key).copied().unwrap_or(false);
                let key = field.key.clone();
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(div().flex_1().min_w_0().child(header))
                    .child(
                        Switch::new(SharedString::from(format!("decl-bool-{}", field.key)))
                            .checked(checked)
                            .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                this.bool_fields.insert(key.clone(), *v);
                                cx.notify();
                            })),
                    )
                    .into_any_element()
            }
            FieldKind::Text => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(header)
                .when_some(self.text_fields.get(&field.key), |d, ent| {
                    d.child(Input::new(ent))
                })
                .into_any_element(),
            FieldKind::Integer { min, max } => {
                let range_hint = match (min, max) {
                    (Some(lo), Some(hi)) => Some(format!("范围 {lo} ~ {hi}")),
                    (Some(lo), None) => Some(format!("最小 {lo}")),
                    (None, Some(hi)) => Some(format!("最大 {hi}")),
                    (None, None) => None,
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(header)
                            .when_some(range_hint, |d, r| {
                                d.child(text(type_scale::SUB, p.text_tertiary(), r))
                            }),
                    )
                    .when_some(self.text_fields.get(&field.key), |d, ent| {
                        d.child(Input::new(ent))
                    })
                    .into_any_element()
            }
            FieldKind::Number { min, max } => {
                let range_hint = match (min, max) {
                    (Some(lo), Some(hi)) => Some(format!("范围 {lo} ~ {hi}")),
                    (Some(lo), None) => Some(format!("最小 {lo}")),
                    (None, Some(hi)) => Some(format!("最大 {hi}")),
                    (None, None) => None,
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(header)
                            .when_some(range_hint, |d, r| {
                                d.child(text(type_scale::SUB, p.text_tertiary(), r))
                            }),
                    )
                    .when_some(self.text_fields.get(&field.key), |d, ent| {
                        d.child(Input::new(ent))
                    })
                    .into_any_element()
            }
            FieldKind::MultilineText | FieldKind::StringList | FieldKind::JsonObject => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(header)
                .when_some(self.multiline_fields.get(&field.key), |d, ent| {
                    d.child(Textarea::new(ent).h(px(96.)))
                })
                .into_any_element(),
            FieldKind::Select { options } => {
                let current = self
                    .select_fields
                    .get(&field.key)
                    .map(String::as_str)
                    .unwrap_or("");
                let hover_bg = state_layer_hover(p, false);
                let mut pills = div().flex().flex_wrap().gap(px(6.));
                for opt in options {
                    let active = current == opt.value;
                    let key = field.key.clone();
                    let val = opt.value.clone();
                    let opt_label = if opt.label.trim().is_empty() {
                        opt.value.clone()
                    } else {
                        opt.label.clone()
                    };
                    pills =
                        pills.child(
                            div()
                                .id(SharedString::from(format!(
                                    "decl-sel-{}-{}",
                                    field.key, opt.value
                                )))
                                .h(px(30.))
                                .px(px(12.))
                                .rounded_full()
                                .cursor_pointer()
                                .bg(if active {
                                    c(p.primary_container())
                                } else {
                                    c(p.surface_container_high())
                                })
                                .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                                .flex()
                                .items_center()
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container()
                                        } else {
                                            p.text_primary
                                        },
                                        opt_label,
                                    )
                                    .font_weight(weight(if active { 600 } else { 400 })),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.select_fields.insert(key.clone(), val.clone());
                                    cx.notify();
                                })),
                        );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(header)
                    .child(pills)
                    .into_any_element()
            }
            FieldKind::MultiSelect { options } => {
                let selected_set = self.multi_fields.get(&field.key);
                let hover_bg = state_layer_hover(p, false);
                let mut pills = div().flex().flex_wrap().gap(px(6.));
                for opt in options {
                    let active = selected_set.is_some_and(|s| s.contains(&opt.value));
                    let key = field.key.clone();
                    let val = opt.value.clone();
                    let opt_label = if opt.label.trim().is_empty() {
                        opt.value.clone()
                    } else {
                        opt.label.clone()
                    };
                    pills =
                        pills.child(
                            div()
                                .id(SharedString::from(format!(
                                    "decl-msel-{}-{}",
                                    field.key, opt.value
                                )))
                                .h(px(30.))
                                .px(px(11.))
                                .rounded_full()
                                .cursor_pointer()
                                .bg(if active {
                                    c(p.primary_container())
                                } else {
                                    c(p.surface_container_high())
                                })
                                .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .when(active, |d| {
                                    d.child(
                                        Icon::new(IconName::Check)
                                            .size(px(12.))
                                            .text_color(c(p.on_primary_container())),
                                    )
                                })
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container()
                                        } else {
                                            p.text_primary
                                        },
                                        opt_label,
                                    )
                                    .font_weight(weight(if active { 600 } else { 400 })),
                                )
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    let set = this.multi_fields.entry(key.clone()).or_default();
                                    if set.contains(&val) {
                                        set.remove(&val);
                                    } else {
                                        set.insert(val.clone());
                                    }
                                    cx.notify();
                                })),
                        );
                }
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(header)
                    .child(pills)
                    .into_any_element()
            }
            FieldKind::Secret { pool } => {
                let pool_name = if pool.trim().is_empty() {
                    field.key.clone()
                } else {
                    pool.clone()
                };
                let matched_pool = self
                    .keypools
                    .iter()
                    .find(|kp| kp.plugin == self.row.id && kp.pool == pool_name);
                let tx_add = self.tx.clone();
                let plugin_id = self.row.id.clone();
                let add_pool = pool_name.clone();
                let add_title = format!("添加密钥 · {label}");

                let mut secret_box = div()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(c(p.surface_container_high()))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(header))
                            .child(
                                Button::new(SharedString::from(format!(
                                    "decl-secret-add-{}-{}",
                                    self.row.id, pool_name
                                )))
                                .label("添加密钥")
                                .icon(IconName::Plus)
                                .outline()
                                .compact()
                                .on_click(
                                    move |_, window, cx| {
                                        open_add_key_sheet(
                                            window,
                                            cx,
                                            tx_add.clone(),
                                            plugin_id.clone(),
                                            add_pool.clone(),
                                            add_title.clone(),
                                        );
                                    },
                                ),
                            ),
                    );

                match matched_pool {
                    Some(kp) if !kp.keys.is_empty() => {
                        for k in &kp.keys {
                            let tx_edit = self.tx.clone();
                            let p_edit = self.row.id.clone();
                            let pool_edit = pool_name.clone();
                            let key_clone = k.clone();
                            let p_rm = self.row.id.clone();
                            let pool_rm = pool_name.clone();
                            let key_id_rm = k.id;
                            let k_label = mask_account(
                                if k.label.trim().is_empty() {
                                    "默认密钥"
                                } else {
                                    k.label.as_str()
                                },
                                self.hide_accounts,
                            );
                            let k_st = if k.cooldown_secs.unwrap_or(0) > 0 {
                                Status::Warn
                            } else {
                                Status::Ok
                            };

                            secret_box = secret_box.child(
                                div()
                                    .pt(px(8.))
                                    .border_t_1()
                                    .border_color(c(p.outline_variant()))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .flex()
                                            .items_center()
                                            .gap(px(8.))
                                            .child(dot(p, k_st))
                                            .child(text(type_scale::SUB, p.text_primary, k_label))
                                            .child(mono(p.text_secondary, k.masked.clone(), cx)),
                                    )
                                    .child(
                                        div()
                                            .flex_none()
                                            .flex()
                                            .items_center()
                                            .gap(px(4.))
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "decl-secret-edit-{}-{}",
                                                    pool_name, k.id
                                                )))
                                                .label("修改")
                                                .ghost()
                                                .compact()
                                                .on_click(move |_, window, cx| {
                                                    open_edit_key_sheet(
                                                        window,
                                                        cx,
                                                        tx_edit.clone(),
                                                        p_edit.clone(),
                                                        pool_edit.clone(),
                                                        key_clone.clone(),
                                                    );
                                                }),
                                            )
                                            .child(
                                                Button::new(SharedString::from(format!(
                                                    "decl-secret-rm-{}-{}",
                                                    pool_name, k.id
                                                )))
                                                .label("删除")
                                                .danger()
                                                .ghost()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    let _ = this.tx.send(Command::RemovePoolKey {
                                                        plugin: p_rm.clone(),
                                                        pool: pool_rm.clone(),
                                                        key_id: key_id_rm,
                                                    });
                                                    cx.notify();
                                                })),
                                            ),
                                    ),
                            );
                        }
                    }
                    _ => {
                        secret_box = secret_box.child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "尚未配置密钥（保存后本地自动加密存储）",
                        ));
                    }
                }
                secret_box.into_any_element()
            }
            FieldKind::AllowHosts => div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .child(header)
                .when_some(self.hosts_input.as_ref(), |d, ent| {
                    d.child(Textarea::new(ent).h(px(88.)))
                })
                .into_any_element(),
            FieldKind::Unknown | _ => div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(header)
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "当前版本暂不支持该配置项，可在页面底部「原始设置」中修改。",
                ))
                .into_any_element(),
        }
    }

    /// Update & compatibility diagnostic banner inside the inspector (kept out of `render` to
    /// bound its stack frame).
    #[inline(never)]
    fn render_update_banner(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette;
        match &self.row.update {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !self.row.pinned => {
                let id_upd = self.row.id.clone();
                let host = self.row.host;
                Some(
                    tonal_section(&p)
                        .flex_shrink_0()
                        .p(px(12.))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(text(
                            type_scale::SUB,
                            p.text_primary,
                            format!("发现新版本 v{latest}（当前 v{}）", self.row.version),
                        ))
                        .child(
                            Button::new("inspector-update-plugin")
                                .label(format!("更新 v{latest}"))
                                .primary()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = this.tx.send(Command::PreviewUpdate {
                                        id: id_upd.clone(),
                                        host,
                                    });
                                    this.notice = Some(format!("正在检查并更新 {id_upd}…"));
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                )
            }
            Some(PluginUpdateStatus::UpdateIncompatible { latest, reason, .. }) => Some(
                div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(text(
                        type_scale::SUB,
                        p.warn,
                        format!("新版 v{latest} 需升级客户端：{reason}"),
                    )))
                    .child(
                        Button::new("inspector-upgrade-app")
                            .label("升级客户端")
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(shell) = this.shell.upgrade() {
                                    shell.update(cx, |shell, cx| {
                                        shell.navigate_to(
                                            PageId::Settings(SettingsSection::Storage),
                                            cx,
                                        );
                                    });
                                }
                            })),
                    )
                    .into_any_element(),
            ),
            Some(PluginUpdateStatus::LocalOnly { .. }) => {
                let switchable = self
                    .diagnostic
                    .as_ref()
                    .and_then(|d| d.switchable_source_id.clone());
                let id_sw = self.row.id.clone();
                let host = self.row.host;
                Some(
                    tonal_section(&p)
                        .flex_shrink_0()
                        .p(px(12.))
                        .flex_row()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(div().flex_1().min_w_0().child(text(
                            type_scale::SUB,
                            if switchable.is_some() {
                                p.warn
                            } else {
                                p.text_secondary
                            },
                            if let Some(src) = &switchable {
                                format!("当前为本地/单仓库来源，可切换至已订阅来源「{src}」自动检测更新。")
                            } else {
                                "当前为仅本地开发/手动安装来源，不会自动检查远端更新。".into()
                            },
                        )))
                        .when(switchable.is_some(), |d| {
                            d.child(
                                Button::new("inspector-switch-registry")
                                    .label("切换官方源")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.tx.send(
                                            Command::SwitchPluginToRegistrySource {
                                                id: id_sw.clone(),
                                                host,
                                            },
                                        );
                                        this.notice = Some("正在切换至已订阅插件源…".into());
                                        cx.notify();
                                    })),
                            )
                        })
                        .into_any_element(),
                )
            }
            Some(PluginUpdateStatus::SourceUnavailable { reason, .. }) => {
                let rep = self.diagnostic.as_ref().and_then(|d| {
                    d.replacement_id.clone().map(|id| {
                        (
                            id,
                            d.replacement_name.clone(),
                            d.replacement_source_id.clone(),
                            d.replacement_is_local,
                        )
                    })
                });
                Some(
                    div()
                        .flex_shrink_0()
                        .p(px(12.))
                        .rounded(px(10.))
                        .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.))
                        .child(div().flex_1().min_w_0().child(text(
                            type_scale::SUB,
                            p.warn,
                            if let Some((ref rep_id, ref rep_name, _, _)) = rep {
                                let lbl = rep_name
                                    .as_deref()
                                    .filter(|s| !s.trim().is_empty())
                                    .unwrap_or(rep_id.as_str());
                                format!(
                                    "原插件已更名或下架，建议迁移至替代插件「{lbl}」（{rep_id}）。"
                                )
                            } else {
                                format!("无法检查更新：{reason}")
                            },
                        )))
                        .when_some(rep, |d, (rep_id, rep_name, rep_src, rep_local)| {
                            let lbl = rep_name
                                .filter(|s| !s.trim().is_empty())
                                .unwrap_or_else(|| rep_id.clone());
                            let rep_host = if rep_local {
                                PluginHost::Local
                            } else {
                                PluginHost::Gateway
                            };
                            d.child(
                                Button::new("inspector-install-replacement")
                                    .label(format!("安装 {lbl}"))
                                    .primary()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        let _ = this.tx.send(Command::PreviewInstall {
                                            id: rep_id.clone(),
                                            source: rep_src.clone(),
                                            host: rep_host,
                                        });
                                        this.notice = Some(format!("正在加载替代插件 {rep_id}…"));
                                        cx.notify();
                                    })),
                            )
                        })
                        .into_any_element(),
                )
            }
            Some(PluginUpdateStatus::Rejected { reason, .. }) => Some(
                div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(c(p.error).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .child(text(
                        type_scale::SUB,
                        p.error,
                        format!("插件更新被拒绝：{reason}"),
                    ))
                    .into_any_element(),
            ),
            _ => None,
        }
    }

    /// Where this plugin's settings live: a jump to the native page, or a pointer to the
    /// developer section. Kept out of `render` to bound its stack frame.
    #[inline(never)]
    fn render_guide(&self, has_schema_fields: bool, cx: &mut Context<Self>) -> Option<AnyElement> {
        let p = self.palette;
        let native_page = native_settings_page(&self.row.slots).filter(|nav| {
            let Some(shell) = self.shell.upgrade() else {
                return true;
            };
            let shell = shell.read(cx);
            match nav.page {
                PageId::Mcp => shell.is_mcp_enabled(),
                PageId::Skills => shell.is_skills_enabled(),
                _ => true,
            }
        });
        let guide_text = match (&native_page, &self.ui_error) {
            (_, Some(ui_err)) => Some(format!(
                "未能读取插件的设置界面（{ui_err}）。可点右上角的刷新按钮重试，或到页面底部展开「原始设置」修改。"
            )),
            (Some(nav), None) => Some(format!("日常设置请到「{}」页修改。", nav.title)),
            (None, None) if !has_schema_fields => Some(
                "这个插件没有图形化设置页。需要修改时，到页面底部展开「原始设置」。".to_string(),
            ),
            (None, None) => None,
        };
        guide_text.map(|msg| {
            let mut guide = with_test_selector(
                tonal_section(&p)
                    .flex_shrink_0()
                    .p(px(14.))
                    .flex_row()
                    .items_center()
                    .gap(px(12.)),
                || "inspector-guide".to_string(),
            )
            .child(div().flex_1().min_w_0().child(text(
                type_scale::SUB,
                p.text_secondary,
                msg,
            )));
            if let Some(nav) = native_page {
                let button = Button::new("inspector-open-native-page")
                    .label(nav.button)
                    .compact();
                // Keep a single primary action per drawer: the schema form owns it when present.
                let button = if has_schema_fields {
                    button.outline()
                } else {
                    button.primary()
                };
                guide = guide.child(
                    with_test_selector(div().flex_none(), || {
                        "inspector-open-native-page".to_string()
                    })
                    .child(button.on_click(cx.listener(
                        move |this, _, _, cx| {
                            if let Some(section) = nav.routing_section {
                                select_routing_section(section, cx);
                            }
                            if nav.page == PageId::Providers {
                                select_provider_group(this.row.id.clone(), cx);
                            }
                            if let Some(shell) = this.shell.upgrade() {
                                let page = nav.page.clone();
                                let focus_pid =
                                    (page == PageId::Agents).then(|| this.row.id.clone());
                                shell.update(cx, |shell, cx| {
                                    if let (Some(pid), Some(live)) = (focus_pid, &mut shell.live) {
                                        live.pending_focus_agent = Some(pid);
                                    }
                                    shell.navigate_to(page, cx);
                                });
                            }
                        },
                    ))),
                );
            }
            guide.into_any_element()
        })
    }

    /// Collapsed developer section with the raw settings editor.
    #[inline(never)]
    fn render_raw_settings(
        &self,
        is_gateway: bool,
        schema_has_allow_hosts: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette;
        let mut raw_disclosure = with_test_selector(
            tonal_section(&p).flex_shrink_0().p(px(14.)).gap(px(10.)),
            || "inspector-raw-json-section".to_string(),
        )
        .child(
            div()
                .id("inspector-toggle-raw-json")
                .cursor_pointer()
                .flex()
                .items_center()
                .justify_between()
                .gap(px(8.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(
                            Icon::new(if self.show_raw_json {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .size(px(14.))
                            .text_color(c(p.text_secondary)),
                        )
                        .child(text(
                            type_scale::BODY,
                            p.text_primary,
                            "原始设置（开发者选项）",
                        )),
                )
                .child(text(
                    type_scale::SUB,
                    p.text_tertiary(),
                    "直接修改插件保存的原始数据",
                ))
                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                    this.show_raw_json = !this.show_raw_json;
                    cx.notify();
                })),
        );

        if self.show_raw_json {
            if is_gateway
                && !schema_has_allow_hosts
                && let Some(hosts) = &self.hosts_input
            {
                raw_disclosure = raw_disclosure.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(text(type_scale::SUB, p.text_primary, "额外允许访问的域名"))
                        .child(text(
                            type_scale::SUB,
                            p.text_secondary,
                            "每行填写一个允许该插件额外访问的域名，留空表示不额外放行。",
                        ))
                        .child(Textarea::new(hosts).h(px(80.))),
                );
            }
            if let (Some(mod_in), Some(set_in)) = (&self.module_input, &self.settings_input) {
                let picker = if self.show_module_picker {
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().flex_1().child(Input::new(mod_in)))
                        .child(
                            Button::new("inspector-load-mod")
                                .label(if self.busy && !self.busy_saving {
                                    "读取中…"
                                } else {
                                    "读取"
                                })
                                .outline()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let m = this
                                        .module_input
                                        .as_ref()
                                        .map(|i| i.read(cx).value().trim().to_string())
                                        .filter(|s| !s.is_empty())
                                        .unwrap_or_else(|| this.target_module());
                                    this.load_module(m, window, cx);
                                })),
                        )
                } else {
                    div().child(
                        div()
                            .id("inspector-toggle-module-picker")
                            .cursor_pointer()
                            .child(text(type_scale::SUB, p.primary(), "读取其他设置分组"))
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.show_module_picker = true;
                                cx.notify();
                            })),
                    )
                };
                let raw_blocked = self.raw_save_blocked(cx);
                raw_disclosure = raw_disclosure
                    .child(picker)
                    .child(Textarea::new(set_in).h(px(180.)))
                    .child(save_row(
                        &p,
                        raw_blocked.filter(|_| !self.busy),
                        with_test_selector(div(), || "inspector-save-raw".to_string()).child(
                            Button::new("inspector-save-raw")
                                .label(if self.busy && self.busy_saving {
                                    "保存中…"
                                } else if self.busy {
                                    "读取中…"
                                } else {
                                    "保存原始设置"
                                })
                                .outline()
                                .compact()
                                .disabled(self.busy || raw_blocked.is_some())
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.save_raw_json(window, cx);
                                })),
                        ),
                    ));
            }
        }
        raw_disclosure.into_any_element()
    }

    fn render_decl_node(&self, node: &DeclNode, cx: &mut Context<Self>) -> AnyElement {
        let p = &self.palette;
        match node {
            DeclNode::Section { title, children } => tonal_section(p)
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .p(px(14.))
                .gap(px(8.))
                .child(text(type_scale::GROUP, p.text_primary, title.clone()))
                .children(children.iter().map(|ch| self.render_decl_node(ch, cx)))
                .into_any_element(),
            DeclNode::KeyValue { label, value } => {
                decl_key_value_row(p, label.clone(), mask_account(value, self.hide_accounts))
                    .into_any_element()
            }
            DeclNode::Table { columns, rows } => {
                // First column fixed, the rest share the width; every cell wraps to two lines so
                // long chains stay readable inside the 520px drawer instead of a one-word stub.
                let cell = |ix: usize, el: Div| {
                    let slot = if ix == 0 {
                        div().w(px(DECL_TABLE_FIRST_COL_W)).flex_none()
                    } else {
                        div().flex_1().min_w_0()
                    };
                    slot.child(el.line_clamp(2).text_ellipsis())
                };
                let mut table = div()
                    .w_full()
                    .min_w_0()
                    .flex_shrink_0()
                    .rounded(px(8.))
                    .bg(c(p.surface_container_high()))
                    .overflow_hidden()
                    .flex()
                    .flex_col();
                table = table.child(
                    div()
                        .w_full()
                        .min_w_0()
                        .flex_shrink_0()
                        .px(px(10.))
                        .py(px(7.))
                        .border_b_1()
                        .border_color(c(p.outline_variant()))
                        .flex()
                        .gap(px(10.))
                        .children(columns.iter().enumerate().map(|(ix, col)| {
                            cell(
                                ix,
                                text(type_scale::SUB, p.text_secondary, col.clone())
                                    .font_weight(weight(600)),
                            )
                        })),
                );
                for (r_idx, row) in rows.iter().take(DECL_TABLE_ROW_LIMIT).enumerate() {
                    let row_el = with_test_selector(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex_shrink_0()
                            .px(px(10.))
                            .py(px(6.))
                            .when(r_idx > 0, |d| {
                                d.border_t_1().border_color(c(p.outline_variant()))
                            })
                            .flex()
                            .items_start()
                            .gap(px(10.))
                            .children(row.iter().enumerate().map(|(ix, value)| {
                                cell(ix, text(type_scale::SUB, p.text_primary, value.clone()))
                            })),
                        move || format!("inspector-table-row-{r_idx}"),
                    );
                    table = table.child(row_el);
                }
                let hidden = rows.len().saturating_sub(DECL_TABLE_ROW_LIMIT);
                if hidden > 0 {
                    table = table.child(with_test_selector(
                        div()
                            .px(px(10.))
                            .py(px(6.))
                            .border_t_1()
                            .border_color(c(p.outline_variant()))
                            .child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                format!("还有 {hidden} 行未显示"),
                            )),
                        || "inspector-table-more".to_string(),
                    ));
                }
                table.into_any_element()
            }
            DeclNode::Meter { label, value } => {
                let ratio = value.clamp(0.0, 1.0) as f32;
                let pct = (ratio * 100.0).round() as u32;
                let fill_w = (220.0_f32 * ratio).round();
                let bar_color = if ratio >= 0.95 {
                    p.error
                } else if ratio >= 0.80 {
                    p.warn
                } else {
                    p.primary()
                };
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .child(
                        div()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(div().flex_1().min_w_0().child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                label.clone(),
                            )))
                            .child(
                                text(type_scale::SUB, p.text_primary, format!("{pct}%"))
                                    .flex_none(),
                            ),
                    )
                    .child(
                        div()
                            .w(px(220.))
                            .h(px(7.))
                            .rounded_full()
                            .bg(c(p.surface_container_high()))
                            .overflow_hidden()
                            .child(div().w(px(fill_w)).h_full().rounded_full().bg(c(bar_color))),
                    )
                    .into_any_element()
            }
            DeclNode::Chart { title, points } => {
                let max = points.iter().copied().fold(f64::MIN, f64::max).max(1.0);
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(type_scale::SUB, p.text_secondary, title.clone()))
                    .child(div().h(px(72.)).flex().items_end().gap(px(4.)).children(
                        points.iter().take(48).map(|v| {
                            let h = ((*v / max).clamp(0.05, 1.0) * 64.0) as f32;
                            div().flex_1().h(px(h)).rounded_t(px(3.)).bg(c(p.primary()))
                        }),
                    ))
                    .into_any_element()
            }
            DeclNode::Form { children } => div()
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(8.))
                .children(children.iter().map(|ch| self.render_decl_node(ch, cx)))
                .into_any_element(),
            DeclNode::Link { label, url } => {
                let lbl = label.clone();
                let u = url.clone();
                div()
                    .w_full()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().flex_1().min_w_0().child(text(
                        type_scale::SUB,
                        p.text_primary,
                        label.clone(),
                    )))
                    .child(
                        div().flex_none().child(
                            Button::new(SharedString::from(format!("decl-link-{label}")))
                                .label("查看链接")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.pending_link = Some((lbl.clone(), u.clone()));
                                    cx.notify();
                                })),
                        ),
                    )
                    .into_any_element()
            }
            DeclNode::Unknown | _ => div()
                .w_full()
                .min_w_0()
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(c(p.surface_container_high()))
                .child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    "此区域需更新桌面端后显示",
                ))
                .into_any_element(),
        }
    }
}

impl Render for PluginInspectorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_base_inputs(window, cx);
        self.ensure_schema_inputs(window, cx);
        let target_mod = self.target_module();
        let module_changed = self.loaded_module.as_deref() != Some(target_mod.as_str());
        if self.needs_detail_load || (module_changed && !self.busy_saving) {
            self.needs_detail_load = false;
            self.load_module(target_mod, window, cx);
        }

        let p = self.palette;
        let (st, status_label) = friendly_plugin_status(&self.row);
        let display_name = if self.row.name.trim().is_empty() {
            self.row.id.clone()
        } else {
            self.row.name.clone()
        };
        let is_gateway = self.row.host == PluginHost::Gateway;
        let cap_rows = format_capability_summary(&self.row.capabilities);

        let schema = self
            .describe
            .as_ref()
            .and_then(|d| d.config_schema.as_ref())
            .cloned();
        let has_schema_fields = schema.as_ref().is_some_and(|s| !s.fields.is_empty());
        let schema_has_allow_hosts = schema.as_ref().is_some_and(|s| {
            s.fields
                .iter()
                .any(|f| matches!(f.kind, FieldKind::AllowHosts))
        });

        let mut all_actions: Vec<ActionSpec> = Vec::new();
        if let Some(desc) = &self.describe {
            all_actions.extend(desc.actions.iter().cloned());
            if let Some(s) = &desc.config_schema {
                for act in &s.actions {
                    if !all_actions.iter().any(|a| a.id == act.id) {
                        all_actions.push(act.clone());
                    }
                }
            }
        }
        let decl_nodes: Vec<DeclNode> = self
            .describe
            .as_ref()
            .map(|d| d.nodes.clone())
            .unwrap_or_default();

        // Top drawer header.
        let header = div()
            .flex_shrink_0()
            .px(px(20.))
            .py(px(16.))
            .border_b_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .items_start()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(
                                text(type_scale::GROUP, p.text_primary, display_name)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(status_pill(&p, st, status_label)),
                    )
                    .child(
                        mono(
                            p.text_secondary,
                            format!(
                                "{} · v{} · {}",
                                self.row.id,
                                self.row.version,
                                plugin_category_label(&self.row.slots)
                            ),
                            cx,
                        )
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        with_test_selector(div(), || "inspector-reload-ui".to_string()).child(
                            Button::new("inspector-reload-ui")
                                .icon(IconName::RefreshCw)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let _ =
                                        this.tx.send(Command::LoadPluginUi(this.row.id.clone()));
                                    let m = this.target_module();
                                    this.load_module(m, window, cx);
                                })),
                        ),
                    )
                    .child(
                        with_test_selector(div(), || "inspector-close".to_string()).child(
                            div()
                                .id("inspector-close")
                                .size(px(28.))
                                .rounded_full()
                                .cursor_pointer()
                                .hover(move |d| d.bg(state_layer_hover(&p, false)))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Close)
                                        .size(px(15.))
                                        .text_color(c(p.text_secondary)),
                                )
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.close_inspector(cx);
                                })),
                        ),
                    ),
            );

        let mut body = plugins_scroll_column(plugin_inspector_scroll_id(&self.row.id))
            .px(px(20.))
            .pt(px(16.))
            .pb(px(28.))
            .gap(px(14.));

        // Error & notice banners.
        if let Some(err) = &self.error {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.error).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .child(text(type_scale::SUB, p.error, err.clone())),
            );
        }
        if let Some(msg) = &self.notice {
            body = body.child(
                div()
                    .flex_shrink_0()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.ok).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .child(text(type_scale::SUB, p.ok, msg.clone())),
            );
        }

        if let Some(banner) = self.render_update_banner(cx) {
            body = body.child(banner);
        }

        // 1. Live StatusView at top when present.
        let mut status_block = if let Some(sv) = &self.status_view {
            Some(self.render_status_view(sv, cx))
        } else if self.ui_loading {
            Some(
                tonal_section(&p)
                    .flex_shrink_0()
                    .p(px(12.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "正在加载插件配置界面…",
                    ))
                    .into_any_element(),
            )
        } else {
            None
        };

        // 2. Generic `zenpie-decl 1.1` ConfigSchema Native Form.
        let mut schema_block = if let Some(schema) =
            schema.as_ref().filter(|s| !s.fields.is_empty())
        {
            let preview_map = self.current_draft_preview_map(cx);
            let mut normal_groups: Vec<(String, Vec<FieldSpec>)> = Vec::new();
            let mut advanced_fields: Vec<FieldSpec> = Vec::new();

            for field in &schema.fields {
                if !is_field_visible(field, &preview_map) {
                    continue;
                }
                if field.advanced {
                    advanced_fields.push(field.clone());
                } else {
                    let gname = field
                        .group
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or("配置选项")
                        .to_string();
                    if let Some((_, list)) = normal_groups.iter_mut().find(|(g, _)| g == &gname) {
                        list.push(field.clone());
                    } else {
                        normal_groups.push((gname, vec![field.clone()]));
                    }
                }
            }

            let mut form_box = tonal_section(&p).flex_shrink_0().p(px(16.)).gap(px(14.));
            if let Some(title) = schema.title.as_deref().filter(|s| !s.trim().is_empty()) {
                form_box =
                    form_box.child(text(type_scale::GROUP, p.text_primary, title.to_string()));
            }
            if let Some(desc) = schema
                .description
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                form_box =
                    form_box.child(text(type_scale::SUB, p.text_secondary, desc.to_string()));
            }

            for (g_idx, (g_name, fields)) in normal_groups.iter().enumerate() {
                if g_idx > 0 {
                    form_box = form_box.child(hairline_h(&p));
                }
                if normal_groups.len() > 1 {
                    form_box =
                        form_box.child(text(type_scale::SUB, p.text_secondary, g_name.clone()));
                }
                for field in fields {
                    form_box = form_box.child(self.render_field(field, cx));
                }
            }

            if !advanced_fields.is_empty() {
                form_box = form_box.child(
                    div()
                        .pt(px(4.))
                        .flex()
                        .flex_col()
                        .gap(px(10.))
                        .child(
                            div()
                                .id("inspector-toggle-advanced-fields")
                                .cursor_pointer()
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    Icon::new(if self.show_advanced_fields {
                                        IconName::ChevronDown
                                    } else {
                                        IconName::ChevronRight
                                    })
                                    .size(px(13.))
                                    .text_color(c(p.text_secondary)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    p.text_secondary,
                                    format!("更多选项（{}）", advanced_fields.len()),
                                ))
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.show_advanced_fields = !this.show_advanced_fields;
                                    cx.notify();
                                })),
                        )
                        .when(self.show_advanced_fields, |d| {
                            d.children(advanced_fields.iter().map(|f| self.render_field(f, cx)))
                        }),
                );
            }

            let schema_for_save = schema.clone();
            let blocked = (!self.busy && !self.detail_loaded).then_some(SAVE_BLOCKED_NOT_LOADED);
            form_box = form_box.child(save_row(
                &p,
                blocked,
                Button::new("inspector-save-schema")
                    .label(if self.busy && self.busy_saving {
                        "保存中…"
                    } else if self.busy {
                        "读取中…"
                    } else {
                        "保存配置"
                    })
                    .primary()
                    .compact()
                    .disabled(self.busy || !self.detail_loaded)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.save_schema_form(&schema_for_save, window, cx);
                    })),
            ));
            Some(form_box.into_any_element())
        } else {
            None
        };

        // 3. ActionSpec buttons + inline confirmation / input panel.
        let mut actions_block = if !all_actions.is_empty() {
            let mut action_row = div().flex().flex_wrap().gap(px(8.));
            for act in all_actions {
                let label = if act.label.trim().is_empty() {
                    act.id.clone()
                } else {
                    act.label.clone()
                };
                let act_clone = act.clone();
                let btn = Button::new(SharedString::from(format!("decl-act-{}", act.id)))
                    .label(label)
                    .compact();
                let styled = match act.style {
                    ActionStyle::Primary => btn.primary(),
                    ActionStyle::Danger => btn.danger().outline(),
                    ActionStyle::Default | ActionStyle::Unknown | _ => btn.outline(),
                };
                action_row =
                    action_row.child(styled.on_click(cx.listener(move |this, _, window, cx| {
                        this.start_action_or_invoke(act_clone.clone(), window, cx);
                    })));
            }

            let mut actions_box = tonal_section(&p)
                .flex_shrink_0()
                .p(px(14.))
                .gap(px(10.))
                .child(text(type_scale::GROUP, p.text_primary, "快捷操作"))
                .child(action_row);

            if let Some(pending) = &self.pending_action {
                let confirm_msg = pending
                    .action
                    .confirm
                    .clone()
                    .unwrap_or_else(|| format!("确认执行「{}」？", pending.action.label));
                let mut confirm_panel = div()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(c(p.surface_container_high()))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(text(type_scale::BODY, p.text_primary, confirm_msg));

                for field in &pending.action.inputs {
                    let flabel = if field.label.trim().is_empty() {
                        field.key.clone()
                    } else {
                        field.label.clone()
                    };
                    if let Some(ent) = pending.text_inputs.get(&field.key) {
                        confirm_panel = confirm_panel.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(text(type_scale::SUB, p.text_secondary, flabel))
                                .child(Input::new(ent)),
                        );
                    } else if let Some(&checked) = pending.bool_inputs.get(&field.key) {
                        let k = field.key.clone();
                        confirm_panel = confirm_panel.child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(text(type_scale::SUB, p.text_secondary, flabel))
                                .child(
                                    Switch::new(SharedString::from(format!("act-bool-{k}")))
                                        .checked(checked)
                                        .on_click(cx.listener(move |this, v: &bool, _, cx| {
                                            if let Some(pa) = &mut this.pending_action {
                                                pa.bool_inputs.insert(k.clone(), *v);
                                            }
                                            cx.notify();
                                        })),
                                ),
                        );
                    } else if let (FieldKind::Select { options }, Some(cur_val)) =
                        (&field.kind, pending.select_inputs.get(&field.key))
                    {
                        let hover_bg = state_layer_hover(&p, false);
                        let mut pills = div().flex().flex_wrap().gap(px(6.));
                        for opt in options {
                            let active = cur_val == &opt.value;
                            let k = field.key.clone();
                            let val = opt.value.clone();
                            let opt_label = if opt.label.trim().is_empty() {
                                opt.value.clone()
                            } else {
                                opt.label.clone()
                            };
                            pills = pills.child(
                                div()
                                    .id(SharedString::from(format!(
                                        "act-sel-{}-{}",
                                        field.key, opt.value
                                    )))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .rounded_full()
                                    .cursor_pointer()
                                    .bg(if active {
                                        c(p.primary_container())
                                    } else {
                                        c(p.surface_container_high())
                                    })
                                    .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                                    .flex()
                                    .items_center()
                                    .child(
                                        text(
                                            type_scale::SUB,
                                            if active {
                                                p.on_primary_container()
                                            } else {
                                                p.text_primary
                                            },
                                            opt_label,
                                        )
                                        .font_weight(weight(if active { 600 } else { 400 })),
                                    )
                                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                        if let Some(pa) = &mut this.pending_action {
                                            pa.select_inputs.insert(k.clone(), val.clone());
                                        }
                                        cx.notify();
                                    })),
                            );
                        }
                        confirm_panel = confirm_panel.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .child(text(type_scale::SUB, p.text_secondary, flabel))
                                .child(pills),
                        );
                    }
                }

                confirm_panel = confirm_panel.child(
                    div()
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .child(
                            Button::new("decl-act-cancel")
                                .label("取消")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.pending_action = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("decl-act-confirm")
                                .label("确认执行")
                                .primary()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    let Some(pa) = this.pending_action.take() else {
                                        return;
                                    };
                                    let mut map = Map::new();
                                    for (k, ent) in &pa.text_inputs {
                                        map.insert(
                                            k.clone(),
                                            Value::String(ent.read(cx).value().trim().to_string()),
                                        );
                                    }
                                    for (k, &b) in &pa.bool_inputs {
                                        map.insert(k.clone(), Value::Bool(b));
                                    }
                                    for (k, s) in &pa.select_inputs {
                                        map.insert(k.clone(), Value::String(s.clone()));
                                    }
                                    let _ = this.tx.send(Command::InvokePluginAction {
                                        plugin_id: this.row.id.clone(),
                                        action_id: pa.action.id.clone(),
                                        payload: Value::Object(map),
                                    });
                                    this.notice = Some(format!(
                                        "已执行「{}」",
                                        if pa.action.label.trim().is_empty() {
                                            pa.action.id
                                        } else {
                                            pa.action.label
                                        }
                                    ));
                                    cx.notify();
                                })),
                        ),
                );
                actions_box = actions_box.child(confirm_panel);
            }

            Some(actions_box.into_any_element())
        } else {
            None
        };

        // 4. Read-only DeclNode views (KeyValue / Table / Meter / Link).
        let mut decl_nodes_block = if !decl_nodes.is_empty() {
            let mut nodes_box = tonal_section(&p)
                .w_full()
                .min_w_0()
                .flex_shrink_0()
                .p(px(14.))
                .gap(px(10.));
            for node in &decl_nodes {
                nodes_box = nodes_box.child(self.render_decl_node(node, cx));
            }
            if let Some((lbl, url)) = &self.pending_link {
                let url_copy = url.clone();
                nodes_box = nodes_box.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(c(p.surface_container_high()))
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .child(text(
                            type_scale::SUB,
                            p.text_primary,
                            format!("外部链接核对（{lbl}）"),
                        ))
                        .child(mono(p.text_secondary, url.clone(), cx))
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap(px(6.))
                                .child(
                                    Button::new("decl-link-close")
                                        .label("关闭")
                                        .ghost()
                                        .compact()
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.pending_link = None;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("decl-link-copy")
                                        .label("复制链接")
                                        .outline()
                                        .compact()
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                url_copy.clone(),
                                            ));
                                            this.pending_link = None;
                                            this.notice = Some("已复制外部链接到剪贴板".into());
                                            cx.notify();
                                        })),
                                ),
                        ),
                );
            }
            Some(nodes_box.into_any_element())
        } else {
            None
        };

        // 5. Permissions overview (plain Chinese).
        let mut perm_box = tonal_section(&p)
            .flex_shrink_0()
            .p(px(14.))
            .gap(px(6.))
            .child(text(type_scale::GROUP, p.text_primary, "权限说明"))
            .child(text(
                type_scale::SUB,
                p.text_secondary,
                format!("来源：{}", self.row.source),
            ));
        if cap_rows.is_empty() {
            perm_box = perm_box.child(text(
                type_scale::SUB,
                p.text_secondary,
                "该插件未申请额外的网络或本地文件访问权限。",
            ));
        } else {
            for (k, v) in cap_rows {
                perm_box =
                    perm_box.child(text(type_scale::SUB, p.text_secondary, format!("{k}：{v}")));
            }
        }
        let mut perm_block = Some(perm_box.into_any_element());

        let mut guide_block = self.render_guide(has_schema_fields, cx);
        let mut raw_block = Some(self.render_raw_settings(is_gateway, schema_has_allow_hosts, cx));

        for &section in &INSPECTOR_SECTION_ORDER {
            let el = match section {
                InspectorSection::Status => status_block.take(),
                InspectorSection::Guide => guide_block.take(),
                InspectorSection::SchemaForm => schema_block.take(),
                InspectorSection::RawJson => raw_block.take(),
                InspectorSection::Actions => actions_block.take(),
                InspectorSection::DeclNodes => decl_nodes_block.take(),
                InspectorSection::Permissions => perm_block.take(),
            };
            if let Some(el) = el {
                body = body.child(el);
            }
        }

        // Maintenance footer.
        let id_reload = self.row.id.clone();
        let id_pin = self.row.id.clone();
        let id_rb = self.row.id.clone();
        let host = self.row.host;
        let pinned = self.row.pinned;
        let remove_model = RemoveConfirmModel {
            id: self.row.id.clone(),
            name: self.row.name.clone(),
            version: self.row.version.clone(),
            host,
            slots: self.row.slots.clone(),
            active: self.row.active,
        };

        let footer = div()
            .flex_shrink_0()
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(c(p.outline_variant()))
            .flex()
            .items_center()
            .justify_between()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .when(self.row.active, |d| {
                        d.child(
                            Button::new("inspector-reload-plugin")
                                .label("重载")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = this.tx.send(Command::ReloadPlugin {
                                        id: id_reload.clone(),
                                        host,
                                    });
                                    this.notice = Some("已发送重载指令".into());
                                    cx.notify();
                                })),
                        )
                    })
                    .child(
                        Button::new("inspector-pin-plugin")
                            .label(if pinned {
                                "解除锁定"
                            } else {
                                "锁定版本"
                            })
                            .ghost()
                            .compact()
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.tx.send(Command::SetPluginPinned {
                                    id: id_pin.clone(),
                                    host,
                                    pinned: !pinned,
                                });
                                cx.notify();
                            })),
                    )
                    .when(self.row.can_rollback, |d| {
                        d.child(
                            Button::new("inspector-rb-plugin")
                                .label("回退版本")
                                .ghost()
                                .compact()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let _ = this.tx.send(Command::Rollback {
                                        id: id_rb.clone(),
                                        host,
                                    });
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                Button::new("inspector-remove-plugin")
                    .label("卸载插件")
                    .danger()
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(shell) = this.shell.upgrade() {
                            shell.update(cx, |shell, cx| {
                                if let Some(live) = &mut shell.live {
                                    live.pending_remove = Some(remove_model.clone());
                                }
                                cx.notify();
                            });
                        }
                    })),
            );

        plugin_inspector_root()
            .child(header)
            .child(body)
            .child(footer)
    }
}

// ------------------------------------------------------------------ Sources & Direct Repo Install Drawer

struct SourcesDrawerView {
    tx: UnboundedSender<Command>,
    sources: Vec<SourceInfo>,
    repo_url: Entity<InputState>,
    source_id: Entity<InputState>,
    source_repo: Entity<InputState>,
    source_index: Entity<InputState>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    _task: Option<Task<()>>,
}

fn open_sources_drawer(window: &mut Window, cx: &mut App, tx: UnboundedSender<Command>) {
    let repo_url = cx.new(|cx| {
        InputState::new(window, cx).placeholder("https://github.com/owner/zenpie-plugin-demo")
    });
    let source_id = cx.new(|cx| {
        InputState::new(window, cx).placeholder("community-plugins（小写字母、数字或连字符）")
    });
    let source_repo = cx
        .new(|cx| InputState::new(window, cx).placeholder("https://github.com/org/zenpie-plugins"));
    let source_index = cx
        .new(|cx| InputState::new(window, cx).placeholder("留空将自动读取仓库默认 registry.json"));
    let view = cx.new(|cx: &mut Context<SourcesDrawerView>| {
        let mut this = SourcesDrawerView {
            tx,
            sources: Vec::new(),
            repo_url: repo_url.clone(),
            source_id,
            source_repo,
            source_index,
            busy: false,
            error: None,
            notice: None,
            _task: None,
        };
        this.run_action(PluginDrawerRequest::ListSources, None, false, window, cx);
        this
    });
    let first = Rc::new(Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            repo_url.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(520.))
            .overlay_closable(true)
            .title("插件来源与 GitHub 仓库安装")
            .child(view.clone())
    });
}

impl SourcesDrawerView {
    fn run_action(
        &mut self,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
        clear_add_inputs: bool,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        self.error = None;
        self.notice = None;
        let tx = self.tx.clone();
        self._task = Some(cx.spawn_in(window, async move |this, cx| {
            let (reply_tx, reply_rx) = oneshot::channel();
            if tx
                .send(Command::PluginAction {
                    request: Box::new(request),
                    reply: reply_tx,
                })
                .is_err()
            {
                let _ = this.update_in(cx, |view, _, cx| {
                    view.busy = false;
                    view.error = Some("本地服务连接已关闭".into());
                    cx.notify();
                });
                return;
            }
            let res = reply_rx
                .await
                .unwrap_or_else(|_| Err("操作响应中断".into()));
            let _ = this.update_in(cx, |view, window, cx| {
                view.busy = false;
                match res {
                    Ok(PluginDrawerResponse::Sources(list)) => {
                        view.sources = list;
                        view.notice = success_notice;
                        if clear_add_inputs {
                            view.source_id
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            view.source_repo
                                .update(cx, |s, cx| s.set_value("", window, cx));
                            view.source_index
                                .update(cx, |s, cx| s.set_value("", window, cx));
                        }
                    }
                    Ok(PluginDrawerResponse::PreviewReady) => {
                        window.close_sheet(cx);
                    }
                    Ok(PluginDrawerResponse::Detail(_)) => {}
                    Err(err) => {
                        view.error = Some(err);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }
}

impl Render for SourcesDrawerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut source_list = div().flex_shrink_0().flex().flex_col().gap(px(8.));
        if self.sources.is_empty() && !self.busy {
            source_list = source_list.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("暂无已添加的插件来源。"),
            );
        }
        for src in &self.sources {
            let rm_id = src.id.clone();
            source_list = source_list.child(
                div()
                    .flex_shrink_0()
                    .p(px(12.))
                    .rounded(px(10.))
                    .bg(cx.theme().muted)
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(12.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(
                                div()
                                    .font_semibold()
                                    .text_sm()
                                    .child(format!("{} · {}", src.id, src.name)),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(src.repository.clone()),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("rm-src-{}", src.id)))
                            .label("移除")
                            .danger()
                            .ghost()
                            .compact()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let label = rm_id.clone();
                                this.run_action(
                                    PluginDrawerRequest::RemoveSource { id: rm_id.clone() },
                                    Some(format!("已移除来源 {label}")),
                                    false,
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );
        }

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(16.))
            .pb(px(16.))
            .pr(px(6.))
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(cx.theme().danger.opacity(0.10))
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(err),
                )
            })
            .when_some(self.notice.clone(), |d, msg| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(8.))
                        .bg(cx.theme().muted)
                        .text_sm()
                        .child(msg),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("直接从 GitHub 仓库安装插件"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("粘贴发布插件包的 GitHub 仓库地址，系统会自动校验安装包并在安装前展示所需权限。"),
                    )
                    .child(Input::new(&self.repo_url))
                    .child(
                        div().flex().justify_end().child(
                            Button::new("preview-repo-install")
                                .label(if self.busy {
                                    "正在解析…"
                                } else {
                                    "查看并预览权限"
                                })
                                .primary()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let repo =
                                        this.repo_url.read(cx).value().trim().to_string();
                                    if repo.is_empty() {
                                        this.error = Some("请先输入插件 GitHub 仓库地址".into());
                                        cx.notify();
                                        return;
                                    }
                                    this.run_action(
                                        PluginDrawerRequest::PreviewInstallRepo {
                                            repository: repo,
                                        },
                                        None,
                                        false,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
            .child(div().h(px(1.)).w_full().bg(cx.theme().border))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("已添加的插件来源"))
                    .child(source_list),
            )
            .child(div().h(px(1.)).w_full().bg(cx.theme().border))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("添加社区或团队插件源"))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child("来源名称"))
                    .child(Input::new(&self.source_id))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("仓库地址（HTTPS）"),
                    )
                    .child(Input::new(&self.source_repo))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("自定义索引地址（可选）"),
                    )
                    .child(Input::new(&self.source_index))
                    .child(
                        div().flex().justify_end().child(
                            Button::new("add-plugin-source")
                                .label("添加来源")
                                .outline()
                                .compact()
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let id =
                                        this.source_id.read(cx).value().trim().to_string();
                                    let repository =
                                        this.source_repo.read(cx).value().trim().to_string();
                                    let idx =
                                        this.source_index.read(cx).value().trim().to_string();
                                    if id.is_empty() || repository.is_empty() {
                                        this.error =
                                            Some("请填写来源名称与 HTTPS 仓库地址".into());
                                        cx.notify();
                                        return;
                                    }
                                    let index_url = (!idx.is_empty()).then_some(idx);
                                    let notice = format!("已添加插件来源 {id}");
                                    this.run_action(
                                        PluginDrawerRequest::AddSource {
                                            id,
                                            repository,
                                            index_url,
                                        },
                                        Some(notice),
                                        true,
                                        window,
                                        cx,
                                    );
                                })),
                        ),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_row(id: &str, slots: &[&str]) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            slots: slots.iter().map(|s| (*s).to_string()).collect(),
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn parse_hosts_text_dedups_and_splits_lines_and_commas() {
        let got = parse_hosts_text(" api.a.com \n\napi.b.com, api.a.com\r\nllm.local ");
        assert_eq!(got, vec!["api.a.com", "api.b.com", "llm.local"]);
    }

    #[core::prelude::v1::test]
    fn exclusive_slot_detector_covers_both_hosts() {
        assert_eq!(exclusive_slot_of(&["mcp".into()]), Some("mcp"));
        assert_eq!(exclusive_slot_of(&["skills".into()]), Some("skills"));
        assert_eq!(exclusive_slot_of(&["router".into()]), Some("router"));
        assert_eq!(exclusive_slot_of(&["protocol".into()]), Some("protocol"));
        assert_eq!(exclusive_slot_of(&["provider".into()]), None);
        assert_eq!(exclusive_slot_of(&["agent".into()]), None);
    }

    #[core::prelude::v1::test]
    fn plugin_category_classifier_maps_all_tabs() {
        let prov = sample_row("provider-zenmux", &["provider"]);
        let ag = sample_row("agent-claude", &["agent"]);
        let mw = sample_row("mw-guard", &["middleware"]);
        let obs = sample_row("obs-langfuse", &["observer"]);

        assert!(plugin_matches_tab(&prov, PluginTab::All));
        assert!(plugin_matches_tab(&prov, PluginTab::Provider));
        assert!(!plugin_matches_tab(&prov, PluginTab::Agent));

        assert!(plugin_matches_tab(&ag, PluginTab::Agent));
        assert!(plugin_matches_tab(&mw, PluginTab::Middleware));
        assert!(plugin_matches_tab(&obs, PluginTab::Observer));
        assert!(!plugin_matches_tab(&obs, PluginTab::Catalog));
    }

    #[core::prelude::v1::test]
    fn merge_schema_values_preserves_unknown_keys_and_validates_bounds() {
        let schema = ConfigSchema {
            fields: vec![
                FieldSpec {
                    key: "retries".into(),
                    label: "重试次数".into(),
                    kind: FieldKind::Integer {
                        min: Some(0),
                        max: Some(5),
                    },
                    required: true,
                    ..Default::default()
                },
                FieldSpec {
                    key: "enabled".into(),
                    label: "启用".into(),
                    kind: FieldKind::Bool,
                    ..Default::default()
                },
                FieldSpec {
                    key: "tags".into(),
                    label: "标签".into(),
                    kind: FieldKind::StringList,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let base = serde_json::json!({ "legacy_keep": "yes" });
        let mut bools = BTreeMap::new();
        bools.insert("enabled".into(), true);
        let mut texts = BTreeMap::new();
        texts.insert("retries".into(), "3".into());
        texts.insert("tags".into(), "alpha\nbeta\n".into());

        let merged = merge_schema_values(
            &base,
            &schema,
            &bools,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &texts,
        )
        .expect("merge succeeds");
        assert_eq!(merged["legacy_keep"], "yes");
        assert_eq!(merged["retries"], 3);
        assert_eq!(merged["enabled"], true);
        assert_eq!(merged["tags"], serde_json::json!(["alpha", "beta"]));

        texts.insert("retries".into(), "9".into());
        let err = merge_schema_values(
            &base,
            &schema,
            &bools,
            &BTreeMap::new(),
            &BTreeMap::new(),
            &texts,
        )
        .expect_err("out of bounds must fail");
        assert!(err.contains("不能大于 5"));
    }

    #[core::prelude::v1::test]
    fn plugin_scroll_ids_isolate_each_tab_and_inspected_plugin() {
        let tab_ids: BTreeSet<String> = PluginTab::ALL
            .iter()
            .map(|&tab| plugin_tab_scroll_id(tab).to_string())
            .collect();
        assert_eq!(
            tab_ids.len(),
            PluginTab::ALL.len(),
            "every Plugins category tab must have its own scroll container ID"
        );
        assert!(tab_ids.contains("live-plugins-scroll-catalog"));
        assert!(tab_ids.contains("live-plugins-scroll-all"));

        let a = plugin_inspector_scroll_id("provider-glm");
        let b = plugin_inspector_scroll_id("provider-zenmux");
        assert_ne!(a, b);
    }

    #[core::prelude::v1::test]
    fn plugin_list_section_disables_flex_shrink_to_prevent_overflow_hidden_scroll_collapse() {
        // Regression test: an `overflow_hidden()` flex item with default `flex_shrink = 1.0`
        // gets `resolved_minimum_main_size = 0px` in Taffy/CSS Flexbox §4.5, causing it to
        // shrink to viewport height inside a flex scroll column and collapse `max_offset` to 0.
        let mut section = plugin_list_section(&crate::tokens::LIGHT);
        let style = section.style();
        assert_eq!(style.flex_shrink, Some(0.0));
        assert_eq!(style.overflow.x, Some(Overflow::Hidden));
        assert_eq!(style.overflow.y, Some(Overflow::Hidden));

        let mut scroll = plugins_scroll_column(plugin_tab_scroll_id(PluginTab::Catalog));
        let scroll_style = scroll.style();
        assert_eq!(scroll_style.flex_grow, Some(1.0));
        assert_eq!(scroll_style.flex_shrink, Some(1.0));
        assert_eq!(scroll_style.min_size.height, Some(px(0.).into()));
        assert_eq!(scroll_style.flex_direction, Some(FlexDirection::Column));
    }

    #[core::prelude::v1::test]
    fn plugin_inspector_root_and_scroll_column_keep_bounded_height_chain() {
        let mut root = plugin_inspector_root();
        let root_style = root.style();
        assert_eq!(root_style.flex_grow, Some(1.0));
        assert_eq!(root_style.flex_shrink, Some(1.0));
        assert_eq!(root_style.min_size.height, Some(px(0.).into()));
        assert_eq!(root_style.overflow.y, Some(Overflow::Hidden));
        assert_eq!(root_style.flex_direction, Some(FlexDirection::Column));

        let mut scroll = plugins_scroll_column(plugin_inspector_scroll_id("router-core"));
        let scroll_style = scroll.style();
        assert_eq!(scroll_style.flex_grow, Some(1.0));
        assert_eq!(scroll_style.flex_shrink, Some(1.0));
        assert_eq!(scroll_style.min_size.height, Some(px(0.).into()));
        assert_eq!(scroll_style.flex_direction, Some(FlexDirection::Column));
    }

    #[core::prelude::v1::test]
    fn inspector_section_order_keeps_guide_first_and_raw_json_last() {
        let pos = |section| {
            INSPECTOR_SECTION_ORDER
                .iter()
                .position(|&s| s == section)
                .expect("section present")
        };
        assert_eq!(pos(InspectorSection::Status), 0);
        assert_eq!(pos(InspectorSection::Guide), 1);
        assert_eq!(
            pos(InspectorSection::RawJson),
            INSPECTOR_SECTION_ORDER.len() - 1
        );
        assert!(pos(InspectorSection::DeclNodes) < pos(InspectorSection::RawJson));
    }

    #[core::prelude::v1::test]
    fn native_settings_page_maps_slots_with_native_pages() {
        let page = |slot: &str| native_settings_page(&[slot.to_string()]).map(|n| n.page);
        let section =
            |slot: &str| native_settings_page(&[slot.to_string()]).and_then(|n| n.routing_section);
        assert_eq!(page("router"), Some(PageId::Routing));
        assert_eq!(section("router"), Some(RoutingSection::Routes));
        assert_eq!(page("protocol"), Some(PageId::Routing));
        assert_eq!(section("protocol"), Some(RoutingSection::Protocol));
        assert_eq!(page("provider"), Some(PageId::Providers));
        assert_eq!(page("agent"), Some(PageId::Agents));
        assert_eq!(page("mcp"), Some(PageId::Mcp));
        assert_eq!(page("skills"), Some(PageId::Skills));
        assert_eq!(page("middleware"), Some(PageId::Routing));
        assert_eq!(section("middleware"), Some(RoutingSection::Pipeline));
        assert_eq!(page("observer"), Some(PageId::Usage));
        assert_eq!(page("custom"), None);
    }
}

#[cfg(test)]
mod visual_tests {
    use super::*;
    use crate::plugins::PluginDetailSnapshot;
    use gpui_kit::component::input::TextareaState;
    use gpui_kit::{ScrollDelta, ScrollEvent, TestAppContext, VisualTestContext, point, px};

    fn draw(cx: &mut VisualTestContext) {
        cx.run_until_parked();
        cx.update(|window, cx| {
            _ = window.draw(cx);
        });
    }

    fn scroll(cx: &mut VisualTestContext, x: f32, y: f32, dy: f32) {
        cx.simulate_event(ScrollEvent {
            position: point(px(x), px(y)),
            delta: ScrollDelta::Pixels(point(px(0.), px(dy))),
            ..Default::default()
        });
        draw(cx);
    }

    fn sel_row(ix: usize, height: f32) -> Div {
        div()
            .h(px(height))
            .flex_shrink_0()
            .debug_selector(move || format!("row-{ix}"))
    }

    struct ScrollProbe {
        kind: &'static str,
        textarea: Option<Entity<TextareaState>>,
    }

    impl Render for ScrollProbe {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            let mut column = plugins_scroll_column(plugin_inspector_scroll_id("probe"))
                .px(px(20.))
                .gap(px(10.));
            for ix in 0..30 {
                column = column.child(sel_row(ix, 60.));
            }
            if self.kind == "with-textarea"
                && let Some(state) = &self.textarea
            {
                column = column.child(
                    div()
                        .h(px(180.))
                        .flex_shrink_0()
                        .debug_selector(|| "probe-textarea".to_string())
                        .child(Textarea::new(state).h(px(180.))),
                );
            }
            let mut inspector = plugin_inspector_root()
                .child(
                    div()
                        .h(px(48.))
                        .flex_shrink_0()
                        .debug_selector(|| "probe-header".to_string()),
                )
                .child(column)
                .child(
                    div()
                        .h(px(48.))
                        .flex_shrink_0()
                        .debug_selector(|| "probe-footer".to_string()),
                );
            if self.kind != "no-occlude" && self.kind != "bare" {
                inspector = inspector.occlude();
            }
            let panel = div()
                .w(px(520.))
                .flex_none()
                .h_full()
                .min_h_0()
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(inspector);
            let left = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .debug_selector(|| "probe-left".to_string());
            div()
                .relative()
                .flex_1()
                .min_h_0()
                .size_full()
                .overflow_hidden()
                .flex()
                .child(left)
                .child(panel)
        }
    }

    /// 手工驱动 `gpui::run_test`（不用 `#[gpui::test]` 宏：desktop crate 里该宏展开会撞递归上限，
    /// shortcut: 绕开 proc macro，等上游修好后可换回）。
    /// probe: single-layer scroll column must scroll at all.
    #[core::prelude::v1::test]
    fn visual_probe_baseline_single_scroll_column() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);
                struct Bare;
                impl Render for Bare {
                    fn render(
                        &mut self,
                        _window: &mut Window,
                        _cx: &mut Context<Self>,
                    ) -> impl IntoElement {
                        let mut column = div()
                            .id("probe-bare-scroll")
                            .flex_1()
                            .min_h_0()
                            .w_full()
                            .flex()
                            .flex_col()
                            .overflow_y_scroll();
                        for ix in 0..30 {
                            column = column.child(sel_row(ix, 60.));
                        }
                        div().size_full().flex().flex_col().child(column)
                    }
                }
                let (_, cx) = cx.add_window_view(|_, _| Bare);
                let cx: &mut VisualTestContext = cx;
                draw(cx);
                let Some(first) = cx.debug_bounds("row-0") else {
                    panic!("row-0 missing");
                };
                let y0 = first.origin.y;
                scroll(cx, 260., 200., -120.);
                let moved = cx.debug_bounds("row-0").map(|b| b.origin.y).unwrap_or(y0);
                assert!(
                    moved < y0,
                    "baseline must scroll: y0={y0:?} moved={moved:?}"
                );
                drop(exec);
            },
            None,
        );
    }

    /// 全嵌套复刻：plugins 页 sheet 面板的真实构造链（relative 根 + occlude 面板 + header +
    /// plugins_scroll_column + footer + textarea）。kind 变体用于逐层剥离定位：
    /// `full`（与现网一致）、`no-occlude`（去 occlude）、`no-textarea`（去输入框）。
    fn run_full_nest_probe(kind: &'static str) {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);
                let use_textarea = kind == "full";
                let use_occlude = kind != "no-occlude";
                let (_view, cx) = cx.add_window_view(move |window, cx| {
                    let textarea = if use_textarea {
                        Some(cx.new(|cx| TextareaState::new(window, cx)))
                    } else {
                        None
                    };
                    ScrollProbe {
                        kind: if use_occlude { "full" } else { "no-occlude" },
                        textarea,
                    }
                });
                let cx: &mut VisualTestContext = cx;
                draw(cx);
                let Some(first) = cx.debug_bounds("row-0") else {
                    panic!("row-0 missing in kind={kind}");
                };
                let y0 = first.origin.y;
                // 打点在 row-5 中心偏左（避开右缘滚动条 overlay），坐标跟随实际布局而非拍脑袋
                let Some(row5) = cx.debug_bounds("row-5") else {
                    panic!("row-5 missing in kind={kind}");
                };
                let sx: f32 = (row5.origin.x + row5.size.width / 2.0 - px(40.)).into();
                let sy: f32 = (row5.origin.y + row5.size.height / 2.0).into();
                scroll(cx, sx, sy, -120.);
                let moved = cx.debug_bounds("row-0").map(|b| b.origin.y).unwrap_or(y0);
                assert!(
                    moved < y0,
                    "full-nest inspector must scroll: kind={kind} y0={y0:?} moved={moved:?}"
                );
                drop(exec);
            },
            None,
        );
    }

    #[core::prelude::v1::test]
    fn visual_probe_full_nest_with_textarea_and_occlude() {
        run_full_nest_probe("full");
    }

    #[core::prelude::v1::test]
    fn visual_probe_no_occlude() {
        run_full_nest_probe("no-occlude");
    }

    #[core::prelude::v1::test]
    fn visual_probe_no_textarea() {
        run_full_nest_probe("no-textarea");
    }

    fn router_test_row(id: &str) -> InstalledPluginRow {
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: "1.2.0".into(),
            kind: "wasm".into(),
            slots: vec!["router".into()],
            host: PluginHost::Gateway,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: "运行中".into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    fn overflowing_router_describe() -> PluginUiDescribe {
        let rows = (0..30)
            .map(|idx| vec![format!("route-{idx:02}"), "match".into(), "auto".into()])
            .collect();
        PluginUiDescribe {
            nodes: vec![DeclNode::Table {
                columns: vec!["路线".into(), "状态".into(), "模式".into()],
                rows,
            }],
            ..Default::default()
        }
    }

    fn next_plugin_action(
        rx: &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) -> (
        PluginDrawerRequest,
        oneshot::Sender<Result<PluginDrawerResponse, String>>,
    ) {
        while let Ok(cmd) = rx.try_recv() {
            if let Command::PluginAction { request, reply } = cmd {
                return (*request, reply);
            }
        }
        panic!("expected Command::PluginAction in channel");
    }

    fn click_bounds(cx: &mut VisualTestContext, selector: &'static str) {
        let bounds = cx
            .debug_bounds(selector)
            .unwrap_or_else(|| panic!("missing bounds for {selector}"));
        let center = point(
            bounds.origin.x + bounds.size.width / 2.0,
            bounds.origin.y + bounds.size.height / 2.0,
        );
        cx.simulate_click(center, gpui_kit::Modifiers::none());
        draw(cx);
        cx.run_until_parked();
    }

    struct InspectorHostHarness {
        shell: Entity<ShellView>,
        palette: Palette,
        tx: UnboundedSender<Command>,
        row: InstalledPluginRow,
        describe: Option<PluginUiDescribe>,
    }

    impl Render for InspectorHostHarness {
        fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let p = self.palette;
            let plugin_id = self.row.id.clone();
            let inspected = self.shell.read(cx).inspected_plugin_id.borrow().clone();
            let sheet = if inspected.as_deref() == Some(plugin_id.as_str()) {
                let shell_weak = self.shell.downgrade();
                let existing = self.shell.read(cx).plugin_inspector.borrow().clone();
                let inspector = if let Some(existing) = existing {
                    existing
                } else {
                    let created = cx.new(|_| {
                        PluginInspectorView::new(
                            p,
                            false,
                            self.tx.clone(),
                            shell_weak.clone(),
                            self.row.clone(),
                        )
                    });
                    *self.shell.read(cx).plugin_inspector.borrow_mut() = Some(created.clone());
                    created
                };
                inspector.update(cx, |view, _cx| {
                    view.sync(
                        p,
                        false,
                        self.tx.clone(),
                        shell_weak,
                        self.row.clone(),
                        self.describe.clone(),
                        None,
                        false,
                        None,
                        Vec::new(),
                    );
                });
                let panel = with_test_selector(
                    div()
                        .occlude()
                        .w(px(520.))
                        .flex_none()
                        .h_full()
                        .min_h_0()
                        .overflow_hidden()
                        .bg(c(p.elevated).opacity(p.elevated_alpha))
                        .border_l_1()
                        .border_color(c(p.outline_variant()))
                        .flex()
                        .flex_col()
                        .child(inspector),
                    || "inspector-panel".to_string(),
                );
                Some(animate_sheet_enter(
                    panel,
                    SharedString::from(format!("harness-inspector-{plugin_id}")),
                    true,
                ))
            } else {
                self.shell.read(cx).plugin_inspector.borrow_mut().take();
                None
            };

            let left = div()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .debug_selector(|| "harness-left".to_string());

            div()
                .relative()
                .flex_1()
                .min_h_0()
                .size_full()
                .overflow_hidden()
                .flex()
                .child(left)
                .when_some(sheet, |wrap, panel| wrap.child(panel))
        }
    }

    #[core::prelude::v1::test]
    fn visual_inspector_survives_rerenders_loads_detail_clicks_and_scrolls() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let palette =
                    Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let shell = cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
                shell.update(cx, |s, _| s.open_plugin_inspector("router-core".into()));

                let shell_for_host = shell.clone();
                let (host, cx) = cx.add_window_view(move |_, _| InspectorHostHarness {
                    shell: shell_for_host,
                    palette,
                    tx,
                    row: router_test_row("router-core"),
                    describe: Some(overflowing_router_describe()),
                });
                let cx: &mut VisualTestContext = cx;

                draw(cx);
                cx.run_until_parked();

                let inspector = shell.update(cx, |s, _| {
                    s.plugin_inspector
                        .borrow()
                        .clone()
                        .expect("inspector entity must stay retained on ShellView")
                });
                let inspector_weak = inspector.downgrade();
                let initial_id = inspector.entity_id();

                let (req, load_reply) = next_plugin_action(&mut rx);
                assert!(matches!(
                    req,
                    PluginDrawerRequest::LoadDetail { ref id, ref module, .. }
                        if id == "router-core" && module == "default"
                ));
                assert!(inspector.update(cx, |v, _| v.busy));

                // Parent re-renders must reuse the same entity without dropping the task or re-loading.
                host.update(cx, |_, cx| cx.notify());
                draw(cx);
                cx.run_until_parked();
                assert!(
                    inspector_weak.upgrade().is_some(),
                    "inspector entity must survive parent re-renders"
                );
                let current_id = shell.update(cx, |s, _| {
                    s.plugin_inspector
                        .borrow()
                        .as_ref()
                        .expect("retained inspector entity")
                        .entity_id()
                });
                assert_eq!(current_id, initial_id);
                assert!(
                    rx.try_recv().is_err(),
                    "parent re-render must not trigger duplicate LoadDetail"
                );

                let seeded_settings = serde_json::json!({
                    "routes": [
                        {
                            "name": "smart",
                            "decision": { "mode": "auto", "model": "judge-1" },
                            "candidates": [
                                {
                                    "id": "cand-fast",
                                    "provider": "p-fast",
                                    "model": "m-fast",
                                    "description": "low latency"
                                }
                            ]
                        }
                    ]
                });
                let _ = load_reply.send(Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
                    id: "router-core".into(),
                    host: PluginHost::Gateway,
                    module: "default".into(),
                    granted_hosts: vec!["api.example.com".into()],
                    settings: seeded_settings.clone(),
                })));
                draw(cx);

                let (busy_after_load, error_after_load, loaded_json) =
                    inspector.update(cx, |v, cx| {
                        let json_text = v
                            .settings_input
                            .as_ref()
                            .map(|s| s.read(cx).value().to_string())
                            .unwrap_or_default();
                        (v.busy, v.error.clone(), json_text)
                    });
                assert!(!busy_after_load);
                assert!(error_after_load.is_none());
                assert!(loaded_json.contains("judge-1"));
                assert!(loaded_json.contains("cand-fast"));
                assert!(loaded_json.contains("low latency"));

                // The developer section starts collapsed at the bottom; expand it, scroll down to
                // it, save through the button, then return to the top.
                inspector.update(cx, |v, cx| {
                    v.show_raw_json = true;
                    cx.notify();
                });
                draw(cx);
                let panel = cx.debug_bounds("inspector-panel").expect("panel bounds");
                let px_: f32 = (panel.origin.x + px(40.)).into();
                let py_: f32 = (panel.origin.y + panel.size.height / 2.0).into();
                scroll(cx, px_, py_, -5000.);
                click_bounds(cx, "inspector-save-raw");
                let (save_req, save_reply) = next_plugin_action(&mut rx);
                match save_req {
                    PluginDrawerRequest::SaveDetail { id, settings, .. } => {
                        assert_eq!(id, "router-core");
                        assert_eq!(settings, seeded_settings);
                    }
                    other => panic!("expected SaveDetail, got {other:?}"),
                }
                let _ = save_reply.send(Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
                    id: "router-core".into(),
                    host: PluginHost::Gateway,
                    module: "default".into(),
                    granted_hosts: vec!["api.example.com".into()],
                    settings: seeded_settings,
                })));
                draw(cx);
                let (busy_after_save, notice_after_save) =
                    inspector.update(cx, |v, _| (v.busy, v.notice.clone()));
                assert!(!busy_after_save);
                assert!(notice_after_save.is_some());
                scroll(cx, px_, py_, 5000.);

                // Scrolling over the status table below RawJson must move content and persist across re-renders.
                let y0 = cx
                    .debug_bounds("inspector-raw-json-section")
                    .expect("raw json section bounds")
                    .origin
                    .y;
                let row_bounds = cx
                    .debug_bounds("inspector-table-row-1")
                    .expect("table row-1 bounds");
                let sx: f32 = (row_bounds.origin.x + row_bounds.size.width / 2.0 - px(40.)).into();
                let sy: f32 = (row_bounds.origin.y + row_bounds.size.height / 2.0).into();
                scroll(cx, sx, sy, -160.);
                let moved = cx
                    .debug_bounds("inspector-raw-json-section")
                    .map(|b| b.origin.y)
                    .unwrap_or(y0);
                assert!(
                    moved < y0,
                    "inspector body must scroll when table overflows: y0={y0:?} moved={moved:?}"
                );

                host.update(cx, |_, cx| cx.notify());
                draw(cx);
                let y_after_rerender = cx
                    .debug_bounds("inspector-raw-json-section")
                    .map(|b| b.origin.y)
                    .unwrap_or(y0);
                assert_eq!(
                    y_after_rerender, moved,
                    "scroll offset must persist across parent re-renders"
                );

                // Clicking close button must clear ShellView's inspector slot and drop the entity.
                drop(inspector);
                click_bounds(cx, "inspector-close");
                cx.run_until_parked();
                let cleared = shell.update(cx, |s, _| {
                    s.inspected_plugin_id.borrow().is_none()
                        && s.plugin_inspector.borrow().is_none()
                });
                assert!(cleared);
                assert!(
                    inspector_weak.upgrade().is_none(),
                    "closing inspector must drop PluginInspectorView"
                );
                drop(exec);
            },
            None,
        );
    }

    #[core::prelude::v1::test]
    fn visual_inspector_detail_timeout_clears_busy_and_reports_error() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let palette =
                    Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let shell = cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
                shell.update(cx, |s, _| s.open_plugin_inspector("router-core".into()));

                let shell_for_host = shell.clone();
                let (_host, cx) = cx.add_window_view(move |_, _| InspectorHostHarness {
                    shell: shell_for_host,
                    palette,
                    tx,
                    row: router_test_row("router-core"),
                    describe: None,
                });
                let cx: &mut VisualTestContext = cx;

                draw(cx);
                cx.run_until_parked();

                let inspector = shell.update(cx, |s, _| {
                    s.plugin_inspector
                        .borrow()
                        .clone()
                        .expect("retained inspector entity")
                });
                let (_req, _held_reply) = next_plugin_action(&mut rx);
                assert!(inspector.update(cx, |v, _| v.busy));

                cx.background_executor
                    .advance_clock(DETAIL_ACTION_TIMEOUT + std::time::Duration::from_secs(1));
                draw(cx);

                let (busy_after_timeout, err_after_timeout) =
                    inspector.update(cx, |v, _| (v.busy, v.error.clone()));
                assert!(!busy_after_timeout, "timeout must clear busy flag");
                assert!(
                    err_after_timeout
                        .as_deref()
                        .is_some_and(|m| m.contains("超时")),
                    "timeout must show Chinese timeout error, got {err_after_timeout:?}"
                );
                drop(exec);
            },
            None,
        );
    }

    fn route_table_describe(rows: usize) -> PluginUiDescribe {
        let rows = (0..rows)
            .map(|idx| {
                vec![
                    format!("glm-{idx:02}"),
                    "failover".into(),
                    "provider-std/zhipu:glm-4.5 → provider-zenmux/zenmux:glm-4.5".into(),
                    "禁止（默认）".into(),
                    "未开启".into(),
                    "—".into(),
                ]
            })
            .collect();
        PluginUiDescribe {
            nodes: vec![DeclNode::Section {
                title: "路由组".into(),
                children: vec![DeclNode::Table {
                    columns: vec![
                        "模型别名".into(),
                        "策略".into(),
                        "候选链".into(),
                        "跨安全域回退".into(),
                        "动态决策".into(),
                        "会话亲和".into(),
                    ],
                    rows,
                }],
            }],
            ..Default::default()
        }
    }

    fn long_router_settings() -> Value {
        let routes: Vec<Value> = (0..60)
            .map(|idx| {
                serde_json::json!({
                    "name": format!("glm-{idx:02}"),
                    "strategy": "failover",
                    "candidates": [{"plugin": "provider-std", "provider": "zhipu", "model": "glm-4.5"}]
                })
            })
            .collect();
        serde_json::json!({ "routes": routes, "default_route": "glm-00" })
    }

    fn detail_reply(settings: Value) -> Result<PluginDrawerResponse, String> {
        Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
            id: "router-core".into(),
            host: PluginHost::Gateway,
            module: "default".into(),
            granted_hosts: Vec::new(),
            settings,
        }))
    }

    type InspectorTestBody = dyn Fn(
        &mut VisualTestContext,
        &Entity<ShellView>,
        &mut tokio::sync::mpsc::UnboundedReceiver<Command>,
    );

    /// Mounts the real inspector for `row` inside the plugins-page sheet harness and runs `body`.
    fn run_inspector_test(
        row: InstalledPluginRow,
        describe: Option<PluginUiDescribe>,
        body: &InspectorTestBody,
    ) {
        let body = std::panic::AssertUnwindSafe(body);
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);
                let palette =
                    Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let shell = cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
                let id = row.id.clone();
                shell.update(cx, |s, _| s.open_plugin_inspector(id));
                let shell_for_host = shell.clone();
                let (row, describe) = (row.clone(), describe.clone());
                let (_host, cx) = cx.add_window_view(move |_, _| InspectorHostHarness {
                    shell: shell_for_host,
                    palette,
                    tx,
                    row,
                    describe,
                });
                let cx: &mut VisualTestContext = cx;
                draw(cx);
                // Borrow the whole wrapper so the closure captures it, not the inner `&dyn Fn`.
                let body = &body;
                (body.0)(cx, &shell, &mut rx);
                drop(exec);
            },
            None,
        );
    }

    fn retained_inspector(
        cx: &mut VisualTestContext,
        shell: &Entity<ShellView>,
    ) -> Entity<PluginInspectorView> {
        shell.update(cx, |s, _| {
            s.plugin_inspector
                .borrow()
                .clone()
                .expect("retained inspector entity")
        })
    }

    fn has_save_detail(rx: &mut tokio::sync::mpsc::UnboundedReceiver<Command>) -> bool {
        std::iter::from_fn(|| rx.try_recv().ok()).any(|cmd| {
            matches!(
                cmd,
                Command::PluginAction { ref request, .. }
                    if matches!(**request, PluginDrawerRequest::SaveDetail { .. })
            )
        })
    }

    #[core::prelude::v1::test]
    fn visual_inspector_long_settings_keep_drawer_scrollable_from_its_middle() {
        run_inspector_test(
            router_test_row("router-core"),
            Some(route_table_describe(40)),
            &|cx, _shell, rx| {
                let (_req, reply) = next_plugin_action(rx);
                let _ = reply.send(detail_reply(long_router_settings()));
                draw(cx);

                // Probe the whole middle band of the drawer, where the raw editor used to sit.
                let panel = cx.debug_bounds("inspector-panel").expect("panel bounds");
                let sx: f32 = (panel.origin.x + panel.size.width / 2.0 - px(40.)).into();
                for step in 2..=8 {
                    let y0 = cx
                        .debug_bounds("inspector-guide")
                        .expect("guide bounds")
                        .origin
                        .y;
                    let sy: f32 = (panel.origin.y + panel.size.height * (step as f32 / 10.)).into();
                    scroll(cx, sx, sy, -30.);
                    let moved = cx
                        .debug_bounds("inspector-guide")
                        .map(|b| b.origin.y)
                        .unwrap_or(y0);
                    assert!(
                        moved < y0,
                        "drawer must scroll with the pointer at {step}0% height: y0={y0:?} moved={moved:?}"
                    );
                }
            },
        );
    }

    #[core::prelude::v1::test]
    fn visual_inspector_blocks_save_until_settings_load_and_when_empty() {
        run_inspector_test(router_test_row("router-core"), None, &|cx, shell, rx| {
            let inspector = retained_inspector(cx, shell);
            let (_req, reply) = next_plugin_action(rx);
            let _ = reply.send(Err("网关请求失败".into()));
            draw(cx);
            inspector.update(cx, |v, cx| {
                v.show_raw_json = true;
                cx.notify();
            });
            draw(cx);

            assert!(cx.debug_bounds("inspector-save-blocked").is_some());
            click_bounds(cx, "inspector-save-raw");
            assert!(!has_save_detail(rx), "failed read must not allow saving");

            // A successful read enables saving; clearing the editor blocks it again.
            click_bounds(cx, "inspector-reload-ui");
            let (_req, reply) = next_plugin_action(rx);
            let _ = reply.send(detail_reply(long_router_settings()));
            draw(cx);
            assert!(cx.debug_bounds("inspector-save-blocked").is_none());
            inspector.update_in(cx, |v, window, cx| {
                if let Some(input) = &v.settings_input {
                    input.update(cx, |s, cx| s.set_value("", window, cx));
                }
            });
            draw(cx);
            assert!(cx.debug_bounds("inspector-save-blocked").is_some());
            click_bounds(cx, "inspector-save-raw");
            assert!(!has_save_detail(rx), "empty editor must not allow saving");
        });
    }

    #[core::prelude::v1::test]
    fn visual_inspector_save_timeout_reports_unknown_result_and_requires_reload() {
        run_inspector_test(router_test_row("router-core"), None, &|cx, shell, rx| {
            let inspector = retained_inspector(cx, shell);
            let (_req, reply) = next_plugin_action(rx);
            let _ = reply.send(detail_reply(long_router_settings()));
            draw(cx);
            inspector.update(cx, |v, cx| {
                v.show_raw_json = true;
                cx.notify();
            });
            draw(cx);
            click_bounds(cx, "inspector-save-raw");
            let (_req, _held_reply) = next_plugin_action(rx);

            cx.background_executor
                .advance_clock(DETAIL_ACTION_TIMEOUT + std::time::Duration::from_secs(1));
            draw(cx);
            let (busy, loaded, err) =
                inspector.update(cx, |v, _| (v.busy, v.detail_loaded, v.error.clone()));
            assert!(!busy);
            assert!(!loaded, "unknown save result must require a re-read");
            assert_eq!(err.as_deref(), Some(SAVE_TIMEOUT_MSG));
            assert!(cx.debug_bounds("inspector-save-blocked").is_some());
        });
    }

    #[core::prelude::v1::test]
    fn visual_inspector_table_reports_rows_beyond_limit() {
        run_inspector_test(
            router_test_row("router-core"),
            Some(route_table_describe(DECL_TABLE_ROW_LIMIT + 5)),
            &|cx, _shell, _rx| {
                assert_eq!(DECL_TABLE_ROW_LIMIT, 40, "selectors below assume 40 rows");
                assert!(cx.debug_bounds("inspector-table-more").is_some());
                assert!(cx.debug_bounds("inspector-table-row-39").is_some());
                assert!(cx.debug_bounds("inspector-table-row-40").is_none());
            },
        );
        run_inspector_test(
            router_test_row("router-core"),
            Some(route_table_describe(DECL_TABLE_ROW_LIMIT)),
            &|cx, _shell, _rx| {
                assert!(cx.debug_bounds("inspector-table-more").is_none());
            },
        );
    }

    #[core::prelude::v1::test]
    fn visual_inspector_native_page_entry_navigates_and_closes_drawer() {
        run_inspector_test(router_test_row("router-core"), None, &|cx, shell, _rx| {
            assert!(cx.debug_bounds("inspector-guide").is_some());
            click_bounds(cx, "inspector-open-native-page");
            let (page, inspected) = shell.update(cx, |s, _| {
                (s.page.clone(), s.inspected_plugin_id.borrow().clone())
            });
            assert_eq!(page, PageId::Routing);
            assert!(
                inspected.is_none(),
                "leaving the plugins page closes the drawer"
            );
        });

        let mut middleware = router_test_row("middleware-redact");
        middleware.slots = vec!["middleware".into()];
        run_inspector_test(middleware, None, &|cx, shell, _rx| {
            assert!(cx.debug_bounds("inspector-guide").is_some());
            assert!(cx.debug_bounds("inspector-open-native-page").is_some());
            click_bounds(cx, "inspector-open-native-page");
            let page = shell.update(cx, |s, _| s.page.clone());
            assert_eq!(page, PageId::Routing);
        });

        let mut custom = router_test_row("custom-ext");
        custom.slots = vec!["custom".into()];
        run_inspector_test(custom, None, &|cx, _shell, _rx| {
            // No native page: the guide points at the developer section instead.
            assert!(cx.debug_bounds("inspector-guide").is_some());
            assert!(cx.debug_bounds("inspector-open-native-page").is_none());
        });

        let mut mcp = router_test_row("mcp-ext");
        mcp.slots = vec!["mcp".into()];
        run_inspector_test(mcp, None, &|cx, shell, _rx| {
            assert!(cx.debug_bounds("inspector-open-native-page").is_some());
            // The MCP page is hidden while MCP is disabled, so no dead-end jump is offered.
            shell.update(cx, |s, cx| {
                s.capabilities.clear();
                cx.notify();
            });
            draw(cx);
            assert!(cx.debug_bounds("inspector-open-native-page").is_none());
        });
    }

    #[core::prelude::v1::test]
    fn visual_inspector_plugin_switch_cancels_inflight_and_ignores_stale_reply() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let palette =
                    Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
                let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
                let shell = cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
                shell.update(cx, |s, _| s.open_plugin_inspector("router-core".into()));

                let shell_for_host = shell.clone();
                let (host, cx) = cx.add_window_view(move |_, _| InspectorHostHarness {
                    shell: shell_for_host,
                    palette,
                    tx,
                    row: router_test_row("router-core"),
                    describe: None,
                });
                let cx: &mut VisualTestContext = cx;

                draw(cx);
                cx.run_until_parked();

                let inspector = shell.update(cx, |s, _| {
                    s.plugin_inspector
                        .borrow()
                        .clone()
                        .expect("retained inspector entity")
                });
                let (req_a, reply_a) = next_plugin_action(&mut rx);
                assert!(matches!(
                    req_a,
                    PluginDrawerRequest::LoadDetail { ref id, .. } if id == "router-core"
                ));

                // Switch to another plugin while request A is still in flight.
                shell.update(cx, |s, _| s.open_plugin_inspector("plugin-b".into()));
                host.update(cx, |h, cx| {
                    h.row = router_test_row("plugin-b");
                    cx.notify();
                });
                draw(cx);
                cx.run_until_parked();

                let (req_b, reply_b) = next_plugin_action(&mut rx);
                assert!(matches!(
                    req_b,
                    PluginDrawerRequest::LoadDetail { ref id, .. } if id == "plugin-b"
                ));

                // Stale reply for A must be ignored/canceled, and reply for B must populate.
                let _ = reply_a.send(Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
                    id: "router-core".into(),
                    host: PluginHost::Gateway,
                    module: "default".into(),
                    granted_hosts: Vec::new(),
                    settings: serde_json::json!({ "stale": true }),
                })));
                let _ = reply_b.send(Ok(PluginDrawerResponse::Detail(PluginDetailSnapshot {
                    id: "plugin-b".into(),
                    host: PluginHost::Gateway,
                    module: "default".into(),
                    granted_hosts: Vec::new(),
                    settings: serde_json::json!({ "plugin": "b" }),
                })));
                draw(cx);

                let (loaded_id, busy_now, json_text) = inspector.update(cx, |v, cx| {
                    let s = v
                        .settings_input
                        .as_ref()
                        .map(|inp| inp.read(cx).value().to_string())
                        .unwrap_or_default();
                    (v.loaded_plugin_id.clone(), v.busy, s)
                });
                assert_eq!(loaded_id, "plugin-b");
                assert!(!busy_now);
                assert!(json_text.contains("\"plugin\": \"b\""));
                assert!(!json_text.contains("stale"));
                drop(exec);
            },
            None,
        );
    }

    #[core::prelude::v1::test]
    fn visual_shell_view_clears_plugin_inspector_on_close_and_navigation() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let palette =
                    Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
                let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                let shell = cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
                let shell_weak = shell.downgrade();

                let weak_1 = shell.update(cx, |s, cx| {
                    s.open_plugin_inspector("router-core".into());
                    let entity = cx.new(|_| {
                        PluginInspectorView::new(
                            palette,
                            false,
                            tx.clone(),
                            shell_weak.clone(),
                            router_test_row("router-core"),
                        )
                    });
                    let w = entity.downgrade();
                    *s.plugin_inspector.borrow_mut() = Some(entity);
                    w
                });
                assert!(weak_1.upgrade().is_some());

                if let Some(alive) = weak_1.upgrade() {
                    alive.update(cx, |v, cx| v.close_inspector(cx));
                }
                cx.run_until_parked();
                assert!(shell.read_with(cx, |s, _| {
                    s.inspected_plugin_id.borrow().is_none()
                        && s.plugin_inspector.borrow().is_none()
                }));
                assert!(weak_1.upgrade().is_none());

                let weak_2 = shell.update(cx, |s, cx| {
                    s.open_plugin_inspector("router-core".into());
                    let entity = cx.new(|_| {
                        PluginInspectorView::new(
                            palette,
                            false,
                            tx,
                            shell_weak,
                            router_test_row("router-core"),
                        )
                    });
                    let w = entity.downgrade();
                    *s.plugin_inspector.borrow_mut() = Some(entity);
                    s.goto(PageId::Overview);
                    w
                });
                cx.run_until_parked();
                assert!(shell.read_with(cx, |s, _| {
                    s.inspected_plugin_id.borrow().is_none()
                        && s.plugin_inspector.borrow().is_none()
                }));
                assert!(weak_2.upgrade().is_none());
                drop(exec);
            },
            None,
        );
    }

    #[core::prelude::v1::test]
    fn decl_key_value_row_style_prevents_horizontal_overflow() {
        let mut row = decl_key_value_row(
            &crate::tokens::LIGHT,
            "管理密钥".into(),
            "sk-mgmt- 开头，加进 KeyPool provider-zenmux/zenmux-management；只用于查额度，不参与推理"
                .into(),
        );
        let style = row.style();
        assert_eq!(style.size.width, Some(Length::Definite(relative(1.0))));
        assert_eq!(style.min_size.width, Some(Length::Definite(px(0.).into())));
        assert_eq!(style.align_items, Some(AlignItems::FlexStart));
    }

    #[core::prelude::v1::test]
    fn visual_inspector_decl_key_value_wraps_within_520px_drawer() {
        gpui_kit::run_test(
            1,
            &[],
            0,
            &mut |dispatcher, _seed| {
                use std::sync::Arc;
                let exec = Arc::new(dispatcher.clone());
                let mut cx = TestAppContext::build(dispatcher.clone(), None);
                let cx = &mut cx;
                cx.update(gpui_kit::component::init);

                let palette =
                    Palette::for_preset(ThemePreset::GoogleLight, AccentPreset::GoogleBlue);
                let (tx, _rx) = tokio::sync::mpsc::unbounded_channel();
                let shell = cx.new(|_| ShellView::new(PageId::Plugins, ThemeMode::Light, false));
                shell.update(cx, |s, _| s.open_plugin_inspector("provider-zenmux".into()));

                let describe = PluginUiDescribe {
                    nodes: vec![DeclNode::Section {
                        title: "使用说明".into(),
                        children: vec![DeclNode::KeyValue {
                            label: "管理密钥".into(),
                            value: "sk-mgmt- 开头，加进 KeyPool provider-zenmux/zenmux-management；只用于查额度，不参与推理".into(),
                        }],
                    }],
                    ..Default::default()
                };

                let shell_for_host = shell.clone();
                let (_host, cx) = cx.add_window_view(move |_, _| InspectorHostHarness {
                    shell: shell_for_host,
                    palette,
                    tx,
                    row: router_test_row("provider-zenmux"),
                    describe: Some(describe),
                });
                let cx: &mut VisualTestContext = cx;

                draw(cx);
                cx.run_until_parked();

                let panel = cx
                    .debug_bounds("inspector-panel")
                    .expect("inspector-panel bounds");
                let kv_row = cx
                    .debug_bounds("inspector-decl-kv-row")
                    .expect("inspector-decl-kv-row bounds");
                let kv_val = cx
                    .debug_bounds("inspector-decl-kv-value")
                    .expect("inspector-decl-kv-value bounds");

                assert!(
                    kv_row.right() <= panel.right(),
                    "DeclNode::KeyValue row must stay inside 520px drawer: row={kv_row:?} panel={panel:?}"
                );
                assert!(
                    kv_val.right() <= kv_row.right() && kv_val.right() <= panel.right(),
                    "DeclNode::KeyValue long text must not overflow horizontally: val={kv_val:?} row={kv_row:?} panel={panel:?}"
                );
                assert!(
                    kv_val.size.height > px(24.),
                    "long Chinese value should wrap onto multiple lines inside 520px drawer: val={kv_val:?}"
                );
                drop(exec);
            },
            None,
        );
    }
}
