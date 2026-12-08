use super::*;
use crate::matrix::MatrixRow;
use crate::session::{self, Update};
use std::collections::BTreeMap;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_decl::Targets;

type RowKey = (String, String);
fn key(row: &MatrixRow) -> RowKey {
    (row.plugin_id.clone(), row.assignment.id.clone())
}

#[derive(Debug)]
pub(super) struct LiveMatrix {
    tx: UnboundedSender<MatrixRow>,
    rows: Vec<MatrixRow>,
    agents: Vec<String>,
    selected: BTreeMap<String, String>,
    drafts: BTreeMap<RowKey, MatrixRow>,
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
}

impl ShellView {
    /// 连接本机网关，订阅能力分配与插件状态变更。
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
                                    if live.tx.send(save.clone()).is_ok() {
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
}
