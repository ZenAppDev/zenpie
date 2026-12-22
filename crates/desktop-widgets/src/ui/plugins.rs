use super::components::{c, label, pointer_on_hover, state_layer_hover, weight};
use super::svg_icon::{plugin_icon_tint, render_plugin_icon};
use crate::pages::Status;
use crate::plugins::{
    EXCLUSIVE_SLOTS, InstalledPluginRow, LocalPluginsSnapshot, RemoteCatalogSnapshot,
    resolve_installed_description,
};
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, type_scale};
use crate::ui::components::ContainerDynExt;
use cpui::Ui;
use cpui_icons::IconName;

pub fn plugin_scroll_id(section: PluginSection, category: PluginCategory) -> String {
    format!("live-plugins-scroll-{}-{}", section.key(), category.key())
}

pub fn plugin_inspector_scroll_id(plugin_id: &str) -> String {
    format!("plugin-inspector-scroll-{plugin_id}")
}

pub fn exclusive_slot_of(slots: &[String]) -> Option<&str> {
    slots
        .iter()
        .find(|s| EXCLUSIVE_SLOTS.contains(&s.as_str()) || s.as_str() == "catalog")
        .map(String::as_str)
}

pub fn slot_icon_for(slots: &[String]) -> IconName {
    for slot in slots {
        match slot.trim() {
            "mcp" => return IconName::Globe,
            "skills" => return IconName::Bookmark,
            "router" => return IconName::GitBranch,
            "protocol" => return IconName::Replace,
            "catalog" => return IconName::Layers,
            "provider" => return IconName::Cpu,
            "agent" => return IconName::Terminal,
            "tools" | "tool" => return IconName::Wrench,
            "middleware" => return IconName::Settings,
            "observer" => return IconName::Diagram,
            _ => {}
        }
    }
    IconName::Modules
}

pub fn plugin_icon_tile(
    ui: &mut Ui<'_>,
    p: &Palette,
    plugin_id: &str,
    icon_svg: Option<&str>,
    slots: &[String],
    active: bool,
) {
    let icon = slot_icon_for(slots);
    let fg = if active {
        plugin_icon_tint(plugin_id, p, icon_svg)
    } else {
        p.text_secondary
    };
    ui.row()
        .size(36.0, 36.0)
        .rounded(9.0)
        .bg(c(p.surface_container_high))
        .border(1.0, c(p.hairline))
        .center()
        .show(|ui| {
            render_plugin_icon(ui, icon_svg, icon, 18.0, fg);
        });
}

pub fn is_plugin_quarantined_or_rejected(state_label: &str) -> bool {
    state_label.contains("拒绝") || state_label.contains("异常停用") || state_label.contains("隔离")
}

pub fn friendly_plugin_status(row: &InstalledPluginRow) -> (Status, &'static str) {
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

pub fn installed_matches_search(row: &InstalledPluginRow, description: &str, query: &str) -> bool {
    let q = query.trim().to_lowercase();
    if q.is_empty() {
        return true;
    }
    let slot_lbl = PluginCategory::plugin_slot_label(&row.id, &row.slots).to_lowercase();
    row.id.to_lowercase().contains(&q)
        || row.name.to_lowercase().contains(&q)
        || description.to_lowercase().contains(&q)
        || slot_lbl.contains(&q)
        || row.source.to_lowercase().contains(&q)
}

pub fn installed_category_count(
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
            category.matches_plugin(&row.id, &row.slots)
                && installed_matches_search(row, desc, query)
        })
        .count()
}

pub fn pill_tab_bar<S: AsRef<str>>(
    ui: &mut Ui<'_>,
    p: &Palette,
    options: &[S],
    selected: usize,
) -> Option<usize> {
    let mut picked = None;
    let hover_bg = state_layer_hover(p, false);
    ui.flow().w_fill().gap(6.0).show(|ui| {
        for (idx, opt) in options.iter().enumerate() {
            let active = idx == selected;
            let (_, resp) = ui
                .row()
                .h(32.0)
                .px(12.0)
                .rounded_full()
                .bg(c(if active {
                    p.primary_container
                } else {
                    p.surface_container
                }))
                .border(
                    1.0,
                    c(if active {
                        p.primary_container
                    } else {
                        p.hairline
                    }),
                )
                .when(!active, |r| r.hover(|s| s.bg(hover_bg)))
                .items_center()
                .show_with_response(|ui| {
                    label(
                        ui,
                        type_scale::SUB,
                        if active {
                            p.on_primary_container
                        } else {
                            p.text_secondary
                        },
                        opt.as_ref(),
                    )
                    .font_weight(weight(if active { 600 } else { 500 }));
                });
            pointer_on_hover(ui, &resp);
            if resp.clicked() && idx != selected {
                picked = Some(idx);
            }
        }
    });
    picked
}

pub enum Row1Action {
    ToggleAutoUpdate(bool),
    ToggleSourceMenu,
    ToggleHideInstalled(bool),
    OpenSourcesDrawer,
    SyncMarketplace,
}

pub mod decl_action_form;
pub mod decl_form;
pub mod decl_merge;
pub mod marketplace_model;
