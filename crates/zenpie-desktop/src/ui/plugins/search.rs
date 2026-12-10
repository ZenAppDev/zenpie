//! 窗口级强引用插件搜索框 [`PluginSearchBarView`] 与市场筛选全局状态 [`PluginsUiGlobal`]。
//!
//! 两个主视图（`已安装的插件` 与 `插件市场`）各自持有独立的搜索查询串与强引用 `Entity<PluginSearchBarView>`；
//! 当托盘关闭再重新打开新窗口（`WindowId` 变化）时自动重建 `InputState`，确保 IME 与键盘输入零失焦。

use std::collections::BTreeMap;

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::*;

use crate::plugins::InstalledPluginRow;
use crate::shell::PluginSection;
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, text};
use crate::ui::motion::state_layer_hover;
use crate::ui::state::LiveMatrix;

pub(super) struct PluginsShellUiState {
    pub(super) shell_weak: WeakEntity<ShellView>,
    pub(super) installed_query: String,
    pub(super) marketplace_query: String,
    pub(super) installed_search_view: Option<Entity<PluginSearchBarView>>,
    pub(super) marketplace_search_view: Option<Entity<PluginSearchBarView>>,
    pub(super) marketplace_source_filter: Option<String>,
    pub(super) marketplace_source_menu_open: bool,
    pub(super) marketplace_hide_installed: bool,
    pub(super) marketplace_show_deprecated: bool,
    pub(super) last_closing_row: Option<InstalledPluginRow>,
}

impl PluginsShellUiState {
    fn new(shell_weak: WeakEntity<ShellView>) -> Self {
        Self {
            shell_weak,
            installed_query: String::new(),
            marketplace_query: String::new(),
            installed_search_view: None,
            marketplace_search_view: None,
            marketplace_source_filter: None,
            marketplace_source_menu_open: false,
            marketplace_hide_installed: false,
            marketplace_show_deprecated: false,
            last_closing_row: None,
        }
    }
}

#[derive(Default)]
pub(super) struct PluginsUiGlobal {
    by_shell: BTreeMap<EntityId, PluginsShellUiState>,
}

impl Global for PluginsUiGlobal {}

pub(super) fn with_plugins_ui_mut<R>(
    shell: &Entity<ShellView>,
    cx: &mut App,
    f: impl FnOnce(&mut PluginsShellUiState) -> R,
) -> R {
    if !cx.has_global::<PluginsUiGlobal>() {
        cx.set_global(PluginsUiGlobal::default());
    }
    let shell_id = shell.entity_id();
    let shell_weak = shell.downgrade();
    let global = cx.global_mut::<PluginsUiGlobal>();
    global
        .by_shell
        .retain(|id, st| *id == shell_id || st.shell_weak.upgrade().is_some());
    let entry = global
        .by_shell
        .entry(shell_id)
        .or_insert_with(|| PluginsShellUiState::new(shell_weak));
    f(entry)
}

pub(super) fn read_plugins_ui<R>(
    shell_id: EntityId,
    cx: &App,
    default: R,
    f: impl FnOnce(&PluginsShellUiState) -> R,
) -> R {
    if !cx.has_global::<PluginsUiGlobal>() {
        return default;
    }
    cx.global::<PluginsUiGlobal>()
        .by_shell
        .get(&shell_id)
        .map_or(default, f)
}

/// 窗口级强引用搜索输入框视图。
pub(super) struct PluginSearchBarView {
    shell: WeakEntity<ShellView>,
    section: PluginSection,
    window_id: Option<WindowId>,
    input: Option<Entity<InputState>>,
    _sub: Option<Subscription>,
}

impl PluginSearchBarView {
    pub(super) fn new(shell: WeakEntity<ShellView>, section: PluginSection) -> Self {
        Self {
            shell,
            section,
            window_id: None,
            input: None,
            _sub: None,
        }
    }
}

