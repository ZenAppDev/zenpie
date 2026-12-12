//! ZenPie 桌面端全画布「运行控制台」（`RuntimeConsoleView`）。
//!
//! 承载于顶栏右侧运行状态胶囊（`• 运行中 / • 故障转移 / • 未连接`），不是左侧顶级业务页签：
//! - **顶部 86px `PageHead`**：左侧提供 `← 返回<原页面>`（支持 `⌘[` 秒回离开前现场）+ 全页唯一 `24px` 像素读数
//!   + 网关地址与运行时长两组键值，右侧内置二级分段页签 **`[ 请求记录 | 运行日志 ]`**；
//! - **`请求记录` 二级页**：左侧就近聚合状态分段（`全部` / `故障转移` / `错误`）+ Agent 快筛 + `FilterInput`，
//!   下方全宽虚拟化 `uniform_list` 展示请求时间、Agent 单色图标、目标模型/工具、跳数摘要与紧凑延迟；
//!   点击任一请求行或从天体仪点击请求记录直达时，右侧滑出 468px `DetailDrawer` 呈现完整逐跳瀑布流、复制摘要，
//!   以及一键钻取至「查看该供应商 →」/「查看该 Agent →」；
//! - **`运行日志` 二级页**：全宽视野展示日志文件列表、级别与关键词就近筛选、虚拟化日志行单击展开完整原文与 `复制该行`、
//!   复制排障摘要与打开日志目录。

mod logs_panel;
mod telemetry_deck;
mod trace_drawer;
mod traces_panel;

use std::fmt;

use gpui_kit::component::input::{InputEvent, InputState};
use gpui_kit::component::{IconName, v_flex};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable, InteractiveElement as _,
    IntoElement, KeyBinding, ParentElement as _, Render, SharedString, Styled, Subscription,
    TestSupportExt as _, UniformListScrollHandle, Window, actions,
};

use crate::federation::TraceRow;
use crate::theme::zp_tokens;
use crate::ui::components::{PageHead, PageHeadKv, SegmentItem, SegmentedUnderline, ZpButton};
use crate::ui::state::{DesktopStore, RuntimeConsoleTab};

const RUNTIME_CONSOLE_KEY_CONTEXT: &str = "ZenPieRuntimeConsole";

actions!(
    zenpie_runtime_console,
    [SelectPrevTrace, SelectNextTrace, OpenSelectedTrace]
);

/// 注册运行控制台请求列表的键盘导航（`↑` / `↓` 选择，`Enter` 打开或收起详情）。
pub fn bind_runtime_console_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(
            "up",
            SelectPrevTrace,
            Some("ZenPieRuntimeConsole && !Input"),
        ),
        KeyBinding::new(
            "down",
            SelectNextTrace,
            Some("ZenPieRuntimeConsole && !Input"),
        ),
        KeyBinding::new(
            "enter",
            OpenSelectedTrace,
            Some("ZenPieRuntimeConsole && !Input"),
        ),
    ]);
}

fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    if days > 0 {
        format!("{days}d {hours}h")
    } else if hours > 0 {
        format!("{hours}h {mins}m")
    } else if mins > 0 {
        format!("{mins}m")
    } else {
        format!("{secs}s")
    }
}

/// 全画布「运行控制台」视图（`请求记录 | 运行日志`）。
pub struct RuntimeConsoleView {
    store: Entity<DesktopStore>,
    focus_handle: FocusHandle,
    trace_search_input: Entity<InputState>,
    trace_search_query: String,
    trace_agent_filter: Option<String>,
    trace_scroll_handle: UniformListScrollHandle,
    /// 上一帧请求列表里可见行的顺序，供键盘 ↑↓ 使用。
    visible_trace_ids: Vec<String>,
    /// 键盘选中的请求；详情抽屉打开时以抽屉对象为准。
    keyboard_selected_trace: Option<String>,
    last_trace_snapshot: Option<TraceRow>,
    log_search_input: Entity<InputState>,
    log_scroll_handle: UniformListScrollHandle,
    expanded_log_index: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

impl Focusable for RuntimeConsoleView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl fmt::Debug for RuntimeConsoleView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RuntimeConsoleView").finish()
    }
}

