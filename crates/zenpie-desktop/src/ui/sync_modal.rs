//! 同步配置行级 Diff 确认面板（Sync Proof Sheet，`SyncDiffModal`）。
//!
//! 遵循 `DESIGN.md` Overlays / Diff / Last-Resort Truncation / Fixed Position 规范与
//! `crates/desktop/AGENTS.md` 最小侵入落盘约束：
//! - 采用 468px 右侧滑出式 Proof Sheet，叠在 `scrim` 遮罩层之上（浅色 `0.28` / 深色 `0.45`），
//!   内置 `240ms ease-drawer` 入场动画并严格遵循系统 `reduce_motion` 设置；
//! - 使用 `gpui_kit::base::FocusTrapElement` 原生焦点陷阱约束 Tab 焦点环，并保留 `Esc` 关闭
//!   与关闭后焦点归还（写入进行中锁定不可关闭）；
//! - 顶部先展示人类可读的语义变更摘要（接管模式、默认模型、能力新增/移除变更），
//!   下方提供可折叠的虚拟化统一 Diff（由 `gpui_kit::component::diff::Diff` + `DiffState` 驱动，
//!   `DiffMode::Unified` + `DiffChangeIndicator::Bars` 语义色竖条，原生支持文本选择与复制）；
//! - 多文件页签采用单行横向滚动条 + 按需边缘渐变渐隐遮罩 + 溢出翻页箭头，并按同级路径去重
//!   共享父目录与重复尾文件名；
//! - 内凹 `bench` 底栏提供「还原接入前快照」幽灵按钮（存在快照时直连 `store.rollback_agent_sync`）、
//!   「取消」与固定宽度「确认写入」主按钮；
//! - 严禁 `unsafe`、`.unwrap()` 与裸 hex/rgb 字面量。

mod diff_pane;
mod drift_controls;
mod helpers;
mod sheet_chrome;
#[cfg(test)]
mod tests;

use std::cell::RefCell;
use std::fmt;
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::base::{FocusTrapElement as _, Presence, Transition};
use gpui_kit::component::diff::{DiffFile, DiffMode, DiffState};
use gpui_kit::component::v_flex;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ElementId, Entity, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    RenderOnce, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled,
    TestSupportExt as _, Window, div, px,
};

use diff_pane::{FileTabsScrollState, SyncModalViewHandles, render_sheet_body};
use drift_controls::{DriftBanner, SyncErrorBanner};
use helpers::{build_diff_files, maybe_test_target};
use sheet_chrome::{DirtyAgentsBar, SheetFooter, SheetHeader};

pub use helpers::{
    SemanticChangeRow, build_semantic_changes, deduplicate_file_tab_labels,
    detect_diff_format_label, file_change_kind_label, format_diff_summary,
    ownership_mode_display_label, short_file_label, sync_confirm_button_label,
};

use crate::diff_util::DEFAULT_CONTEXT_LINES;
use crate::theme::zp_tokens;
use crate::ui::components::{LeadingOpacitySpec, sample_leading_opacity, scale_shadows};
use crate::ui::state::{DesktopStore, DirtyAgentSummary, SyncDiffSession};

type DismissCallback = Rc<dyn Fn(&mut Window, &mut App)>;

/// 关闭退场期（`Presence::Exiting`）保留的末帧内容快照，确保滑出期间展示真实内容而非空白方框。
#[derive(Clone)]
struct SyncModalRenderSnapshot {
    session: SyncDiffSession,
    semantic_rows: Vec<SemanticChangeRow>,
    agent_config_path: Option<String>,
    has_snapshot: bool,
    dirty_agents: Vec<DirtyAgentSummary>,
}

/// 同步配置 Proof Sheet 确认面板（当 `store.model().sync_diff_modal` 为 `Some` 时自右侧滑出并叠于 `scrim` 之上）。
#[derive(IntoElement)]
pub struct SyncDiffModal {
    id: ElementId,
    store: Entity<DesktopStore>,
    on_dismiss: Option<DismissCallback>,
}

impl SyncDiffModal {
    /// 创建绑定至 [`DesktopStore`] 的同步 Diff Proof Sheet。
    pub fn new(store: &Entity<DesktopStore>) -> Self {
        Self {
            id: ElementId::from("sync-diff-modal"),
            store: store.clone(),
            on_dismiss: None,
        }
    }

