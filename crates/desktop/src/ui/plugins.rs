//! 实时「插件中心」页（02-layout.md §4.3、05 规范 §6.3、11 规范 §4.1）：
//! - 双宿主（网关 `zenpied` + 本机 `zenpie-agent`）统一生命周期：安装、启停、独占槽位切换、
//!   版本锁定（Pin）、热重载、待确认信任、回退与带二次确认弹窗的彻底卸载；
//! - 订阅源与单插件 GitHub 仓库直接安装原生抽屉；
//! - 单插件「权限与设置」原生抽屉（声明能力只读展示、运行期 `granted-hosts` 与模块 JSON 设置）。

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::base::{Disableable, StyledExt};
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName};
use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;
use tokio::sync::oneshot;
use zenpie_api::{PluginUpdateStatus, SourceInfo};

use super::components::{
    c, empty_state_card, hairline_h, mono, mono_chip, page_header_bar, scroll_column, status_pill,
    subtle_pill, surface_card, text,
};
use super::state::{LiveMatrix, format_synced_ago};
use super::*;
use crate::plugins::{
    ApprovalDialogModel, EXCLUSIVE_SLOTS, InstalledPluginRow, PluginDrawerRequest,
    PluginDrawerResponse, PluginHost, RemoveConfirmModel,
};
use crate::session::Command;

fn plugin_state_status(state_label: &str, active: bool) -> Status {
    if active {
        Status::Ok
    } else if state_label.contains("待确认") {
        Status::Warn
    } else if state_label.contains("隔离")
        || state_label.contains("失败")
        || state_label.contains("拒绝")
    {
        Status::Error
    } else {
        Status::Idle
    }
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
        rows.push(("隔离存储", "已启用（插件独立 data/ 目录）".into()));
    }
    let agent_paths = list("agent_paths");
    if !agent_paths.is_empty() {
        rows.push(("本地只读路径", agent_paths.join(", ")));
    }
    let probe_bins = list("probe_binaries");
    if !probe_bins.is_empty() {
        rows.push(("探测二进制", probe_bins.join(", ")));
    }
    rows
}

