//! 468px 供应商详情抽屉壳体、顶部三列 `cp-meta`、「路由到这里」与内凹底栏子视图。

use std::collections::BTreeSet;
use std::time::Duration;

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, AsyncApp, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    RenderOnce, SharedString, Styled, Window, div, svg,
};
use zenpie_api::PoolStatus;

use crate::icons::{agent_icon_path, provider_icon_path};
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SectionLabel, VernierScaleView, VernierTone, ZpButton,
    ZpButtonVariant, strip_model_display_noise,
};
use crate::ui::state::{DangerAction, DesktopStore};
use crate::ui::state_models::split_remote_node_model;

use super::ModelsView;
use super::list_row::QUOTA_VERNIER_COMPACT_TICKS;
use super::projection::{
    PoolRouteEntry, build_remove_provider_impact, pool_host, pool_protocol_label,
    pool_routed_routes, register_test_target, render_remote_node_marker,
};
use super::quota::{
    PoolQuotaDisplay, blend_event_lit_color, derive_pool_quota, format_latency_compact,
    pool_latency_ms,
};

/// 移除供应商二次确认自动解除时长（毫秒）。
const REMOVE_PROVIDER_ARM_TIMEOUT_MS: u64 = 4_000;

enum DrawerQuotaMetaView {
    Ok {
        anim_norm: f32,
        anim_readout: String,
        is_low: bool,
        is_over_limit: bool,
        quota_lit: f32,
    },
    Unsupported,
    Unconfigured,
    Error,
    Missing,
}

/// 无状态抽屉顶部三列 `cp-meta`（协议 | 首字延迟 + 测试 | 剩余配额 + 刷新）。
#[derive(IntoElement)]
struct DrawerMetaStrip {
    pool_id: String,
    protocol_text: String,
    latency_text: String,
    probe_lit: f32,
    quotas_loading: bool,
    quota_view: DrawerQuotaMetaView,
    store: Entity<DesktopStore>,
    view: Entity<ModelsView>,
}

impl RenderOnce for DrawerMetaStrip {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let reduced_motion = cx.reduce_motion();
        // Live 模式下测连通就是刷新这个供应商的模型清单，刷新期间按钮显示“测试中…”。
        let probing = self.store.read(cx).model().is_provider_models_refreshing();

        let latency_color = blend_event_lit_color(
            c.ink,
            c.live_fg,
            self.probe_lit,
            &tokens.motion,
            reduced_motion,
        );

        let pool_id = self.pool_id;
        let probe_pool_id = pool_id.clone();
        let view_for_probe = self.view.clone();
        let store_for_quotas = self.store;
        let view_for_quotas = self.view;
        let refresh_lit_key = format!("quota:{pool_id}");
        let is_over_limit = matches!(
            self.quota_view,
            DrawerQuotaMetaView::Ok {
                is_over_limit: true,
                ..
            }
        );
        let is_quota_unsupported = matches!(self.quota_view, DrawerQuotaMetaView::Unsupported);
        let quota_header_label = if is_over_limit {
            "配额用量"
        } else {
            "剩余配额"
        };

