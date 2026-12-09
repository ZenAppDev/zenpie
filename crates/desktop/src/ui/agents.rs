//! 实时「Agent 接入」页与 `Plan-Only` Diff 审批抽屉（02-layout.md §4.2、01-architecture.md §5）。
//!
//! 职责：
//! 1. 管理全局受管指令规则（`~/.zenpie/config/AGENTS.md`）并支持原生多行编辑抽屉；
//! 2. 展示各本机 Agent 探测到的现有私有配置（手写规则、私有 MCP、私有 Skills）；
//! 3. 按 Agent 持久化配置接管模式（私有保留 / 合并共管 / 全权接管）与四维度开关（模型 / MCP / Skills / AGENTS.md）；
//! 4. 所有写盘与解绑均经 `Plan-Only` Diff 审阅并自动创建还原快照，支持一键回滚。

use std::rc::Rc;

use gpui_kit::base::Disableable;
use gpui_kit::component::WindowExt;
use gpui_kit::component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use gpui_kit::component::{Icon, IconName};
use tokio::sync::mpsc::UnboundedSender;

use super::components::{
    c, diff_line_row, empty_state_card, mono, mono_chip, page_header_bar, scroll_column,
    section_heading, status_pill, subtle_pill, surface_card, text,
};
use super::state::{LiveMatrix, format_bytes, unified_diff_lines};
use super::*;
use crate::agent_sync::{AgentOwnershipMode, AgentSyncPolicy, available_agent_models};
use crate::plugins::PluginHost;
use crate::session::Command;

const AGENTS_MD_TEMPLATE: &str = "\
# Global Agent Instructions

- Prefer concise, verifiable edits and run relevant local tests before finishing.
- Keep secrets, API keys, and tokens out of source code, logs, and commits.
- Preserve unrelated local changes in the workspace.
";

