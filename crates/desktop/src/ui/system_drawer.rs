//! ZenPie 低频系统抽屉视图（`SystemDrawerView`）。
//!
//! 遵循 `PRODUCT.md`（低频高级选项默认折叠）与 `DESIGN.md`（不新增第 4 个顶层页签）：
//! - 仅在 `store.model().system_drawer` 为 `Some(section)` 时渲染 468px 右侧 `DetailDrawer`；
//! - 顶部通过 `SegmentedUnderline` 在 6 个低频分区间原地切换：`插件` / `网络` / `日志` / `同步` / `联邦` / `更新`；
//! - 内置 MCP / Skills Hub 开关（ADR-0014）、Stage 0 插件权限 Diff 审批面板（`ApprovalDialogModel`）、
//!   网络代理探测、诊断日志尾部只读预览、跨设备 Git 同步、多节点联邦安全域与 OTA 更新全部接入 `DesktopStore`。

use std::fmt;

use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window, div, px,
};
use zenpie_api::{NetworkZone, PeerHealth, SyncResolutionChoice};
use zenpie_x::ota::UpdateState;

use crate::plugins::ApprovalDialogModel;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{DetailDrawer, SegmentItem, SegmentedUnderline, StatusTone, ZpButton};
use crate::ui::state::{DangerAction, DesktopStore, SystemSection};

/// 468px 低频系统抽屉视图（观察 `Entity<DesktopStore>`，仅在 `system_drawer` 打开时渲染）。
pub struct SystemDrawerView {
    store: Entity<DesktopStore>,
    _subscriptions: Vec<Subscription>,
}

impl fmt::Debug for SystemDrawerView {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SystemDrawerView").finish()
    }
}

impl SystemDrawerView {
    /// 创建低频系统抽屉视图并订阅 `DesktopStore` 状态变更。
    pub fn new(store: Entity<DesktopStore>, cx: &mut Context<Self>) -> Self {
        let sub = cx.observe(&store, |_, _, cx| {
            cx.notify();
        });
        Self {
            store,
            _subscriptions: vec![sub],
        }
    }

    /// 返回当前打开的系统抽屉分区（未打开时返回 `None`）。
    pub fn active_section(&self, cx: &App) -> Option<SystemSection> {
        self.store.read(cx).model().system_drawer
    }

    fn render_section_tabs(
        &self,
        active: SystemSection,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let model = self.store.read(cx).model();
        let has_plugin_notice =
            model.pending_approval().is_some() || model.local_plugins().update_count > 0;
        let has_sync_conflict = !model.sync_status().conflicts.is_empty();

        let items: Vec<SegmentItem> = SystemSection::ALL
            .into_iter()
            .map(|sec| {
                let mut item = SegmentItem::new(sec.id(), section_short_label(sec));
                match sec {
                    SystemSection::Plugins if has_plugin_notice => {
                        item = item.status_dot(StatusTone::Warn);
                    }
                    SystemSection::Sync if has_sync_conflict => {
                        item = item.status_dot(StatusTone::Err);
                    }
                    _ => {}
                }
                item
            })
            .collect();

        let store = self.store.clone();
        SegmentedUnderline::new("system-drawer-section-tabs", items, active.id()).on_select(
            move |id: &SharedString, _, cx| {
                if let Some(target) = section_from_id(id.as_ref()) {
                    store.update(cx, |s, cx| s.open_system_drawer(target, cx));
                }
            },
        )
    }

    fn render_plugins_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let mcp_enabled = model.is_mcp_enabled();
        let skills_enabled = model.is_skills_enabled();
        let approval = model.pending_approval().cloned();
        let installed = model.local_plugins().installed.clone();
        let slots = model.local_plugins().exclusive_slots.clone();
        let syncing = model.is_catalog_syncing();

        let store_mcp = self.store.clone();
        let store_skills = self.store.clone();
        let store_sync = self.store.clone();

        // 1. 内置核心中枢（ADR-0014）
        let hubs_section = v_flex()
            .gap(tokens.spacing.sm)
            .child(section_heading("内置核心中枢", cx))
            .child(
                v_flex()
                    .w_full()
                    .border_t_1()
                    .border_color(c.line)
                    .child(hub_toggle_row(
                        "system-hub-mcp",
                        "内置 MCP Hub",
                        "mcp-hub · 远程服务与内置联网搜索",
                        mcp_enabled,
                        move |next, cx| {
                            store_mcp.update(cx, |s, cx| s.set_mcp_enabled(next, cx));
                        },
                        cx,
                    ))
                    .child(hub_toggle_row(
                        "system-hub-skills",
                        "内置 Skills Hub",
                        "skills-hub · 本机技能索引与按 Agent 隔离",
                        skills_enabled,
                        move |next, cx| {
                            store_skills.update(cx, |s, cx| s.set_skills_enabled(next, cx));
                        },
                        cx,
                    )),
            );

        // 2. Stage 0 权限 Diff 审批确认面板（ApprovalDialogModel）
        let approval_panel = approval
            .as_ref()
            .map(|dialog| self.render_approval_panel(dialog, cx).into_any_element());