        let quota_value_el = match self.quota_view {
            DrawerQuotaMetaView::Ok {
                anim_norm,
                anim_readout,
                is_low,
                is_over_limit,
                quota_lit,
            } => {
                let base_color = if is_over_limit { c.err_fg } else { c.ink };
                let val_color = blend_event_lit_color(
                    base_color,
                    c.live_fg,
                    quota_lit,
                    &tokens.motion,
                    reduced_motion,
                );
                let drawer_ticks = if is_over_limit {
                    12
                } else {
                    QUOTA_VERNIER_COMPACT_TICKS
                };
                h_flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        VernierScaleView::new(
                            SharedString::from(format!("models-drawer-vernier-{pool_id}")),
                            anim_norm,
                        )
                        .tick_count(drawer_ticks)
                        .major_every(4)
                        .tone(if is_low {
                            VernierTone::Warn
                        } else {
                            VernierTone::Quota
                        }),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(val_color)
                            .zp_text(tokens.typography.mono, &fonts)
                            .zp_tabular_nums()
                            .child(anim_readout),
                    )
                    .into_any_element()
            }
            DrawerQuotaMetaView::Unsupported => div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("不支持查询")
                .into_any_element(),
            DrawerQuotaMetaView::Unconfigured => div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("未配置")
                .into_any_element(),
            DrawerQuotaMetaView::Error => div()
                .flex_shrink_0()
                .whitespace_nowrap()
                .text_color(c.err_fg)
                .zp_text(tokens.typography.control, &fonts)
                .child("查询失败")
                .into_any_element(),
            DrawerQuotaMetaView::Missing => div()
                .flex_shrink_0()
                .text_color(c.ink_3)
                .zp_text(tokens.typography.control, &fonts)
                .child("—")
                .into_any_element(),
        };

        let meta_value_row_h = tokens.height.small_control;

        // 两行分栏元信息条：第一行「协议 | 首字延迟 + 测试连通」，第二行「剩余配额 / 配额用量 + 刷新」，
        // 在 468px 及更窄抽屉内均有充裕呼吸空间，避免按钮紧贴配额刻度。
        register_test_target(
            v_flex()
                .id("models-drawer-meta-strip")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.md)
                .gap(tokens.spacing.md)
                .border_b_1()
                .border_color(c.line)
                // Row 1: 协议（左自适应截断） + 首字延迟 + 测试连通（右固定不抖动）
                .child(
                    h_flex()
                        .w_full()
                        .flex_nowrap()
                        .items_start()
                        .justify_between()
                        .gap(tokens.spacing.xl)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("协议"),
                                )
                                .child(
                                    h_flex().h(meta_value_row_h).min_w_0().items_center().child(
                                        OverflowTooltipText::new(
                                            SharedString::from(format!(
                                                "models-drawer-protocol-{pool_id}"
                                            )),
                                            self.protocol_text,
                                        )
                                        .role(tokens.typography.name)
                                        .color(c.ink)
                                        .w_full(),
                                    ),
                                ),
                        )
                        .child(
                            v_flex()
                                .flex_shrink_0()
                                .items_end()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child("首字延迟"),
                                )
                                .child(
                                    h_flex()
                                        .h(meta_value_row_h)
                                        .items_center()
                                        .gap(tokens.spacing.sm)
                                        .child(
                                            div()
                                                .flex_shrink_0()
                                                .whitespace_nowrap()
                                                .text_color(latency_color)
                                                .zp_text(tokens.typography.mono, &fonts)
                                                .zp_tabular_nums()
                                                .child(self.latency_text),
                                        )
                                        .child(register_test_target(
                                            div().id("models-drawer-probe-wrap").child(
                                                ZpButton::new("models-drawer-probe")
                                                    .small()
                                                    .fixed_width(
                                                        px_to_rems(68.0).to_pixels(rem_size),
                                                    )
                                                    .label(if probing {
                                                        "测试中…"
                                                    } else {
                                                        "测试连通"
                                                    })
                                                    .disabled(probing)
                                                    .on_click(move |_, _, cx| {
                                                        view_for_probe.update(cx, |this, cx| {
                                                            this.probe_pool_latency(
                                                                &probe_pool_id,
                                                                cx,
                                                            );
                                                        });
                                                    }),
                                            ),
                                        )),
                                ),
                        ),
                )
                // Row 2: 剩余配额 / 配额用量 + Vernier + 刷新（整行水平排布，不受协议名或测试按钮挤压）
                .child(
                    h_flex()
                        .w_full()
                        .h(meta_value_row_h)
                        .items_center()
                        .justify_between()
                        .gap(tokens.spacing.md)
                        .child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(quota_header_label),
                        )
                        .child(
                            h_flex()
                                .flex_shrink_0()
                                .items_center()
                                .gap(tokens.spacing.sm)
                                .child(quota_value_el)
                                .when(!is_quota_unsupported, |this| {
                                    this.child(register_test_target(
                                        div().id("models-drawer-refresh-quotas-wrap").child(
                                            ZpButton::new("models-drawer-refresh-quotas")
                                                .small()
                                                .ghost()
                                                .fixed_width(px_to_rems(60.0).to_pixels(rem_size))
                                                .disabled(self.quotas_loading)
                                                .label(if self.quotas_loading {
                                                    "刷新中…"
                                                } else {
                                                    "刷新"
                                                })
                                                .on_click(move |_, _, cx| {
                                                    store_for_quotas.update(cx, |s, cx| {
                                                        s.refresh_provider_quotas(cx)
                                                    });
                                                    view_for_quotas.update(cx, |this, cx| {
                                                        this.restart_store_lit_in_demo(
                                                            &[
                                                                "quotas".to_string(),
                                                                refresh_lit_key.clone(),
                                                            ],
                                                            cx,
                                                        );
                                                    });
                                                }),
                                        ),
                                    ))
                                }),
                        ),
                ),
        )
    }
}

