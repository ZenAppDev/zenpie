//! 插件页每窗口状态仓库（按 `ShellView::wake_slot` 弱引用自动回收）、独立搜索框与市场来源筛选条（CPUI 即时模式）。

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};
use std::time::Duration;

use cpui::{Rect, Ui, Waker};
use cpui_icons::IconName;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use super::inspector::PluginInspectorState;
use super::sources_sheet::SourcesDrawerState;
use crate::plugins::{InstalledPluginRow, PluginDispatchedEvent};
use crate::session::Command;
use crate::shell::PluginSection;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, label, pointer_on_hover, state_layer_hover};
use crate::ui::state::LiveMatrix;

type WakeSlot = RwLock<Option<Waker>>;

pub(super) struct TestTapBridge {
    pub(super) cmd_rx: UnboundedReceiver<Command>,
    pub(super) tap_tx: UnboundedSender<PluginDispatchedEvent>,
}

pub(super) struct PluginsShellUiState {
    owner: Weak<WakeSlot>,
    pub(super) installed_query: String,
    pub(super) marketplace_query: String,
    pub(super) marketplace_source_filter: Option<String>,
    pub(super) marketplace_source_menu_open: bool,
    pub(super) marketplace_hide_installed: bool,
    pub(super) marketplace_show_deprecated: bool,
    pub(super) last_closing_row: Option<InstalledPluginRow>,
    pub(super) sources: SourcesDrawerState,
    pub(super) inspector: Option<PluginInspectorState>,
    pub(super) inspector_seq: u64,
    pub(super) inspector_instance_id: Option<u64>,
    pub(super) approval_checksums_expanded: bool,
    pub(super) approval_checksums_key: Option<String>,
    pub(super) virtual_clock_offset: Duration,
    pub(super) debug_bounds: BTreeMap<String, Rect>,
    pub(super) test_tap_bridge: Option<TestTapBridge>,
}

impl PluginsShellUiState {
    fn new(owner: Weak<WakeSlot>) -> Self {
        Self {
            owner,
            installed_query: String::new(),
            marketplace_query: String::new(),
            marketplace_source_filter: None,
            marketplace_source_menu_open: false,
            marketplace_hide_installed: false,
            marketplace_show_deprecated: false,
            last_closing_row: None,
            sources: SourcesDrawerState::default(),
            inspector: None,
            inspector_seq: 0,
            inspector_instance_id: None,
            approval_checksums_expanded: false,
            approval_checksums_key: None,
            virtual_clock_offset: Duration::ZERO,
            debug_bounds: BTreeMap::new(),
            test_tap_bridge: None,
        }
    }
}

static PLUGINS_UI_STORE: OnceLock<Mutex<BTreeMap<usize, PluginsShellUiState>>> = OnceLock::new();

fn store() -> &'static Mutex<BTreeMap<usize, PluginsShellUiState>> {
    PLUGINS_UI_STORE.get_or_init(|| Mutex::new(BTreeMap::new()))
}

fn shell_key(shell: &ShellView) -> usize {
    Arc::as_ptr(&shell.wake_slot) as usize
}

pub(super) fn with_plugins_ui_mut<R>(
    shell: &ShellView,
    f: impl FnOnce(&mut PluginsShellUiState) -> R,
) -> R {
    let key = shell_key(shell);
    let owner = Arc::downgrade(&shell.wake_slot);
    let mut guard = store().lock().unwrap_or_else(|e| e.into_inner());
    guard.retain(|_, st| st.owner.upgrade().is_some());
    let entry = guard
        .entry(key)
        .or_insert_with(|| PluginsShellUiState::new(owner.clone()));
    if !entry.owner.ptr_eq(&owner) {
        *entry = PluginsShellUiState::new(owner);
    }
    f(entry)
}

pub(super) fn read_plugins_ui<R>(
    shell: &ShellView,
    default: R,
    f: impl FnOnce(&PluginsShellUiState) -> R,
) -> R {
    let key = shell_key(shell);
    let guard = store().lock().unwrap_or_else(|e| e.into_inner());
    guard.get(&key).map_or(default, f)
}

static TEST_TAP_ACTIVE: AtomicBool = AtomicBool::new(cfg!(test));

pub(super) fn mark_test_tap_active() {
    TEST_TAP_ACTIVE.store(true, Ordering::Relaxed);
}

pub(super) fn clear_debug_bounds(shell: &ShellView) {
    if !TEST_TAP_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    with_plugins_ui_mut(shell, |st| st.debug_bounds.clear());
}

pub(super) fn record_debug_bounds(shell: &ShellView, selector: impl Into<String>, rect: Rect) {
    if !TEST_TAP_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    with_plugins_ui_mut(shell, |st| {
        st.debug_bounds.insert(selector.into(), rect);
    });
}

pub(super) fn record_debug_bounds_lazy(
    shell: &ShellView,
    selector: impl FnOnce() -> String,
    rect: Rect,
) {
    if !TEST_TAP_ACTIVE.load(Ordering::Relaxed) {
        return;
    }
    let key = selector();
    with_plugins_ui_mut(shell, |st| {
        st.debug_bounds.insert(key, rect);
    });
}