        // 3. 本地已装插件清单
        let mut installed_section = v_flex().gap(tokens.spacing.sm).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(section_heading(
                    format!("本地已装插件（{}）", installed.len()),
                    cx,
                ))
                .child(
                    ZpButton::new("system-plugins-sync")
                        .small()
                        .label(if syncing {
                            "同步中…"
                        } else {
                            "同步索引"
                        })
                        .disabled(syncing)
                        .on_click(move |_, _, cx| {
                            store_sync.update(cx, |s, cx| s.sync_plugins(true, true, cx));
                        }),
                ),
        );

        if installed.is_empty() {
            installed_section = installed_section.child(
                div()
                    .py(tokens.spacing.md)
                    .px(tokens.spacing.md)
                    .bg(c.bench)
                    .rounded(tokens.radius.sm)
                    .border_1()
                    .border_color(c.line)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前仅运行内置核心中枢，尚未安装额外外部插件"),
            );
        } else {
            let mut list = v_flex().w_full().border_t_1().border_color(c.line);
            for plugin in installed {
                let plugin_id = plugin.id.clone();
                let host = plugin.host;
                let enabled = plugin.enabled;
                let danger = DangerAction::RemovePlugin {
                    id: plugin_id.clone(),
                    host,
                };
                let armed = model.is_danger_armed(&danger);
                let remove_label = if armed {
                    danger.confirm_label()
                } else {
                    "卸载"
                };

                let store_toggle = self.store.clone();
                let id_toggle = plugin_id.clone();
                let store_rollback = self.store.clone();
                let id_rollback = plugin_id.clone();
                let store_remove = self.store.clone();

                list = list.child(
                    v_flex()
                        .id(SharedString::from(format!(
                            "system-plugin-row-{}-{}",
                            host.label(),
                            plugin_id
                        )))
                        .w_full()
                        .py(tokens.spacing.sm)
                        .border_b_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink)
                                                .zp_text(tokens.typography.name, &fonts)
                                                .child(plugin.name),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .child(format!(
                                                    "{} · v{} · {} · {}",
                                                    plugin_id,
                                                    plugin.version,
                                                    host.label(),
                                                    plugin.kind
                                                )),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_color(if plugin.active { c.ink_2 } else { c.ink_3 })
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(plugin.state_label),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_end()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-plugin-toggle-{plugin_id}"
                                    )))
                                    .small()
                                    .label(if enabled { "停用" } else { "启用" })
                                    .on_click(
                                        move |_, _, cx| {
                                            store_toggle.update(cx, |s, cx| {
                                                s.set_plugin_enabled(
                                                    id_toggle.clone(),
                                                    host,
                                                    !enabled,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .when(plugin.can_rollback, |this| {
                                    this.child(
                                        ZpButton::new(SharedString::from(format!(
                                            "system-plugin-rollback-{plugin_id}"
                                        )))
                                        .ghost()
                                        .small()
                                        .label("回退版本")
                                        .on_click(
                                            move |_, _, cx| {
                                                store_rollback.update(cx, |s, cx| {
                                                    s.rollback_plugin(
                                                        id_rollback.clone(),
                                                        host,
                                                        cx,
                                                    );
                                                });
                                            },
                                        ),
                                    )
                                })
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-plugin-remove-{plugin_id}"
                                    )))
                                    .danger()
                                    .small()
                                    .confirm_pending(armed)
                                    .label(remove_label)
                                    .on_click(
                                        move |_, _, cx| {
                                            store_remove.update(cx, |s, cx| {
                                                s.trigger_danger_action(danger.clone(), cx);
                                            });
                                        },
                                    ),
                                ),
                        ),
                );
            }
            installed_section = installed_section.child(list);
        }

        // 4. 独占能力槽位
        let slots_section = if slots.is_empty() {
            None
        } else {
            let mut box_el = v_flex().w_full().border_t_1().border_color(c.line);
            for slot in slots {
                let active_text = slot.active_id.unwrap_or_else(|| "内置默认".to_string());
                box_el = box_el.child(
                    h_flex()
                        .w_full()
                        .h(tokens.height.dense_row)
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .text_color(c.ink_2)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(format!("{} ({})", slot.slot, slot.host.label())),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(active_text),
                        ),
                );
            }
            Some(
                v_flex()
                    .gap(tokens.spacing.sm)
                    .child(section_heading("独占槽位", cx))
                    .child(box_el),
            )
        };

        v_flex()
            .id("system-section-plugins")
            .w_full()
            .gap(tokens.spacing.lg)
            .child(hubs_section)
            .when_some(approval_panel, |this, panel| this.child(panel))
            .child(installed_section)
            .when_some(slots_section, |this, s| this.child(s))
    }

    fn render_approval_panel(
        &self,
        dialog: &ApprovalDialogModel,
        cx: &App,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let (bg, border, title_color) = if dialog.high_risk_amber {
            (c.warn_soft, c.warn_line, c.warn)
        } else {
            (c.bench, c.line_strong, c.ink)
        };

        let version_transition = match &dialog.from_version {
            Some(from) => format!("v{from} -> v{}", dialog.to_version),
            None => format!("首次安装 v{}", dialog.to_version),
        };
        let sha_short = truncate_sha(&dialog.new_combined_sha256);

        let store_confirm = self.store.clone();
        let store_cancel = self.store.clone();

        let mut panel = v_flex()
            .id(SharedString::from(format!(
                "system-approval-panel-{}",
                dialog.plugin_id
            )))
            .w_full()
            .p(tokens.spacing.md)
            .bg(bg)
            .rounded(tokens.radius.md)
            .border_1()
            .border_color(border)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .when(dialog.high_risk_amber, |this| {
                        this.child(div().size(px(5.0)).bg(c.warn))
                    })
                    .child(
                        div()
                            .text_color(title_color)
                            .zp_text(tokens.typography.name, &fonts)
                            .child(format!("Stage 0 权限 Diff 审批 · {}", dialog.plugin_id)),
                    ),
            )
            .child(
                div()
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(dialog.permission_summary()),
            )
            .child(kv_row("版本变更", version_transition, true, cx))
            .child(kv_row("执行形态", dialog.kind.clone(), true, cx))
            .child(kv_row("联合 SHA-256", sha_short, true, cx))
            .child(kv_row("来源仓库", dialog.repository.clone(), true, cx));

        if !dialog.permission_diffs.is_empty() {
            let mut diff_list = v_flex()
                .w_full()
                .border_t_1()
                .border_color(border)
                .pt(tokens.spacing.sm)
                .gap(tokens.spacing.xs);
            for line in &dialog.permission_diffs {
                diff_list = diff_list.child(
                    h_flex()
                        .w_full()
                        .items_start()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.warn)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(format!("+ {}", line.category)),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(line.value.clone()),
                        ),
                );
            }
            panel = panel.child(diff_list);
        }

        panel.child(
            h_flex()
                .w_full()
                .pt(tokens.spacing.xs)
                .items_center()
                .justify_end()
                .gap(tokens.spacing.sm)
                .child(
                    ZpButton::new("system-approval-cancel")
                        .ghost()
                        .small()
                        .label("取消")
                        .on_click(move |_, _, cx| {
                            store_cancel.update(cx, |s, cx| {
                                let _ = s.handle_escape(cx);
                            });
                        }),
                )
                .child(
                    ZpButton::new("system-approval-confirm")
                        .primary()
                        .small()
                        .label(dialog.primary_action)
                        .on_click(move |_, _, cx| {
                            store_confirm.update(cx, |s, cx| s.confirm_plugin_approval(cx));
                        }),
                ),
        )
    }

    fn render_network_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let cfg = model.network_config().clone();
        let testing = model.is_network_testing();
        let test_result = model.network_test_result().cloned();
        let is_lit = model.is_event_lit("network:proxy", model.now_ms());

        let mode_items = vec![
            SegmentItem::new("system", "跟随系统"),
            SegmentItem::new("custom", "自定义代理"),
            SegmentItem::new("direct", "直连"),
        ];

        let active_mode = match cfg.mode.as_str() {
            "custom" => "custom",
            "direct" => "direct",
            _ => "system",
        };
        let cfg_for_mode = cfg.clone();
        let store_mode = self.store.clone();
        let mode_selector = SegmentedUnderline::new("system-network-mode", mode_items, active_mode)
            .on_select(move |mode: &SharedString, _, cx| {
                let mut next = cfg_for_mode.clone();
                next.mode = mode.to_string();
                store_mode.update(cx, |s, cx| s.save_network_config(next, cx));
            });

        let effective_source = cfg
            .effective_source
            .clone()
            .unwrap_or_else(|| network_mode_label(&cfg.mode).to_string());
        let effective_proxy = cfg
            .effective_proxy
            .clone()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| "无（直连）".to_string());

        let mut status_block = v_flex()
            .gap(tokens.spacing.sm)
            .child(section_heading("本机代理配置", cx))
            .child(mode_selector)
            .child(kv_row("代理模式", network_mode_label(&cfg.mode), false, cx))
            .child(kv_row("生效来源", effective_source, true, cx))
            .child(kv_row("生效代理", effective_proxy, true, cx));

        if let Some(ref p) = cfg.http_proxy
            && !p.trim().is_empty()
        {
            status_block = status_block.child(kv_row("HTTP 代理", p.clone(), true, cx));
        }
        if let Some(ref p) = cfg.https_proxy
            && !p.trim().is_empty()
        {
            status_block = status_block.child(kv_row("HTTPS 代理", p.clone(), true, cx));
        }
        if let Some(ref p) = cfg.all_proxy
            && !p.trim().is_empty()
        {
            status_block = status_block.child(kv_row("全局代理", p.clone(), true, cx));
        }
        if !cfg.no_proxy.trim().is_empty() {
            status_block = status_block.child(kv_row("绕过规则", cfg.no_proxy.clone(), true, cx));
        }

        let store_test = self.store.clone();
        let test_section = v_flex()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(section_heading("连通性探测", cx))
                    .child(
                        ZpButton::new("system-network-test")
                            .small()
                            .label(if testing {
                                "探测中…"
                            } else {
                                "测试代理连通"
                            })
                            .disabled(testing)
                            .on_click(move |_, _, cx| {
                                store_test.update(cx, |s, cx| s.test_network_proxy(None, None, cx));
                            }),
                    ),
            )
            .child(match test_result {
                Some(Ok(res)) => {
                    let tone_color = if is_lit { c.live } else { c.ink };
                    v_flex()
                        .id("system-network-test-ok")
                        .p(tokens.spacing.md)
                        .bg(c.bench)
                        .rounded(tokens.radius.sm)
                        .border_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .items_center()
                                .gap(tokens.spacing.xs)
                                .when(is_lit, |this| this.child(div().size(px(4.0)).bg(c.live)))
                                .child(
                                    div()
                                        .text_color(tone_color)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(format!(
                                            "HTTP {} · {}ms",
                                            res.status, res.latency_ms
                                        )),
                                ),
                        )
                        .child(kv_row("探测目标", res.test_url, true, cx))
                        .child(kv_row("生效链路", res.source, true, cx))
                        .into_any_element()
                }
                Some(Err(err)) => v_flex()
                    .id("system-network-test-err")
                    .p(tokens.spacing.md)
                    .bg(c.err_soft)
                    .rounded(tokens.radius.sm)
                    .border_1()
                    .border_color(c.err_line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(div().size(px(4.0)).bg(c.err))
                            .child(
                                div()
                                    .text_color(c.err)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("代理探测失败"),
                            ),
                    )
                    .child(
                        div()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(err),
                    )
                    .into_any_element(),
                None => div()
                    .py(tokens.spacing.sm)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未执行代理连通性探测")
                    .into_any_element(),
            });

        v_flex()
            .id("system-section-network")
            .w_full()
            .gap(tokens.spacing.lg)
            .child(status_block)
            .child(test_section)
    }

    fn render_logs_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let files = model.log_files().to_vec();
        let loading = model.is_log_tail_loading();
        let current_tail = model
            .log_tail()
            .map(|(f, t)| (f.to_string(), t.to_string()));
        let live_logs = model.logs().to_vec();

        let refresh_target_file = current_tail
            .as_ref()
            .map(|(f, _)| f.clone())
            .or_else(|| files.first().map(|f| f.name.clone()));

        let store_open_dir = self.store.clone();
        let store_refresh = self.store.clone();

        let header = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(section_heading("日志文件", cx))
                    .child(
                        div()
                            .truncate()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child("~/.zenpie/logs/"),
                    ),
            )
            .child(
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        ZpButton::new("system-logs-open-dir")
                            .ghost()
                            .small()
                            .label("打开目录")
                            .on_click(move |_, _, cx| {
                                store_open_dir.update(cx, |s, cx| s.open_logs_dir(cx));
                            }),
                    )
                    .child(
                        ZpButton::new("system-logs-refresh")
                            .small()
                            .label("刷新日志")
                            .on_click(move |_, _, cx| {
                                store_refresh.update(cx, |s, cx| {
                                    s.open_system_drawer(SystemSection::Logs, cx);
                                    if let Some(ref file) = refresh_target_file {
                                        s.load_log_tail(file.clone(), 200, cx);
                                    }
                                });
                            }),
                    ),
            );

        let files_list = if files.is_empty() {
            div()
                .py(tokens.spacing.sm)
                .text_color(c.ink_3)
                .zp_text(tokens.typography.body, &fonts)
                .child("目录中暂无持久化日志文件")
                .into_any_element()
        } else {
            let selected_file = current_tail.as_ref().map(|(f, _)| f.as_str());
            let mut list = v_flex().w_full().border_t_1().border_color(c.line);
            for file in &files {
                let is_active = selected_file == Some(file.name.as_str());
                let file_name = file.name.clone();
                let store_tail = self.store.clone();
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("system-log-file-{}", file.name)))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .px(tokens.spacing.sm)
                        .bg(if is_active { c.bench } else { c.slab })
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .hover(move |s| s.bg(c.hover))
                        .on_click(move |_, _, cx| {
                            store_tail
                                .update(cx, |s, cx| s.load_log_tail(file_name.clone(), 200, cx));
                        })
                        .child(
                            div()
                                .truncate()
                                .text_color(if is_active { c.ink } else { c.ink_2 })
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(file.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(format_bytes(file.size_bytes)),
                        ),
                );
            }
            list.into_any_element()
        };

        let (preview_title, preview_body) = if loading {
            ("尾部预览".to_string(), "正在加载日志尾部…".to_string())
        } else if let Some((name, content)) = current_tail {
            let text = if content.trim().is_empty() {
                "文件当前为空".to_string()
            } else {
                content
            };
            (format!("尾部预览 · {name}"), text)
        } else if !live_logs.is_empty() {
            let formatted = live_logs
                .iter()
                .rev()
                .take(40)
                .rev()
                .map(|entry| {
                    format!(
                        "[{}] {} {}: {}",
                        entry.level.to_uppercase(),
                        entry.plugin,
                        entry.target,
                        entry.message
                    )
                })
                .collect::<Vec<_>>()
                .join("\n");
            ("实时网关日志".to_string(), formatted)
        } else {
            (
                "尾部预览".to_string(),
                "点击上方日志文件或「刷新日志」查看尾部输出".to_string(),
            )
        };

        let tail_preview = v_flex()
            .gap(tokens.spacing.xs)
            .child(section_heading(preview_title, cx))
            .child(
                div()
                    .id("system-logs-tail-preview")
                    .w_full()
                    .min_h(px_to_rems(160.0))
                    .max_h(px_to_rems(280.0))
                    .overflow_y_scrollbar()
                    .p(tokens.spacing.md)
                    .bg(c.bench)
                    .rounded(tokens.radius.sm)
                    .border_1()
                    .border_color(c.line)
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.mono, &fonts)
                    .child(preview_body),
            );

        v_flex()
            .id("system-section-logs")
            .w_full()
            .gap(tokens.spacing.lg)
            .child(header)
            .child(files_list)
            .child(tail_preview)
    }

    fn render_sync_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let sync = self.store.read(cx).model().sync_status().clone();

        let status_text = if sync.enabled {
            "已启用"
        } else {
            "未启用"
        };
        let git_text = if sync.git_available {
            sync.git_version
                .clone()
                .unwrap_or_else(|| "可用".to_string())
        } else {
            "未检测到系统 git".to_string()
        };
        let remote_text = if sync.config.remote_url.trim().is_empty() {
            "未配置私有仓库".to_string()
        } else {
            sync.config.remote_url.clone()
        };
        let branch_text = if sync.config.branch.trim().is_empty() {
            "main".to_string()
        } else {
            sync.config.branch.clone()
        };
        let last_commit = sync
            .last_synced_commit
            .as_deref()
            .map(truncate_sha)
            .unwrap_or_else(|| "尚未同步".to_string());

        let store_fetch = self.store.clone();
        let store_pull = self.store.clone();
        let store_push = self.store.clone();

        let actions_bar = h_flex()
            .w_full()
            .items_center()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("system-sync-fetch")
                    .small()
                    .label("检查远端")
                    .on_click(move |_, _, cx| {
                        store_fetch.update(cx, |s, cx| s.sync_fetch(cx));
                    }),
            )
            .child(
                ZpButton::new("system-sync-pull")
                    .small()
                    .label("拉取同步")
                    .on_click(move |_, _, cx| {
                        store_pull.update(cx, |s, cx| s.sync_pull(true, cx));
                    }),
            )
            .child(
                ZpButton::new("system-sync-push")
                    .primary()
                    .small()
                    .label("推送同步")
                    .on_click(move |_, _, cx| {
                        store_push.update(cx, |s, cx| s.sync_push(None, cx));
                    }),
            );

        let mut summary = v_flex()
            .gap(tokens.spacing.sm)
            .child(section_heading("跨设备 Git 同步", cx))
            .child(kv_row("同步状态", status_text, false, cx))
            .child(kv_row("系统 Git", git_text, true, cx))
            .child(kv_row("私有仓库", remote_text, true, cx))
            .child(kv_row("分支", branch_text, true, cx))
            .child(kv_row("最近提交", last_commit, true, cx))
            .child(kv_row(
                "变更队列",
                format!(
                    "待推送 {} · 待拉取 {} · 冲突 {}",
                    sync.local_ahead.len(),
                    sync.remote_ahead.len(),
                    sync.conflicts.len()
                ),
                true,
                cx,
            ))
            .child(actions_bar);

        if !sync.conflicts.is_empty() {
            let mut conflicts_box = v_flex()
                .id("system-sync-conflicts")
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .child(div().size(px(4.0)).bg(c.err))
                        .child(
                            div()
                                .text_color(c.err)
                                .zp_text(tokens.typography.headline, &fonts)
                                .child(format!("待逐项裁决冲突（{}）", sync.conflicts.len())),
                        ),
                );
            for conflict in sync.conflicts {
                let path_keep = conflict.path.clone();
                let path_accept = conflict.path.clone();
                let store_keep = self.store.clone();
                let store_accept = self.store.clone();
                conflicts_box = conflicts_box.child(
                    v_flex()
                        .id(SharedString::from(format!(
                            "system-sync-conflict-{}",
                            conflict.path
                        )))
                        .p(tokens.spacing.sm)
                        .bg(c.err_soft)
                        .rounded(tokens.radius.sm)
                        .border_1()
                        .border_color(c.err_line)
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .truncate()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(conflict.path),
                        )
                        .child(
                            h_flex()
                                .items_center()
                                .justify_end()
                                .gap(tokens.spacing.xs)
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-sync-keep-{path_keep}"
                                    )))
                                    .small()
                                    .label("保留本机")
                                    .on_click(
                                        move |_, _, cx| {
                                            store_keep.update(cx, |s, cx| {
                                                s.sync_resolve(
                                                    path_keep.clone(),
                                                    SyncResolutionChoice::KeepLocal,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-sync-accept-{path_accept}"
                                    )))
                                    .small()
                                    .label("采纳远端")
                                    .on_click(
                                        move |_, _, cx| {
                                            store_accept.update(cx, |s, cx| {
                                                s.sync_resolve(
                                                    path_accept.clone(),
                                                    SyncResolutionChoice::AcceptRemote,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ),
                );
            }
            summary = summary.child(conflicts_box);
        }

        v_flex()
            .id("system-section-sync")
            .w_full()
            .gap(tokens.spacing.lg)
            .child(summary)
    }

    fn render_federation_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let gw = model.gateway_status().cloned();
        let peers = model.peers().to_vec();
        let zones = model.zone_profiles().to_vec();

        let (local_id, local_zone, inference_addr) = match gw {
            Some(status) => (
                status.instance_id,
                status.zone.label().to_string(),
                status.inference_addr,
            ),
            None => (
                "local".to_string(),
                NetworkZone::Local.label().to_string(),
                "127.0.0.1:3625".to_string(),
            ),
        };

        let local_section = v_flex()
            .gap(tokens.spacing.sm)
            .child(section_heading("本机节点", cx))
            .child(kv_row("节点标识", local_id, true, cx))
            .child(kv_row("安全域", local_zone, false, cx))
            .child(kv_row("推理监听", inference_addr, true, cx));

        let mut peers_section = v_flex()
            .gap(tokens.spacing.sm)
            .child(section_heading(format!("对等节点（{}）", peers.len()), cx));

        if peers.is_empty() {
            peers_section = peers_section.child(
                div()
                    .py(tokens.spacing.md)
                    .px(tokens.spacing.md)
                    .bg(c.bench)
                    .rounded(tokens.radius.sm)
                    .border_1()
                    .border_color(c.line)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未关联内网或远端联邦节点"),
            );
        } else {
            let mut list = v_flex().w_full().border_t_1().border_color(c.line);
            for peer in peers {
                let peer_id = peer.id.clone();
                let (health_label, health_color, show_cue) = match peer.health {
                    PeerHealth::Online => ("在线", c.live, true),
                    PeerHealth::Degraded => ("降级", c.warn, true),
                    PeerHealth::Unreachable | _ => ("不可达", c.err, true),
                };
                let danger = DangerAction::RemovePeer {
                    id: peer_id.clone(),
                };
                let armed = model.is_danger_armed(&danger);
                let remove_label = if armed {
                    danger.confirm_label()
                } else {
                    "移除节点"
                };

                let store_probe = self.store.clone();
                let id_probe = peer_id.clone();
                let store_remove = self.store.clone();

                let latency_str = peer
                    .latency_ms
                    .map(|ms| format!("{ms}ms"))
                    .unwrap_or_else(|| "—".to_string());

                list = list.child(
                    v_flex()
                        .id(SharedString::from(format!("system-peer-row-{peer_id}")))
                        .w_full()
                        .py(tokens.spacing.sm)
                        .border_b_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink)
                                                .zp_text(tokens.typography.name, &fonts)
                                                .child(if peer.name.is_empty() {
                                                    peer_id.clone()
                                                } else {
                                                    peer.name
                                                }),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .child(format!(
                                                    "{} · {} · {}",
                                                    peer.zone.label(),
                                                    latency_str,
                                                    peer.inference_url
                                                )),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .when(show_cue, |this| {
                                            this.child(div().size(px(4.0)).bg(health_color))
                                        })
                                        .child(
                                            div()
                                                .text_color(health_color)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(health_label),
                                        ),
                                ),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(format!(
                                            "模型 {} · MCP 工具 {}",
                                            peer.model_count, peer.mcp_tool_count
                                        )),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-probe-{peer_id}"
                                            )))
                                            .small()
                                            .label("探测连通")
                                            .on_click(move |_, _, cx| {
                                                store_probe.update(cx, |s, cx| {
                                                    s.probe_peer(id_probe.clone(), cx);
                                                });
                                            }),
                                        )
                                        .child(
                                            ZpButton::new(SharedString::from(format!(
                                                "system-peer-remove-{peer_id}"
                                            )))
                                            .danger()
                                            .small()
                                            .confirm_pending(armed)
                                            .label(remove_label)
                                            .on_click(move |_, _, cx| {
                                                store_remove.update(cx, |s, cx| {
                                                    s.trigger_danger_action(danger.clone(), cx);
                                                });
                                            }),
                                        ),
                                ),
                        ),
                );
            }
            peers_section = peers_section.child(list);
        }

        let mut zones_section = v_flex()
            .gap(tokens.spacing.sm)
            .child(section_heading("安全域策略", cx));
        if zones.is_empty() {
            zones_section = zones_section.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("当前使用默认安全域隔离规则（本机 / 内网 / 远端）"),
            );
        } else {
            let mut list = v_flex().w_full().border_t_1().border_color(c.line);
            for zone in zones {
                let zones_desc = if zone.allowed_zones.is_empty() {
                    "不限安全域".to_string()
                } else {
                    zone.allowed_zones
                        .iter()
                        .map(|z| z.label())
                        .collect::<Vec<_>>()
                        .join(" / ")
                };
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("system-zone-{}", zone.id)))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .truncate()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.control, &fonts)
                                .child(if zone.label.is_empty() {
                                    zone.id
                                } else {
                                    zone.label
                                }),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(zones_desc),
                        ),
                );
            }
            zones_section = zones_section.child(list);
        }

        v_flex()
            .id("system-section-federation")
            .w_full()
            .gap(tokens.spacing.lg)
            .child(local_section)
            .child(peers_section)
            .child(zones_section)
    }

    fn render_updates_section(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();

        let current_version = model
            .gateway_status()
            .map(|s| format!("v{}", s.version))
            .unwrap_or_else(|| "v0.4.5".to_string());
        let autostart = model.is_autostart_enabled();
        let ota_state = model
            .ota()
            .map(|o| o.state.clone())
            .unwrap_or(UpdateState::Idle);

        let store_check = self.store.clone();
        let store_download = self.store.clone();
        let store_restart = self.store.clone();
        let store_autostart = self.store.clone();
        let store_cache = self.store.clone();
        let store_daemon = self.store.clone();

        let (ota_status_text, ota_tone, ota_action_el) = match ota_state {
            UpdateState::Idle => (
                "尚未检查更新".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-check")
                    .primary()
                    .small()
                    .label("检查更新")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Checking => (
                "正在检查新版本…".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-checking")
                    .small()
                    .label("检查中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::UpToDate => (
                "当前已是最新版本".to_string(),
                StatusTone::Live,
                ZpButton::new("system-ota-recheck")
                    .small()
                    .label("重新检查")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Available(offer) => {
                let ver = offer.version.clone();
                (
                    format!("发现新版本 v{ver}"),
                    StatusTone::Warn,
                    ZpButton::new("system-ota-download")
                        .primary()
                        .small()
                        .label("下载更新")
                        .on_click(move |_, _, cx| {
                            store_download.update(cx, |s, cx| s.ota_download(offer.clone(), cx));
                        })
                        .into_any_element(),
                )
            }
            UpdateState::Downloading { version } => (
                format!("正在下载 v{version} 并校验 SHA-256"),
                StatusTone::Neutral,
                ZpButton::new("system-ota-downloading")
                    .small()
                    .label("下载中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::Ready(prepared) => (
                format!("v{} 已校验就绪，重启后立即生效", prepared.version),
                StatusTone::Live,
                ZpButton::new("system-ota-apply")
                    .primary()
                    .small()
                    .label("重启并应用更新")
                    .on_click(move |_, _, cx| {
                        store_restart.update(cx, |s, cx| s.ota_restart_and_apply(cx));
                    })
                    .into_any_element(),
            ),
            UpdateState::Failed(err) => (
                format!("更新检查失败：{err}"),
                StatusTone::Err,
                ZpButton::new("system-ota-retry")
                    .small()
                    .label("重试检查")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check(cx));
                    })
                    .into_any_element(),
            ),
        };

        let status_color = match ota_tone {
            StatusTone::Neutral => c.ink_2,
            StatusTone::Live => c.live,
            StatusTone::Warn => c.warn,
            StatusTone::Err => c.err,
        };

        v_flex()
            .id("system-section-updates")
            .w_full()
            .gap(tokens.spacing.lg)
            .child(
                v_flex()
                    .gap(tokens.spacing.sm)
                    .child(section_heading("客户端与网关版本", cx))
                    .child(kv_row("当前版本", current_version, true, cx))
                    .child(
                        h_flex()
                            .w_full()
                            .p(tokens.spacing.md)
                            .bg(c.bench)
                            .rounded(tokens.radius.sm)
                            .border_1()
                            .border_color(c.line)
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(status_color)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child(ota_status_text),
                            )
                            .child(ota_action_el),
                    ),
            )
            .child(
                v_flex()
                    .gap(tokens.spacing.sm)
                    .child(section_heading("启动与维护", cx))
                    .child(
                        v_flex()
                            .w_full()
                            .border_t_1()
                            .border_color(c.line)
                            .child(
                                h_flex()
                                    .w_full()
                                    .h(tokens.height.dense_row)
                                    .border_b_1()
                                    .border_color(c.line)
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.control, &fonts)
                                            .child("开机自启"),
                                    )
                                    .child(
                                        ZpButton::new("system-autostart-toggle")
                                            .small()
                                            .label(if autostart {
                                                "关闭自启"
                                            } else {
                                                "开启自启"
                                            })
                                            .on_click(move |_, _, cx| {
                                                store_autostart.update(cx, |s, cx| {
                                                    s.set_autostart(!autostart, cx);
                                                });
                                            }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .w_full()
                                    .h(tokens.height.dense_row)
                                    .border_b_1()
                                    .border_color(c.line)
                                    .items_center()
                                    .justify_between()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div()
                                            .text_color(c.ink)
                                            .zp_text(tokens.typography.control, &fonts)
                                            .child("本地缓存与网关"),
                                    )
                                    .child(
                                        h_flex()
                                            .items_center()
                                            .gap(tokens.spacing.xs)
                                            .child(
                                                ZpButton::new("system-clear-cache")
                                                    .ghost()
                                                    .small()
                                                    .label("清理缓存")
                                                    .on_click(move |_, _, cx| {
                                                        store_cache
                                                            .update(cx, |s, cx| s.clear_cache(cx));
                                                    }),
                                            )
                                            .child(
                                                ZpButton::new("system-restart-daemon")
                                                    .small()
                                                    .label("重启网关")
                                                    .on_click(move |_, _, cx| {
                                                        store_daemon.update(cx, |s, cx| {
                                                            s.restart_daemon(cx);
                                                        });
                                                    }),
                                            ),
                                    ),
                            ),
                    ),
            )
    }
}