/// 无状态抽屉分区 2：「路由到这里」。
#[derive(IntoElement)]
struct DrawerRoutesSection {
    pool_id: String,
    routes: Vec<PoolRouteEntry>,
    known_peers: BTreeSet<String>,
}

impl RenderOnce for DrawerRoutesSection {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let mut unique_agents = BTreeSet::new();
        for route in &self.routes {
            for (agent_id, _) in &route.agents {
                unique_agents.insert(agent_id.clone());
            }
        }
        let dependent_count = unique_agents.len();

        let route_rows: Vec<_> = self
            .routes
            .iter()
            .map(|route| {
                let is_idle = route.agents.is_empty();
                let fb_text = match &route.fallback_label {
                    Some(fb) => format!("备用 {fb}"),
                    None => "无备用".to_string(),
                };
                let remote_split =
                    split_remote_node_model(&route.model_id, &self.known_peers, None);
                let short_model_id = match remote_split {
                    Some((_, model_part)) => model_part.to_string(),
                    None => strip_model_display_noise(&route.model_id, Some(&self.pool_id)),
                };
                let remote_peer = remote_split.map(|(peer, _)| peer.to_string());

                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.md)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .when_some(remote_peer, |this, peer| {
                                        this.child(render_remote_node_marker(&peer, cx))
                                    })
                                    .child(
                                        OverflowTooltipText::new(
                                            SharedString::from(format!(
                                                "models-route-model-{}",
                                                route.model_id
                                            )),
                                            short_model_id,
                                        )
                                        .full_text(route.model_id.clone())
                                        .role(tokens.typography.mono)
                                        .color(if is_idle { c.ink_3 } else { c.ink })
                                        .flex_1(),
                                    ),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .min_w_0()
                                    .max_w(px_to_rems(160.0))
                                    .child(
                                        OverflowTooltipText::new(
                                            SharedString::from(format!(
                                                "models-route-fb-{}",
                                                route.model_id
                                            )),
                                            fb_text,
                                        )
                                        .role(tokens.typography.label)
                                        .color(c.ink_3),
                                    ),
                            ),
                    )
                    .child(if route.agents.is_empty() {
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("没有 Agent 使用")
                            .into_any_element()
                    } else {
                        h_flex()
                            .w_full()
                            .min_w_0()
                            .flex_wrap()
                            .items_center()
                            .gap(tokens.spacing.md)
                            .children(route.agents.iter().map(|(agent_id, agent_name)| {
                                h_flex()
                                    .min_w_0()
                                    .max_w(px_to_rems(160.0))
                                    .items_center()
                                    .gap(tokens.spacing.xs)
                                    .child(
                                        svg()
                                            .path(agent_icon_path(agent_id))
                                            .size(px_to_rems(12.0))
                                            .text_color(c.ink_2)
                                            .flex_shrink_0(),
                                    )
                                    .child(
                                        OverflowTooltipText::new(
                                            SharedString::from(format!(
                                                "models-route-agent-{}-{agent_id}",
                                                route.model_id
                                            )),
                                            agent_name.clone(),
                                        )
                                        .role(tokens.typography.control)
                                        .color(c.ink_2)
                                        .flex_1(),
                                    )
                            }))
                            .into_any_element()
                    })
            })
            .collect();

        v_flex()
            .id("models-drawer-routes-section")
            .w_full()
            .pb(tokens.spacing.sm)
            .gap(tokens.spacing.xs)
            .child(
                SectionLabel::new("路由到这里").trailing(
                    div()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(format!("{dependent_count} 个 Agent")),
                ),
            )
            .when(route_rows.is_empty(), |this| {
                this.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.xs)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("当前没有模型路由指向此供应商"),
                )
            })
            .children(route_rows)
    }
}