impl ShellView {
    /// 实时「Agent 接入」页与 `Plan-Only` Diff 审批抽屉。
    pub(super) fn live_agents(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let remote_scoped = matches!(&self.scope, InstanceScope::Node(id) if id != "local");

        let header = page_header_bar(
            p,
            "Agent 接入",
            Some(
                "管理全局 AGENTS.md 与各 Agent 接管策略，通过 Plan-Only Diff 审阅后原子落盘".into(),
            ),
            None,
        );

        let mut list = scroll_column("live-agents-scroll").gap(px(12.));

        if remote_scoped {
            list = list.child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .border_1()
                    .border_color(c(p.warn).opacity(0.30))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(15.))
                            .text_color(c(p.warn)),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.warn,
                        "D5 边界提示：当前视图已聚焦到远端无头节点，本机 Agent 配置文件同步仅适用于本机或联邦视图。",
                    )),
            );
        }

        list = list.child(self.global_rules_card(live, cx));

        let (gateway_default_model, available_models) =
            available_agent_models(&live.router_settings, &live.provider_models);

        if live.agent_rows.is_empty() {
            list = list.child(empty_state_card(
                p,
                IconName::Bot,
                "尚未安装本机 Agent 插件",
                "前往「插件中心」安装 opencode / claude / codex / pi / dsh / zed 插件即可一键接管同步。",
                Some(
                    Button::new("agents-go-plugins")
                        .label("前往插件中心")
                        .primary()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto(PageId::Plugins);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ));
        } else {
            for row in &live.agent_rows {
                list = list.child(self.agent_card(
                    row,
                    gateway_default_model.as_deref(),
                    &available_models,
                    &live.tx,
                    cx,
                ));
            }
        }

        let main = self
            .padded()
            .flex_1()
            .min_w_0()
            .gap(px(14.))
            .child(header)
            .child(list);

        let drawer = live
            .agent_preview
            .as_ref()
            .map(|(pid, preview)| self.agent_preview_drawer(pid, preview, cx));

        div()
            .size_full()
            .flex()
            .child(main)
            .when_some(drawer, |wrap, d| wrap.child(d))
            .into_any_element()
    }

    /// 顶部「全局指令规则（AGENTS.md）」编辑入口卡片。
    fn global_rules_card(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> Div {
        let p = self.palette();
        let rules = &live.global_rules;
        let has_content = rules.exists && !rules.content.trim().is_empty();
        let path_display = if rules.path.as_os_str().is_empty() {
            "~/.zenpie/config/AGENTS.md".to_string()
        } else {
            rules.path.display().to_string()
        };
        let sync_enabled = live
            .sync
            .as_ref()
            .is_some_and(|s| s.enabled && s.config.sync_agents_md);
        let sync_scope_on = live.sync.as_ref().is_none_or(|s| s.config.sync_agents_md);

        let status_badge = if has_content {
            status_pill(
                p,
                Status::Ok,
                format!("已配置 · {}", format_bytes(rules.bytes as u64)),
            )
        } else if rules.exists {
            status_pill(p, Status::Idle, "空文件")
        } else {
            status_pill(p, Status::Idle, "尚未创建")
        };

        let tx_edit = live.tx.clone();
        let initial_content = rules.content.clone();
        let path_for_sheet = path_display.clone();

        let header_right = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(status_badge)
            .child(
                Button::new("agents-edit-global-rules")
                    .label(if has_content {
                        "编辑 AGENTS.md"
                    } else {
                        "创建 AGENTS.md"
                    })
                    .primary()
                    .outline()
                    .compact()
                    .on_click(cx.listener(move |_, _, window, cx| {
                        open_agents_md_sheet(
                            window,
                            cx,
                            tx_edit.clone(),
                            path_for_sheet.clone(),
                            initial_content.clone(),
                        );
                    })),
            )
            .into_any_element();

        let preview_lines: Vec<&str> = rules
            .content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .take(4)
            .collect();
        let total_non_empty = rules
            .content
            .lines()
            .filter(|l| !l.trim().is_empty())
            .count();

        let mut card = surface_card(p)
            .px(px(18.))
            .py(px(14.))
            .gap(px(10.))
            .child(section_heading(
                p,
                IconName::FileText,
                "全局指令规则（AGENTS.md）",
                Some(header_right),
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(px(8.))
                    .child(mono_chip(p, path_display, cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(subtle_pill(
                                p,
                                if sync_enabled {
                                    "跨设备同步已开启"
                                } else if sync_scope_on {
                                    "已勾选同步范围（仓库未启用）"
                                } else {
                                    "未纳入跨设备同步"
                                },
                            ))
                            .child(
                                Button::new("agents-rules-goto-sync")
                                    .label("同步设置")
                                    .ghost()
                                    .compact()
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.goto(PageId::Settings(SettingsSection::General));
                                        cx.notify();
                                    })),
                            ),
                    ),
            );

        if preview_lines.is_empty() {
            card = card.child(text(
                type_scale::SUB,
                p.text_secondary,
                "在此维护跨 Agent 共用的全局行为规范与约束。同步时会按各 Agent 的接管模式写入受管区块或全量覆盖，并支持随 Git 仓库跨设备同步。",
            ));
        } else {
            let mut preview_box = div()
                .p(px(10.))
                .rounded(px(8.))
                .bg(c(p.surface_subtle()))
                .border_1()
                .border_color(c(p.hairline))
                .flex()
                .flex_col()
                .gap(px(2.));
            for line in preview_lines {
                preview_box = preview_box.child(
                    mono(p.text_primary, line.to_string(), cx)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis(),
                );
            }
            if total_non_empty > 4 {
                preview_box = preview_box.child(text(
                    type_scale::SUB,
                    p.text_secondary,
                    format!(
                        "… 共 {total_non_empty} 行有效规则，点击「编辑 AGENTS.md」查看完整正文"
                    ),
                ));
            }
            card = card.child(preview_box);
        }

        card
    }

    /// 单个本机 Agent 卡片：私有配置探测、三档接管模式、按 Agent 默认模型选择、四维度开关与 Plan-Only 操作按钮。
    fn agent_card(
        &self,
        row: &crate::session::LiveAgentRow,
        gateway_default_model: Option<&str>,
        available_models: &[String],
        tx: &UnboundedSender<Command>,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let pid = row.plugin_id.clone();
        let policy = row.policy.clone();
        let mode = policy.mode;
        let mode_idx = match mode {
            AgentOwnershipMode::Private => 0,
            AgentOwnershipMode::Merge => 1,
            AgentOwnershipMode::FullTakeover => 2,
        };
        let has_global_rules_target = row.rules_support.global_path.is_some();
        let st = if row.active { Status::Ok } else { Status::Idle };

        let pid_plan = pid.clone();
        let pid_enable = pid.clone();
        let policy_plan = policy.clone();
        let pid_rb = pid.clone();
        let snap = row.last_snapshot.clone();

        let primary_action = if !row.active {
            Button::new(SharedString::from(format!("agent-enable-{pid}")))
                .label("启用插件")
                .primary()
                .compact()
                .on_click(cx.listener(move |this, _, _, cx| {
                    if let Some(live) = &mut this.live {
                        let _ = live.tx.send(Command::SetPluginEnabled {
                            id: pid_enable.clone(),
                            host: PluginHost::Local,
                            enabled: true,
                        });
                        live.message = Some(format!("正在启用插件 {}…", pid_enable));
                    }
                    cx.notify();
                }))
        } else {
            match mode {
                AgentOwnershipMode::Private => {
                    Button::new(SharedString::from(format!("agent-unsync-{pid}")))
                        .label("预览解绑 Diff")
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::PlanAgentUnsync {
                                    plugin_id: pid_plan.clone(),
                                });
                                live.message = Some("正在生成解绑 SyncPlan 预览…".into());
                            }
                            cx.notify();
                        }))
                }
                AgentOwnershipMode::Merge => {
                    Button::new(SharedString::from(format!("agent-plan-{pid}")))
                        .label("预览 Diff")
                        .primary()
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::PlanAgentSync {
                                    plugin_id: pid_plan.clone(),
                                    policy: policy_plan.clone(),
                                });
                                live.message = Some("正在生成合并 SyncPlan 预览…".into());
                            }
                            cx.notify();
                        }))
                }
                AgentOwnershipMode::FullTakeover => {
                    Button::new(SharedString::from(format!("agent-plan-{pid}")))
                        .label("预览接管 Diff")
                        .danger()
                        .outline()
                        .compact()
                        .on_click(cx.listener(move |this, _, _, cx| {
                            if let Some(live) = &mut this.live {
                                let _ = live.tx.send(Command::PlanAgentSync {
                                    plugin_id: pid_plan.clone(),
                                    policy: policy_plan.clone(),
                                });
                                live.message = Some("正在生成全权接管 SyncPlan 预览…".into());
                            }
                            cx.notify();
                        }))
                }
            }
        };

        let mut header_chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.))
            .child(text(
                type_scale::GROUP,
                p.text_primary,
                format!("{} · {}", row.plugin_id, row.name),
            ))
            .child(mono_chip(p, format!("v{}", row.version), cx))
            .child(status_pill(
                p,
                st,
                if row.active { "已激活" } else { "未启用" },
            ));

        if let Some(pinned) = policy
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            header_chips = header_chips.child(mono_chip(p, format!("默认模型: {pinned}"), cx));
        }
        if let Some(path) = &row.rules_support.global_path {
            header_chips = header_chips.child(mono_chip(p, format!("规则: {path}"), cx));
        } else if let Some(path) = &row.rules_support.workspace_path {
            header_chips = header_chips.child(subtle_pill(p, format!("仅项目级规则: {path}")));
        }

        // 探测到的现有本地配置标签
        let ps = &row.private_state;
        let mut detected = div().flex().flex_wrap().items_center().gap(px(6.));
        if has_global_rules_target {
            if ps.has_private_rules && ps.has_managed_rules {
                detected = detected.child(status_pill(p, Status::Ok, "规则: 私有+受管共管"));
            } else if ps.has_private_rules {
                detected = detected.child(status_pill(p, Status::Warn, "规则: 含手写私有内容"));
            } else if ps.has_managed_rules {
                detected = detected.child(status_pill(p, Status::Ok, "规则: ZenPie 托管"));
            } else {
                detected = detected.child(subtle_pill(p, "规则: 尚未写入"));
            }
        }
        if !ps.private_mcp_names.is_empty() {
            let preview: Vec<&str> = ps
                .private_mcp_names
                .iter()
                .take(3)
                .map(String::as_str)
                .collect();
            let suffix = if ps.private_mcp_names.len() > 3 {
                format!(" 等 {} 项", ps.private_mcp_names.len())
            } else {
                String::new()
            };
            detected = detected.child(status_pill(
                p,
                Status::Warn,
                format!("私有 MCP: {}{suffix}", preview.join(", ")),
            ));
        } else {
            detected = detected.child(subtle_pill(p, "无额外私有 MCP"));
        }
        if !ps.private_skill_names.is_empty() || !ps.managed_skill_names.is_empty() {
            detected = detected.child(subtle_pill(
                p,
                format!(
                    "Skills: 受管 {} · 私有 {}",
                    ps.managed_skill_names.len(),
                    ps.private_skill_names.len()
                ),
            ));
        }
        if let Some(s) = &row.last_snapshot {
            detected = detected.child(subtle_pill(p, format!("最近快照: {s}")));
        }
        if row.plugin_id == "agent-zed" {
            detected = detected.child(subtle_pill(
                p,
                "应用同步自动写入系统钥匙串凭据（重启 Zed 生效）",
            ));
        }

        let pid_mode = pid.clone();
        let policy_for_mode = policy.clone();
        let mode_selector = self.segmented(
            &format!("agent-mode-{pid}"),
            &[
                "私有保留".to_string(),
                "合并共管".to_string(),
                "全权接管".to_string(),
            ],
            mode_idx,
            move |this, idx, _, cx| {
                let next_mode = match idx {
                    0 => AgentOwnershipMode::Private,
                    2 => AgentOwnershipMode::FullTakeover,
                    _ => AgentOwnershipMode::Merge,
                };
                let mut next = policy_for_mode.clone();
                next.mode = next_mode;
                this.apply_agent_policy(&pid_mode, next, cx);
            },
            cx,
        );

        let mut card = surface_card(p)
            .px(px(18.))
            .py(px(14.))
            .gap(px(10.))
            .hover(|d| d.border_color(c(p.border_strong())))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .items_start()
                    .gap(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(6.))
                            .child(header_chips)
                            .child(detected),
                    )
                    .child(
                        div()
                            .flex_none()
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
                                    .icon(IconName::Undo2)
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::RollbackAgentSync {
                                                plugin_id: pid_rb.clone(),
                                                snapshot: snap_id.clone(),
                                            });
                                        }
                                        cx.notify();
                                    })),
                                )
                            })
                            .child(primary_action),
                    ),
            )
            .when(!row.active, |d| {
                d.child(
                    div()
                        .px(px(12.))
                        .py(px(8.))
                        .rounded(px(8.))
                        .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                        .border_1()
                        .border_color(c(p.warn).opacity(0.32))
                        .flex()
                        .justify_between()
                        .items_center()
                        .gap(px(10.))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .child(
                                    Icon::new(IconName::TriangleAlert)
                                        .size(px(14.))
                                        .text_color(c(p.warn)),
                                )
                                .child(text(
                                    type_scale::SUB,
                                    p.warn,
                                    "插件尚未启用（未就绪）：点击右上角「启用插件」激活后即可预览 Diff 并同步；若为首次安装待确认信任，请前往插件中心确认。",
                                )),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "agent-inactive-plugins-{pid}"
                            )))
                            .label("插件中心")
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.goto(PageId::Plugins);
                                cx.notify();
                            })),
                        ),
                )
            })
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_wrap()
                    .justify_between()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(10.))
                            .child(text(type_scale::SUB, p.text_secondary, "接管模式"))
                            .child(mode_selector),
                    )
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        match mode {
                            AgentOwnershipMode::Private => {
                                "不写入任何原生配置；若曾同步，可预览解绑移除 ZenPie 条目"
                            }
                            AgentOwnershipMode::Merge => {
                                "保留手写规则、私有 MCP 与私有 Skills，仅增量写入受管条目"
                            }
                            AgentOwnershipMode::FullTakeover => {
                                "由 ZenPie 统一接管（仍须经 Plan-Only Diff 确认并自动备份）"
                            }
                        },
                    )),
            );

        if mode == AgentOwnershipMode::FullTakeover {
            let mut affected = Vec::new();
            if ps.has_private_rules && policy.sync_rules && has_global_rules_target {
                affected.push("手写 AGENTS.md 私有正文".to_string());
            }
            if !ps.private_mcp_names.is_empty() && policy.sync_mcp {
                affected.push(format!("私有 MCP（{}）", ps.private_mcp_names.join(", ")));
            }
            if !ps.private_skill_names.is_empty() && policy.sync_skills {
                affected.push(format!(
                    "私有 Skills（{} 个）",
                    ps.private_skill_names.len()
                ));
            }
            let warn_text = if affected.is_empty() {
                "全权接管已选中：将以 ZenPie 受管配置作为唯一真源；应用前会展示完整 Diff 并自动创建可回滚快照。".to_string()
            } else {
                format!(
                    "全权接管提示：检测到 {}，确认 Diff 后将被替换或清理（自动备份还原快照，随时可一键回滚）。",
                    affected.join("、")
                )
            };
            card = card.child(
                div()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(px(8.))
                    .bg(c(p.warn).opacity(if p.is_dark() { 0.14 } else { 0.08 }))
                    .border_1()
                    .border_color(c(p.warn).opacity(0.32))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::TriangleAlert)
                            .size(px(14.))
                            .text_color(c(p.warn)),
                    )
                    .child(text(type_scale::SUB, p.warn, warn_text)),
            );
        }

        if mode != AgentOwnershipMode::Private {
            if policy.sync_models {
                let current_pinned = policy
                    .default_model
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(ToString::to_string);
                let gw_label = match gateway_default_model {
                    Some(m) => format!("跟随网关默认（{m}）"),
                    None => "跟随网关默认".to_string(),
                };
                let mut quick_models: Vec<String> =
                    available_models.iter().take(5).cloned().collect();
                if let Some(pinned) = &current_pinned
                    && !quick_models.iter().any(|m| m == pinned)
                {
                    quick_models.insert(0, pinned.clone());
                }

                let pid_follow = pid.clone();
                let pol_follow = policy.clone();
                let pid_sheet = pid.clone();
                let name_sheet = row.name.clone();
                let pol_sheet = policy.clone();
                let gw_sheet = gateway_default_model.map(ToString::to_string);
                let avail_sheet = available_models.to_vec();
                let tx_sheet = tx.clone();

                let mut model_chips = div().flex().flex_wrap().items_center().gap(px(6.)).child(
                    Button::new(SharedString::from(format!("agent-model-gw-{pid}")))
                        .label(gw_label)
                        .compact()
                        .when(current_pinned.is_none(), |b| b.primary())
                        .when(current_pinned.is_some(), |b| b.outline())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let mut next = pol_follow.clone();
                            next.default_model = None;
                            this.apply_agent_policy(&pid_follow, next, cx);
                        })),
                );
                for (idx, model_id) in quick_models.into_iter().enumerate() {
                    let is_selected = current_pinned.as_deref() == Some(model_id.as_str());
                    let pid_pick = pid.clone();
                    let pol_pick = policy.clone();
                    let m_pick = model_id.clone();
                    model_chips = model_chips.child(
                        Button::new(SharedString::from(format!("agent-model-{pid}-{idx}")))
                            .label(model_id)
                            .compact()
                            .when(is_selected, |b| b.primary())
                            .when(!is_selected, |b| b.outline())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let mut next = pol_pick.clone();
                                next.default_model = Some(m_pick.clone());
                                this.apply_agent_policy(&pid_pick, next, cx);
                            })),
                    );
                }
                model_chips = model_chips.child(
                    Button::new(SharedString::from(format!("agent-model-more-{pid}")))
                        .label(if available_models.len() > 5 {
                            format!("全部模型（{}）/ 自定义…", available_models.len())
                        } else {
                            "选择 / 自定义…".to_string()
                        })
                        .ghost()
                        .compact()
                        .on_click(cx.listener(move |_, _, window, cx| {
                            open_agent_model_sheet(
                                window,
                                cx,
                                tx_sheet.clone(),
                                pid_sheet.clone(),
                                name_sheet.clone(),
                                pol_sheet.clone(),
                                gw_sheet.clone(),
                                avail_sheet.clone(),
                            );
                        })),
                );

                card = card.child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap(px(10.))
                        .child(text(type_scale::SUB, p.text_secondary, "默认模型"))
                        .child(model_chips),
                );
            }

            let pid_m = pid.clone();
            let pol_m = policy.clone();
            let pid_mcp = pid.clone();
            let pol_mcp = policy.clone();
            let pid_sk = pid.clone();
            let pol_sk = policy.clone();
            let pid_ru = pid.clone();
            let pol_ru = policy.clone();

            card = card.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(16.))
                    .child(text(type_scale::SUB, p.text_secondary, "同步维度"))
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-models-{pid}")))
                            .label("模型与路由")
                            .checked(policy.sync_models)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = pol_m.clone();
                                next.sync_models = *checked;
                                this.apply_agent_policy(&pid_m, next, cx);
                            })),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-mcp-{pid}")))
                            .label("MCP 聚合")
                            .checked(policy.sync_mcp)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = pol_mcp.clone();
                                next.sync_mcp = *checked;
                                this.apply_agent_policy(&pid_mcp, next, cx);
                            })),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-skills-{pid}")))
                            .label("Skills")
                            .checked(policy.sync_skills)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                let mut next = pol_sk.clone();
                                next.sync_skills = *checked;
                                this.apply_agent_policy(&pid_sk, next, cx);
                            })),
                    )
                    .child(
                        Checkbox::new(SharedString::from(format!("agent-dim-rules-{pid}")))
                            .label(if has_global_rules_target {
                                "AGENTS.md 规则"
                            } else {
                                "AGENTS.md（仅支持项目级）"
                            })
                            .checked(has_global_rules_target && policy.sync_rules)
                            .disabled(!has_global_rules_target)
                            .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                if !has_global_rules_target {
                                    return;
                                }
                                let mut next = pol_ru.clone();
                                next.sync_rules = *checked;
                                this.apply_agent_policy(&pid_ru, next, cx);
                            })),
                    ),
            );
        }

        card
    }

    fn apply_agent_policy(
        &mut self,
        plugin_id: &str,
        policy: AgentSyncPolicy,
        cx: &mut Context<Self>,
    ) {
        if let Some(live) = &mut self.live {
            if let Some(row) = live
                .agent_rows
                .iter_mut()
                .find(|r| r.plugin_id == plugin_id)
            {
                row.policy = policy.clone();
            }
            let _ = live.tx.send(Command::SaveAgentSyncPolicy {
                plugin_id: plugin_id.to_string(),
                policy,
            });
        }
        cx.notify();
    }

    /// 右侧 `Plan-Only` Diff 审批抽屉。
    fn agent_preview_drawer(
        &self,
        pid: &str,
        preview: &zenpie_agent::Preview,
        cx: &mut Context<Self>,
    ) -> Div {
        let p = self.palette();
        let pid_apply = pid.to_string();
        let preview_apply = preview.clone();
        let has_changes = !preview.changes.is_empty();

        let mut diff_box = scroll_column("live-agent-diff")
            .px(px(20.))
            .pt(px(16.))
            .gap(px(10.));

        if !has_changes {
            diff_box = diff_box.child(
                div()
                    .p(px(16.))
                    .rounded(px(8.))
                    .bg(c(p.surface_subtle()))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(text(
                        type_scale::GROUP,
                        p.text_primary,
                        "当前无需变更",
                    ))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "该 Agent 的原生配置、MCP、Skills 与 AGENTS.md 均已与目标状态一致，无需写盘。",
                    )),
            );
        } else {
            diff_box = diff_box.child(text(
                type_scale::GROUP,
                p.text_primary,
                format!(
                    "变更预览（{} 个文件 · 自动创建还原快照）",
                    preview.changes.len()
                ),
            ));
            for ch in &preview.changes {
                let badge = match (&ch.before, &ch.after) {
                    (None, Some(_)) => Some(status_pill(p, Status::Ok, "新建")),
                    (Some(_), None) => Some(status_pill(p, Status::Error, "删除")),
                    _ => None,
                };
                let mut file_card = div()
                    .p(px(10.))
                    .rounded(px(8.))
                    .bg(c(p.surface_subtle()))
                    .border_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .child(
                        div()
                            .pb(px(4.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(mono(p.text_primary, format!("▸ {}", ch.path), cx))
                            .when_some(badge, |d, b| d.child(b)),
                    );
                let diff_lines = unified_diff_lines(ch.before.as_deref(), ch.after.as_deref());
                if diff_lines.is_empty() {
                    file_card =
                        file_card.child(mono(p.text_secondary, "  （与当前内容一致，无变更）", cx));
                } else {
                    for dl in diff_lines.iter().take(80) {
                        file_card = file_card.child(diff_line_row(p, dl.kind, &dl.text, cx));
                    }
                    if diff_lines.len() > 80 {
                        file_card = file_card.child(mono(
                            p.text_secondary,
                            format!("… 其余 {} 行已省略", diff_lines.len() - 80),
                            cx,
                        ));
                    }
                }
                diff_box = diff_box.child(file_card);
            }
        }

        div()
            .w(px(size::DRAWER_W))
            .flex_none()
            .h_full()
            .flex()
            .flex_col()
            .bg(c(p.elevated))
            .border_l_1()
            .border_color(c(p.hairline))
            .child(
                div()
                    .px(px(20.))
                    .py(px(16.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .border_b_1()
                    .border_color(c(p.hairline))
                    .child(text(type_scale::GROUP, p.text_primary, pid.to_string()))
                    .child(
                        Button::new("close-agent-preview")
                            .icon(IconName::Close)
                            .ghost()
                            .compact()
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
                    .px(px(20.))
                    .py(px(14.))
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .child(
                        Button::new("agent-cancel")
                            .label("关闭")
                            .ghost()
                            .on_click(cx.listener(|this, _, _, cx| {
                                if let Some(live) = &mut this.live {
                                    live.agent_preview = None;
                                }
                                cx.notify();
                            })),
                    )
                    .when(has_changes, |d| {
                        d.child(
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
                        )
                    }),
            )
    }
}

struct AgentsMdEditorSheet {
    tx: UnboundedSender<Command>,
    path_display: String,
    editor: Entity<TextareaState>,
}

fn open_agents_md_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    path_display: String,
    initial_content: String,
) {
    let editor = cx.new(|cx| {
        TextareaState::new(window, cx)
            .rows(18)
            .default_value(initial_content)
            .placeholder(
                "# Global Agent Instructions\n\n在此输入跨 Agent 共享的指令规则与开发约束…",
            )
    });
    let focus_target = editor.clone();
    let view = cx.new(|_| AgentsMdEditorSheet {
        tx,
        path_display,
        editor,
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(640.))
            .overlay_closable(false)
            .title("编辑全局指令规则（AGENTS.md）")
            .child(view.clone())
    });
}

impl Render for AgentsMdEditorSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let muted = cx.theme().muted_foreground;
        let is_empty = self.editor.read(cx).value().trim().is_empty();

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(
                div()
                    .text_sm()
                    .text_color(muted)
                    .child(format!(
                        "目标文件：{}（自动统一 LF 换行；保存后可通过各 Agent 卡片预览 Diff 落盘，或随跨设备同步推送）",
                        self.path_display
                    )),
            )
            .child(Textarea::new(&self.editor).h(px(380.)))
            .child(
                div()
                    .pt(px(6.))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(8.))
                    .child(div().when(is_empty, |d| {
                        d.child(
                            Button::new("agents-md-insert-template")
                                .label("插入推荐模板")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.editor.update(cx, |state, cx| {
                                        state.set_value(AGENTS_MD_TEMPLATE, window, cx);
                                    });
                                    cx.notify();
                                })),
                        )
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(Button::new("agents-md-cancel").label("取消").ghost().on_click(
                                |_, window, cx| {
                                    window.close_sheet(cx);
                                },
                            ))
                            .child(
                                Button::new("agents-md-save")
                                    .label("保存 AGENTS.md")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let content = this.editor.read(cx).value().to_string();
                                        let _ = this.tx.send(Command::SaveGlobalRules { content });
                                        window.close_sheet(cx);
                                    })),
                            ),
                    ),
            )
    }
}

