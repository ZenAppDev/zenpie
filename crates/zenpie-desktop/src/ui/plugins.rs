//! 双轴插件管理与插件市场界面（`插件管理`）：
//! - 第一行：主切换 `TabBar::segmented()`（`已安装的插件 (N)` | `插件市场 (M)`，附可更新/新上架提示）
//!   + 窗口级强引用独立搜索框 [`search::PluginSearchBarView`] + 按视图切换的右侧操作区。
//! - 第二行：双视图共用的 7 分类 `TabBar::pill()`（`全部 | 核心组件 | 模型供应商 | AI 工具 | 实用工具 | 请求处理 | 用量统计`），
//!   实时精确统计（0 已安装即显示 `0`，消除旧版 `+2` 幽灵计数与孤儿槽位）。
//! - 右侧 `520px` `Presence` 滑出式插件详情与配置抽屉 [`PluginInspectorView`] + 原生权限确认与卸载弹窗。

mod core_strip;
mod decl_form;
mod decl_merge;
mod decl_nodes;
mod inspector;
mod inspector_overlay;
mod inspector_render;
mod installed;
mod marketplace;
mod marketplace_model;
mod modals;
mod search;
mod sources_sheet;
mod test_driver;

pub(in crate::ui) use inspector::PluginInspectorView;
use search::with_plugins_ui_mut;

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName};

use super::components::{c, page_header_bar, text, tonal_section};
use super::motion::{themed_pill_tab_bar, themed_segmented_tab_bar};
use super::state::{LiveMatrix, format_synced_ago};
use super::*;
use crate::pages::Status;
use crate::plugins::{
    EXCLUSIVE_SLOTS, InstalledPluginRow, LocalPluginsSnapshot, RemoteCatalogSnapshot,
    resolve_installed_description,
};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection, PluginTab};
use crate::tokens::{Palette, type_scale};

// ------------------------------------------------------------------ Shared Helpers

pub(super) fn plugin_scroll_id(section: PluginSection, category: PluginCategory) -> SharedString {
    SharedString::from(format!(
        "live-plugins-scroll-{}-{}",
        section.key(),
        category.key()
    ))
}

pub(super) fn plugin_inspector_scroll_id(plugin_id: &str) -> SharedString {
    SharedString::from(format!("plugin-inspector-scroll-{plugin_id}"))
}

pub(super) fn plugins_scroll_column(id: impl Into<ElementId>) -> Stateful<Div> {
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

pub(super) fn plugin_list_section(p: &Palette) -> Div {
    tonal_section(p).flex_shrink_0().overflow_hidden()
}

pub(super) fn exclusive_slot_of(slots: &[String]) -> Option<&str> {
    slots
        .iter()
        .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()))
        .map(String::as_str)
}

pub(super) fn slot_icon_for(slots: &[String]) -> IconName {
    for slot in slots {
        match slot.trim() {
            "mcp" => return IconName::Globe,
            "skills" => return IconName::BookOpen,
            "router" => return IconName::Network,
            "protocol" => return IconName::Replace,
            "provider" => return IconName::Cpu,
            "agent" => return IconName::Bot,
            "tools" | "tool" => return IconName::Settings2,
            "middleware" => return IconName::Settings,
            "observer" => return IconName::ChartPie,
            _ => {}
        }
    }
    IconName::GalleryVerticalEnd
}

pub(super) fn plugin_icon_tile(p: &Palette, slots: &[String], active: bool) -> Div {
    let icon = slot_icon_for(slots);
    let is_core = exclusive_slot_of(slots).is_some();
    let (bg, fg) = if is_core && active {
        (p.info_soft, p.info)
    } else if active {
        (p.surface_container_high, p.text_primary)
    } else {
        (p.surface_container_high, p.text_secondary)
    };
    div()
        .size(px(36.))
        .flex_none()
        .rounded(px(9.))
        .bg(c(bg))
        .border_1()
        .border_color(c(p.hairline))
        .flex()
        .items_center()
        .justify_center()
        .child(Icon::new(icon).size(px(17.)).text_color(c(fg)))
}

/// 判断插件是否处于拒绝或异常停用（兼容旧版 `"隔离"` 与新版 `"异常停用"` 状态字面量）。
pub(super) fn is_plugin_quarantined_or_rejected(state_label: &str) -> bool {
    state_label.contains("拒绝") || state_label.contains("异常停用") || state_label.contains("隔离")
}

