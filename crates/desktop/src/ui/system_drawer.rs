//! ZenPie 低频系统抽屉视图（`SystemDrawerView`）。
//!
//! 遵循 `PRODUCT.md`（低频高级选项默认折叠）与 `DESIGN.md`（不新增第 4 个顶层页签）：
//! - 仅在 `store.model().system_drawer` 为 `Some(section)` 时渲染 468px 右侧 `DetailDrawer`；
//! - 顶部通过 `SegmentedUnderline` 在 6 个低频分区间原地淡入切换：`插件` / `网络` / `日志` / `同步` / `远程节点` / `更新`；
//! - 遵循 `The Jobs Rule` 与 `The Hairline Within Rule`：抽屉内全宽发丝线分区，零框中框卡片、零 `·` 拼接、零教学说明；
//! - 遵循 `The Status-Only Color Rule` 与 `The Real Event Rule`：静态健康态（`Online` / `UpToDate` / `Ready`）保持中性墨色，
//!   `live_fg` 严格保留给 1.4s 真实事件亮起并通过 `window.request_animation_frame()` 在活跃期平滑褪回（空闲零后台定时任务）；
//! - 遵循 `The Fixed Position Rule`：全部二次确认危险按钮、OTA 动作按钮（`116px`）、插件回退槽位与状态圆点槽位均固定占位，防止挤动相邻控件。

use std::fmt;
use std::ops::Range;
use std::rc::Rc;
use std::time::Instant;

use gpui_kit::component::scroll::Scrollbar;
use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, TestSupportExt as _,
    UniformListScrollHandle, Window, div, px, uniform_list,
};
use zenpie_api::{NetworkZone, PeerHealth, SyncResolutionChoice};
use zenpie_x::ota::UpdateState;

use crate::plugins::ApprovalDialogModel;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SegmentItem, SegmentedUnderline, StatusTone, ZpButton,
    smart_truncate_path,
};
use crate::ui::state::{DangerAction, DesktopModel, DesktopStore, SystemSection};