struct AgentDefaultModelSheet {
    tx: UnboundedSender<Command>,
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
    gateway_default: Option<String>,
    available_models: Vec<String>,
    filter: Entity<InputState>,
    custom_model: Entity<InputState>,
    _filter_sub: Subscription,
}

#[allow(clippy::too_many_arguments)]
fn open_agent_model_sheet(
    window: &mut Window,
    cx: &mut App,
    tx: UnboundedSender<Command>,
    plugin_id: String,
    agent_name: String,
    policy: AgentSyncPolicy,
    gateway_default: Option<String>,
    available_models: Vec<String>,
) {
    let filter = cx
        .new(|cx| InputState::new(window, cx).placeholder("按关键词筛选 ZenPie 路由与供应商模型…"));
    let custom_model = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(policy.default_model.clone().unwrap_or_default())
            .placeholder("输入任意模型 ID 或联邦节点路由，如 office-gpu/claude-sonnet")
    });
    let focus_target = filter.clone();
    let title = format!("配置 {} 默认模型", agent_name);
    let view = cx.new(|cx: &mut Context<AgentDefaultModelSheet>| {
        let filter_sub = cx.subscribe_in(&filter, window, |_, _, event: &InputEvent, _, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        AgentDefaultModelSheet {
            tx,
            plugin_id,
            agent_name,
            policy,
            gateway_default,
            available_models,
            filter,
            custom_model,
            _filter_sub: filter_sub,
        }
    });
    let first = Rc::new(std::cell::Cell::new(true));
    window.open_sheet(cx, move |sheet, window, cx| {
        if first.replace(false) {
            focus_target.focus_handle(cx).focus(window, cx);
        }
        sheet
            .size(px(500.))
            .overlay_closable(true)
            .title(title.clone())
            .child(view.clone())
    });
}