/// 无状态抽屉底部内凹 `bench` 底栏子视图。
#[derive(IntoElement)]
struct DrawerFooter {
    pool_id: String,
    armed: bool,
    note_text: String,
    view: Entity<ModelsView>,
}

impl RenderOnce for DrawerFooter {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let note_color = if self.armed { c.warn_fg } else { c.ink_3 };
        let view_handle = self.view;
        let pool_id = self.pool_id;

        h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.md)
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_color(note_color)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(self.note_text),
            )
            .child(register_test_target(
                div().id("models-drawer-remove-provider-wrap").child(
                    ZpButton::new("models-drawer-remove-provider")
                        .small()
                        .with_variant(if self.armed {
                            ZpButtonVariant::Danger
                        } else {
                            ZpButtonVariant::Ghost
                        })
                        .fixed_width(px_to_rems(84.0).to_pixels(rem_size))
                        .label(if self.armed {
                            "确认移除"
                        } else {
                            "移除供应商"
                        })
                        .on_click(move |_, _, cx| {
                            view_handle.update(cx, |this, cx| {
                                this.click_remove_provider(&pool_id, cx);
                            });
                        }),
                ),
            ))
    }
}

impl ModelsView {
    /// 抽屉 `cp-meta`「测试连通」动作：刷新延迟并以 1.4s `live_fg` 平滑亮起。
    pub(super) fn probe_pool_latency(&mut self, pool_id: &str, cx: &mut Context<Self>) {
        let (is_demo, plugin, current_ms) = {
            let model = self.store.read(cx).model();
            let Some(pool) = model.find_pool(pool_id) else {
                return;
            };
            (
                model.is_demo(),
                pool.plugin.clone(),
                pool_latency_ms(model, pool, self.probed_latencies.get(pool_id).copied()),
            )
        };

        if is_demo {
            let base = current_ms.unwrap_or(120);
            let next = if base > 48 {
                base.saturating_sub(6)
            } else {
                base.saturating_add(4)
            };
            self.probed_latencies.insert(pool_id.to_string(), next);
        } else {
            self.store.update(cx, |s, cx| {
                s.refresh_provider_models(Some(plugin), Some(pool_id.to_string()), false, cx);
            });
        }
        self.trigger_local_lit(&format!("probe:{pool_id}"), cx);
        cx.notify();
    }