impl Render for SystemDrawerView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(section) = self.active_section(cx) else {
            return div().id("system-drawer-closed").into_any_element();
        };

        let subtitle = {
            let model = self.store.read(cx).model();
            match model.gateway_status() {
                Some(status) => format!("v{} · {}", status.version, status.inference_addr),
                None => "v0.4.5 · 本机系统选项".to_string(),
            }
        };

        let section_body = match section {
            SystemSection::Plugins => self.render_plugins_section(cx).into_any_element(),
            SystemSection::Network => self.render_network_section(cx).into_any_element(),
            SystemSection::Logs => self.render_logs_section(cx).into_any_element(),
            SystemSection::Sync => self.render_sync_section(cx).into_any_element(),
            SystemSection::Federation => self.render_federation_section(cx).into_any_element(),
            SystemSection::Updates => self.render_updates_section(cx).into_any_element(),
        };

        let store_close = self.store.clone();
        DetailDrawer::new("zenpie-system-drawer", section.label())
            .subtitle(subtitle)
            .on_close(move |_, _, cx| {
                store_close.update(cx, |s, cx| s.close_system_drawer(cx));
            })
            .child(self.render_section_tabs(section, cx))
            .child(section_body)
            .into_any_element()
    }
}

// ============================================================================
// 私有辅助函数
// ============================================================================

