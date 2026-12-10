//! 「已安装的插件」视图：
//! - 顶部常规插件可更新提示横幅；
//! - `核心组件` 分类下的 4 卡片核心组件状态栏（`MCP 服务` / `技能库` / `路由引擎` / `接口格式兼容`）；
//! - `实用工具` 分类独立空状态说明（明确与 MCP 服务无关）；
//! - 富信息已安装行（图标磁贴、名称、版本、色觉无障碍状态胶囊、`核心组件` 标签、真实功能简介、`设置与详情` 与启用开关）。

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Icon, IconName};
use gpui_kit::*;
use zenpie_api::PluginUpdateStatus;

use super::{
    exclusive_slot_of, friendly_plugin_status, installed_matches_search,
    is_plugin_quarantined_or_rejected, plugin_icon_tile, plugin_list_section, with_plugins_ui_mut,
};
use crate::pages::Status;
use crate::plugins::{
    InstalledPluginRow, LocalPluginsSnapshot, PluginHost, resolve_installed_description,
};
use crate::session::Command;
use crate::shell::{PageId, PluginCategory, PluginSection, SettingsSection};
use crate::tokens::{size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, empty_state_card, info_pill, mono_chip, section_heading, status_pill, subtle_pill, text,
    weight,
};
use crate::ui::motion::{mount_gated_skeleton_cards, state_layer_hover};
use crate::ui::state::LiveMatrix;

pub(super) const TOOLS_EMPTY_DESCRIPTION: &str =
    "实用工具用于清理、迁移与维护扩展，与 MCP 服务无关。暂无已安装项，可在插件市场浏览。";