impl ShellView {
    /// 实时「插件中心」（本地优先 + SWR）。
    pub(super) fn live_plugins(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let installed_count = live.local_plugins.as_ref().map_or(0, |s| s.installed.len());
        let catalog_count = live.remote_catalog.as_ref().map_or(0, |s| s.catalog.len());
        let tx_sources = live.tx.clone();

        let tabs = self.segmented(
            "plugin-center-tabs",
            &[
                "独占能力槽位".to_string(),
                if installed_count > 0 {
                    format!("全部已安装 ({installed_count})")
                } else {
                    "全部已安装".to_string()
                },
                if catalog_count > 0 {
                    format!("官方与社区仓库 ({catalog_count})")
                } else {
                    "官方与社区仓库".to_string()
                },
            ],
            live.plugin_tab,
            |this, i, _, _| {
                if let Some(live) = &mut this.live {
                    live.plugin_tab = i;
                    if i == 2 {
                        let _ = live.tx.send(Command::SyncPlugins {
                            force: false,
                            mark_seen: true,
                        });
                    }
                }
                this.persist_prefs();
            },
            cx,
        );

        let sync_status = if live.catalog_syncing {
            "正在同步目录…".to_string()
        } else if let Some(remote) = &live.remote_catalog {
            let offline = remote.sources.iter().any(|s| s.outcome == "offline");
            if offline {
                format!("离线缓存 · {}", format_synced_ago(remote.last_synced_at))
            } else {
                format_synced_ago(remote.last_synced_at)
            }
        } else {
            "本地优先".to_string()
        };

        let header = page_header_bar(
            p,
            "插件中心",
            Some("管理独占能力槽位、已安装双宿主插件、订阅源与权限设置".into()),
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(text(type_scale::SUB, p.text_secondary, sync_status))
                    .child(
                        Button::new("open-plugin-sources")
                            .label("订阅源 / 仓库安装")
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
                                "检查远端更新"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    let _ = live.tx.send(Command::SyncPlugins {
                                        force: true,
                                        mark_seen: live.plugin_tab == 2,
                                    });
                                }
                                cx.notify();
                            })),
                    )
                    .into_any_element(),
            ),
        );

        let mut col = self.padded().gap(px(14.)).child(header).child(tabs);

        if let Some(local) = &live.local_plugins
            && local.update_count > 0
        {
            col = col.child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.accent).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .border_1()
                    .border_color(c(p.accent).opacity(0.28))
                    .flex()
                    .justify_between()
                    .items_center()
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
                                    .text_color(c(p.accent_text())),
                            )
                            .child(text(
                                type_scale::SUB,
                                p.text_primary,
                                format!(
                                    "检测到 {} 个已装插件有新版本，点击对应项审阅权限后更新",
                                    local.update_count
                                ),
                            )),
                    ),
            );
        }

        let mut list = scroll_column("live-plugins-scroll").gap(px(10.));

        match live.plugin_tab {
            0 => {
                if let Some(local) = &live.local_plugins {
                    for slot in &local.exclusive_slots {
                        let active_status = if slot.active_id.is_some() {
                            Status::Ok
                        } else {
                            Status::Idle
                        };
                        let active_label =
                            slot.active_id.as_deref().unwrap_or("未激活").to_string();
                        let host = slot.host;
                        let mut candidate_bar = div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap(px(8.))
                            .pt(px(4.));

                        if slot.candidates.is_empty() {
                            candidate_bar = candidate_bar.child(text(
                                type_scale::SUB,
                                p.text_secondary,
                                "尚未安装候选插件，可切换到「官方与社区仓库」安装。",
                            ));
                        } else {
                            for cand in &slot.candidates {
                                let is_active = slot.active_id.as_deref() == Some(cand.as_str());
                                let cand_id = cand.clone();
                                let slot_name = slot.slot.clone();
                                if is_active {
                                    let disable_id = cand.clone();
                                    candidate_bar = candidate_bar
                                        .child(status_pill(p, Status::Ok, format!("当前：{cand}")))
                                        .child(
                                            Button::new(SharedString::from(format!(
                                                "slot-disable-{}-{cand}",
                                                slot.slot
                                            )))
                                            .label("停用")
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(live) = &mut this.live {
                                                    let _ =
                                                        live.tx.send(Command::SetPluginEnabled {
                                                            id: disable_id.clone(),
                                                            host,
                                                            enabled: false,
                                                        });
                                                }
                                                cx.notify();
                                            })),
                                        );
                                } else {
                                    candidate_bar =
                                        candidate_bar.child(
                                            Button::new(SharedString::from(format!(
                                                "slot-switch-{}-{cand}",
                                                slot.slot
                                            )))
                                            .label(format!("切换至 {cand}"))
                                            .outline()
                                            .compact()
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                if let Some(live) = &mut this.live {
                                                    let _ =
                                                        live.tx.send(Command::SwitchExclusive {
                                                            id: cand_id.clone(),
                                                            slot: slot_name.clone(),
                                                            host,
                                                        });
                                                }
                                                cx.notify();
                                            })),
                                        );
                                }
                            }
                        }

                        list = list.child(
                            surface_card(p)
                                .px(px(18.))
                                .py(px(14.))
                                .gap(px(8.))
                                .child(
                                    div()
                                        .flex()
                                        .justify_between()
                                        .items_center()
                                        .gap(px(16.))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .child(text(
                                                    type_scale::GROUP,
                                                    p.text_primary,
                                                    slot.slot.clone(),
                                                ))
                                                .child(subtle_pill(p, slot.host.label())),
                                        )
                                        .child(
                                            div()
                                                .flex_none()
                                                .min_w(px(120.))
                                                .flex()
                                                .justify_end()
                                                .items_center()
                                                .child(status_pill(p, active_status, active_label)),
                                        ),
                                )
                                .child(candidate_bar),
                        );
                    }
                } else {
                    list = list.child(empty_state_card(
                        p,
                        IconName::GalleryVerticalEnd,
                        "正在读取本机独占槽位…",
                        "本地读取完成后将立即显示 router / protocol / mcp / skills 激活状态。",
                        None,
                    ));
                }
            }
            1 => {
                if let Some(local) = &live.local_plugins {
                    if local.installed.is_empty() {
                        list = list.child(empty_state_card(
                            p,
                            IconName::GalleryVerticalEnd,
                            "当前尚未安装任何插件",
                            "切换到「官方与社区仓库」挑选并安装所需的路由、供应商、MCP 或 Agent 插件。",
                            Some(
                                Button::new("plugins-empty-browse")
                                    .label("浏览官方与社区仓库")
                                    .primary()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            live.plugin_tab = 2;
                                            let _ = live.tx.send(Command::SyncPlugins {
                                                force: false,
                                                mark_seen: true,
                                            });
                                        }
                                        this.persist_prefs();
                                        cx.notify();
                                    }))
                                    .into_any_element(),
                            ),
                        ));
                    }
                    for row in &local.installed {
                        list = list.child(self.installed_plugin_row(live, row, cx));
                    }
                } else {
                    list = list.child(empty_state_card(
                        p,
                        IconName::GalleryVerticalEnd,
                        "正在读取本机已安装插件…",
                        "正在从本地网关与本机宿主收集插件列表。",
                        None,
                    ));
                }
            }
            _ => {
                if let Some(remote) = &live.remote_catalog
                    && !remote.catalog.is_empty()
                {
                    for item in &remote.catalog {
                        let id = item.entry.id.clone();
                        let src = item.source_id.clone();
                        let host = item.host;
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
                                    slots: item
                                        .entry
                                        .slots
                                        .iter()
                                        .map(|s| s.slot.clone())
                                        .collect(),
                                    active: false,
                                },
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(status_pill(p, Status::Ok, "已安装"))
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "cat-rm-{}",
                                        item.entry.id
                                    )))
                                    .label("卸载")
                                    .danger()
                                    .outline()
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
                                .outline()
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

                        list = list.child(
                            surface_card(p)
                                .px(px(18.))
                                .py(px(14.))
                                .flex_row()
                                .justify_between()
                                .items_center()
                                .gap(px(16.))
                                .hover(|d| d.border_color(c(p.border_strong())))
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w_0()
                                        .flex()
                                        .flex_col()
                                        .gap(px(5.))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(8.))
                                                .child(
                                                    text(
                                                        type_scale::GROUP,
                                                        p.text_primary,
                                                        item.entry.id.clone(),
                                                    )
                                                    .whitespace_nowrap()
                                                    .overflow_hidden()
                                                    .text_ellipsis(),
                                                )
                                                .child(mono_chip(
                                                    p,
                                                    format!("v{}", item.entry.version),
                                                    cx,
                                                ))
                                                .child(subtle_pill(p, item.host.label()))
                                                .when(item.new_in_registry, |d| {
                                                    d.child(subtle_pill(p, "新上架"))
                                                }),
                                        )
                                        .child(
                                            text(
                                                type_scale::SUB,
                                                p.text_secondary,
                                                item.entry.description.clone(),
                                            )
                                            .whitespace_nowrap()
                                            .overflow_hidden()
                                            .text_ellipsis(),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_none()
                                        .min_w(px(148.))
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(px(8.))
                                        .child(right_slot),
                                ),
                        );
                    }
                } else {
                    let (title, hint) = if live.catalog_syncing {
                        (
                            "正在后台同步官方与社区仓库目录",
                            "本机已安装插件可立即正常使用，索引就绪后将自动展示。",
                        )
                    } else {
                        (
                            "本地尚无仓库索引缓存",
                            "点击右上角「检查远端更新」拉取官方与社区插件目录，或点击「订阅源 / 仓库安装」直接添加。",
                        )
                    };
                    list = list.child(empty_state_card(p, IconName::Globe, title, hint, None));
                }
            }
        }
        col = col.child(list);

        // 原生权限 Diff 审批确认框（系统级模态，插件不可伪造，05 规范 §6.3）
        let approval_modal = live
            .approval
            .as_ref()
            .map(|dialog| self.approval_modal(dialog, cx));
        // 卸载二次确认弹窗
        let remove_modal = live
            .pending_remove
            .as_ref()
            .map(|rm| self.remove_confirm_modal(rm, cx));

        div()
            .relative()
            .size_full()
            .child(col)
            .when_some(approval_modal, |wrap, m| wrap.child(m))
            .when_some(remove_modal, |wrap, m| wrap.child(m))
            .into_any_element()
    }

    fn installed_plugin_row(
        &self,
        live: &LiveMatrix,
        row: &InstalledPluginRow,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let host = row.host;
        let id_upd = row.id.clone();
        let id_rb = row.id.clone();
        let id_sw = row.id.clone();
        let id_en = row.id.clone();
        let id_pin = row.id.clone();
        let id_reload = row.id.clone();
        let id_confirm = row.id.clone();
        let confirm_sha = row.sha256.clone();
        let is_pending = !row.pending_reasons.is_empty();
        let is_broken = row.state_label.contains("拒绝") || row.state_label.contains("隔离");
        let excl_slot = exclusive_slot_of(&row.slots).map(str::to_string);
        let can_switch_exclusive = excl_slot.is_some() && !row.active && !is_pending && !is_broken;
        let show_enable_btn = excl_slot.is_none() && !row.enabled && !is_pending && !is_broken;
        let show_disable_btn = row.enabled;
        let pinned = row.pinned;
        let avail_ver = match &row.update {
            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) if !pinned => {
                Some(latest.clone())
            }
            _ => None,
        };
        let st = plugin_state_status(&row.state_label, row.active);
        let mut meta_parts = vec![row.host.label().to_string(), row.kind.clone()];
        if !row.slots.is_empty() {
            meta_parts.push(row.slots.join(", "));
        }

        let remove_model = RemoveConfirmModel {
            id: row.id.clone(),
            name: row.name.clone(),
            version: row.version.clone(),
            host,
            slots: row.slots.clone(),
            active: row.active,
        };
        let detail_row = row.clone();
        let tx_detail = live.tx.clone();

        let mut left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        text(type_scale::GROUP, p.text_primary, row.id.clone())
                            .whitespace_nowrap()
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .child(mono_chip(p, format!("v{}", row.version), cx))
                    .child(status_pill(p, st, row.state_label.clone()))
                    .when(pinned, |d| d.child(subtle_pill(p, "已锁版本"))),
            )
            .child(
                text(type_scale::SUB, p.text_secondary, meta_parts.join(" · "))
                    .whitespace_nowrap()
                    .overflow_hidden()
                    .text_ellipsis(),
            );
        if is_pending {
            left = left.child(
                text(
                    type_scale::SUB,
                    p.warn,
                    format!("待确认：{}", row.pending_reasons.join("；")),
                )
                .whitespace_nowrap()
                .overflow_hidden()
                .text_ellipsis(),
            );
        }

        let mut actions = div()
            .flex_none()
            .flex()
            .items_center()
            .justify_end()
            .gap(px(6.));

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

        if row.can_rollback {
            actions = actions.child(
                Button::new(SharedString::from(format!("rb-{}", row.id)))
                    .label("回退")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::Rollback {
                                id: id_rb.clone(),
                                host,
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
                        }
                        cx.notify();
                    })),
            );
        }

        if can_switch_exclusive && let Some(slot_name) = excl_slot {
            actions = actions.child(
                Button::new(SharedString::from(format!("sw-{}", row.id)))
                    .label("切换激活")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SwitchExclusive {
                                id: id_sw.clone(),
                                slot: slot_name.clone(),
                                host,
                            });
                        }
                        cx.notify();
                    })),
            );
        } else if show_enable_btn {
            actions = actions.child(
                Button::new(SharedString::from(format!("en-{}", row.id)))
                    .label("启用")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SetPluginEnabled {
                                id: id_en.clone(),
                                host,
                                enabled: true,
                            });
                        }
                        cx.notify();
                    })),
            );
        } else if show_disable_btn {
            actions = actions.child(
                Button::new(SharedString::from(format!("dis-{}", row.id)))
                    .label("停用")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SetPluginEnabled {
                                id: id_en.clone(),
                                host,
                                enabled: false,
                            });
                        }
                        cx.notify();
                    })),
            );
        }

        if row.active {
            actions = actions.child(
                Button::new(SharedString::from(format!("reload-{}", row.id)))
                    .label("重载")
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::ReloadPlugin {
                                id: id_reload.clone(),
                                host,
                            });
                        }
                        cx.notify();
                    })),
            );
        }

        actions = actions
            .child(
                Button::new(SharedString::from(format!("pin-{}", row.id)))
                    .label(if pinned { "解锁" } else { "锁定" })
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::SetPluginPinned {
                                id: id_pin.clone(),
                                host,
                                pinned: !pinned,
                            });
                        }
                        cx.notify();
                    })),
            )
            .child(
                Button::new(SharedString::from(format!("cfg-{}", row.id)))
                    .label("权限与设置")
                    .outline()
                    .compact()
                    .on_click(move |_, window, cx| {
                        open_plugin_detail_drawer(
                            window,
                            cx,
                            detail_row.clone(),
                            tx_detail.clone(),
                        );
                    }),
            )
            .child(
                Button::new(SharedString::from(format!("rm-{}", row.id)))
                    .label("卸载")
                    .danger()
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.pending_remove = Some(remove_model.clone());
                        }
                        cx.notify();
                    })),
            );

        surface_card(p)
            .px(px(18.))
            .py(px(14.))
            .flex_row()
            .justify_between()
            .items_center()
            .gap(px(16.))
            .hover(|d| d.border_color(c(p.border_strong())))
            .child(left)
            .child(actions)
    }

    fn remove_confirm_modal(&self, model: &RemoveConfirmModel, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let id = model.id.clone();
        let host = model.host;
        let slots_text = if model.slots.is_empty() {
            "无".to_string()
        } else {
            model.slots.join(", ")
        };

        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(c(p.surface_subtle()))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        format!("{}  v{}", model.id, model.version),
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("所属宿主：{} · 能力槽位：{slots_text}", model.host.label()),
                    )),
            )
            .child(text(
                type_scale::BODY,
                p.text_secondary,
                "卸载将立即停用该插件、吊销本地信任记录，并永久删除插件目录（含插件独立 data/ 目录）与回滚快照。用户受管技能库、Agent 配置备份快照与 KeyPool 凭据将保留。",
            ));

        if model.active {
            let active_warn = if exclusive_slot_of(&model.slots).is_some() {
                "该插件当前正占用独占能力槽位，卸载后对应能力页与网关/本机入口将立即停用。"
            } else if model.host == PluginHost::Local {
                "该本机插件当前处于激活态，卸载后将从「Agent 接入」列表中移除（已生成的外部配置文件保持不变）。"
            } else {
                "该插件当前处于激活运行态，卸载前将自动排空在途请求并从执行管线中移除。"
            };
            body = body.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(6.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .border_1()
                    .border_color(c(p.warn).opacity(0.28))
                    .child(text(type_scale::SUB, p.warn, active_warn)),
            );
        }

        let card = div()
            .occlude()
            .w(px(500.))
            .max_w(px(540.))
            .p(px(22.))
            .rounded(px(12.))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(p.error).opacity(0.45))
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(14.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(
                        div()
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
                    .child(subtle_pill(p, model.host.label())),
            )
            .child(body)
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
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
                                cx.notify();
                            })),
                    ),
            );

        div()
            .occlude()
            .absolute()
            .inset_0()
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
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .bg(c(p.surface_subtle()))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        mono(p.text_secondary, format!("来源：{}", dialog.repository), cx)
                            .overflow_hidden()
                            .text_ellipsis(),
                    )
                    .child(
                        mono(
                            p.text_secondary,
                            format!("归档 SHA-256：{}", dialog.package_sha256),
                            cx,
                        )
                        .overflow_hidden()
                        .text_ellipsis(),
                    )
                    .child(
                        mono(
                            p.text_secondary,
                            format!("联合 SHA-256：{}", dialog.new_combined_sha256),
                            cx,
                        )
                        .overflow_hidden()
                        .text_ellipsis(),
                    ),
            )
            .child(hairline_h(p))
            .child(
                div()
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
                    .px(px(10.))
                    .py(px(6.))
                    .rounded(px(6.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .border_1()
                    .border_color(c(p.warn).opacity(0.28))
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
            .p(px(22.))
            .rounded(px(12.))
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
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.))
                    .child(text(
                        type_scale::H1,
                        p.text_primary,
                        format!("{} · {}", dialog.plugin_id, ver_text),
                    ))
                    .child(subtle_pill(p, dialog.host.label())),
            )
            .child(body)
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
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
                                    live.message = Some("正在应用并热重载…".into());
                                }
                                cx.notify();
                            })),
                    ),
            );

        div()
            .occlude()
            .absolute()
            .inset_0()
            .bg(Hsla::black().opacity(if p.is_dark() { 0.56 } else { 0.35 }))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }
}