fn section_short_label(section: SystemSection) -> &'static str {
    match section {
        SystemSection::Plugins => "插件",
        SystemSection::Network => "网络",
        SystemSection::Logs => "日志",
        SystemSection::Sync => "同步",
        SystemSection::Federation => "联邦",
        SystemSection::Updates => "更新",
    }
}

fn section_from_id(id: &str) -> Option<SystemSection> {
    SystemSection::ALL.into_iter().find(|s| s.id() == id)
}

fn network_mode_label(mode: &str) -> &'static str {
    match mode {
        "custom" => "自定义代理",
        "direct" => "直连",
        _ => "跟随系统",
    }
}

fn truncate_sha(sha: &str) -> String {
    if sha.len() <= 16 {
        sha.to_string()
    } else {
        format!("{}…{}", &sha[..8], &sha[sha.len() - 6..])
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

fn section_heading(title: impl Into<SharedString>, cx: &App) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    div()
        .text_color(c.ink)
        .zp_text(tokens.typography.headline, &fonts)
        .child(title.into())
}

fn kv_row(
    key: &'static str,
    value: impl Into<SharedString>,
    mono: bool,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);
    let role = if mono {
        tokens.typography.mono
    } else {
        tokens.typography.control
    };

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(tokens.spacing.md)
        .child(
            div()
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child(key),
        )
        .child(
            div().flex_1().min_w_0().flex().justify_end().child(
                div()
                    .truncate()
                    .text_color(c.ink_2)
                    .zp_text(role, &fonts)
                    .child(value.into()),
            ),
        )
}