/// 将无头测试通道中排队的 `Command` 同步转发至 `PluginSessionTap`，消除后台线程竞态。
pub(super) fn pump_test_tap(shell: &ShellView) {
    with_plugins_ui_mut(shell, |st| {
        let Some(bridge) = st.test_tap_bridge.as_mut() else {
            return;
        };
        while let Ok(cmd) = bridge.cmd_rx.try_recv() {
            let mapped = match cmd {
                Command::PluginAction { request, reply } => {
                    Some(PluginDispatchedEvent::DrawerAction {
                        request: *request,
                        reply,
                    })
                }
                Command::InvokePluginAction {
                    plugin_id,
                    action_id,
                    payload,
                } => Some(PluginDispatchedEvent::InvokeAction {
                    plugin_id,
                    action_id,
                    payload,
                }),
                Command::LoadPluginUi(id) => Some(PluginDispatchedEvent::LoadUi(id)),
                Command::SyncPlugins { force, mark_seen } => {
                    Some(PluginDispatchedEvent::SyncCatalog { force, mark_seen })
                }
                Command::PreviewInstall {
                    id, source, host, ..
                } => Some(PluginDispatchedEvent::PreviewInstall { id, source, host }),
                Command::PreviewUpdate { id, host } => {
                    Some(PluginDispatchedEvent::PreviewUpdate { id, host })
                }
                Command::ApplySafePluginUpdates => Some(PluginDispatchedEvent::ApplySafeUpdates),
                _ => None,
            };
            if let Some(ev) = mapped {
                let _ = bridge.tap_tx.send(ev);
            }
        }
    });
}

impl ShellView {
    /// 渲染主工具栏中的独立插件搜索框（两个主视图各自保留独立搜索词）。
    pub(super) fn render_plugin_search_bar(&self, ui: &mut Ui<'_>, section: PluginSection) {
        let mut query = with_plugins_ui_mut(self, |st| match section {
            PluginSection::Installed => st.installed_query.clone(),
            PluginSection::Marketplace => st.marketplace_query.clone(),
        });
        let placeholder = match section {
            PluginSection::Installed => "搜索已安装插件（名称、ID、简介、类型）…",
            PluginSection::Marketplace => "搜索市场插件（名称、ID、简介、来源）…",
        };
        let key_id = format!("plugins-search-bar-{}", section.key());
        let (_, resp) = ui.key(key_id.clone(), |ui| {
            ui.row()
                .w(296.0)
                .min_w(180.0)
                .items_center()
                .gap(4.0)
                .children_with_response(|ui| {
                    ui.text_input(&mut query)
                        .placeholder(placeholder)
                        .icon(IconName::Search)
                        .clearable()
                        .w_fill();
                })
        });
        record_debug_bounds(self, key_id, resp.rect());

        with_plugins_ui_mut(self, |st| match section {
            PluginSection::Installed => st.installed_query = query,
            PluginSection::Marketplace => st.marketplace_query = query,
        });
    }

    /// 渲染市场视图中多订阅源折叠筛选胶囊条。
    pub(super) fn render_source_filter_strip(
        &self,
        ui: &mut Ui<'_>,
        live: &LiveMatrix,
        active_source: Option<&str>,
    ) {
        let Some(remote) = live.remote_catalog.as_ref() else {
            return;
        };
        if remote.sources.len() <= 1 {
            return;
        }
        let p = *self.palette();
        let hover_bg = state_layer_hover(&p, false);
        let mut next_filter: Option<Option<String>> = None;

        ui.row()
            .w_fill()
            .px(12.0)
            .py(8.0)
            .rounded(size::COMPACT_TRACK_RADIUS)
            .bg(c(p.surface_container))
            .border(1.0, c(p.hairline))
            .flex_wrap()
            .items_center()
            .gap(6.0)
            .children(|ui| {
                label(ui, type_scale::SUB, p.text_secondary, "筛选插件来源：");

                let all_active = active_source.is_none();
                let (_, all_resp) = ui
                    .row()
                    .h(32.0)
                    .px(12.0)
                    .rounded(size::COMPACT_TRACK_RADIUS)
                    .bg(c(if all_active {
                        p.primary_container
                    } else {
                        p.surface_container_high
                    }))
                    .when(!all_active, |r| r.hover(|s| s.bg(hover_bg)))
                    .items_center()
                    .children_with_response(|ui| {
                        label(
                            ui,
                            type_scale::SUB,
                            if all_active {
                                p.on_primary_container
                            } else {
                                p.text_primary
                            },
                            "全部来源",
                        );
                    });
                pointer_on_hover(ui, &all_resp);
                if all_resp.clicked() {
                    next_filter = Some(None);
                }

                for src in &remote.sources {
                    let sid = src.source.clone();
                    let active = active_source == Some(sid.as_str());
                    let (_, resp) = ui.key(format!("plugin-src-pill-{sid}"), |ui| {
                        ui.row()
                            .h(32.0)
                            .px(12.0)
                            .rounded(size::COMPACT_TRACK_RADIUS)
                            .bg(c(if active {
                                p.primary_container
                            } else {
                                p.surface_container_high
                            }))
                            .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                            .items_center()
                            .children_with_response(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    if active {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    },
                                    &sid,
                                );
                            })
                    });
                    pointer_on_hover(ui, &resp);
                    if resp.clicked() {
                        next_filter = Some(Some(sid));
                    }
                }
            });

        if let Some(chosen) = next_filter {
            with_plugins_ui_mut(self, |st| {
                st.marketplace_source_filter = chosen;
                st.marketplace_source_menu_open = false;
            });
        }
    }
}