// ------------------------------------------------------------------ 订阅源与单插件仓库安装抽屉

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
    let source_id = cx
        .new(|cx| InputState::new(window, cx).placeholder("community-plugins（小写字母/数字/-）"));
    let source_repo = cx
        .new(|cx| InputState::new(window, cx).placeholder("https://github.com/org/zenpie-plugins"));
    let source_index = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("留空则自动推导 raw.githubusercontent.com/.../main/registry.json")
    });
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
            .size(px(540.))
            .overlay_closable(true)
            .title("插件订阅源与 GitHub 仓库安装")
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
                    view.error = Some("本机服务连接已关闭".into());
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
        let mut source_list = div().flex().flex_col().gap(px(8.));
        if self.sources.is_empty() && !self.busy {
            source_list = source_list.child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("暂无已配置的索引订阅源。"),
            );
        }
        for src in &self.sources {
            let rm_id = src.id.clone();
            source_list = source_list.child(
                div()
                    .p(px(12.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(cx.theme().border)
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
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .child(src.index_url.clone()),
                            ),
                    )
                    .child(
                        Button::new(SharedString::from(format!("rm-src-{}", src.id)))
                            .label("移除")
                            .danger()
                            .outline()
                            .compact()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let label = rm_id.clone();
                                this.run_action(
                                    PluginDrawerRequest::RemoveSource { id: rm_id.clone() },
                                    Some(format!("已移除订阅源 {label}")),
                                    false,
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );
        }

        div()
            .flex()
            .flex_col()
            .gap(px(16.))
            .pb(px(16.))
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(cx.theme().danger)
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(err),
                )
            })
            .when_some(self.notice.clone(), |d, msg| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(cx.theme().border)
                        .text_sm()
                        .child(msg),
                )
            })
            // 1. 直接从 GitHub 单插件仓库安装
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("从 GitHub 单插件仓库安装"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("粘贴发布 `.zenpie-plugin` Release 的 GitHub 仓库地址，系统将在 Stage 0 校验 SHA-256 并弹出权限审批框。"),
                    )
                    .child(Input::new(&self.repo_url))
                    .child(
                        div().flex().justify_end().child(
                            Button::new("preview-repo-install")
                                .label(if self.busy {
                                    "正在解析 Release…"
                                } else {
                                    "解析并预览权限"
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
            // 2. 已订阅插件索引源
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("已订阅插件索引源"))
                    .child(source_list),
            )
            .child(div().h(px(1.)).w_full().bg(cx.theme().border))
            // 3. 新增社区 / 团队索引源
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .child(div().font_semibold().child("添加社区或团队插件源"))
                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child("源 ID"))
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
                            .child("自定义 registry.json 地址（可选）"),
                    )
                    .child(Input::new(&self.source_index))
                    .child(
                        div().flex().justify_end().gap(px(8.)).child(
                            Button::new("add-plugin-source")
                                .label("添加订阅源")
                                .primary()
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
                                            Some("请填写源 ID 与 HTTPS 仓库地址".into());
                                        cx.notify();
                                        return;
                                    }
                                    let index_url = (!idx.is_empty()).then_some(idx);
                                    let notice = format!("已添加订阅源 {id}");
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

// ------------------------------------------------------------------ 单插件权限与设置抽屉

struct PluginDetailDrawerView {
    tx: UnboundedSender<Command>,
    row: InstalledPluginRow,
    module_input: Entity<InputState>,
    hosts_input: Entity<TextareaState>,
    settings_input: Entity<TextareaState>,
    busy: bool,
    error: Option<String>,
    notice: Option<String>,
    _task: Option<Task<()>>,
}

fn open_plugin_detail_drawer(
    window: &mut Window,
    cx: &mut App,
    row: InstalledPluginRow,
    tx: UnboundedSender<Command>,
) {
    let title = format!("权限与设置 · {}", row.id);
    let module_input = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value("default")
            .placeholder("default")
    });
    let hosts_input = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(4)
            .placeholder("每行一个域名，例如：\napi.example.com\nllm.internal.corp")
    });
    let settings_input = cx.new(|cx| TextareaState::new(window, cx).rows(10).placeholder("{\n}"));
    let view = cx.new(|cx: &mut Context<PluginDetailDrawerView>| {
        let mut this = PluginDetailDrawerView {
            tx,
            row,
            module_input,
            hosts_input,
            settings_input,
            busy: false,
            error: None,
            notice: None,
            _task: None,
        };
        this.load_module("default".into(), window, cx);
        this
    });
    window.open_sheet(cx, move |sheet, _, _| {
        sheet
            .size(px(560.))
            .overlay_closable(true)
            .title(title.clone())
            .child(view.clone())
    });
}