    /// 抽屉底部「移除供应商」两段确认动作。
    pub(super) fn click_remove_provider(&mut self, pool_id: &str, cx: &mut Context<Self>) {
        if self.armed_remove_provider.as_deref() == Some(pool_id) {
            self.clear_remove_provider_arm();
            let is_custom_std = self
                .store
                .read(cx)
                .model()
                .is_custom_provider_std_pool(pool_id);
            if is_custom_std {
                self.store
                    .update(cx, |s, cx| s.delete_provider_std_instance(pool_id, cx));
                if self.selected_pool.as_deref() == Some(pool_id) {
                    self.selected_pool = None;
                }
                cx.notify();
                return;
            }
            let (is_demo, plugin, key_ids) = {
                let model = self.store.read(cx).model();
                match model.find_pool_or_virtual(pool_id) {
                    Some(pool) => (
                        model.is_demo(),
                        pool.plugin.clone(),
                        pool.keys.iter().map(|k| k.id).collect::<Vec<u64>>(),
                    ),
                    None => return,
                }
            };
            if is_demo {
                self.removed_pools.insert(pool_id.to_string());
                self.store.update(cx, |s, cx| s.close_models_drawer(cx));
                if self.selected_pool.as_deref() == Some(pool_id) {
                    self.selected_pool = None;
                }
            } else {
                // 实时模式依次确认移除池内密钥并关闭抽屉
                for key_id in key_ids {
                    let action = DangerAction::RemovePoolKey {
                        plugin: plugin.clone(),
                        pool: pool_id.to_string(),
                        key_id,
                    };
                    self.store.update(cx, |s, cx| {
                        s.trigger_danger_action(action.clone(), cx);
                        s.trigger_danger_action(action, cx);
                    });
                }
                self.store.update(cx, |s, cx| s.close_models_drawer(cx));
            }
            cx.notify();
        } else {
            self.armed_remove_provider = Some(pool_id.to_string());
            let pool_owned = pool_id.to_string();
            self.remove_provider_arm_task = Some(cx.spawn(async move |this, cx: &mut AsyncApp| {
                cx.background_executor()
                    .timer(Duration::from_millis(REMOVE_PROVIDER_ARM_TIMEOUT_MS))
                    .await;
                let _ = this.update(cx, |view, cx| {
                    if view.armed_remove_provider.as_deref() == Some(pool_owned.as_str()) {
                        view.armed_remove_provider = None;
                        view.remove_provider_arm_task = None;
                        cx.notify();
                    }
                });
            }));
            cx.notify();
        }
    }

    pub(super) fn clear_remove_provider_arm(&mut self) {
        self.armed_remove_provider = None;
        self.remove_provider_arm_task = None;
    }

