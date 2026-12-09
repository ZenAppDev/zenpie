//! 实时「总览」页（02-layout.md §4.4）：网关指标卡、端点、联邦节点与对齐日志表。

use gpui_kit::component::{Icon, IconName};
use zenpie_api::PeerHealth;

use super::components::{
    ColSpec, aligned_table, c, dot, empty_state_card, mono_chip, page_header_bar, scroll_column,
    section_heading, status_pill, surface_card, text,
};
use super::state::LiveMatrix;
use super::*;
use crate::session::Command;

impl ShellView {
    /// 实时「总览」页：网关状态、插件/Agent 计数、KeyPool 健康度与最近日志。
    pub(super) fn live_overview(&self, live: &LiveMatrix, cx: &mut Context<Self>) -> AnyElement {
        let p = self.palette();
        let live_badge = if live.sse_connected {
            status_pill(p, Status::Ok, "实时推送已连接")
        } else if live.status == Status::Error {
            status_pill(p, Status::Error, "推送断开 · 重连中")
        } else {
            status_pill(p, Status::Warn, "正在建立推送…")
        };
        let header = page_header_bar(
            p,
            "总览",
            Some("本地网关运行态势、插件能力与实时日志（由后端 SSE 自动推送）".into()),
            Some(live_badge.into_any_element()),
        );

        let (
            gw_val,
            gw_note,
            gw_status,
            inf_endpoint,
            adm_endpoint,
            plugins_val,
            agents_val,
            keys_val,
        ) = match &live.overview {
            Some(ov) => (
                if ov.status.safe_mode {
                    "安全模式".to_string()
                } else {
                    "运行中".to_string()
                },
                format!("v{} · 已运行 {}s", ov.status.version, ov.status.uptime_secs),
                if ov.status.safe_mode {
                    Status::Warn
                } else {
                    Status::Ok
                },
                format!("http://{}", ov.status.inference_addr),
                format!("http://{}", ov.status.admin_addr),
                format!("{} / {}", ov.active_plugins, ov.total_plugins),
                format!("{} 个", ov.agent_count),
                format!("{} / {}", ov.healthy_keys, ov.key_count),
            ),
            None if live.status == Status::Error => (
                "连接失败".to_string(),
                live.message
                    .clone()
                    .unwrap_or_else(|| "无法连接本机 zenpied".to_string()),
                Status::Error,
                "未连接".to_string(),
                "未连接".to_string(),
                "—".to_string(),
                "—".to_string(),
                "—".to_string(),
            ),
            None => (
                "连接中".to_string(),
                "等待本机 zenpied 响应".to_string(),
                Status::Idle,
                "连接中…".to_string(),
                "连接中…".to_string(),
                "—".to_string(),
                "—".to_string(),
                "—".to_string(),
            ),
        };

        let pool_count = live
            .overview
            .as_ref()
            .map_or(live.keypools.len(), |ov| ov.pool_count);
        let metrics_data = [
            ("网关状态", gw_val, gw_note, gw_status, IconName::Globe),
            (
                "已激活插件",
                plugins_val,
                format!("{} 个独占能力页", self.capabilities.len()),
                Status::Ok,
                IconName::GalleryVerticalEnd,
            ),
            (
                "本机 Agent",
                agents_val,
                "支持 Plan-Only 原子同步".to_string(),
                Status::Ok,
                IconName::Bot,
            ),
            (
                "健康凭据",
                keys_val,
                format!("{pool_count} 个 KeyPool"),
                if pool_count == 0 {
                    Status::Idle
                } else {
                    Status::Ok
                },
                IconName::Cpu,
            ),
        ];

        let mut metrics = div().w_full().flex().gap(px(12.));
        for (label, val, note, st, icon) in metrics_data {
            metrics = metrics.child(
                surface_card(p)
                    .flex_1()
                    .min_w_0()
                    .p(px(16.))
                    .gap(px(8.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(px(8.))
                            .child(text(type_scale::SUB, p.text_secondary, label))
                            .child(
                                Icon::new(icon)
                                    .size(px(15.))
                                    .text_color(c(p.text_tertiary())),
                            ),
                    )
                    .child(text(type_scale::METRIC, p.text_primary, val))
                    .child(
                        div()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(dot(p, st))
                            .child(
                                text(type_scale::SUB, p.text_secondary, note)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            ),
                    ),
            );
        }

        let endpoints = surface_card(p)
            .p(px(16.))
            .gap(px(12.))
            .child(section_heading(
                p,
                IconName::SquareTerminal,
                "本机网关端点与快捷入口",
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(
                            Button::new("ov-go-models")
                                .label("模型与 KeyPool")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.goto(PageId::Providers);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("ov-go-agents")
                                .label("同步 Agent")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.goto(PageId::Agents);
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("ov-go-plugins")
                                .label("插件中心")
                                .outline()
                                .compact()
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.goto(PageId::Plugins);
                                    cx.notify();
                                })),
                        )
                        .into_any_element(),
                ),
            ))
            .child(
                div()
                    .pt(px(10.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "推理面（OpenAI / Anthropic / Gemini / MCP）",
                    ))
                    .child(mono_chip(p, inf_endpoint, cx)),
            )
            .child(
                div()
                    .pt(px(8.))
                    .border_t_1()
                    .border_color(c(p.hairline))
                    .flex()
                    .justify_between()
                    .items_center()
                    .gap(px(16.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        "管理面（Admin API / SSE）",
                    ))
                    .child(mono_chip(p, adm_endpoint, cx)),
            );

        let peer_section = (!live.peers.is_empty()).then(|| {
            let mut card = surface_card(p)
                .p(px(16.))
                .gap(px(10.))
                .child(section_heading(
                    p,
                    IconName::Globe,
                    format!("对等联邦节点（{}）", live.peers.len()),
                    None,
                ));
            for peer in &live.peers {
                let peer_status = match peer.health {
                    PeerHealth::Online => Status::Ok,
                    PeerHealth::Degraded => Status::Warn,
                    PeerHealth::Unreachable | _ => Status::Error,
                };
                let health_str = match peer.health {
                    PeerHealth::Online => "在线",
                    PeerHealth::Degraded => "降级",
                    PeerHealth::Unreachable | _ => "离线",
                };
                let lat = peer
                    .latency_ms
                    .map(|ms| format!("{ms}ms"))
                    .unwrap_or_else(|| "—".into());
                let pid_probe = peer.id.clone();
                card = card.child(
                    div()
                        .pt(px(10.))
                        .border_t_1()
                        .border_color(c(p.hairline))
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
                                .gap(px(10.))
                                .child(status_pill(p, peer_status, health_str))
                                .child(text(
                                    type_scale::BODY,
                                    p.text_primary,
                                    format!("{} ({})", peer.name, peer.id),
                                ))
                                .child(
                                    text(
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!(
                                            "{} · {} · {} 模型 · {} MCP",
                                            zone_label(peer.zone),
                                            lat,
                                            peer.model_count,
                                            peer.mcp_tool_count
                                        ),
                                    )
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                                ),
                        )
                        .child(
                            div().flex_none().child(
                                Button::new(SharedString::from(format!("ov-probe-{}", peer.id)))
                                    .label("探活")
                                    .outline()
                                    .compact()
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        if let Some(live) = &mut this.live {
                                            let _ = live.tx.send(Command::ProbePeer {
                                                id: pid_probe.clone(),
                                            });
                                        }
                                        cx.notify();
                                    })),
                            ),
                        ),
                );
            }
            card
        });

        let recent_logs = {
            let mut block = div().flex().flex_col().gap(px(10.)).child(section_heading(
                p,
                IconName::FileText,
                "最近网关日志",
                Some(
                    Button::new("ov-go-usage")
                        .label("查看全部日志")
                        .ghost()
                        .compact()
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.goto(PageId::Usage);
                            cx.notify();
                        }))
                        .into_any_element(),
                ),
            ));
            if live.logs.is_empty() {
                block = block.child(empty_state_card(
                    p,
                    IconName::FileText,
                    "暂无日志记录",
                    "发起推理或插件调用后，这里会实时展示最新网关事件。",
                    None,
                ));
            } else {
                let cols = [
                    ColSpec::fixed_mono("插件", 148.0),
                    ColSpec::fixed("级别", 88.0),
                    ColSpec::flex("内容"),
                ];
                let rows: Vec<Vec<String>> = live
                    .logs
                    .iter()
                    .take(8)
                    .map(|l| vec![l.plugin.clone(), l.level.to_uppercase(), l.message.clone()])
                    .collect();
                block = block.child(aligned_table(p, &cols, &rows, cx));
            }
            block
        };

        self.padded()
            .gap(px(16.))
            .child(header)
            .child(
                scroll_column("live-overview-scroll")
                    .gap(px(16.))
                    .child(metrics)
                    .child(endpoints)
                    .when_some(peer_section, |d, sec| d.child(sec))
                    .child(recent_logs),
            )
            .into_any_element()
    }
}