/// 平实中文插件状态标签（零架构黑话，色觉无障碍状态映射）。
pub(super) fn friendly_plugin_status(row: &InstalledPluginRow) -> (Status, &'static str) {
    if !row.pending_reasons.is_empty() {
        return (Status::Warn, "待确认权限");
    }
    if is_plugin_quarantined_or_rejected(&row.state_label) {
        return (Status::Error, "异常停用");
    }
    if row.state_label.contains("失败") {
        return (Status::Error, "加载异常");
    }
    if row.active {
        (Status::Ok, "运行中")
    } else if row.enabled {
        (Status::Ok, "已就绪")
    } else {
        (Status::Idle, "已停用")
    }
}

pub(super) fn installed_matches_search(
    row: &InstalledPluginRow,
    description: &str,
    query: &str,
) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let slot_lbl = PluginCategory::slot_label(&row.slots).to_lowercase();
    row.id.to_lowercase().contains(&q)
        || row.name.to_lowercase().contains(&q)
        || description.to_lowercase().contains(&q)
        || slot_lbl.contains(&q)
        || row.source.to_lowercase().contains(&q)
}

pub(super) fn installed_category_count(
    installed: &[InstalledPluginRow],
    local: Option<&LocalPluginsSnapshot>,
    remote: Option<&RemoteCatalogSnapshot>,
    category: PluginCategory,
    query: &str,
) -> usize {
    installed
        .iter()
        .filter(|row| {
            let desc = resolve_installed_description(&row.id, local, remote);
            category.matches_slots(&row.slots) && installed_matches_search(row, desc, query)
        })
        .count()
}

// ------------------------------------------------------------------ ShellView 2-Axis Plugins Page

impl ShellView {
    /// 保留给并行未迁移页面（`agents` / `models` / `protocol` / `settings`）的兼容入口。
    pub(in crate::ui) fn open_plugins_tab(&mut self, tab: PluginTab, cx: &mut Context<Self>) {
        let (section, category) = match tab {
            PluginTab::Catalog => (PluginSection::Marketplace, PluginCategory::All),
            PluginTab::All => (PluginSection::Installed, PluginCategory::All),
            PluginTab::Provider => (PluginSection::Installed, PluginCategory::Provider),
            PluginTab::Agent => (PluginSection::Installed, PluginCategory::Agent),
            PluginTab::Middleware => (PluginSection::Installed, PluginCategory::Middleware),
            PluginTab::Observer => (PluginSection::Installed, PluginCategory::Observer),
        };
        if section == PluginSection::Marketplace
            && let Some(live) = &mut self.live
        {
            let _ = live.tx.send(Command::SyncPlugins {
                force: false,
                mark_seen: true,
            });
        }
        self.set_plugin_tab(tab, cx);
        self.open_plugins(section, category, cx);
    }

    /// 打开指定已安装插件的 `520px` 右侧滑出详情抽屉。
    pub fn open_plugin_inspector(&self, plugin_id: String) {
        *self.inspected_plugin_id.borrow_mut() = Some(plugin_id);
    }

    /// 关闭插件详情抽屉并立即释放抽屉实体。
    pub fn clear_plugin_inspector(&self) {
        *self.inspected_plugin_id.borrow_mut() = None;
        self.plugin_inspector.borrow_mut().take();
    }

