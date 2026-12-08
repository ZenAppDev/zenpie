use std::collections::BTreeMap;

use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::PluginUpdateStatus;
use zenpie_decl::Targets;

use super::*;
use crate::matrix::MatrixRow;
use crate::plugins::{ApprovalDialogModel, PluginCenterSnapshot};
use crate::session::{self, Command, LiveAgentRow, Update};
use zenpie_agent::Preview;

type RowKey = (String, String);
fn key(row: &MatrixRow) -> RowKey {
    (row.plugin_id.clone(), row.assignment.id.clone())
}

#[derive(Debug)]
pub(super) struct LiveMatrix {
    tx: UnboundedSender<Command>,
    rows: Vec<MatrixRow>,
    agents: Vec<String>,
    selected: BTreeMap<String, String>,
    drafts: BTreeMap<RowKey, MatrixRow>,
    pub(super) plugins: Option<PluginCenterSnapshot>,
    pub(super) plugin_tab: usize,
    pub(super) approval: Option<ApprovalDialogModel>,
    pub(super) agent_rows: Vec<LiveAgentRow>,
    pub(super) agent_preview: Option<(String, Preview)>,
    pub(super) status: Status,
    pub(super) message: Option<String>,
}

impl LiveMatrix {
    fn current(&self, plugin: &str) -> Option<&MatrixRow> {
        let mut rows = self.rows.iter().filter(|r| r.plugin_id == plugin);
        self.selected
            .get(plugin)
            .and_then(|id| rows.clone().find(|r| &r.assignment.id == id))
            .or_else(|| rows.next())
    }
    fn edit(&mut self, plugin: &str, change: impl FnOnce(&mut MatrixRow)) {
        if let Some(current) = self.current(plugin).cloned() {
            let draft = self.drafts.entry(key(&current)).or_insert(current);
            change(draft);
        }
    }
    pub(super) fn plugin_update_count(&self) -> usize {
        self.plugins.as_ref().map_or(0, |s| s.update_count)
    }
}