fn hub_toggle_row(
    id: &'static str,
    title: &'static str,
    subtitle: &'static str,
    enabled: bool,
    on_toggle: impl Fn(bool, &mut App) + 'static,
    cx: &App,
) -> impl IntoElement {
    let tokens = zp_tokens(cx);
    let c = tokens.colors;
    let fonts = zp_fonts(cx);

    h_flex()
        .id(id)
        .w_full()
        .h(tokens.height.list_row)
        .border_b_1()
        .border_color(c.line)
        .items_center()
        .justify_between()
        .gap(tokens.spacing.sm)
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .gap(tokens.spacing.xxs)
                .child(
                    div()
                        .truncate()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.name, &fonts)
                        .child(title),
                )
                .child(
                    div()
                        .truncate()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(subtitle),
                ),
        )
        .child(
            h_flex()
                .flex_shrink_0()
                .items_center()
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(if enabled { c.ink_2 } else { c.ink_3 })
                        .zp_text(tokens.typography.label, &fonts)
                        .child(if enabled { "已启用" } else { "已停用" }),
                )
                .child(
                    ZpButton::new(SharedString::from(format!("{id}-btn")))
                        .small()
                        .label(if enabled { "停用" } else { "启用" })
                        .on_click(move |_, _, cx| {
                            on_toggle(!enabled, cx);
                        }),
                ),
        )
}