impl PluginDetailDrawerView {
    fn load_module(&mut self, module: String, window: &Window, cx: &mut Context<Self>) {
        let req = PluginDrawerRequest::LoadDetail {
            id: self.row.id.clone(),
            host: self.row.host,
            module,
        };
        self.run_action(req, None, window, cx);
    }

    fn run_action(
        &mut self,
        request: PluginDrawerRequest,
        success_notice: Option<String>,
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
                    view.error = Some("本机服务连接已关闭".into());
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
                    Ok(PluginDrawerResponse::Detail(detail)) => {
                        let hosts_text = detail.granted_hosts.join("\n");
                        let settings_text = serde_json::to_string_pretty(&detail.settings)
                            .unwrap_or_else(|_| "{}".into());
                        view.hosts_input
                            .update(cx, |s, cx| s.set_value(hosts_text, window, cx));
                        view.settings_input
                            .update(cx, |s, cx| s.set_value(settings_text, window, cx));
                        view.notice = success_notice;
                    }
                    Ok(_) => {}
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

impl Render for PluginDetailDrawerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let cap_rows = format_capability_summary(&self.row.capabilities);
        let mut caps_box = div()
            .p(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(cx.theme().border)
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().text_sm().font_semibold().child(format!(
                "{} · v{} · {}",
                self.row.id,
                self.row.version,
                self.row.host.label()
            )))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .overflow_hidden()
                    .text_ellipsis()
                    .child(format!("来源：{}", self.row.source)),
            );