impl AgentDefaultModelSheet {
    fn save_choice(&self, choice: Option<String>, window: &mut Window, cx: &mut Context<Self>) {
        let mut next = self.policy.clone();
        next.default_model = choice
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        let _ = self.tx.send(Command::SaveAgentSyncPolicy {
            plugin_id: self.plugin_id.clone(),
            policy: next,
        });
        window.close_sheet(cx);
    }
}

impl Render for AgentDefaultModelSheet {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fg = cx.theme().foreground;
        let muted = cx.theme().muted_foreground;
        let query = self.filter.read(cx).value().trim().to_lowercase();
        let current = self
            .policy
            .default_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let filtered: Vec<String> = self
            .available_models
            .iter()
            .filter(|m| query.is_empty() || m.to_lowercase().contains(&query))
            .cloned()
            .collect();
        let follow_label = match &self.gateway_default {
            Some(gw) => format!("跟随网关默认路由（{gw}）"),
            None => "跟随网关默认路由".to_string(),
        };

        let mut list = div()
            .id("agent-model-sheet-list")
            .max_h(px(300.))
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(6.))
            .child(
                Button::new("agent-model-sheet-follow")
                    .label(follow_label)
                    .compact()
                    .when(current.is_none(), |b| b.primary())
                    .when(current.is_some(), |b| b.outline())
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.save_choice(None, window, cx);
                    })),
            );

        if filtered.is_empty() {
            list = list.child(
                div()
                    .py(px(8.))
                    .text_sm()
                    .text_color(muted)
                    .child("暂无匹配的已发现模型，可直接在下方填写自定义模型 ID。"),
            );
        } else {
            for (idx, model_id) in filtered.into_iter().enumerate() {
                let is_selected = current == Some(model_id.as_str());
                let is_gw = self.gateway_default.as_deref() == Some(model_id.as_str());
                let label = if is_gw {
                    format!("{model_id}（网关默认）")
                } else {
                    model_id.clone()
                };
                let picked = model_id.clone();
                list = list.child(
                    Button::new(SharedString::from(format!("agent-model-opt-{idx}")))
                        .label(label)
                        .compact()
                        .when(is_selected, |b| b.primary())
                        .when(!is_selected, |b| b.outline())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.save_choice(Some(picked.clone()), window, cx);
                        })),
                );
            }
        }

        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(4.))
            .child(div().text_sm().text_color(muted).child(format!(
                "仅影响 {} 的默认模型配置，不会改动网关全局默认路由。",
                self.agent_name
            )))
            .child(Input::new(&self.filter))
            .child(list)
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(cx.theme().border)
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_sm()
                            .text_color(fg)
                            .child("或直接指定自定义模型 ID"),
                    )
                    .child(Input::new(&self.custom_model))
                    .child(
                        div()
                            .flex()
                            .justify_end()
                            .gap(px(8.))
                            .child(
                                Button::new("agent-model-sheet-cancel")
                                    .label("取消")
                                    .ghost()
                                    .on_click(|_, window, cx| window.close_sheet(cx)),
                            )
                            .child(
                                Button::new("agent-model-sheet-apply-custom")
                                    .label("应用自定义模型")
                                    .primary()
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let val = this.custom_model.read(cx).value().to_string();
                                        this.save_choice(Some(val), window, cx);
                                    })),
                            ),
                    ),
            )
    }
}