impl Render for PluginSearchBarView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cur_wid = window.window_handle().window_id();
        if self.window_id != Some(cur_wid) {
            self.window_id = Some(cur_wid);
            self.input = None;
            self._sub = None;
        }

        let section = self.section;
        if self.input.is_none() {
            let existing = self
                .shell
                .upgrade()
                .map(|shell| {
                    read_plugins_ui(shell.entity_id(), cx, String::new(), |st| match section {
                        PluginSection::Installed => st.installed_query.clone(),
                        PluginSection::Marketplace => st.marketplace_query.clone(),
                    })
                })
                .unwrap_or_default();
            let placeholder = match section {
                PluginSection::Installed => "搜索已安装插件（名称、ID、简介、类型）…",
                PluginSection::Marketplace => "搜索市场插件（名称、ID、简介、来源）…",
            };
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder(placeholder)
                    .default_value(existing)
            });
            let sub = cx.subscribe_in(
                &input,
                window,
                move |this, state, event: &InputEvent, _, cx| {
                    if matches!(event, InputEvent::Change) {
                        let val = state.read(cx).value().to_string();
                        if let Some(shell) = this.shell.upgrade() {
                            with_plugins_ui_mut(&shell, cx, |st| match section {
                                PluginSection::Installed => st.installed_query = val,
                                PluginSection::Marketplace => st.marketplace_query = val,
                            });
                            shell.update(cx, |_, cx| cx.notify());
                        }
                    }
                },
            );
            self.input = Some(input);
            self._sub = Some(sub);
        }

        let has_query = self
            .input
            .as_ref()
            .is_some_and(|i| !i.read(cx).value().trim().is_empty());
        let clear_id: &'static str = match section {
            PluginSection::Installed => "plugins-installed-search-clear",
            PluginSection::Marketplace => "plugins-marketplace-search-clear",
        };

        let mut row = div()
            .debug_selector(move || format!("plugins-search-bar-{}", section.key()))
            .w_full()
            .flex()
            .items_center()
            .gap(px(4.));
        if let Some(input) = self.input.as_ref() {
            row = row.child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(Input::new(input).cleanable(false)),
            );
        }
        if has_query {
            row = row.child(
                Button::new(clear_id)
                    .icon(IconName::Close)
                    .ghost()
                    .compact()
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if let Some(input) = &this.input {
                            input.update(cx, |s, cx| {
                                s.set_value(String::new(), window, cx);
                            });
                        }
                        if let Some(shell) = this.shell.upgrade() {
                            with_plugins_ui_mut(&shell, cx, |st| match section {
                                PluginSection::Installed => st.installed_query.clear(),
                                PluginSection::Marketplace => st.marketplace_query.clear(),
                            });
                            shell.update(cx, |_, cx| cx.notify());
                        }
                        cx.notify();
                    })),
            );
        }
        row
    }
}

impl ShellView {
    pub(super) fn ensure_search_bar(
        &self,
        section: PluginSection,
        cx: &mut Context<Self>,
    ) -> Entity<PluginSearchBarView> {
        let shell_entity = cx.entity();
        if let Some(existing) =
            read_plugins_ui(shell_entity.entity_id(), cx, None, |st| match section {
                PluginSection::Installed => st.installed_search_view.clone(),
                PluginSection::Marketplace => st.marketplace_search_view.clone(),
            })
        {
            return existing;
        }
        let weak = shell_entity.downgrade();
        let created = cx.new(|_| PluginSearchBarView::new(weak, section));
        with_plugins_ui_mut(&shell_entity, cx, |st| match section {
            PluginSection::Installed => st.installed_search_view = Some(created.clone()),
            PluginSection::Marketplace => st.marketplace_search_view = Some(created.clone()),
        });
        created
    }

    #[inline(never)]
    pub(super) fn render_source_filter_strip(
        &self,
        live: &LiveMatrix,
        active_source: Option<&str>,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let remote = live.remote_catalog.as_ref()?;
        if remote.sources.len() <= 1 {
            return None;
        }
        let p = self.palette();
        let hover_bg = state_layer_hover(p, false);
        let mut row = div()
            .flex_shrink_0()
            .px(px(12.))
            .py(px(8.))
            .rounded(px(size::COMPACT_TRACK_RADIUS))
            .bg(c(p.surface_container))
            .border_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .child(text(type_scale::SUB, p.text_secondary, "筛选插件来源："));

        let all_active = active_source.is_none();
        let mut all_pill = div()
            .id("plugin-src-pill-all")
            .h(px(26.))
            .px(px(10.))
            .rounded(px(size::COMPACT_CONTROL_RADIUS))
            .cursor_pointer()
            .bg(if all_active {
                c(p.primary_container)
            } else {
                c(p.surface_container_high)
            })
            .flex()
            .items_center()
            .child(text(
                type_scale::SUB,
                if all_active {
                    p.on_primary_container
                } else {
                    p.text_primary
                },
                "全部来源",
            ))
            .on_click(cx.listener(|_, _, _, cx| {
                let ent = cx.entity();
                with_plugins_ui_mut(&ent, cx, |st| {
                    st.marketplace_source_filter = None;
                    st.marketplace_source_menu_open = false;
                });
                cx.notify();
            }));
        if !all_active {
            all_pill = all_pill.hover(move |h| h.bg(hover_bg));
        }
        row = row.child(all_pill);

        for src in &remote.sources {
            let sid = src.source.clone();
            let active = active_source == Some(sid.as_str());
            let mut pill = div()
                .id(SharedString::from(format!("plugin-src-pill-{sid}")))
                .h(px(26.))
                .px(px(10.))
                .rounded(px(size::COMPACT_CONTROL_RADIUS))
                .cursor_pointer()
                .bg(if active {
                    c(p.primary_container)
                } else {
                    c(p.surface_container_high)
                })
                .flex()
                .items_center()
                .child(text(
                    type_scale::SUB,
                    if active {
                        p.on_primary_container
                    } else {
                        p.text_primary
                    },
                    sid.clone(),
                ))
                .on_click(cx.listener(move |_, _, _, cx| {
                    let ent = cx.entity();
                    with_plugins_ui_mut(&ent, cx, |st| {
                        st.marketplace_source_filter = Some(sid.clone());
                        st.marketplace_source_menu_open = false;
                    });
                    cx.notify();
                }));
            if !active {
                pill = pill.hover(move |h| h.bg(hover_bg));
            }
            row = row.child(pill);
        }
        Some(row)
    }
}