        if cap_rows.is_empty() {
            caps_box = caps_box.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("清单未申请额外网络、总线或存储权限。"),
            );
        } else {
            for (k, v) in cap_rows {
                caps_box = caps_box.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{k}：{v}")),
                );
            }
        }

        let is_gateway = self.row.host == PluginHost::Gateway;
        let mut root = div()
            .flex()
            .flex_col()
            .gap(px(14.))
            .pb(px(16.))
            .when_some(self.error.clone(), |d, err| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(cx.theme().danger)
                        .text_sm()
                        .text_color(cx.theme().danger)
                        .child(err),
                )
            })
            .when_some(self.notice.clone(), |d, msg| {
                d.child(
                    div()
                        .p(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(cx.theme().border)
                        .text_sm()
                        .child(msg),
                )
            })
            .child(caps_box);

        if is_gateway {
            root = root.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().font_semibold().child("运行期授权出站域名（granted-hosts）"))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child("每行填写一个允许该插件额外访问的域名（如自建 OpenAI 兼容或 MCP 域名），留空表示不额外授权。"),
                    )
                    .child(Textarea::new(&self.hosts_input).h(px(92.))),
            );
        }

        root = root
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(div().font_semibold().child("插件模块设置（JSON 对象）"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(div().flex_1().child(Input::new(&self.module_input)))
                            .child(
                                Button::new("load-plugin-module-settings")
                                    .label("读取模块")
                                    .outline()
                                    .compact()
                                    .disabled(self.busy)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let m =
                                            this.module_input.read(cx).value().trim().to_string();
                                        let module = if m.is_empty() {
                                            "default".to_string()
                                        } else {
                                            m
                                        };
                                        this.load_module(module, window, cx);
                                    })),
                            ),
                    )
                    .child(Textarea::new(&self.settings_input).h(px(210.))),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .child(
                        Button::new("plugin-detail-close")
                            .label("关闭")
                            .ghost()
                            .on_click(|_, window, cx| window.close_sheet(cx)),
                    )
                    .child(
                        Button::new("plugin-detail-save")
                            .label(if self.busy {
                                "正在保存…"
                            } else {
                                "保存权限与设置"
                            })
                            .primary()
                            .disabled(self.busy)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                let raw_module =
                                    this.module_input.read(cx).value().trim().to_string();
                                let module = if raw_module.is_empty() {
                                    "default".to_string()
                                } else {
                                    raw_module
                                };
                                let raw_json =
                                    this.settings_input.read(cx).value().trim().to_string();
                                let parsed: Value = if raw_json.is_empty() {
                                    serde_json::json!({})
                                } else {
                                    match serde_json::from_str(&raw_json) {
                                        Ok(v) => v,
                                        Err(e) => {
                                            this.error = Some(format!("设置不是合法 JSON：{e}"));
                                            cx.notify();
                                            return;
                                        }
                                    }
                                };
                                if !parsed.is_object() {
                                    this.error =
                                        Some("模块设置顶层必须是 JSON 对象（{ ... }）".into());
                                    cx.notify();
                                    return;
                                }
                                let granted_hosts = if is_gateway {
                                    Some(parse_hosts_text(&this.hosts_input.read(cx).value()))
                                } else {
                                    None
                                };
                                this.run_action(
                                    PluginDrawerRequest::SaveDetail {
                                        id: this.row.id.clone(),
                                        host: this.row.host,
                                        module,
                                        granted_hosts,
                                        settings: parsed,
                                    },
                                    Some("权限与设置已保存并生效".into()),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            );

        root
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