// ============================================================================
// 单元测试与 GPUI 无头集成测试
// ============================================================================

#[cfg(test)]
mod tests {
    use gpui_kit::AppContext as _;
    use tokio::sync::mpsc::unbounded_channel;
    use zenpie_api::{CapabilityDiff, LogFileInfo, PeerInfo, PluginUpdateDiff, ZoneProfile};

    use super::*;
    use crate::demo::DemoMode;
    use crate::plugins::{InstalledPluginRow, LocalPluginsSnapshot, PluginHost};
    use crate::session::{Command, Update};
    use crate::theme::apply_theme;
    use crate::tokens::ThemeMode;
    use crate::ui::shell::NavTab;

    #[test]
    fn system_section_short_labels_and_helpers_are_consistent() {
        assert_eq!(SystemSection::ALL.len(), 6);
        for section in SystemSection::ALL {
            assert_eq!(section_from_id(section.id()), Some(section));
            assert!(!section_short_label(section).is_empty());
        }
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(2048), "2.0 KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(truncate_sha("abcdef1234567890fedcba"), "abcdef12…fedcba");
    }

    #[gpui_kit::test]
    fn system_drawer_renders_all_six_sections_cleanly_and_handles_hub_and_network_actions(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let store = cx.new(|cx| DesktopStore::new_demo(DemoMode::Normal, NavTab::Workbench, cx));
        let (view, vcx) = cx.add_window_view(|_, cx| SystemDrawerView::new(store.clone(), cx));

        vcx.update(|window, cx| {
            // 默认关闭态
            assert_eq!(view.read(cx).active_section(cx), None);
            window.draw(cx).clear(cx);

            // 依次打开并渲染全部 6 个低频分区
            for section in SystemSection::ALL {
                store.update(cx, |s, cx| s.open_system_drawer(section, cx));
                assert_eq!(view.read(cx).active_section(cx), Some(section));
                window.draw(cx).clear(cx);
            }

            // 插件分区：切换内置 MCP / Skills Hub 开关
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Plugins, cx);
                s.set_mcp_enabled(false, cx);
                s.set_skills_enabled(false, cx);
            });
            assert!(!store.read(cx).model().is_mcp_enabled());
            assert!(!store.read(cx).model().is_skills_enabled());
            window.draw(cx).clear(cx);