    pub(super) fn render_detail_drawer(
        &self,
        pool_id: &str,
        closing: bool,
        presence_progress: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<impl IntoElement> {
        let model = self.store.read(cx).model();
        let pool = model.find_pool_or_virtual(pool_id)?;
        let title = model.resolve_pool_display_name(&pool.pool);
        let host = pool_host(model, &pool);
        let routes = pool_routed_routes(model, &pool.pool);
        let is_custom_std = model.is_custom_provider_std_pool(&pool.pool);
        let is_oauth = model.is_provider_oauth_capable(&pool.plugin, &pool.pool);
        let known_peers = model.known_remote_peer_ids();

        let meta_strip = self.build_drawer_meta_strip(&pool, cx);
        let custom_bar = is_custom_std.then(|| self.render_drawer_custom_std_bar(&pool, cx));
        let oauth_section = is_oauth.then(|| self.render_drawer_oauth_section(&pool, window, cx));
        let section_keys = self.render_drawer_keys_section(&pool, window, cx);
        let section_routes = DrawerRoutesSection {
            pool_id: pool.pool.clone(),
            routes: routes.clone(),
            known_peers,
        };
        let section_models = self.render_drawer_models_section(&pool, window, cx);
        let footer = self.build_drawer_footer(&pool, &routes, cx);

        let mut drawer = DetailDrawer::new("models-detail-drawer", title)
            .icon_path(provider_icon_path(&pool.pool))
            .subtitle(host)
            .content_key(format!("pool:{}", pool.pool))
            .instant_swap(self.keyboard_nav_active)
            .instant_open(self.keyboard_nav_active)
            .presence_progress(presence_progress)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .child(meta_strip);

        if let Some(bar) = custom_bar {
            drawer = drawer.child(bar);
        }
        if let Some(oauth) = oauth_section {
            drawer = drawer.child(oauth);
        }

        let drawer = drawer
            .child(section_keys)
            .child(section_routes)
            .child(section_models)
            .footer(footer);

        let host = div()
            .id("models-drawer-host")
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .child(drawer);
        Some(if closing {
            host.into_any_element()
        } else {
            register_test_target(host).into_any_element()
        })
    }

    fn build_drawer_meta_strip(
        &self,
        pool: &PoolStatus,
        cx: &mut Context<Self>,
    ) -> DrawerMetaStrip {
        let model = self.store.read(cx).model();
        let protocol_text = pool_protocol_label(model, pool);
        let latency_ms =
            pool_latency_ms(model, pool, self.probed_latencies.get(&pool.pool).copied());
        let latency_text = match latency_ms {
            Some(ms) => format_latency_compact(ms),
            None => "—".to_string(),
        };
        let quotas_loading = model.is_provider_quotas_loading();
        let quota_display = derive_pool_quota(model, pool);

        let quota_lit = self
            .watched_lit_intensity(&format!("quota:{}", pool.pool), cx)
            .max(self.watched_lit_intensity("quotas", cx));
        let probe_lit = self
            .watched_lit_intensity(&format!("probe:{}", pool.pool), cx)
            .max(quota_lit);

        let quota_view = match quota_display {
            PoolQuotaDisplay::Ok {
                used_pct,
                normalized,
                is_low,
                is_over_limit,
                readout,
                ..
            } => {
                let drawer_readout = if is_over_limit {
                    format!("超限 {:.0}%", used_pct)
                } else {
                    readout
                };
                let (anim_norm, anim_readout) =
                    if let Some(spring) = self.quota_springs.get(&pool.pool) {
                        let disp = spring.display_value().clamp(0.0, 100.0);
                        let norm = (disp / 100.0).clamp(0.0, 1.0) as f32;
                        let text = if is_over_limit {
                            drawer_readout
                        } else if !spring.is_settled() {
                            format!("{:.0}%", disp)
                        } else {
                            drawer_readout
                        };
                        (norm, text)
                    } else {
                        (normalized, drawer_readout)
                    };
                DrawerQuotaMetaView::Ok {
                    anim_norm,
                    anim_readout,
                    is_low,
                    is_over_limit,
                    quota_lit,
                }
            }
            PoolQuotaDisplay::Unsupported(_) => DrawerQuotaMetaView::Unsupported,
            PoolQuotaDisplay::Unconfigured(_) => DrawerQuotaMetaView::Unconfigured,
            PoolQuotaDisplay::Error(_) => DrawerQuotaMetaView::Error,
            PoolQuotaDisplay::Missing => DrawerQuotaMetaView::Missing,
        };

        DrawerMetaStrip {
            pool_id: pool.pool.clone(),
            protocol_text,
            latency_text,
            probe_lit,
            quotas_loading,
            quota_view,
            store: self.store.clone(),
            view: cx.entity().clone(),
        }
    }

    fn build_drawer_footer(
        &self,
        pool: &PoolStatus,
        routes: &[PoolRouteEntry],
        cx: &mut Context<Self>,
    ) -> DrawerFooter {
        let armed = self.armed_remove_provider.as_deref() == Some(pool.pool.as_str());
        // 底栏只在确认移除时说明影响范围，平时不放说明文字（The Silent Footer Rule）。
        let note_text = if armed {
            build_remove_provider_impact(routes)
        } else {
            String::new()
        };

        DrawerFooter {
            pool_id: pool.pool.clone(),
            armed,
            note_text,
            view: cx.entity().clone(),
        }
    }
}