    /// 覆盖默认稳定 `ElementId`。
    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    /// 注册面板关闭后的额外回调（如由父视图将焦点归还触发控件）。
    pub fn on_dismiss(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }

    fn dismiss(
        store: &Entity<DesktopStore>,
        on_dismiss: &Option<DismissCallback>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let is_applying = store
            .read(cx)
            .model()
            .sync_diff_modal
            .as_ref()
            .is_some_and(|s| s.applying);
        if is_applying {
            return;
        }
        store.update(cx, |s, cx| {
            s.reset_sync_drift_decisions(cx);
            s.close_sync_diff_modal(cx);
        });
        if let Some(cb) = on_dismiss {
            cb(window, cx);
        }
    }
}

impl RenderOnce for SyncDiffModal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let m = tokens.motion;
        let reduced_motion = cx.reduce_motion();
        let modal_id = self.id.clone();

        let open_data = {
            let store_read = self.store.read(cx);
            let model = store_read.model();
            model.sync_diff_modal.clone().map(|session| {
                let semantic_rows = build_semantic_changes(model, &session);
                let agent = model
                    .find_agent(&session.plugin_id)
                    .or_else(|| model.find_agent(&session.agent_id));
                let agent_config_path = agent.and_then(|a| a.config_path.clone());
                let has_snapshot = agent.is_some_and(|a| a.last_snapshot.is_some());
                let dirty_agents = model.dirty_agents_summary();
                SyncModalRenderSnapshot {
                    session,
                    semantic_rows,
                    agent_config_path,
                    has_snapshot,
                    dirty_agents,
                }
            })
        };

        let is_open = open_data.is_some();
        let presence_dur = if reduced_motion {
            Duration::ZERO
        } else if is_open {
            m.drawer_enter
        } else {
            m.drawer_exit
        };
        let presence = Presence::new((modal_id.clone(), "presence"), is_open)
            .transition(Transition::new(presence_dur).easing(m.gpui_ease_drawer()))
            .sample(window, cx);
        let p = presence.progress.clamp(0.0, 1.0);
        let drawer_shadows = tokens.shadow.drawer_shadows();
        // 统一进退场滑程与独立透明度通道，确保半途打断（进转退 / 退转进）完全 C0 连续、零位移瞬移
        let slide_travel = px(28.0);
        let leading_opacity = sample_leading_opacity(
            (modal_id.clone(), "sheet"),
            LeadingOpacitySpec {
                present: is_open,
                enter_dur: m.drawer_enter,
                exit_dur: m.drawer_exit,
                easing: m.gpui_ease_drawer(),
                reduced_motion,
            },
            window,
            cx,
        );

        let last_focused_session =
            window.use_keyed_state((modal_id.clone(), "focused-session"), cx, |_, _| {
                SharedString::from("")
            });
        let last_snapshot = window
            .use_keyed_state((modal_id.clone(), "last-snapshot"), cx, |_, _| {
                Rc::new(RefCell::new(None::<SyncModalRenderSnapshot>))
            })
            .read(cx)
            .clone();

        let (closing, snapshot) = if let Some(live_snap) = open_data {
            *last_snapshot.borrow_mut() = Some(live_snap.clone());
            (false, live_snap)
        } else {
            if !last_focused_session.read(cx).is_empty() {
                last_focused_session.update(cx, |slot, _| {
                    *slot = SharedString::from("");
                });
            }
            if !presence.should_render() {
                *last_snapshot.borrow_mut() = None;
                return div().into_any_element();
            }
            let Some(cached_snap) = last_snapshot.borrow().clone() else {
                return div().into_any_element();
            };
            (true, cached_snap)
        };

        let SyncModalRenderSnapshot {
            session,
            semantic_rows,
            agent_config_path,
            has_snapshot,
            dirty_agents,
        } = snapshot;
        let render_modal_id = if closing {
            ElementId::from("sync-diff-modal-exiting")
        } else {
            modal_id.clone()
        };

        let store = self.store.clone();
        let on_dismiss = self.on_dismiss.clone();

        // 按会话键保存文件页签选中项与原文展开状态
        let session_key = SharedString::from(format!(
            "sync-diff-tab:{}:{}:{}",
            session.plugin_id,
            session.is_unsync,
            session
                .diff
                .as_ref()
                .map_or("loading", |d| d.digest.as_str())
        ));
        let selected_file_state =
            window.use_keyed_state(session_key.clone(), cx, |_, _| None::<String>);

        let raw_expanded_state = window.use_keyed_state(
            (
                modal_id.clone(),
                SharedString::from(format!("raw-expanded:{session_key}")),
            ),
            cx,
            |_, _| true,
        );

        let tabs_scroll =
            window.use_keyed_state((modal_id.clone(), "file-tabs-scroll"), cx, |_, _| {
                FileTabsScrollState {
                    handle: ScrollHandle::new(),
                    primed_key: SharedString::new_static(""),
                }
            });

        // 持久缓存 `DiffState`（按会话版本 + 选中文件同步更新，避免逐帧重建）
        let diff_state = window.use_keyed_state((modal_id.clone(), "diff-state"), cx, |_, cx| {
            DiffState::new(Vec::<DiffFile>::new(), cx)
                .with_mode(DiffMode::Unified)
                .with_context_lines(Some(DEFAULT_CONTEXT_LINES))
        });
        let diff_cache_key =
            window.use_keyed_state((modal_id.clone(), "diff-cache-key"), cx, |_, _| {
                SharedString::new_static("")
            });
        let selected_path_snapshot = selected_file_state.read(cx).clone();
        let desired_diff_key = {
            let (digest, file_count, added, removed) =
                session.diff.as_ref().map_or(("none", 0, 0, 0), |d| {
                    (
                        d.digest.as_str(),
                        d.files.len(),
                        d.summary.lines_added,
                        d.summary.lines_removed,
                    )
                });
            SharedString::from(format!(
                "{}:{}:{}:{}:{}:{}:{}",
                session.plugin_id,
                session.is_unsync,
                digest,
                selected_path_snapshot.as_deref().unwrap_or("*"),
                file_count,
                added,
                removed
            ))
        };
        if *diff_cache_key.read(cx) != desired_diff_key {
            let parsed_files = build_diff_files(&session, selected_path_snapshot.as_deref());
            diff_state.update(cx, |state, cx| {
                state.set_files(parsed_files, cx);
            });
            diff_cache_key.update(cx, |slot, _| {
                *slot = desired_diff_key;
            });
        }

        // 模态专属 FocusHandle + 自动捕获焦点与 `FocusTrapElement` 原生焦点环陷阱
        let sheet_focus = window
            .use_keyed_state((modal_id.clone(), "sheet-focus"), cx, |_, cx| {
                cx.focus_handle().tab_stop(true)
            })
            .read(cx)
            .clone();
        let open_session_id =
            SharedString::from(format!("{}:{}", session.plugin_id, session.is_unsync));
        if !closing && *last_focused_session.read(cx) != open_session_id {
            last_focused_session.update(cx, |slot, _| {
                *slot = open_session_id.clone();
            });
            if !sheet_focus.contains_focused(window, cx) {
                window.focus(&sheet_focus, cx);
            }
        }

        let primary_path = session
            .diff
            .as_ref()
            .and_then(|d| d.files.first())
            .map(|f| f.path.clone())
            .or(agent_config_path);
        let file_count = session.diff.as_ref().map_or(0, |d| d.files.len());
        let title_text = if session.is_unsync {
            format!("解除接管 {}", session.agent_name)
        } else {
            session.agent_name.clone()
        };

        let scrim_store = store.clone();
        let scrim_dismiss = on_dismiss.clone();
        let key_store = store.clone();
        let key_dismiss = on_dismiss.clone();

        let applying = session.applying;
        let can_apply = session.is_ready_to_apply() && session.drift_path.is_none();

        let (sheet_offset, sheet_opacity) = if reduced_motion {
            (px(0.0), 1.0)
        } else {
            (slide_travel * (1.0 - p), leading_opacity)
        };
        let mut scrim_bg = c.scrim;
        if !reduced_motion {
            scrim_bg.a *= p;
        }

        let drift_banner = session.drift_path.as_deref().map(|drift_path| {
            DriftBanner::new(
                render_modal_id.clone(),
                drift_path,
                session.loading || applying || closing,
                store.clone(),
            )
        });
        let error_banner = session
            .drift_path
            .is_none()
            .then(|| session.error.clone())
            .flatten()
            .map(|err_msg| SyncErrorBanner::new(render_modal_id.clone(), err_msg));

        let view_handles = SyncModalViewHandles {
            selected_file: selected_file_state,
            raw_expanded: raw_expanded_state,
            tabs_scroll,
            diff_state,
        };
        let body_el = render_sheet_body(
            &render_modal_id,
            &session_key,
            &session,
            semantic_rows,
            &view_handles,
            window,
            cx,
        );

        let header = SheetHeader {
            render_modal_id: render_modal_id.clone(),
            plugin_id: session.plugin_id.clone(),
            title_text,
            primary_path,
            file_count,
            applying,
            closing,
            store: store.clone(),
            on_dismiss: on_dismiss.clone(),
        };

        let dirty_bar = (dirty_agents.len() > 1).then(|| DirtyAgentsBar {
            render_modal_id: render_modal_id.clone(),
            current_agent_id: session.agent_id.clone(),
            dirty_agents,
            applying,
            closing,
            store: store.clone(),
        });

        let footer = SheetFooter {
            render_modal_id: render_modal_id.clone(),
            plugin_id: session.plugin_id.clone(),
            is_unsync: session.is_unsync,
            applying,
            can_apply,
            has_snapshot,
            closing,
            store,
            on_dismiss,
        };

        let sheet = v_flex()
            .id(render_modal_id.clone())
            .relative()
            .w(tokens.layout.drawer_width)
            .max_w_full()
            .h_full()
            .bg(c.slab)
            .border_l_1()
            .border_color(c.line_strong)
            .overflow_hidden()
            .when(!closing, |this| {
                this.on_mouse_down(MouseButton::Left, |_, _, cx| {
                    // 阻止点击面板内部冒泡到遮罩关闭
                    cx.stop_propagation();
                })
                .on_click(|_, _, cx| {
                    cx.stop_propagation();
                })
                .on_key_down(move |ev, window, cx| {
                    if ev.keystroke.key == "escape" {
                        if !applying {
                            Self::dismiss(&key_store, &key_dismiss, window, cx);
                        }
                        cx.stop_propagation();
                    }
                })
            })
            // 1. 顶栏：Agent 单色品牌图标 + 标题/主配置路径 + 关闭按钮（min_h 56px，左右 24px）
            .child(header)
            // 1b. 多脏 Agent 切换栏（存在 2 个及以上待写入 Agent 时显式平铺，支持单模态连续审阅）
            .when_some(dirty_bar, |this, bar| this.child(bar))
            // 2a. 外部手改漂移（Drift）逐文件决议横幅（克制 warn 色调，提供保留手改 / 确认覆盖两项显式按钮）
            .when_some(drift_banner, |this, banner| this.child(banner))
            // 2b. 可选事实错误横幅（非漂移冲突时使用 AA 对比度 err_fg）
            .when_some(error_banner, |this, banner| this.child(banner))
            // 3. 语义变更摘要 + 可折叠虚拟化原文统一 Diff
            .child(body_el)
            // 4. 内凹 bench 底栏：还原接入前快照 + 取消 + 确认写入
            .child(footer)
            .left(sheet_offset)
            .opacity(sheet_opacity)
            .shadow(scale_shadows(&drawer_shadows, sheet_opacity.powi(3)));

        let sheet_el = if closing {
            sheet.into_any_element()
        } else {
            sheet
                .test_support()
                .focus_trap(modal_id.clone(), &sheet_focus)
                .into_any_element()
        };

        // scrim 遮罩 + 468px 右侧滑出式 Proof Sheet（退场期保持真实内容与非交互态，零白框）
        maybe_test_target(
            div()
                .id((render_modal_id, "scrim"))
                .absolute()
                .inset_0()
                .bg(scrim_bg)
                .flex()
                .justify_end()
                .items_stretch()
                .when(!closing, |this| {
                    this.on_click(move |_, window, cx| {
                        Self::dismiss(&scrim_store, &scrim_dismiss, window, cx);
                    })
                })
                .child(sheet_el),
            !closing,
        )
        .into_any_element()
    }
}

impl fmt::Debug for SyncDiffModal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SyncDiffModal")
            .field("id", &self.id)
            .finish()
    }
}