            // 网络分区：测试代理连通并产生 1.4s live 结果
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Network, cx);
                s.test_network_proxy(None, None, cx);
            });
            assert!(
                store
                    .read(cx)
                    .model()
                    .network_test_result()
                    .is_some_and(Result::is_ok)
            );
            window.draw(cx).clear(cx);

            // 关闭抽屉
            store.update(cx, |s, cx| s.close_system_drawer(cx));
            assert_eq!(view.read(cx).active_section(cx), None);
            window.draw(cx).clear(cx);
        });
    }

    #[gpui_kit::test]
    fn system_drawer_renders_live_approval_logs_peers_and_updates_in_dark_mode(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Dark, cx);
        });

        let (cmd_tx, mut cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        // 注入插件清单、Stage 0 权限 Diff 审批模型、日志文件、尾部内容、联邦节点与安全域
        let approval = ApprovalDialogModel::from_diff(
            PluginUpdateDiff {
                id: "provider-extra".into(),
                repository: "https://github.com/example/provider-extra".into(),
                from_version: Some("0.1.0".into()),
                to_version: "0.2.0".into(),
                old_combined_sha256: Some("000011112222333344445555".into()),
                new_combined_sha256: "aaaa1111222233334444bbbb".into(),
                package_sha256: "cccc1111222233334444dddd".into(),
                kind: "wasm".into(),
                kind_escalated: false,
                requires_individual_confirmation: true,
                added: CapabilityDiff {
                    http_allow_hosts: vec!["api.example.com".into()],
                    allow_private_network: false,
                    use_slots: vec!["provider".into()],
                    storage: true,
                    agent_paths: Vec::new(),
                    probe_binaries: Vec::new(),
                },
                capabilities: serde_json::Value::Null,
            },
            PluginHost::Gateway,
        );

        let local_plugins = LocalPluginsSnapshot {
            installed: vec![InstalledPluginRow {
                id: "provider-extra".into(),
                name: "Extra Provider".into(),
                version: "0.1.0".into(),
                kind: "wasm".into(),
                slots: vec!["provider".into()],
                host: PluginHost::Gateway,
                source: "official".into(),
                enabled: true,
                active: true,
                state_label: "运行中".into(),
                sha256: Some("0000111122223333".into()),
                update: None,
                can_rollback: true,
                pinned: false,
                pending_reasons: Vec::new(),
                capabilities: serde_json::Value::Null,
            }],
            exclusive_slots: Vec::new(),
            update_count: 1,
        };

        upd_tx
            .send(Update::LocalPlugins(local_plugins))
            .expect("send local plugins");
        upd_tx
            .send(Update::Approval(approval))
            .expect("send approval");
        upd_tx
            .send(Update::LogFiles(vec![LogFileInfo {
                name: "zenpied.log".into(),
                path: "~/.zenpie/logs/zenpied.log".into(),
                size_bytes: 4096,
                modified_at: 1_796_832_000,
            }]))
            .expect("send log files");
        upd_tx
            .send(Update::LogTail {
                file: "zenpied.log".into(),
                content: "2026-12-09 INFO zenpied ready\n".into(),
            })
            .expect("send log tail");
        upd_tx
            .send(Update::Peers(vec![PeerInfo {
                id: "corp-gpu".into(),
                name: "公司机房".into(),
                zone: NetworkZone::Intranet,
                inference_url: "https://gpu.internal:3625".into(),
                enabled: true,
                health: PeerHealth::Online,
                latency_ms: Some(14),
                model_count: 4,
                mcp_tool_count: 2,
                ..PeerInfo::default()
            }]))
            .expect("send peers");
        upd_tx
            .send(Update::ZoneProfiles(vec![ZoneProfile {
                id: "corp-only".into(),
                label: "仅内网".into(),
                allowed_zones: vec![NetworkZone::Local, NetworkZone::Intranet],
                allowed_envs: vec!["公司".into()],
            }]))
            .expect("send zone profiles");

        cx.run_until_parked();

        let (_view, vcx) = cx.add_window_view(|_, cx| SystemDrawerView::new(store.clone(), cx));
        vcx.update(|window, cx| {
            for section in SystemSection::ALL {
                store.update(cx, |s, cx| s.open_system_drawer(section, cx));
                window.draw(cx).clear(cx);
            }

            // 确认 Stage 0 权限审批应发出 Command::ConfirmApply
            store.update(cx, |s, cx| s.confirm_plugin_approval(cx));
            assert!(store.read(cx).model().pending_approval().is_none());
            window.draw(cx).clear(cx);
        });

        let mut saw_confirm = false;
        while let Ok(cmd) = cmd_rx.try_recv() {
            if matches!(cmd, Command::ConfirmApply { .. }) {
                saw_confirm = true;
            }
        }
        assert!(saw_confirm, "确认权限审批后应发送 Command::ConfirmApply");
    }
}