/// 468px 低频系统抽屉视图（观察 `Entity<DesktopStore>`，仅在 `system_drawer` 打开时渲染）。
pub struct SystemDrawerView {
    store: Entity<DesktopStore>,
    last_section: Option<SystemSection>,
    network_lit_started: Option<Instant>,
    log_scroll_handle: UniformListScrollHandle,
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
        let sub = cx.observe(&store, |this, store, cx| {
            this.sync_lit_events(&store, cx);
            cx.notify();
        });
        let initial_section = store.read(cx).model().system_drawer;
        let mut view = Self {
            store: store.clone(),
            last_section: initial_section,
            network_lit_started: None,
            log_scroll_handle: UniformListScrollHandle::new(),
            _subscriptions: vec![sub],
        };
        view.sync_lit_events(&store, cx);
        view
    }

    /// 返回当前打开的系统抽屉分区（未打开时返回 `None`）。
    pub fn active_section(&self, cx: &App) -> Option<SystemSection> {
        self.store.read(cx).model().system_drawer
    }

    /// 触发代理连通性测试并标记 1.4s `live` 褪色起算时刻（由 `request_animation_frame` 驱动，零后台定时器）。
    pub fn trigger_network_test(&mut self, cx: &mut Context<Self>) {
        self.network_lit_started = Some(Instant::now());
        self.store
            .update(cx, |s, cx| s.test_network_proxy(None, None, cx));
        cx.notify();
    }

    /// 返回 `network:proxy` 当前的 1.4s 亮起强度（`1.0` 刚触发 → `0.0` 褪回中性色）。
    pub fn network_lit_intensity(&self, model: &DesktopModel) -> f32 {
        if !model.is_demo() {
            return model.event_lit_intensity("network:proxy", model.now_ms());
        }
        let base_now = model.now_ms();
        let effective_now = self.network_lit_started.map_or(base_now, |started| {
            base_now.saturating_add(started.elapsed().as_millis() as u64)
        });
        model.event_lit_intensity("network:proxy", effective_now)
    }

    fn sync_lit_events(&mut self, store: &Entity<DesktopStore>, cx: &mut Context<Self>) {
        let is_lit = {
            let model = store.read(cx).model();
            model.is_event_lit("network:proxy", model.now_ms())
        };
        if is_lit {
            self.network_lit_started.get_or_insert_with(Instant::now);
        }
    }

    fn render_section_tabs(
        &self,
        active: SystemSection,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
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
        div()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .border_b_1()
            .border_color(c.line)
            .child(
                SegmentedUnderline::new("system-drawer-section-tabs", items, active.id())
                    .on_select(move |id: &SharedString, _, cx| {
                        if let Some(target) = section_from_id(id.as_ref()) {
                            store.update(cx, |s, cx| s.open_system_drawer(target, cx));
                        }
                    }),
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

        // 1. 内置能力（ADR-0014），全宽发丝线分区
        let hubs_section = v_flex()
            .w_full()
            .border_b_1()
            .border_color(c.line)
            .child(
                div()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.lg)
                    .pb(tokens.spacing.sm)
                    .child(section_heading("内置能力", cx)),
            )
            .child(hub_toggle_row(
                "system-hub-mcp",
                "内置 MCP Hub",
                "远程服务与内置联网搜索",
                mcp_enabled,
                move |next, cx| {
                    store_mcp.update(cx, |s, cx| s.set_mcp_enabled(next, cx));
                },
                cx,
            ))
            .child(hub_toggle_row(
                "system-hub-skills",
                "内置 Skills Hub",
                "本机技能索引与按 Agent 隔离",
                skills_enabled,
                move |next, cx| {
                    store_skills.update(cx, |s, cx| s.set_skills_enabled(next, cx));
                },
                cx,
            ));

        // 2. Stage 0 权限 Diff 审批确认区（全宽发丝线分区，无框中框）
        let approval_panel = approval
            .as_ref()
            .map(|dialog| self.render_approval_panel(dialog, cx).into_any_element());

        // 3. 本地已装插件清单
        let mut installed_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    h_flex()
                        .items_baseline()
                        .gap(tokens.spacing.xs)
                        .child(section_heading("本地已装插件", cx))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(installed.len().to_string()),
                        ),
                )
                .child(
                    ZpButton::new("system-plugins-sync")
                        .small()
                        .fixed_width(px(76.0))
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
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未安装外部插件"),
            );
        } else {
            let mut list = v_flex().w_full();
            for plugin in installed {
                let plugin_id = plugin.id.clone();
                let host = plugin.host;
                let enabled = plugin.enabled;
                let danger = DangerAction::RemovePlugin {
                    id: plugin_id.clone(),
                    host,
                };
                let armed = model.is_danger_armed(&danger);
                let remove_label = if armed { "确认卸载" } else { "卸载" };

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
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .border_t_1()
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
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_color(c.ink)
                                                .zp_text(tokens.typography.name, &fonts)
                                                .child(plugin.name),
                                        )
                                        .child(
                                            h_flex()
                                                .min_w_0()
                                                .items_baseline()
                                                .gap(tokens.spacing.sm)
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.mono, &fonts)
                                                        .child(plugin_id.clone()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.mono, &fonts)
                                                        .zp_tabular_nums()
                                                        .child(format!("v{}", plugin.version)),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.label, &fonts)
                                                        .child(host.label()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.mono, &fonts)
                                                        .child(plugin.kind),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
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
                                .gap(tokens.spacing.sm)
                                .child(
                                    Switch::new(SharedString::from(format!(
                                        "system-plugin-toggle-{plugin_id}"
                                    )))
                                    .small()
                                    .checked(enabled)
                                    .accessibility_label(format!("切换插件 {plugin_id}"))
                                    .tooltip(if enabled {
                                        "停用插件"
                                    } else {
                                        "启用插件"
                                    })
                                    .on_change(
                                        move |&next, _, cx| {
                                            store_toggle.update(cx, |s, cx| {
                                                s.set_plugin_enabled(
                                                    id_toggle.clone(),
                                                    host,
                                                    next,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                )
                                // 预留固定宽度槽位，避免「回退版本」出现或隐藏时横推左侧开关
                                .child(
                                    div()
                                        .w(px_to_rems(68.0))
                                        .flex_shrink_0()
                                        .flex()
                                        .justify_end()
                                        .when(plugin.can_rollback, |this| {
                                            this.child(
                                                ZpButton::new(SharedString::from(format!(
                                                    "system-plugin-rollback-{plugin_id}"
                                                )))
                                                .ghost()
                                                .small()
                                                .label("回退版本")
                                                .on_click(move |_, _, cx| {
                                                    store_rollback.update(cx, |s, cx| {
                                                        s.rollback_plugin(
                                                            id_rollback.clone(),
                                                            host,
                                                            cx,
                                                        );
                                                    });
                                                }),
                                            )
                                        }),
                                )
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "system-plugin-remove-{plugin_id}"
                                    )))
                                    .danger()
                                    .small()
                                    .fixed_width(px(84.0))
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
            let mut box_el = v_flex().w_full();
            for slot in slots {
                let active_text = slot.active_id.unwrap_or_else(|| "内置默认".to_string());
                box_el = box_el.child(
                    h_flex()
                        .w_full()
                        .h(tokens.height.dense_row)
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_baseline()
                                .gap(tokens.spacing.sm)
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(slot.slot),
                                )
                                .child(
                                    div()
                                        .whitespace_nowrap()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(slot.host.label()),
                                ),
                        )
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(active_text),
                        ),
                );
            }
            Some(
                v_flex()
                    .w_full()
                    .child(
                        div()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.lg)
                            .pb(tokens.spacing.sm)
                            .child(section_heading("当前接管插件", cx)),
                    )
                    .child(box_el),
            )
        };

        v_flex()
            .id("system-section-plugins")
            .w_full()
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
            (c.warn_soft, c.warn_line, c.warn_fg)
        } else {
            (c.bench, c.line, c.ink)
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
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .bg(bg)
            .border_b_1()
            .border_color(border)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .when(dialog.high_risk_amber, |this| {
                                this.child(
                                    div()
                                        .size(tokens.layout.status_dot_size)
                                        .rounded(tokens.radius.full)
                                        .bg(c.warn),
                                )
                            })
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(title_color)
                                    .zp_text(tokens.typography.name, &fonts)
                                    .child("插件权限确认"),
                            ),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(dialog.plugin_id.clone()),
                    ),
            )
            .child(
                div()
                    .text_color(c.ink_2)
                    .zp_text(tokens.typography.control, &fonts)
                    .child(dialog.permission_summary()),
            )
            .child(kv_row("版本变更", version_transition, true, cx))
            .child(kv_row("运行方式", dialog.kind.clone(), true, cx))
            .child(kv_row("校验指纹（SHA-256）", sha_short, true, cx))
            .child(kv_row("来源仓库", dialog.repository.clone(), true, cx));

        if !dialog.permission_diffs.is_empty() {
            let mut diff_list = v_flex()
                .w_full()
                .border_t_1()
                .border_color(border)
                .pt(tokens.spacing.sm)
                .gap(tokens.spacing.xs);
            for (ix, line) in dialog.permission_diffs.iter().enumerate() {
                let display_val = smart_truncate_path(&line.value, 38);
                diff_list = diff_list.child(
                    h_flex()
                        .w_full()
                        .items_baseline()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.warn_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(format!("+ {}", line.category)),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!(
                                    "sys-approval-diff-{}-{ix}",
                                    dialog.plugin_id
                                )),
                                display_val,
                            )
                            .full_text(line.value.clone())
                            .role(tokens.typography.mono)
                            .color(c.ink)
                            .flex_1(),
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
        let lit_intensity = self.network_lit_intensity(model);
        let lit_alpha = ease_out_cubic(lit_intensity);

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
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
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

        let test_section = v_flex()
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.lg)
                    .pb(tokens.spacing.sm)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(section_heading("测试连通", cx))
                    .child(
                        ZpButton::new("system-network-test")
                            .small()
                            .fixed_width(px(96.0))
                            .label(if testing {
                                "测试中…"
                            } else {
                                "测试代理连通"
                            })
                            .disabled(testing)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.trigger_network_test(cx);
                            })),
                    ),
            )
            .child(match test_result {
                Some(Ok(res)) => {
                    let tone_color = if lit_alpha > 0.01 {
                        c.ink.blend(c.live_fg.opacity(lit_alpha))
                    } else {
                        c.ink
                    };
                    v_flex()
                        .id("system-network-test-ok")
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.md)
                        .border_t_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.sm)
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
                                        .child("测试结果"),
                                )
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        // 永久固定 5×5px 状态点槽位，仅变 opacity，零 HTTP 200 水平抖动
                                        .child(
                                            div()
                                                .id("system-network-live-dot")
                                                .test_support()
                                                .size(tokens.layout.status_dot_size)
                                                .rounded(tokens.radius.full)
                                                .flex_shrink_0()
                                                .bg(c.live)
                                                .opacity(lit_alpha),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(tone_color)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("HTTP {}", res.status)),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(tone_color)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("{}ms", res.latency_ms)),
                                        ),
                                ),
                        )
                        .child(kv_row("测试目标", res.test_url, true, cx))
                        .child(kv_row("代理来源", res.source, true, cx))
                        .into_any_element()
                }
                Some(Err(err)) => v_flex()
                    .id("system-network-test-err")
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.md)
                    .bg(c.err_soft)
                    .border_t_1()
                    .border_b_1()
                    .border_color(c.err_line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                div()
                                    .size(tokens.layout.status_dot_size)
                                    .rounded(tokens.radius.full)
                                    .bg(c.err),
                            )
                            .child(
                                div()
                                    .text_color(c.err_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("代理连通测试失败"),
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
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未执行代理连通测试")
                    .into_any_element(),
            });

        v_flex()
            .id("system-section-network")
            .w_full()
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
            .px(tokens.spacing.xl)
            .pt(tokens.spacing.lg)
            .pb(tokens.spacing.sm)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap(tokens.spacing.xxs)
                    .child(section_heading("日志文件", cx))
                    .child(
                        div()
                            .min_w_0()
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
                .px(tokens.spacing.xl)
                .pb(tokens.spacing.lg)
                .border_b_1()
                .border_color(c.line)
                .text_color(c.ink_3)
                .zp_text(tokens.typography.body, &fonts)
                .child("暂无日志文件")
                .into_any_element()
        } else {
            let selected_file = current_tail.as_ref().map(|(f, _)| f.as_str());
            let mut list = v_flex().w_full().border_b_1().border_color(c.line);
            for file in &files {
                let is_active = selected_file == Some(file.name.as_str());
                let file_name = file.name.clone();
                let store_tail = self.store.clone();
                list = list.child(
                    h_flex()
                        .id(SharedString::from(format!("system-log-file-{}", file.name)))
                        .w_full()
                        .h(tokens.height.dense_row)
                        .px(tokens.spacing.xl)
                        .bg(if is_active { c.bench } else { c.slab })
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .hover(move |s| s.bg(c.hover_on(if is_active { c.bench } else { c.slab })))
                        .on_click(move |_, _, cx| {
                            store_tail
                                .update(cx, |s, cx| s.load_log_tail(file_name.clone(), 200, cx));
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_color(if is_active { c.ink } else { c.ink_2 })
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(file.name.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(format_bytes(file.size_bytes)),
                        ),
                );
            }
            list.into_any_element()
        };

        let (preview_heading, preview_file, log_lines): (
            &'static str,
            Option<String>,
            Vec<SharedString>,
        ) = if loading {
            (
                "最新日志",
                None,
                vec![SharedString::from("正在加载最新日志…")],
            )
        } else if let Some((name, content)) = current_tail {
            let lines: Vec<SharedString> = if content.trim().is_empty() {
                vec![SharedString::from("文件当前为空")]
            } else {
                content
                    .lines()
                    .map(|line| SharedString::from(line.to_string()))
                    .collect()
            };
            ("最新日志", Some(name), lines)
        } else if !live_logs.is_empty() {
            let lines = live_logs
                .iter()
                .map(|entry| {
                    SharedString::from(format!(
                        "[{}] {} {}: {}",
                        entry.level.to_uppercase(),
                        entry.plugin,
                        entry.target,
                        entry.message
                    ))
                })
                .collect();
            ("实时网关日志", None, lines)
        } else {
            ("最新日志", None, vec![SharedString::from("暂无日志内容")])
        };

        let log_lines_rc = Rc::new(log_lines);
        let line_count = log_lines_rc.len();
        let log_list = uniform_list(
            "system-logs-tail-list",
            line_count,
            cx.processor(move |_this, range: Range<usize>, _window, cx| {
                let tokens = zp_tokens(cx);
                let c = tokens.colors;
                let fonts = zp_fonts(cx);
                range
                    .filter_map(|ix| {
                        let line = log_lines_rc.get(ix)?;
                        Some(
                            div()
                                .id(("system-log-line", ix))
                                .test_support()
                                .w_full()
                                .h(px_to_rems(20.0))
                                .px(tokens.spacing.xl)
                                .flex()
                                .items_center()
                                .child(
                                    div()
                                        .w_full()
                                        .min_w_0()
                                        .truncate()
                                        .text_color(c.ink_2)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(line.clone()),
                                )
                                .into_any_element(),
                        )
                    })
                    .collect()
            }),
        )
        .track_scroll(&self.log_scroll_handle)
        .py(tokens.spacing.sm)
        .size_full();

        let tail_preview = v_flex()
            .w_full()
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.lg)
                    .pb(tokens.spacing.sm)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(section_heading(preview_heading, cx))
                    .when_some(preview_file, |this, name| {
                        this.child(
                            div()
                                .min_w_0()
                                .truncate()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(name),
                        )
                    }),
            )
            .child(
                div()
                    .id("system-logs-tail-preview")
                    .test_support()
                    .relative()
                    .w_full()
                    .h(px_to_rems(240.0))
                    .bg(c.bench)
                    .border_t_1()
                    .border_b_1()
                    .border_color(c.line)
                    .overflow_hidden()
                    .child(log_list)
                    .child(div().absolute().inset_0().child(
                        Scrollbar::vertical(&self.log_scroll_handle).viewport_from_layout(),
                    )),
            );

        v_flex()
            .id("system-section-logs")
            .w_full()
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
            .pt(tokens.spacing.xs)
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

        let summary = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("跨设备 Git 同步", cx))
            .child(kv_row("同步状态", status_text, false, cx))
            .child(kv_row("系统 Git", git_text, true, cx))
            .child(kv_row("私有仓库", remote_text, true, cx))
            .child(kv_row("分支", branch_text, true, cx))
            .child(kv_row("最近提交", last_commit, true, cx))
            .child(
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
                            .child("待同步变更"),
                    )
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("待推送 {}", sync.local_ahead.len())),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("待拉取 {}", sync.remote_ahead.len())),
                            )
                            .child(
                                div()
                                    .whitespace_nowrap()
                                    .text_color(if sync.conflicts.is_empty() {
                                        c.ink_3
                                    } else {
                                        c.err_fg
                                    })
                                    .zp_text(tokens.typography.mono, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("冲突 {}", sync.conflicts.len())),
                            ),
                    ),
            )
            .child(actions_bar);

        let conflicts_section = if sync.conflicts.is_empty() {
            None
        } else {
            let mut conflicts_box = v_flex().id("system-sync-conflicts").w_full().child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.lg)
                    .pb(tokens.spacing.sm)
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .size(tokens.layout.status_dot_size)
                            .rounded(tokens.radius.full)
                            .bg(c.err),
                    )
                    .child(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.err_fg)
                            .zp_text(tokens.typography.headline, &fonts)
                            .zp_tabular_nums()
                            .child(format!("待处理冲突（{}）", sync.conflicts.len())),
                    ),
            );
            for (ix, conflict) in sync.conflicts.into_iter().enumerate() {
                let path_keep = conflict.path.clone();
                let path_accept = conflict.path.clone();
                let display_path = smart_truncate_path(&conflict.path, 44);
                let store_keep = self.store.clone();
                let store_accept = self.store.clone();
                conflicts_box = conflicts_box.child(
                    v_flex()
                        .id(SharedString::from(format!(
                            "system-sync-conflict-{}",
                            conflict.path
                        )))
                        .w_full()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .bg(c.err_soft)
                        .border_t_1()
                        .border_color(c.err_line)
                        .gap(tokens.spacing.xs)
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("system-sync-conflict-path-{ix}")),
                                display_path,
                            )
                            .full_text(conflict.path)
                            .role(tokens.typography.mono)
                            .color(c.ink)
                            .w_full(),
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
            Some(conflicts_box)
        };

        v_flex()
            .id("system-section-sync")
            .w_full()
            .child(summary)
            .when_some(conflicts_section, |this, el| this.child(el))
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
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.sm)
            .child(section_heading("本机节点", cx))
            .child(kv_row("节点标识", local_id, true, cx))
            .child(kv_row("安全域", local_zone, false, cx))
            .child(kv_row("网关地址", inference_addr, true, cx));

        let mut peers_section = v_flex().w_full().border_b_1().border_color(c.line).child(
            h_flex()
                .w_full()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .items_baseline()
                .gap(tokens.spacing.xs)
                .child(section_heading("远程节点", cx))
                .child(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(peers.len().to_string()),
                ),
        );

        if peers.is_empty() {
            peers_section = peers_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("尚未添加远程节点"),
            );
        } else {
            let mut list = v_flex().w_full();
            for peer in peers {
                let peer_id = peer.id.clone();
                // 遵循 Status-Only Color Rule：静态在线为中性墨色，仅降级/不可达着色
                let (health_label, health_fg, dot_color) = match peer.health {
                    PeerHealth::Online => ("在线", c.ink_2, None),
                    PeerHealth::Degraded => ("降级", c.warn_fg, Some(c.warn)),
                    PeerHealth::Unreachable | _ => ("不可达", c.err_fg, Some(c.err)),
                };
                let danger = DangerAction::RemovePeer {
                    id: peer_id.clone(),
                };
                let armed = model.is_danger_armed(&danger);
                let remove_label = if armed {
                    "确认移除"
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
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .border_t_1()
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
                                        .gap(tokens.spacing.xxs)
                                        .child(
                                            div()
                                                .min_w_0()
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
                                            h_flex()
                                                .min_w_0()
                                                .items_baseline()
                                                .gap(tokens.spacing.sm)
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.label, &fonts)
                                                        .child(peer.zone.label()),
                                                )
                                                .child(
                                                    div()
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.mono, &fonts)
                                                        .zp_tabular_nums()
                                                        .child(latency_str),
                                                )
                                                .child(
                                                    div()
                                                        .min_w_0()
                                                        .truncate()
                                                        .text_color(c.ink_3)
                                                        .zp_text(tokens.typography.mono, &fonts)
                                                        .child(peer.inference_url),
                                                ),
                                        ),
                                )
                                .child(
                                    h_flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        // 永久固定 6×6px 远程节点健康点槽位，零在线/降级横跳
                                        .child(
                                            div()
                                                .size(px(6.0))
                                                .rounded(tokens.radius.full)
                                                .flex_shrink_0()
                                                .when_some(dot_color, |this, dc| this.bg(dc))
                                                .opacity(if dot_color.is_some() {
                                                    1.0
                                                } else {
                                                    0.0
                                                }),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(health_fg)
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
                                    h_flex()
                                        .items_center()
                                        .gap(tokens.spacing.md)
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("模型 {}", peer.model_count)),
                                        )
                                        .child(
                                            div()
                                                .whitespace_nowrap()
                                                .text_color(c.ink_3)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .zp_tabular_nums()
                                                .child(format!("MCP {}", peer.mcp_tool_count)),
                                        ),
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
                                            .label("测试连通")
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
                                            .fixed_width(px(84.0))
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

        let mut zones_section = v_flex().w_full().child(
            div()
                .px(tokens.spacing.xl)
                .pt(tokens.spacing.lg)
                .pb(tokens.spacing.sm)
                .child(section_heading("安全域策略", cx)),
        );
        if zones.is_empty() {
            zones_section = zones_section.child(
                div()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.lg)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.body, &fonts)
                    .child("使用默认安全域规则（本机 / 内网 / 远端）"),
            );
        } else {
            let mut list = v_flex().w_full();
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
                        .px(tokens.spacing.xl)
                        .border_t_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.sm)
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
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
                                .whitespace_nowrap()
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
            .unwrap_or_else(|| format!("v{}", env!("CARGO_PKG_VERSION")));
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

        // 静态健康态（UpToDate / Ready）使用中性色，绝不滥用 live；全部 7 态锁定 116px 按钮宽度
        let (ota_status_text, ota_tone, ota_action_el) = match ota_state {
            UpdateState::Idle => (
                "尚未检查更新".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-check")
                    .primary()
                    .small()
                    .fixed_width(px(116.0))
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
                    .fixed_width(px(116.0))
                    .label("检查中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::UpToDate => (
                "当前已是最新版本".to_string(),
                StatusTone::Neutral,
                ZpButton::new("system-ota-recheck")
                    .small()
                    .fixed_width(px(116.0))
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
                        .fixed_width(px(116.0))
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
                    .fixed_width(px(116.0))
                    .label("下载中…")
                    .disabled(true)
                    .into_any_element(),
            ),
            UpdateState::Ready(prepared) => (
                format!("v{} 已下载完成，重启后生效", prepared.version),
                StatusTone::Neutral,
                ZpButton::new("system-ota-apply")
                    .primary()
                    .small()
                    .fixed_width(px(116.0))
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
                    .fixed_width(px(116.0))
                    .label("重试检查")
                    .on_click(move |_, _, cx| {
                        store_check.update(cx, |s, cx| s.ota_check(cx));
                    })
                    .into_any_element(),
            ),
        };

        let status_color = match ota_tone {
            StatusTone::Neutral => c.ink_2,
            StatusTone::Live => c.live_fg,
            StatusTone::Warn => c.warn_fg,
            StatusTone::Err => c.err_fg,
        };

        v_flex()
            .id("system-section-updates")
            .w_full()
            .child(
                v_flex()
                    .w_full()
                    .border_b_1()
                    .border_color(c.line)
                    .child(
                        v_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.lg)
                            .pb(tokens.spacing.md)
                            .gap(tokens.spacing.sm)
                            .child(section_heading("客户端与网关版本", cx))
                            .child(kv_row("当前版本", current_version, true, cx)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .px(tokens.spacing.xl)
                            .py(tokens.spacing.md)
                            .border_t_1()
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
                    .w_full()
                    .child(
                        div()
                            .px(tokens.spacing.xl)
                            .pt(tokens.spacing.lg)
                            .pb(tokens.spacing.sm)
                            .child(section_heading("启动与维护", cx)),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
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
                                h_flex()
                                    .flex_shrink_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div()
                                            .w(px_to_rems(40.0))
                                            .flex()
                                            .justify_end()
                                            .whitespace_nowrap()
                                            .text_color(if autostart { c.ink_2 } else { c.ink_3 })
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child(if autostart {
                                                "已开启"
                                            } else {
                                                "未开启"
                                            }),
                                    )
                                    .child(
                                        Switch::new("system-autostart-toggle")
                                            .small()
                                            .checked(autostart)
                                            .accessibility_label("开机自启")
                                            .on_change(move |&next, _, cx| {
                                                store_autostart.update(cx, |s, cx| {
                                                    s.set_autostart(next, cx);
                                                });
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        h_flex()
                            .w_full()
                            .h(tokens.height.dense_row)
                            .px(tokens.spacing.xl)
                            .border_t_1()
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
                                                store_cache.update(cx, |s, cx| s.clear_cache(cx));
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
            )
    }
}

impl Render for SystemDrawerView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active_section = self.active_section(cx);
        let closing = active_section.is_none();
        let section = match active_section {
            Some(sec) => {
                self.last_section = Some(sec);
                sec
            }
            None => match self.last_section {
                Some(sec) => sec,
                None => return div().id("system-drawer-closed").into_any_element(),
            },
        };

        // 仅在网络分区且 1.4s live 褪色尚在进行时通过 request_animation_frame 驱动逐帧褪回（零后台定时任务）
        if !closing && section == SystemSection::Network {
            let intensity = self.network_lit_intensity(self.store.read(cx).model());
            if intensity > 0.0 {
                if !cx.reduce_motion() {
                    window.request_animation_frame();
                }
            } else if self.network_lit_started.is_some() {
                self.network_lit_started = None;
            }
        }

        let subtitle = {
            let model = self.store.read(cx).model();
            match model.gateway_status() {
                Some(status) => format!("v{}  {}", status.version, status.inference_addr),
                None => format!("v{}", env!("CARGO_PKG_VERSION")),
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
            .content_key(SharedString::from(section.id()))
            .closing(closing)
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

#[inline]
fn ease_out_cubic(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    1.0 - (1.0 - x).powi(3)
}

fn section_short_label(section: SystemSection) -> &'static str {
    match section {
        SystemSection::Plugins => "插件",
        SystemSection::Network => "网络",
        SystemSection::Logs => "日志",
        SystemSection::Sync => "同步",
        SystemSection::Federation => "远程节点",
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
        format!("{bytes}B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1}KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1}MB", bytes as f64 / (1024.0 * 1024.0))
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
    let val: SharedString = value.into();

    h_flex()
        .w_full()
        .items_center()
        .justify_between()
        .gap(tokens.spacing.md)
        .child(
            div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.label, &fonts)
                .child(key),
        )
        .child(
            div().flex_1().min_w_0().flex().justify_end().child(
                OverflowTooltipText::new(SharedString::from(format!("sys-kv-{key}")), val)
                    .role(role)
                    .color(c.ink_2)
                    .tabular_nums(mono),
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
        .px(tokens.spacing.xl)
        .border_t_1()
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
                        .w(px_to_rems(40.0))
                        .flex()
                        .justify_end()
                        .whitespace_nowrap()
                        .text_color(if enabled { c.ink_2 } else { c.ink_3 })
                        .zp_text(tokens.typography.label, &fonts)
                        .child(if enabled { "已启用" } else { "已停用" }),
                )
                .child(
                    Switch::new(SharedString::from(format!("{id}-switch")))
                        .small()
                        .checked(enabled)
                        .accessibility_label(title)
                        .on_change(move |&next, _, cx| {
                            on_toggle(next, cx);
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
        assert_eq!(format_bytes(512), "512B");
        assert_eq!(format_bytes(2048), "2.0KB");
        assert_eq!(format_bytes(2 * 1024 * 1024), "2.0MB");
        assert_eq!(truncate_sha("abcdef1234567890fedcba"), "abcdef12…fedcba");
        assert!(!env!("CARGO_PKG_VERSION").is_empty());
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

            // 网络分区：测试代理连通并产生 1.4s live 褪色强度
            store.update(cx, |s, cx| {
                s.open_system_drawer(SystemSection::Network, cx);
            });
            view.update(cx, |v, cx| v.trigger_network_test(cx));
            assert!(
                store
                    .read(cx)
                    .model()
                    .network_test_result()
                    .is_some_and(Result::is_ok)
            );
            let intensity = view.read(cx).network_lit_intensity(store.read(cx).model());
            assert!(
                intensity > 0.8,
                "代理测活后应立刻点亮 1.4s live 强度，实际 {intensity}"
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

        // 注入插件清单、Stage 0 权限 Diff 审批模型、日志文件、尾部内容、远程节点与安全域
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

    #[gpui_kit::test]
    async fn system_drawer_virtualizes_large_logs_and_locks_ota_and_dot_slots(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{Bounds, WindowBounds, WindowOptions, size};
        use zenpie_x::ota::{AssetFamily, PendingManifest, PreparedUpdate};

        use crate::session::OtaSnapshot;
        use crate::updater::UpdatePreferences;

        cx.update(|cx| {
            gpui_kit::init(cx);
            apply_theme(ThemeMode::Light, cx);
        });

        let (cmd_tx, _cmd_rx) = unbounded_channel::<Command>();
        let (upd_tx, upd_rx) = unbounded_channel::<Update>();
        let store =
            cx.new(|cx| DesktopStore::from_live_channel(NavTab::Workbench, cmd_tx, upd_rx, cx));

        let big_log: String = (0..2_000)
            .map(|i| format!("2026-12-10T05:00:{:02}Z INFO zenpied line-{i:04}", i % 60))
            .collect::<Vec<_>>()
            .join("\n");
        upd_tx
            .send(Update::LogTail {
                file: "zenpied.log".into(),
                content: big_log,
            })
            .expect("send large log tail");
        cx.run_until_parked();

        let store_win = store.clone();
        let (handle, _view) = cx
            .update(|cx| {
                gpui_kit::open_window(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            Default::default(),
                            size(px(520.0), px(720.0)),
                        ))),
                        ..Default::default()
                    },
                    cx,
                    move |_, cx| cx.new(|cx| SystemDrawerView::new(store_win, cx)),
                )
            })
            .await
            .expect("open SystemDrawerView window");

        // 1. 2,000 行日志经 uniform_list 虚拟化：首屏行挂载，尾部第 1999 行未挂载
        cx.update_window(handle, |_, window, cx| {
            store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Logs, cx));
            window.render_frame(cx);
            assert!(window.try_find("system-logs-tail-preview").is_some());
            assert!(window.try_find(("system-log-line", 0usize)).is_some());
            assert!(
                window.try_find(("system-log-line", 1999usize)).is_none(),
                "2000 行日志经 uniform_list 虚拟化后首屏不应挂载第 1999 行"
            );

            // 2. OTA 按钮在 Idle 与 Ready 间严格锁定 116px 宽度
            store.update(cx, |s, cx| s.open_system_drawer(SystemSection::Updates, cx));
            window.render_frame(cx);
            let idle_w = f32::from(window.find("system-ota-check").bounds().size.width);
            assert!(
                (idle_w - 116.0).abs() < 1.5,
                "Idle OTA 按钮宽度应锁定 116px，实际 {idle_w}"
            );
        })
        .expect("logs and idle ota checks");

        upd_tx
            .send(Update::Ota(OtaSnapshot {
                prefs: UpdatePreferences::default(),
                state: UpdateState::Ready(PreparedUpdate {
                    version: "0.4.6".into(),
                    manifest_path: std::path::PathBuf::from("/tmp/zenpie-stage/manifest.json"),
                    manifest: PendingManifest {
                        version: "0.4.6".into(),
                        family: AssetFamily::Desktop,
                        entries: Vec::new(),
                        relaunch_target: None,
                        relaunch_args: Vec::new(),
                    },
                }),
                topbar_hint: None,
                auto_disabled: false,
            }))
            .expect("send ota ready");
        cx.run_until_parked();

        cx.update_window(handle, |_, window, cx| {
            window.render_frame(cx);
            let ready_w = f32::from(window.find("system-ota-apply").bounds().size.width);
            assert!(
                (ready_w - 116.0).abs() < 1.5,
                "Ready OTA 按钮宽度应锁定 116px，实际 {ready_w}"
            );
        })
        .expect("ready ota width check");
    }
}