impl ShellView {
    /// 连接本机网关，订阅能力分配、插件中心与插件状态变更。
    pub fn connect_local(&mut self, cx: &mut Context<Self>) {
        let (tx, mut updates) = session::connect();
        self.capabilities.clear();
        self.nav = NavModel::build(&[]);
        self.live = Some(LiveMatrix {
            tx,
            rows: vec![],
            agents: vec![],
            selected: BTreeMap::new(),
            drafts: BTreeMap::new(),
            plugins: None,
            plugin_tab: 1,
            approval: None,
            agent_rows: vec![],
            agent_preview: None,
            status: Status::Idle,
            message: Some("正在连接网关…".into()),
        });
        cx.spawn(async move |this, cx| {
            while let Some(update) = updates.recv().await {
                if this
                    .update(cx, |this, cx| {
                        let Some(live) = &mut this.live else { return };
                        match update {
                            Update::Snapshot(caps, rows, agents) => {
                                this.nav = NavModel::build(&caps);
                                this.capabilities = caps;
                                live.rows = rows;
                                live.agents = agents;
                                if live.status != Status::Ok {
                                    live.message = None;
                                }
                                live.status = Status::Ok;
                            }
                            Update::Saved(row) => {
                                let id = key(&row);
                                if live.drafts.get(&id) == Some(&row) {
                                    live.drafts.remove(&id);
                                }
                                if let Some(saved) = live.rows.iter_mut().find(|r| key(r) == id) {
                                    *saved = row;
                                }
                                live.message = Some("分配已保存".into());
                            }
                            Update::Plugins(snap) => {
                                live.plugins = Some(snap);
                            }
                            Update::Approval(dialog) => {
                                live.approval = Some(dialog);
                            }
                            Update::Agents(rows) => {
                                // 保留已记录的最近一次快照 ID，便于一键回滚
                                let snaps: BTreeMap<String, String> = live
                                    .agent_rows
                                    .iter()
                                    .filter_map(|r| {
                                        r.last_snapshot
                                            .as_ref()
                                            .map(|s| (r.plugin_id.clone(), s.clone()))
                                    })
                                    .collect();
                                live.agent_rows = rows
                                    .into_iter()
                                    .map(|mut r| {
                                        r.last_snapshot = snaps.get(&r.plugin_id).cloned();
                                        r
                                    })
                                    .collect();
                            }
                            Update::AgentPreview { plugin_id, preview } => {
                                live.agent_preview = Some((plugin_id, preview));
                            }
                            Update::AgentSynced {
                                plugin_id,
                                snapshot,
                            } => {
                                live.agent_preview = None;
                                if let Some(r) = live
                                    .agent_rows
                                    .iter_mut()
                                    .find(|r| r.plugin_id == plugin_id)
                                {
                                    r.last_snapshot = Some(snapshot);
                                }
                            }
                            Update::Notice(msg) => {
                                live.approval = None;
                                live.message = Some(msg);
                            }
                            Update::Error(message) => {
                                live.status = Status::Error;
                                live.message = Some(message);
                            }
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    pub(super) fn live_matrix(
        &self,
        live: &LiveMatrix,
        plugin: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let p = self.palette();
        let Some(saved) = live.current(plugin) else {
            return self
                .padded()
                .child(text(type_scale::BODY, p.text_secondary, "暂无可分配条目"))
                .into_any_element();
        };
        let current = live.drafts.get(&key(saved)).unwrap_or(saved);
        let a = &current.assignment;
        let mut list = div()
            .w(px(size::MASTER_LIST_W))
            .h_full()
            .bg(c(p.sidebar))
            .border_r_1()
            .border_color(c(p.hairline))
            .p(px(8.))
            .gap(px(2.))
            .flex()
            .flex_col();
        for row in live.rows.iter().filter(|r| r.plugin_id == plugin) {
            let (pid, id) = key(row);
            let label = if row.assignment.label.is_empty() {
                id.clone()
            } else {
                row.assignment.label.clone()
            };
            list = list.child(
                Button::new(SharedString::from(format!("entry-{id}")))
                    .label(label)
                    .ghost()
                    .w_full()
                    .justify_start()
                    .when(id == a.id, |button| button.bg(c(p.hover)))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.selected.insert(pid.clone(), id.clone());
                        }
                        cx.notify();
                    })),
            );
        }
        let pid = plugin.to_owned();
        let mut body = self
            .padded()
            .flex_1()
            .gap(px(12.))
            .child(self.page_header(if a.label.is_empty() { &a.id } else { &a.label }))
            .child(
                Switch::new("enabled")
                    .label("启用")
                    .checked(a.enabled)
                    .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                        if let Some(live) = &mut this.live {
                            live.edit(&pid, |r| r.assignment.enabled = *checked);
                        }
                        cx.notify();
                    })),
            );
        let specific = matches!(a.targets, Targets::Specific { .. });
        let pid = plugin.to_owned();
        body = body
            .child(text(type_scale::GROUP, p.text_primary, "分发给哪些 Agent"))
            .child(self.segmented(
                "scope",
                &["全局默认".into(), "指定 Agent".into()],
                usize::from(specific),
                move |this, i| {
                    if let Some(live) = &mut this.live {
                        live.edit(&pid, |r| match (i, &r.assignment.targets) {
                            (0, _) => r.assignment.targets = Targets::Global,
                            (_, Targets::Global) => {
                                r.assignment.targets = Targets::Specific { agents: vec![] }
                            }
                            _ => (),
                        });
                    }
                },
                cx,
            ));
        if let Targets::Specific { agents } = &a.targets {
            let mut available = live.agents.clone();
            available.extend(agents.iter().cloned());
            available.sort();
            available.dedup();
            for name in available {
                let pid = plugin.to_owned();
                body = body.child(
                    Checkbox::new(SharedString::from(format!("target-{name}")))
                        .label(name.clone())
                        .checked(agents.contains(&name))
                        .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.edit(&pid, |r| {
                                    if let Targets::Specific { agents } = &mut r.assignment.targets
                                    {
                                        agents.retain(|x| x != &name);
                                        if *checked {
                                            agents.push(name.clone());
                                        }
                                    }
                                });
                            }
                            cx.notify();
                        })),
                );
            }
        }
        let pid = plugin.to_owned();
        body = body
            .child(text(type_scale::GROUP, p.text_primary, "加载模式"))
            .child(self.segmented(
                "load-mode",
                &["静态常驻".into(), "动态渐进".into()],
                usize::from(a.load_mode == LoadMode::Dynamic),
                move |this, i| {
                    if let Some(live) = &mut this.live {
                        live.edit(&pid, |r| {
                            r.assignment.load_mode = if i == 0 {
                                LoadMode::Static
                            } else {
                                LoadMode::Dynamic
                            }
                        });
                    }
                },
                cx,
            ));
        let id = key(saved);
        let save = current.clone();
        body = body.child(
            div()
                .flex()
                .gap(px(8.))
                .child(
                    Button::new("cancel")
                        .label("取消")
                        .ghost()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.drafts.remove(&id);
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("save")
                        .label("保存变更")
                        .primary()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                live.message = Some(
                                    if live.tx.send(Command::SaveMatrix(save.clone())).is_ok() {
                                        "正在保存…"
                                    } else {
                                        "连接已关闭，分配尚未保存"
                                    }
                                    .into(),
                                );
                            }
                            cx.notify();
                        })),
                ),
        );
        div()
            .size_full()
            .flex()
            .child(list)
            .child(body)
            .into_any_element()
    }

    /// 实时「插件中心」（05-plugin-discovery-update.md §6.3、02-layout.md §4.3）。
    pub(super) fn live_plugins(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let tabs = self.segmented(
            "plugin-center-tabs",
            &[
                "独占能力槽位".to_string(),
                "全部已安装".to_string(),
                "官方与社区仓库".to_string(),
            ],
            live.plugin_tab,
            |this, i| {
                if let Some(live) = &mut this.live {
                    live.plugin_tab = i;
                    if i == 2 {
                        let _ = live.tx.send(Command::RefreshPlugins { mark_seen: true });
                    }
                }
            },
            cx,
        );
        let header = div()
            .flex()
            .justify_between()
            .items_center()
            .child(self.page_header("插件中心"))
            .child(
                Button::new("refresh-plugins")
                    .label("刷新索引")
                    .outline()
                    .compact()
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(live) = &mut this.live {
                            let _ = live.tx.send(Command::RefreshPlugins { mark_seen: false });
                            live.message = Some("正在刷新插件索引…".into());
                        }
                        cx.notify();
                    })),
            );

        let mut col = self.padded().gap(px(14.)).child(header).child(tabs);

        if let Some(snap) = &live.plugins {
            // 有更新时顶栏展示单行素净提示条，无更新时完全安静（05 规范 §6.3）
            if snap.update_count > 0 {
                col = col.child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(6.))
                        .bg(c(p.elevated))
                        .border_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(text(
                            type_scale::SUB,
                            p.text_primary,
                            format!(
                                "检测到 {} 个已装插件有新版本，点击逐项审阅权限后更新",
                                snap.update_count
                            ),
                        )),
                );
            }

            let mut list = div()
                .id("live-plugins-scroll")
                .flex_1()
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .gap(px(8.));

            match live.plugin_tab {
                0 => {
                    for slot in &snap.exclusive_slots {
                        list = list.child(
                            div()
                                .px(px(16.))
                                .py(px(12.))
                                .rounded(px(size::CARD_RADIUS))
                                .bg(c(p.elevated))
                                .border_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(text(
                                            type_scale::GROUP,
                                            p.text_primary,
                                            format!("{} · {}", slot.slot, slot.host.label()),
                                        ))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            format!(
                                                "候选：{}",
                                                if slot.candidates.is_empty() {
                                                    "未安装".to_string()
                                                } else {
                                                    slot.candidates.join(" / ")
                                                }
                                            ),
                                        )),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    if slot.active_id.is_some() {
                                        p.ok
                                    } else {
                                        p.text_secondary
                                    },
                                    slot.active_id.as_deref().unwrap_or("未激活").to_string(),
                                )),
                        );
                    }
                }
                1 => {
                    for row in &snap.installed {
                        let id_upd = row.id.clone();
                        let id_rb = row.id.clone();
                        let host = row.host;
                        let avail_ver = match &row.update {
                            Some(PluginUpdateStatus::UpdateAvailable { latest, .. }) => {
                                Some(latest.clone())
                            }
                            _ => None,
                        };
                        list = list.child(
                            div()
                                .px(px(16.))
                                .py(px(12.))
                                .rounded(px(size::CARD_RADIUS))
                                .bg(c(p.elevated))
                                .border_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(text(
                                            type_scale::GROUP,
                                            p.text_primary,
                                            format!("{}  v{}", row.id, row.version),
                                        ))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            format!(
                                                "{} · {} · {} · {}",
                                                row.host.label(),
                                                row.kind,
                                                row.slots.join(","),
                                                row.state_label
                                            ),
                                        )),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(8.))
                                        .when(row.can_rollback, |d| {
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "rb-{}",
                                                    row.id
                                                )))
                                                .label("回退")
                                                .ghost()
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
                                            )
                                        })
                                        .when_some(avail_ver, |d, latest| {
                                            d.child(
                                                Button::new(SharedString::from(format!(
                                                    "upd-{}",
                                                    row.id
                                                )))
                                                .label(format!("更新至 v{latest}"))
                                                .primary()
                                                .compact()
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    if let Some(live) = &mut this.live {
                                                        let _ =
                                                            live.tx.send(Command::PreviewUpdate {
                                                                id: id_upd.clone(),
                                                                host,
                                                            });
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                        }),
                                ),
                        );
                    }
                }
                _ => {
                    for item in &snap.catalog {
                        let id = item.entry.id.clone();
                        let src = item.source_id.clone();
                        let host = item.host;
                        // 素净文字标注 `新上架`（05 规范 §6.3，禁用彩色营销角标）
                        let title = if item.new_in_registry {
                            format!("{} · 新上架", item.entry.id)
                        } else {
                            item.entry.id.clone()
                        };
                        list = list.child(
                            div()
                                .px(px(16.))
                                .py(px(12.))
                                .rounded(px(size::CARD_RADIUS))
                                .bg(c(p.elevated))
                                .border_1()
                                .border_color(c(p.hairline))
                                .flex()
                                .justify_between()
                                .items_center()
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.))
                                        .child(text(type_scale::GROUP, p.text_primary, title))
                                        .child(text(
                                            type_scale::SUB,
                                            p.text_secondary,
                                            format!(
                                                "v{} · {} · {}",
                                                item.entry.version,
                                                item.host.label(),
                                                item.entry.description
                                            ),
                                        )),
                                )
                                .child(if item.installed {
                                    text(type_scale::SUB, p.text_secondary, "已安装")
                                        .into_any_element()
                                } else if let Some(reason) = &item.incompatible {
                                    text(type_scale::SUB, p.warn, reason.clone()).into_any_element()
                                } else {
                                    Button::new(SharedString::from(format!("inst-{id}")))
                                        .label("查看并安装")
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
                                }),
                        );
                    }
                }
            }
            col = col.child(list);
        } else {
            col = col.child(text(
                type_scale::BODY,
                p.text_secondary,
                "正在加载插件索引…",
            ));
        }

        // 原生权限 Diff 审批确认框（系统级模态，插件不可伪造，05 规范 §6.3）
        let modal = live
            .approval
            .as_ref()
            .map(|dialog| self.approval_modal(dialog, cx));

        div()
            .relative()
            .size_full()
            .child(col)
            .when_some(modal, |wrap, m| wrap.child(m))
            .into_any_element()
    }

    fn approval_modal(
        &self,
        dialog: &ApprovalDialogModel,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let p = self.palette();
        let ver_text = match &dialog.from_version {
            Some(from) => format!("v{from} → v{}", dialog.to_version),
            None => format!("首次安装 v{}", dialog.to_version),
        };
        let dialog_clone = dialog.clone();
        let sha_clone = dialog.new_combined_sha256.clone();

        let mut card = div()
            .w(px(540.))
            .p(px(20.))
            .rounded(px(size::CARD_RADIUS))
            .bg(c(p.elevated))
            .border_1()
            .border_color(c(if dialog.high_risk_amber {
                p.warn
            } else {
                p.hairline
            }))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(text(
                type_scale::H1,
                p.text_primary,
                format!("{} · {}", dialog.plugin_id, ver_text),
            ))
            .child(mono(
                p.text_secondary,
                format!("来源：{}", dialog.repository),
            ))
            .child(mono(
                p.text_secondary,
                format!("归档 SHA-256：{}", dialog.package_sha256),
            ))
            .child(mono(
                p.text_secondary,
                format!("联合 SHA-256：{}", dialog.new_combined_sha256),
            ))
            .child(hairline_h(p))
            .child(text(
                type_scale::BODY,
                if dialog.high_risk_amber {
                    p.warn
                } else {
                    p.text_primary
                },
                dialog.permission_summary(),
            ));

        for line in &dialog.permission_diffs {
            card = card.child(mono(
                p.warn,
                format!("+ [{}] {}", line.category, line.value),
            ));
        }

        card = card.child(
            div()
                .pt(px(8.))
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
            .absolute()
            .inset_0()
            .bg(Hsla::black().opacity(0.35))
            .flex()
            .items_center()
            .justify_center()
            .child(card)
    }

    /// 实时「Agent 接入」页与 `Plan-Only` Diff 审批抽屉（02-layout.md §4.2、01-architecture.md §5）。
    pub(super) fn live_agents(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let mut list = div()
            .id("live-agents-scroll")
            .flex_1()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(10.));

        if live.agent_rows.is_empty() {
            list = list.child(text(
                type_scale::BODY,
                p.text_secondary,
                "尚未安装本机 agent.* 插件，请前往「插件中心」安装 opencode / claude / codex / pi / dsh / zed。",
            ));
        } else {
            for row in &live.agent_rows {
                let pid_plan = row.plugin_id.clone();
                let pid_rb = row.plugin_id.clone();
                let snap = row.last_snapshot.clone();
                list = list.child(
                    div()
                        .px(px(16.))
                        .py(px(12.))
                        .rounded(px(size::CARD_RADIUS))
                        .bg(c(p.elevated))
                        .border_1()
                        .border_color(c(p.hairline))
                        .flex()
                        .justify_between()
                        .items_center()
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(text(
                                    type_scale::GROUP,
                                    p.text_primary,
                                    format!("{} · {}", row.plugin_id, row.name),
                                ))
                                .child(text(
                                    type_scale::SUB,
                                    if row.active { p.ok } else { p.text_secondary },
                                    format!(
                                        "v{} · {}",
                                        row.version,
                                        if row.active { "已激活" } else { "未启用" }
                                    ),
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .when_some(snap, |d, snap_id| {
                                    d.child(
                                        Button::new(SharedString::from(format!(
                                            "agent-rb-{}",
                                            row.plugin_id
                                        )))
                                        .label("一键回滚")
                                        .ghost()
                                        .compact()
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                if let Some(live) = &mut this.live {
                                                    let _ =
                                                        live.tx.send(Command::RollbackAgentSync {
                                                            plugin_id: pid_rb.clone(),
                                                            snapshot: snap_id.clone(),
                                                        });
                                                }
                                                cx.notify();
                                            }),
                                        ),
                                    )
                                })
                                .child(
                                    Button::new(SharedString::from(format!(
                                        "agent-plan-{}",
                                        row.plugin_id
                                    )))
                                    .label("预览 Diff")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::PlanAgentSync {
                                                plugin_id: pid_plan.clone(),
                                            });
                                            live.message = Some("正在生成 SyncPlan 预览…".into());
                                        }
                                        cx.notify();
                                    })),
                                ),
                        ),
                );
            }
        }

        let main = self
            .padded()
            .flex_1()
            .gap(px(12.))
            .child(self.page_header("Agent 接入"))
            .child(list);

        let drawer = live.agent_preview.as_ref().map(|(pid, preview)| {
            let pid_apply = pid.clone();
            let preview_apply = preview.clone();
            let mut diff_box = div()
                .id("live-agent-diff")
                .flex_1()
                .overflow_y_scroll()
                .p(px(20.))
                .flex()
                .flex_col()
                .gap(px(8.))
                .child(text(
                    type_scale::GROUP,
                    p.text_primary,
                    format!(
                        "变更预览（{} 个文件 · 自动创建还原快照）",
                        preview.changes.len()
                    ),
                ));
            for ch in &preview.changes {
                diff_box = diff_box.child(mono(p.text_primary, format!("▸ {}", ch.path)));
                if let Some(after) = &ch.after {
                    for line in after.lines().take(24) {
                        diff_box = diff_box.child(mono(p.ok, format!("+ {line}")));
                    }
                }
            }
            div()
                .w(px(size::DRAWER_W))
                .h_full()
                .flex()
                .flex_col()
                .bg(c(p.elevated))
                .border_l_1()
                .border_color(c(p.hairline))
                .child(
                    div()
                        .p(px(20.))
                        .flex()
                        .justify_between()
                        .border_b_1()
                        .border_color(c(p.hairline))
                        .child(text(type_scale::GROUP, p.text_primary, pid.clone()))
                        .child(
                            div()
                                .id("close-agent-preview")
                                .cursor_pointer()
                                .child(text(type_scale::SUB, p.text_secondary, "✕ 关闭"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        live.agent_preview = None;
                                    }
                                    cx.notify();
                                })),
                        ),
                )
                .child(diff_box)
                .child(
                    div()
                        .p(px(16.))
                        .flex()
                        .justify_end()
                        .gap(px(8.))
                        .border_t_1()
                        .border_color(c(p.hairline))
                        .child(Button::new("agent-cancel").label("取消").ghost().on_click(
                            cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.agent_preview = None;
                                }
                                cx.notify();
                            }),
                        ))
                        .child(
                            Button::new("agent-apply")
                                .label("应用同步")
                                .primary()
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if let Some(live) = &mut this.live {
                                        let _ = live.tx.send(Command::ApplyAgentSync {
                                            plugin_id: pid_apply.clone(),
                                            preview: preview_apply.clone(),
                                        });
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        });

        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(drawer, |wrap, d| wrap.child(d))
            .into_any_element()
    }
}
