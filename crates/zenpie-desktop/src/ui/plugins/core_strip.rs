//! 「核心组件」分类顶部的 4 卡片核心组件状态栏（`MCP 服务` / `技能库` / `路由引擎` / `接口格式兼容`）。

use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::*;

use super::plugin_icon_tile;
use crate::pages::Status;
use crate::plugins::{ExclusiveSlotRow, InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
use crate::session::Command;
use crate::shell::{PluginCategory, PluginSection};
use crate::tokens::{Palette, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{c, section_heading, status_pill, text, tonal_section};
use crate::ui::state::LiveMatrix;

const CORE_SLOT_CARDS: [(&str, &str, &str); 4] = [
    ("mcp", "MCP 服务", "连接远程工具与内置网页搜索"),
    ("skills", "技能库", "管理与同步可复用的 SKILL.md 指令"),
    ("router", "路由引擎", "多供应商备用路线与智能选路"),
    ("protocol", "接口格式兼容", "4 种主流对话接口格式自动互转"),
];

struct CoreCardSpec<'a> {
    slot_key: &'static str,
    slot_title: &'static str,
    slot_hint: &'static str,
    slot_row: &'a ExclusiveSlotRow,
    active_plugin: Option<&'a InstalledPluginRow>,
    first_candidate: Option<&'a InstalledPluginRow>,
}

fn synthesize_exclusive_slot(local: &LocalPluginsSnapshot, slot: &str) -> ExclusiveSlotRow {
    if let Some(found) = local.exclusive_slots.iter().find(|s| s.slot == slot) {
        return found.clone();
    }
    let host = if slot == "skills" {
        PluginHost::Local
    } else {
        PluginHost::Gateway
    };
    let candidates: Vec<String> = local
        .installed
        .iter()
        .filter(|p| p.slots.iter().any(|s| s == slot))
        .map(|p| p.id.clone())
        .collect();
    let active_id = local
        .installed
        .iter()
        .find(|p| p.active && p.slots.iter().any(|s| s == slot))
        .map(|p| p.id.clone());
    ExclusiveSlotRow {
        slot: slot.to_string(),
        host,
        active_id,
        candidates,
    }
}

impl ShellView {
    #[inline(never)]
    pub(super) fn render_core_status_strip(
        &self,
        live: &LiveMatrix,
        local: &LocalPluginsSnapshot,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let mut cards = div()
            .debug_selector(|| "plugins-core-status-strip".to_string())
            .w_full()
            .flex()
            .flex_wrap()
            .gap(px(12.));

        for (slot_key, slot_title, slot_hint) in CORE_SLOT_CARDS {
            let slot_row = synthesize_exclusive_slot(local, slot_key);
            let active_plugin = slot_row
                .active_id
                .as_deref()
                .and_then(|id| local.installed.iter().find(|r| r.id == id));
            let first_candidate = slot_row
                .candidates
                .first()
                .and_then(|id| local.installed.iter().find(|r| &r.id == id));

            cards = cards.child(self.render_single_core_card(
                p,
                live,
                CoreCardSpec {
                    slot_key,
                    slot_title,
                    slot_hint,
                    slot_row: &slot_row,
                    active_plugin,
                    first_candidate,
                },
                cx,
            ));
        }

        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(section_heading(
                p,
                IconName::Cpu,
                "核心组件状态栏（同类型同时启用一个）",
                None,
            ))
            .child(cards)
    }

    fn render_single_core_card(
        &self,
        p: &Palette,
        live: &LiveMatrix,
        spec: CoreCardSpec<'_>,
        cx: &mut Context<Self>,
    ) -> Div {
        let slot_key = spec.slot_key;
        let slot_vec = vec![slot_key.to_string()];
        let (badge, engine_line, cta): (Div, String, AnyElement) =
            if let Some(active) = spec.active_plugin {
                let name = if active.name.trim().is_empty() {
                    active.id.clone()
                } else {
                    active.name.clone()
                };
                let pid = active.id.clone();
                let ui_cached = live.plugin_ui_cache.contains_key(&pid);
                let ui_loading = live.plugin_ui_loading.contains(&pid);
                (
                    status_pill(p, Status::Ok, "运行中"),
                    format!("{name} · v{}", active.version),
                    Button::new(SharedString::from(format!("core-slot-inspect-{slot_key}")))
                        .label("设置与详情")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.open_plugin_inspector(pid.clone());
                            if !ui_cached
                                && !ui_loading
                                && let Some(live) = &mut this.live
                            {
                                let _ = live.tx.send(Command::LoadPluginUi(pid.clone()));
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            } else if let Some(cand) = spec.first_candidate {
                let name = if cand.name.trim().is_empty() {
                    cand.id.clone()
                } else {
                    cand.name.clone()
                };
                let pid = cand.id.clone();
                let host = spec.slot_row.host;
                let s_name = slot_key.to_string();
                (
                    status_pill(p, Status::Idle, "已安装 · 未启用"),
                    format!("{name} · v{}", cand.version),
                    Button::new(SharedString::from(format!("core-slot-enable-{slot_key}")))
                        .label("立即启用")
                        .primary()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SwitchExclusive {
                                    id: pid.clone(),
                                    slot: s_name.clone(),
                                    host,
                                });
                            }
                            cx.notify();
                        }))
                        .into_any_element(),
                )
            } else {
                (
                    status_pill(p, Status::Warn, "未安装"),
                    spec.slot_hint.to_string(),
                    Button::new(SharedString::from(format!("core-slot-market-{slot_key}")))
                        .label("去市场安装")
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clear_plugin_inspector();
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::SyncPlugins {
                                    force: false,
                                    mark_seen: true,
                                });
                            }
                            this.open_plugins(PluginSection::Marketplace, PluginCategory::Core, cx);
                        }))
                        .into_any_element(),
                )
            };

        tonal_section(p)
            .debug_selector(move || format!("core-slot-card-{slot_key}"))
            .flex_1()
            .min_w(px(220.))
            .p(px(14.))
            .gap(px(10.))
            .border_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(plugin_icon_tile(p, &slot_vec, spec.active_plugin.is_some()))
                            .child(text(type_scale::GROUP, p.text_primary, spec.slot_title)),
                    )
                    .child(badge),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(
                        div().flex_1().min_w_0().child(
                            text(type_scale::SUB, p.text_secondary, engine_line)
                                .whitespace_nowrap()
                                .overflow_hidden()
                                .text_ellipsis(),
                        ),
                    )
                    .child(div().flex_none().child(cta)),
            )
    }
}