impl ShellView {
    #[inline(never)]
    pub(super) fn render_installed_update_banner(
        &self,
        live: &LiveMatrix,
        cx: &mut Context<Self>,
    ) -> Option<Div> {
        let local = live.local_plugins.as_ref().filter(|l| l.update_count > 0)?;
        let p = self.palette();
        Some(
            div()
                .debug_selector(|| "plugins-installed-update-banner".to_string())
                .flex_shrink_0()
                .px(px(14.))
                .py(px(10.))
                .rounded(px(size::CARD_RADIUS))
                .bg(c(p.info_soft))
                .border_1()
                .border_color(c(p.info).opacity(0.28))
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
                        .child(Icon::new(IconName::Info).size(px(15.)).text_color(c(p.info)))
                        .child(
                            div().flex_1().min_w_0().child(text(
                                type_scale::SUB,
                                p.text_primary,
                                format!(
                                    "发现 {} 个插件可更新：无需新增权限的更新可一键完成；涉及新增权限或本地原生插件时会弹出确认框。",
                                    local.update_count
                                ),
                            )),
                        ),
                )
                .child(
                    Button::new("plugins-apply-safe-updates")
                        .label("一键更新常规插件")
                        .icon(IconName::RefreshCw)
                        .primary()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::ApplySafePluginUpdates);
                                live.message =
                                    Some("正在检查并更新无需新权限的插件…".into());
                            }
                            cx.notify();
                        })),
                ),
        )
    }

    #[inline(never)]
    pub(super) fn render_installed_section(
        &self,
        live: &LiveMatrix,
        category: PluginCategory,
        query: &str,
        inspected_id: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();

        let Some(local) = &live.local_plugins else {
            let mut wrap = div().flex_shrink_0().flex().flex_col().gap(px(14.));
            if let Some(sk) = mount_gated_skeleton_cards(p, 4, 340.0, true, true) {
                wrap = wrap.child(sk);
            }
            return wrap
                .child(empty_state_card(
                    p,
                    IconName::GalleryVerticalEnd,
                    "正在读取已安装的插件…",
                    "正在从本地服务与本机环境收集已安装插件列表。",
                    None,
                ))
                .into_any_element();
        };

        let mut col = div()
            .debug_selector(|| "plugins-installed-section".to_string())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(16.));

        if category == PluginCategory::Core {
            col = col.child(self.render_core_status_strip(live, local, cx));
        }

        let rows: Vec<&InstalledPluginRow> = local
            .installed
            .iter()
            .filter(|r| {
                let desc =
                    resolve_installed_description(&r.id, Some(local), live.remote_catalog.as_ref());
                category.matches_slots(&r.slots) && installed_matches_search(r, desc, query)
            })
            .collect();

        if rows.is_empty() {
            col = col.child(self.render_installed_empty_state(local, category, query, cx));
        } else {
            let mut list = plugin_list_section(p)
                .border_1()
                .border_color(c(p.hairline));
            for (idx, row) in rows.iter().enumerate() {
                let selected = inspected_id == Some(row.id.as_str());
                list = list.child(self.render_installed_row(idx, live, local, row, selected, cx));
            }
            let heading = if category == PluginCategory::All && query.trim().is_empty() {
                format!("全部已安装插件（{}）", rows.len())
            } else {
                format!("{}（{}）", category.label(), rows.len())
            };
            col = col.child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(section_heading(
                        p,
                        IconName::GalleryVerticalEnd,
                        heading,
                        None,
                    ))
                    .child(list),
            );
        }

        col.into_any_element()
    }

    #[inline(never)]
    fn render_installed_empty_state(
        &self,
        local: &LocalPluginsSnapshot,
        category: PluginCategory,
        query: &str,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        if !query.trim().is_empty() {
            return empty_state_card(
                p,
                IconName::Search,
                "未找到匹配的已安装插件",
                format!(
                    "当前没有匹配「{}」的已安装插件，可清空搜索词或前往插件市场查找。",
                    query.trim()
                ),
                Some(
                    Button::new("plugins-installed-clear-query")
                        .label("清空搜索")
                        .outline()
                        .compact()
                        .on_click(cx.listener(|_, _, _, cx| {
                            let ent = cx.entity();
                            with_plugins_ui_mut(&ent, cx, |st| {
                                st.installed_query.clear();
                                st.installed_search_view = None;
                            });
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            );
        }

        if category == PluginCategory::Tools {
            return empty_state_card(
                p,
                IconName::Settings2,
                "暂无已安装的实用工具",
                TOOLS_EMPTY_DESCRIPTION,
                Some(
                    Button::new("plugins-empty-browse-tools")
                        .label("去插件市场浏览「实用工具」")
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
                            this.open_plugins(
                                PluginSection::Marketplace,
                                PluginCategory::Tools,
                                cx,
                            );
                        }))
                        .into_any_element(),
                ),
            );
        }

        let (title, desc, cta_label, target_cat) = if local.installed.is_empty() {
            (
                "尚未安装任何插件",
                "前往插件市场按需一键安装核心组件、模型供应商或 AI 工具插件。".to_string(),
                "去插件市场浏览".to_string(),
                category,
            )
        } else {
            (
                "该分类下暂无已安装插件",
                format!(
                    "当前尚未安装「{}」分类插件，可在插件市场按分类挑选并一键安装。",
                    category.label()
                ),
                format!("去插件市场浏览「{}」", category.label()),
                category,
            )
        };

        empty_state_card(
            p,
            IconName::GalleryVerticalEnd,
            title,
            desc,
            Some(
                Button::new("plugins-empty-jump-marketplace")
                    .label(cta_label)
                    .primary()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.clear_plugin_inspector();
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SyncPlugins {
                                force: false,
                                mark_seen: true,
                            });
                        }
                        this.open_plugins(PluginSection::Marketplace, target_cat, cx);
                    }))
                    .into_any_element(),
            ),
        )
    }

    #[inline(never)]
    fn render_installed_row(
        &self,
        idx: usize,
        live: &LiveMatrix,
        local: &LocalPluginsSnapshot,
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
        let is_broken = is_plugin_quarantined_or_rejected(&row.state_label);
        let excl_slot = exclusive_slot_of(&row.slots).map(str::to_string);
        let is_core = excl_slot.is_some();
        let diagnostic = local.diagnostic(&row.id).cloned();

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
                        format!("当前版本异常停用，建议更新至 v{latest} 恢复运行"),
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
                            "当前以单仓库或本地方式安装，可一键切换到官方插件来源接收更新".into(),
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
                            format!("该插件已由「{rep_name}」替代，可一键安装新插件"),
                        )),
                    )
                } else {
                    (
                        Some((Status::Warn, "来源不可用".into())),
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
        let slot_label = PluginCategory::slot_label(&row.slots);
        let version_chip_text = match &avail_ver {
            Some(latest) => format!("v{} → v{latest}", row.version),
            None => format!("v{}", row.version),
        };
        let resolved_desc =
            resolve_installed_description(&row.id, Some(local), live.remote_catalog.as_ref());
        let description_line = if resolved_desc.is_empty() {
            format!("{slot_label} · 来源：{}", row.source)
        } else {
            resolved_desc.to_string()
        };

        let hover_bg = state_layer_hover(p, selected);
        let ui_cached = live.plugin_ui_cache.contains_key(&row.id);
        let ui_loading = live.plugin_ui_loading.contains(&row.id);

        let mut badges_row = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(7.))
            .child(
                text(
                    type_scale::BODY,
                    if selected {
                        p.on_primary_container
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
            .child(mono_chip(p, version_chip_text, cx))
            .child(status_pill(p, st, status_text));
        if is_core {
            badges_row = badges_row.child(info_pill(p, "核心组件"));
        }
        badges_row = badges_row.child(subtle_pill(p, slot_label));
        if row.pinned {
            badges_row = badges_row.child(subtle_pill(p, "已锁定"));
        }
        if let Some((bst, btext)) = update_badge {
            badges_row = badges_row.child(status_pill(p, bst, btext));
        }

        let mut meta_col = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(badges_row)
            .child(
                text(
                    type_scale::SUB,
                    if selected {
                        p.on_primary_container
                    } else {
                        p.text_secondary
                    },
                    description_line,
                )
                .line_clamp(2)
                .text_ellipsis(),
            );

        if is_pending {
            meta_col = meta_col.child(
                text(
                    type_scale::SUB,
                    p.warn,
                    format!("待确认权限：{}", row.pending_reasons.join("；")),
                )
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
            );
        } else if let Some((hst, htext)) = update_hint {
            meta_col = meta_col.child(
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
            );
        }

        let left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_start()
            .gap(px(12.))
            .child(plugin_icon_tile(p, &row.slots, row.active))
            .child(meta_col);

        let mut actions = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(8.));

        if is_pending && let Some(sha) = confirm_sha {
            actions = actions.child(
                Button::new(SharedString::from(format!("confirm-{}", row.id)))
                    .label("确认权限")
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
                            live.message = Some(format!("正在准备更新 {id_upd}…"));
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
                            live.message = Some(format!("正在将 {id_sw} 切换至已订阅插件来源…"));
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
                    .label("设置与详情")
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

        let rid = row.id.clone();
        let mut row_div = div()
            .id(SharedString::from(format!("plugin-row-{idx}-{}", row.id)))
            .debug_selector(move || format!("installed-plugin-row-{rid}"))
            .flex_shrink_0()
            .px(px(16.))
            .py(px(13.))
            .hover(move |d| d.bg(hover_bg))
            .flex()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .child(left)
            .child(actions);
        if idx > 0 {
            row_div = row_div.border_t_1().border_color(c(p.hairline));
        }
        if selected {
            row_div =
                row_div.bg(c(p.primary_container).opacity(if p.is_dark() { 0.55 } else { 0.62 }));
        }
        row_div.into_any_element()
    }
}