impl RuntimeConsoleView {
    /// 构建全画布运行控制台视图。
    pub fn new(store: Entity<DesktopStore>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus_handle = cx.focus_handle().tab_stop(true);
        let trace_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索请求 ID、模型或工具…"));
        let log_search_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("搜索日志关键词…"));

        let store_obs = cx.observe(&store, |_, _, cx| cx.notify());
        let trace_sub = cx.subscribe(&trace_search_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                this.trace_search_query = state.read(cx).value().to_string();
                cx.notify();
            }
        });
        let log_sub = cx.subscribe(&log_search_input, |this, state, ev: &InputEvent, cx| {
            if matches!(ev, InputEvent::Change) {
                let q = state.read(cx).value().to_string();
                this.expanded_log_index = None;
                this.store.update(cx, |s, cx| s.set_log_search_query(q, cx));
            }
        });

        Self {
            store,
            focus_handle,
            trace_search_input,
            trace_search_query: String::new(),
            trace_agent_filter: None,
            trace_scroll_handle: UniformListScrollHandle::new(),
            visible_trace_ids: Vec::new(),
            keyboard_selected_trace: None,
            last_trace_snapshot: None,
            log_search_input,
            log_scroll_handle: UniformListScrollHandle::new(),
            expanded_log_index: None,
            _subscriptions: vec![store_obs, trace_sub, log_sub],
        }
    }
}

impl Render for RuntimeConsoleView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;

        let (active_tab, return_label, trace_count, endpoint, uptime) = {
            let model = self.store.read(cx).model();
            let gw = model.gateway_status();
            (
                model.runtime_console_tab(),
                model.nav_return_label().unwrap_or("工作台").to_string(),
                model.trace_rows().len(),
                gw.map(|g| g.inference_addr.clone())
                    .unwrap_or_else(|| "未连接".to_string()),
                gw.map(|g| format_uptime(g.uptime_secs))
                    .unwrap_or_else(|| "—".to_string()),
            )
        };

        let store_back = self.store.clone();
        let store_tab = self.store.clone();
        let tab_items = vec![
            SegmentItem::new(
                RuntimeConsoleTab::Traces.id(),
                RuntimeConsoleTab::Traces.label(),
            ),
            SegmentItem::new(
                RuntimeConsoleTab::Logs.id(),
                RuntimeConsoleTab::Logs.label(),
            ),
        ];

        let head = PageHead::new(trace_count.to_string())
            .readout_unit("条实时请求记录")
            .kv(PageHeadKv::new("网关地址", endpoint))
            .kv(PageHeadKv::new("运行时长", uptime))
            .control(
                ZpButton::new("rt-console-back")
                    .ghost()
                    .small()
                    .icon(IconName::ArrowLeft)
                    .label(format!("返回{return_label}"))
                    .tooltip("返回上一页（⌘[）")
                    .on_click(move |_, _, cx| {
                        store_back.update(cx, |s, cx| {
                            let _ = s.navigate_back(cx);
                        });
                    }),
            )
            .control(
                SegmentedUnderline::new("rt-console-tabs", tab_items, active_tab.id()).on_select(
                    move |id: &SharedString, _, cx| {
                        store_tab.update(cx, |s, cx| {
                            s.set_runtime_console_tab(RuntimeConsoleTab::from_id(id.as_ref()), cx);
                        });
                    },
                ),
            );

        let body = match active_tab {
            RuntimeConsoleTab::Traces => self.render_traces_tab(window, cx).into_any_element(),
            RuntimeConsoleTab::Logs => self.render_logs_tab(cx).into_any_element(),
        };

        v_flex()
            .id("zenpie-runtime-console")
            .test_support()
            .track_focus(&self.focus_handle)
            .key_context(RUNTIME_CONSOLE_KEY_CONTEXT)
            .on_action(cx.listener(|this, _: &SelectPrevTrace, _, cx| {
                this.move_trace_selection(-1, cx);
            }))
            .on_action(cx.listener(|this, _: &SelectNextTrace, _, cx| {
                this.move_trace_selection(1, cx);
            }))
            .on_action(cx.listener(|this, _: &OpenSelectedTrace, _, cx| {
                this.toggle_selected_trace(cx);
            }))
            .size_full()
            .overflow_hidden()
            .bg(c.bench)
            .child(head)
            .child(body)
    }
}