    /// 双轴「插件管理」主页面：主分段切换 + 独立搜索 + 7 分类胶囊栏 + 已安装列表 / 插件市场卡片网格 + 520px `Presence` 抽屉。
    #[inline(never)]
    pub(super) fn live_plugins(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let section = self.plugin_section();
        let active_category = match section {
            PluginSection::Installed => self.installed_plugin_category(),
            PluginSection::Marketplace => self.marketplace_plugin_category(),
        };
        let shell_entity = cx.entity();

        let (
            installed_query,
            marketplace_query,
            source_filter,
            source_menu_open,
            hide_installed,
            show_deprecated,
        ) = with_plugins_ui_mut(&shell_entity, cx, |st| {
            (
                st.installed_query.clone(),
                st.marketplace_query.clone(),
                st.marketplace_source_filter.clone(),
                st.marketplace_source_menu_open,
                st.marketplace_hide_installed,
                st.marketplace_show_deprecated,
            )
        });

        let installed = live
            .local_plugins
            .as_ref()
            .map(|s| s.installed.as_slice())
            .unwrap_or(&[]);
        let update_count = live.plugin_update_count();
        let catalog_total = live.remote_catalog.as_ref().map_or(0, |s| s.catalog.len());
        let new_count = live.remote_catalog.as_ref().map_or(0, |s| s.new_count);

        let installed_tab_label = if update_count > 0 {
            format!("已安装的插件 ({} · {update_count} 可更新)", installed.len())
        } else {
            format!("已安装的插件 ({})", installed.len())
        };
        let marketplace_tab_label = if new_count > 0 {
            format!("插件市场 ({catalog_total} · {new_count} 新)")
        } else if update_count > 0 {
            format!("插件市场 ({catalog_total} · {update_count} 可更新)")
        } else {
            format!("插件市场 ({catalog_total})")
        };

        let section_idx = usize::from(section == PluginSection::Marketplace);
        let shell_for_section = shell_entity.clone();
        let primary_switch = themed_segmented_tab_bar(
            "plugins-section-tabs",
            [installed_tab_label, marketplace_tab_label],
            section_idx,
            false,
            p,
            move |&idx, _window, cx| {
                let next = if idx == 1 {
                    PluginSection::Marketplace
                } else {
                    PluginSection::Installed
                };
                shell_for_section.update(cx, |this, cx| {
                    if next == PluginSection::Marketplace {
                        this.clear_plugin_inspector();
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPlugins {
                                force: false,
                                mark_seen: true,
                            });
                        }
                    }
                    this.set_plugin_section(next, cx);
                });
            },
        );

        let search_bar = self.ensure_search_bar(section, cx);
        let right_controls = self.render_row1_contextual_controls(
            live,
            section,
            source_filter.as_deref(),
            source_menu_open,
            hide_installed,
            cx,
        );

        let row1 = div()
            .debug_selector(|| "plugins-header-row1".to_string())
            .flex_shrink_0()
            .w_full()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(div().flex_none().child(primary_switch))
            .child(
                div()
                    .flex_1()
                    .min_w(px(220.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(px(10.))
                    .child(div().w(px(260.)).min_w(px(180.)).child(search_bar))
                    .child(right_controls),
            );

        let category_labels: Vec<String> = PluginCategory::ALL
            .iter()
            .map(|&cat| {
                let count = match section {
                    PluginSection::Installed => installed_category_count(
                        installed,
                        live.local_plugins.as_ref(),
                        live.remote_catalog.as_ref(),
                        cat,
                        &installed_query,
                    ),
                    PluginSection::Marketplace => marketplace_model::marketplace_category_count(
                        live.remote_catalog.as_ref(),
                        live.local_plugins.as_ref(),
                        cat,
                        source_filter.as_deref(),
                        hide_installed,
                        &marketplace_query,
                    ),
                };
                format!("{} ({count})", cat.label())
            })
            .collect();
        let selected_cat_idx = PluginCategory::ALL
            .iter()
            .position(|&c| c == active_category)
            .unwrap_or(0);
        let shell_for_cat = shell_entity;
        let row2_pills = themed_pill_tab_bar(
            SharedString::from(format!("plugins-category-pills-{}", section.key())),
            category_labels,
            selected_cat_idx,
            move |&idx, _window, cx| {
                if let Some(&cat) = PluginCategory::ALL.get(idx) {
                    shell_for_cat.update(cx, |this, cx| {
                        this.set_plugin_category(cat, cx);
                    });
                }
            },
        );

        let sync_status = if live.catalog_syncing {
            "正在同步插件目录…".to_string()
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
            Some("管理已安装的核心组件与扩展插件，或从插件市场发现新功能".into()),
            Some(text(type_scale::SUB, p.text_secondary, sync_status).into_any_element()),
        );

        let inspected_id = self.inspected_plugin_id.borrow().clone();
        let inspected_row = if section == PluginSection::Installed {
            inspected_id
                .as_deref()
                .and_then(|id| installed.iter().find(|r| r.id == id))
                .cloned()
        } else {
            None
        };
        if inspected_row.is_none() {
            self.plugin_inspector.borrow_mut().take();
        }

        let list_content: AnyElement = match section {
            PluginSection::Installed => self.render_installed_section(
                live,
                active_category,
                &installed_query,
                inspected_id.as_deref(),
                cx,
            ),
            PluginSection::Marketplace => self.render_marketplace_section(
                live,
                marketplace::MarketplaceViewFilter {
                    category: active_category,
                    query: &marketplace_query,
                    source_filter: source_filter.as_deref(),
                    hide_installed,
                    show_deprecated,
                },
                cx,
            ),
        };

        let mut left_main = self
            .padded()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap(px(12.))
            .child(header.flex_shrink_0())
            .child(row1);

        if section == PluginSection::Marketplace
            && source_menu_open
            && let Some(strip) = self.render_source_filter_strip(live, source_filter.as_deref(), cx)
        {
            left_main = left_main.child(strip);
        }

        left_main = left_main.child(
            div()
                .debug_selector(|| "plugins-header-row2".to_string())
                .flex_shrink_0()
                .w_full()
                .overflow_x_hidden()
                .child(row2_pills),
        );

        if section == PluginSection::Installed
            && let Some(banner) = self.render_installed_update_banner(live, cx)
        {
            left_main = left_main.child(banner);
        }

        left_main = left_main.child(
            plugins_scroll_column(plugin_scroll_id(section, active_category)).child(list_content),
        );

        let inspector_overlay = self.plugin_inspector_slide_over(live, inspected_row, cx);
        let mut wrap = div()
            .relative()
            .flex_1()
            .min_h_0()
            .size_full()
            .overflow_hidden()
            .flex()
            .child(left_main)
            .child(inspector_overlay);

        if let Some(dialog) = live.approval.as_ref() {
            wrap = wrap.child(self.approval_modal(dialog, cx));
        }
        if let Some(rm) = live.pending_remove.as_ref() {
            wrap = wrap.child(self.remove_confirm_modal(rm, cx));
        }
        wrap.into_any_element()
    }

    #[inline(never)]
    fn render_row1_contextual_controls(
        &self,
        live: &LiveMatrix,
        section: PluginSection,
        source_filter: Option<&str>,
        source_menu_open: bool,
        hide_installed: bool,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        match section {
            PluginSection::Installed => {
                let auto_update_plugins = live
                    .ota
                    .as_ref()
                    .is_some_and(|o| o.prefs.auto_update_plugins);
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(text(type_scale::SUB, p.text_secondary, "自动更新常规插件"))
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
                            ),
                    )
                    .child(
                        Button::new("plugins-check-updates")
                            .label(if live.catalog_syncing {
                                "检查中…"
                            } else {
                                "检查更新"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .disabled(live.catalog_syncing)
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SyncPlugins {
                                        force: true,
                                        mark_seen: false,
                                    });
                                    live.message = Some("正在检查插件更新…".into());
                                }
                                cx.notify();
                            })),
                    )
            }
            PluginSection::Marketplace => {
                let sources_len = live.remote_catalog.as_ref().map_or(0, |r| r.sources.len());
                let tx_sources = live.tx.clone();
                let mut row = div().flex_none().flex().items_center().gap(px(10.));

                if sources_len > 1 {
                    let source_btn_label = match source_filter {
                        Some(src) => format!("插件来源：{src} ▾"),
                        None => "插件来源 ▾".to_string(),
                    };
                    let btn = Button::new("plugins-source-filter-btn")
                        .label(source_btn_label)
                        .compact();
                    let styled = if source_menu_open || source_filter.is_some() {
                        btn.primary()
                    } else {
                        btn.outline()
                    };
                    row = row.child(styled.on_click(cx.listener(|_, _, _, cx| {
                        let ent = cx.entity();
                        with_plugins_ui_mut(&ent, cx, |st| {
                            st.marketplace_source_menu_open = !st.marketplace_source_menu_open;
                        });
                        cx.notify();
                    })));
                }

                row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .child(text(type_scale::SUB, p.text_secondary, "隐藏已安装"))
                        .child(
                            Switch::new("plugins-hide-installed")
                                .checked(hide_installed)
                                .on_click(cx.listener(|_, checked: &bool, _, cx| {
                                    let ent = cx.entity();
                                    with_plugins_ui_mut(&ent, cx, |st| {
                                        st.marketplace_hide_installed = *checked;
                                    });
                                    cx.notify();
                                })),
                        ),
                )
                .child(
                    Button::new("open-plugin-sources")
                        .label("从链接或本地安装…")
                        .icon(IconName::Plus)
                        .outline()
                        .compact()
                        .on_click(move |_, window, cx| {
                            sources_sheet::open_sources_drawer(window, cx, tx_sources.clone());
                        }),
                )
                .child(
                    Button::new("sync-remote-plugins")
                        .icon(IconName::RefreshCw)
                        .ghost()
                        .compact()
                        .disabled(live.catalog_syncing)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncPlugins {
                                    force: true,
                                    mark_seen: true,
                                });
                            }
                            cx.notify();
                        })),
                )
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use serde_json::Value;

    use super::*;
    use crate::plugins::PluginHost;

    const CANONICAL_NINE_SLOTS: [&str; 9] = [
        "provider",
        "router",
        "protocol",
        "mcp",
        "skills",
        "agent",
        "tools",
        "middleware",
        "observer",
    ];

    fn sample_row(id: &str, slots: &[&str], state_label: &str) -> InstalledPluginRow {
        let slot_vec: Vec<String> = slots.iter().map(|s| (*s).to_string()).collect();
        InstalledPluginRow {
            id: id.into(),
            name: id.into(),
            version: "1.0.0".into(),
            kind: "wasm".into(),
            host: PluginHost::for_slots(&slot_vec),
            slots: slot_vec,
            source: "official".into(),
            enabled: true,
            active: true,
            state_label: state_label.into(),
            sha256: None,
            update: None,
            can_rollback: false,
            pinned: false,
            pending_reasons: Vec::new(),
            capabilities: Value::Null,
        }
    }

    #[core::prelude::v1::test]
    fn exhaustive_nine_slots_partition_into_seven_categories_with_zero_ghost_count() {
        assert_eq!(
            CANONICAL_NINE_SLOTS.len(),
            9,
            "must cover all 9 canonical host slots"
        );
        assert_eq!(PluginCategory::ALL.len(), 7);

        for &cat in PluginCategory::ALL {
            assert_eq!(installed_category_count(&[], None, None, cat, ""), 0);
        }

        let non_all: Vec<PluginCategory> = PluginCategory::ALL
            .iter()
            .copied()
            .filter(|&c| c != PluginCategory::All)
            .collect();

        for slot in CANONICAL_NINE_SLOTS {
            let s = vec![slot.to_string()];
            assert!(PluginCategory::All.matches_slots(&s));
            let matched: Vec<PluginCategory> = non_all
                .iter()
                .copied()
                .filter(|c| c.matches_slots(&s))
                .collect();
            assert_eq!(
                matched.len(),
                1,
                "slot `{slot}` must belong to exactly one non-All PluginCategory, got {matched:?}"
            );
        }

        assert_eq!(PluginCategory::from_slot("mcp"), PluginCategory::Core);
        assert_eq!(PluginCategory::from_slot("skills"), PluginCategory::Core);
        assert_eq!(PluginCategory::from_slot("router"), PluginCategory::Core);
        assert_eq!(PluginCategory::from_slot("protocol"), PluginCategory::Core);
        assert_eq!(
            PluginCategory::from_slot("provider"),
            PluginCategory::Provider
        );
        assert_eq!(PluginCategory::from_slot("agent"), PluginCategory::Agent);
        assert_eq!(PluginCategory::from_slot("tools"), PluginCategory::Tools);
        assert_eq!(
            PluginCategory::from_slot("middleware"),
            PluginCategory::Middleware
        );
        assert_eq!(
            PluginCategory::from_slot("observer"),
            PluginCategory::Observer
        );
    }

    #[core::prelude::v1::test]
    fn quarantined_status_accepts_both_legacy_and_plain_chinese_labels() {
        let plain_q = sample_row("p1", &["provider"], "异常停用");
        let legacy_q = sample_row("p2", &["provider"], "已隔离");
        let rejected = sample_row("p3", &["provider"], "已拒绝");

        assert_eq!(
            friendly_plugin_status(&plain_q),
            (Status::Error, "异常停用")
        );
        assert_eq!(
            friendly_plugin_status(&legacy_q),
            (Status::Error, "异常停用")
        );
        assert_eq!(
            friendly_plugin_status(&rejected),
            (Status::Error, "异常停用")
        );
    }

    #[core::prelude::v1::test]
    fn installed_search_matches_id_name_description_slot_label_and_source() {
        let row = sample_row("middleware-redact", &["middleware"], "已激活");
        let desc = "发送请求前自动替换密钥、邮箱与手机号占位符";
        assert!(installed_matches_search(&row, desc, "redact"));
        assert!(installed_matches_search(&row, desc, "手机号"));
        assert!(installed_matches_search(&row, desc, "请求处理"));
        assert!(installed_matches_search(&row, desc, "official"));
        assert!(!installed_matches_search(&row, desc, "grafana"));
    }

    #[core::prelude::v1::test]
    fn scroll_ids_isolate_all_two_by_seven_axis_combinations() {
        let mut ids = BTreeSet::new();
        for &sec in PluginSection::ALL {
            for &cat in PluginCategory::ALL {
                ids.insert(plugin_scroll_id(sec, cat).to_string());
            }
        }
        assert_eq!(
            ids.len(),
            PluginSection::ALL.len() * PluginCategory::ALL.len()
        );
        assert_ne!(
            plugin_inspector_scroll_id("provider-glm"),
            plugin_inspector_scroll_id("provider-zenmux")
        );

        let mut list = plugin_list_section(&crate::tokens::LIGHT);
        assert_eq!(list.style().flex_shrink, Some(0.0));
    }
}
