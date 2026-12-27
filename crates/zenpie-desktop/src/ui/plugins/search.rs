use crate::ui::components::ContainerDynExt;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock, Weak};

use cpui::Ui;
use cpui_icons::IconName;

use super::inspector::PluginInspectorState;
use super::sources_sheet::SourcesDrawerState;
use crate::ui::ShellView;
use crate::ui::components::{c, label, pointer_on_hover, state_layer_hover};
use crate::ui::state::LiveMatrix;
use desktop_model::plugins::InstalledPluginRow;
use desktop_model::shell::PluginSection;
use desktop_model::tokens::{size, type_scale};

type WakeSlot = RwLock<Option<Arc<dyn Fn() + Send + Sync>>>;

pub(super) struct PluginsShellUiState {
    owner: Weak<WakeSlot>,
    pub(super) installed_query: String,
    pub(super) marketplace_query: String,
    pub(super) marketplace_source_filter: Option<String>,
    pub(super) marketplace_source_menu_open: bool,
    pub(super) marketplace_hide_installed: bool,
    pub(super) marketplace_show_deprecated: bool,
    pub(super) marketplace_visible_limit: usize,
    pub(super) last_closing_row: Option<InstalledPluginRow>,
    pub(super) sources: SourcesDrawerState,
    pub(super) inspector: Option<PluginInspectorState>,
    pub(super) inspector_seq: u64,
    pub(super) inspector_instance_id: Option<u64>,
    pub(super) approval_checksums_expanded: bool,
    pub(super) approval_checksums_key: Option<String>,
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
            marketplace_visible_limit: 48,
            last_closing_row: None,
            sources: SourcesDrawerState::default(),
            inspector: None,
            inspector_seq: 0,
            inspector_instance_id: None,
            approval_checksums_expanded: false,
            approval_checksums_key: None,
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

impl ShellView {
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
        ui.key(key_id, |ui| {
            ui.row()
                .w(296.0)
                .min_w(180.0)
                .items_center()
                .gap(4.0)
                .show(|ui| {
                    ui.text_input(&mut query)
                        .placeholder(placeholder)
                        .icon(IconName::Search)
                        .clearable()
                        .w_fill();
                });
        });

        with_plugins_ui_mut(self, |st| match section {
            PluginSection::Installed => st.installed_query = query,
            PluginSection::Marketplace => st.marketplace_query = query,
        });
    }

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
            .show(|ui| {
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
                    .show_with_response(|ui| {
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
                            .show_with_response(|ui| {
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
