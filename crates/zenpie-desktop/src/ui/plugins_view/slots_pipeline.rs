//! 插件抽屉「运行」分区：启用插件、核心服务开关、独占槽位实现、请求管线（中间件顺序 / 观察者刷盘）
//! 与协议转换策略。
//!
//! 这些控件过去散在列表里，让同一个插件在页面上出现两三次。现在列表只显示对象本身，
//! 控件统一收进对象抽屉，以 40px 设置行呈现（The One Object, One Row Rule、Setting Row）。

use gpui_kit::component::switch::Switch;
use gpui_kit::component::{Sizable as _, h_flex};
use gpui_kit::{AnyElement, Context, IntoElement, ParentElement as _, SharedString, Styled};
use zenpie_api::ProtocolLossyMode;

use super::{PluginsView, builtin_core_id};
use crate::plugins::InstalledPluginRow;
use crate::theme::zp_tokens;
use crate::ui::components::{SegmentItem, SegmentedUnderline, SettingRow, StatusTone, ZpButton};

fn sid(prefix: &str, key: &str) -> SharedString {
    SharedString::from(format!("plugins-set-{prefix}-{key}"))
}

impl PluginsView {
    /// 构建抽屉「运行」分区的设置行。`plugin` 为空表示没有独立插件包的内置核心组件。
    pub(super) fn runtime_rows(
        &self,
        key: &str,
        slots: &[String],
        plugin: Option<&InstalledPluginRow>,
        cx: &mut Context<Self>,
    ) -> Vec<AnyElement> {
        let tokens = zp_tokens(cx);
        let (mcp_enabled, skills_enabled, exclusive, pipeline, protocol) = {
            let model = self.store.read(cx).model();
            (
                model.is_mcp_enabled(),
                model.is_skills_enabled(),
                model.local_plugins().exclusive_slots.clone(),
                model.effective_pipeline_status(),
                model.protocol_status().clone(),
            )
        };
        let has = |name: &str| slots.iter().any(|s| s == name);
        let mut rows: Vec<AnyElement> = Vec::new();

        if let Some(p) = plugin {
            let store = self.store.clone();
            let pid = p.id.clone();
            let host = p.host;
            rows.push(
                SettingRow::new(sid("enabled", key), "启用插件")
                    .control(
                        Switch::new(sid("enabled-switch", key))
                            .small()
                            .checked(p.enabled)
                            .accessibility_label(format!("启用插件 {pid}"))
                            .on_change(move |&next, _, cx| {
                                store.update(cx, |s, cx| {
                                    s.set_plugin_enabled_flow(pid.clone(), host, next, cx);
                                });
                            }),
                    )
                    .into_any_element(),
            );
        }

        if has("mcp") {
            let store = self.store.clone();
            rows.push(
                SettingRow::new(sid("mcp-service", key), "向 Agent 提供 MCP 服务")
                    .control(
                        Switch::new(sid("mcp-service-switch", key))
                            .small()
                            .checked(mcp_enabled)
                            .accessibility_label("向 Agent 提供 MCP 服务")
                            .on_change(move |&next, _, cx| {
                                store.update(cx, |s, cx| s.set_mcp_enabled(next, cx));
                            }),
                    )
                    .into_any_element(),
            );
        }
        if has("skills") {
            let store = self.store.clone();
            rows.push(
                SettingRow::new(sid("skills-service", key), "向 Agent 提供 Skills 服务")
                    .control(
                        Switch::new(sid("skills-service-switch", key))
                            .small()
                            .checked(skills_enabled)
                            .accessibility_label("向 Agent 提供 Skills 服务")
                            .on_change(move |&next, _, cx| {
                                store.update(cx, |s, cx| s.set_skills_enabled(next, cx));
                            }),
                    )
                    .into_any_element(),
            );
        }

        // 独占槽位：只有一个候选时显示当前实现，有多个时用分段切换。
        for slot in exclusive.iter().filter(|s| has(&s.slot)) {
            let row = SettingRow::new(sid(&format!("slot-{}", slot.slot), key), "当前实现");
            let row = if slot.candidates.len() > 1 {
                let store = self.store.clone();
                let slot_name = slot.slot.clone();
                let host = slot.host;
                row.control(
                    SegmentedUnderline::new(
                        sid(&format!("slot-seg-{}", slot.slot), key),
                        slot.candidates
                            .iter()
                            .map(|c| SegmentItem::new(c.clone(), c.clone()))
                            .collect(),
                        slot.active_id.clone().unwrap_or_default(),
                    )
                    .on_select(move |id: &SharedString, _, cx| {
                        store.update(cx, |s, cx| {
                            s.switch_exclusive_slot_flow(
                                id.to_string(),
                                slot_name.clone(),
                                host,
                                cx,
                            );
                        });
                    }),
                )
            } else {
                row.status(builtin_core_id(slot), StatusTone::Neutral)
            };
            rows.push(row.into_any_element());
        }

        let mw_len = pipeline.middlewares.len();
        if let Some((ix, mw)) = pipeline
            .middlewares
            .iter()
            .enumerate()
            .find(|(_, m)| m.plugin_id == key)
        {
            let store_toggle = self.store.clone();
            let pid_toggle = mw.plugin_id.clone();
            rows.push(
                SettingRow::new(sid("pipeline", key), "加入请求管线")
                    .control(
                        Switch::new(sid("pipeline-switch", key))
                            .small()
                            .checked(mw.enabled)
                            .accessibility_label(format!("{key} 加入请求管线"))
                            .on_change(move |&next, _, cx| {
                                let pid = pid_toggle.clone();
                                store_toggle.update(cx, |s, cx| {
                                    s.mutate_pipeline_flow(
                                        move |cfg| {
                                            if let Some(m) = cfg
                                                .middlewares
                                                .iter_mut()
                                                .find(|m| m.plugin_id == pid)
                                            {
                                                m.enabled = next;
                                            }
                                        },
                                        cx,
                                    );
                                });
                            }),
                    )
                    .into_any_element(),
            );
            let store_up = self.store.clone();
            let store_down = self.store.clone();
            rows.push(
                SettingRow::new(sid("order", key), "执行顺序")
                    .status(format!("第 {} / {mw_len} 个", ix + 1), StatusTone::Neutral)
                    .control(
                        h_flex()
                            .gap(tokens.spacing.xs)
                            .child(
                                ZpButton::new(sid("order-up", key))
                                    .ghost()
                                    .small()
                                    .disabled(ix == 0)
                                    .label("提前")
                                    .on_click(move |_, _, cx| {
                                        store_up.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                move |cfg| {
                                                    if ix > 0 && ix < cfg.middlewares.len() {
                                                        cfg.middlewares.swap(ix - 1, ix);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                ZpButton::new(sid("order-down", key))
                                    .ghost()
                                    .small()
                                    .disabled(ix + 1 >= mw_len)
                                    .label("推后")
                                    .on_click(move |_, _, cx| {
                                        store_down.update(cx, |s, cx| {
                                            s.mutate_pipeline_flow(
                                                move |cfg| {
                                                    if ix + 1 < cfg.middlewares.len() {
                                                        cfg.middlewares.swap(ix, ix + 1);
                                                    }
                                                },
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    )
                    .into_any_element(),
            );
        }

        if let Some(obs) = pipeline.observers.iter().find(|o| o.plugin_id == key) {
            let store_toggle = self.store.clone();
            let pid_toggle = obs.plugin_id.clone();
            rows.push(
                SettingRow::new(sid("pipeline", key), "加入请求管线")
                    .control(
                        Switch::new(sid("pipeline-switch", key))
                            .small()
                            .checked(obs.enabled)
                            .accessibility_label(format!("{key} 加入请求管线"))
                            .on_change(move |&next, _, cx| {
                                let pid = pid_toggle.clone();
                                store_toggle.update(cx, |s, cx| {
                                    s.mutate_pipeline_flow(
                                        move |cfg| {
                                            if let Some(o) = cfg
                                                .observers
                                                .iter_mut()
                                                .find(|o| o.plugin_id == pid)
                                            {
                                                o.enabled = next;
                                            }
                                        },
                                        cx,
                                    );
                                });
                            }),
                    )
                    .into_any_element(),
            );
            let store_flush = self.store.clone();
            let pid_flush = obs.plugin_id.clone();
            rows.push(
                SettingRow::new(sid("flush", key), "事件投递")
                    .status(
                        format!("待写入 {} · 已投递 {}", obs.queued, obs.delivered_events),
                        StatusTone::Neutral,
                    )
                    .control(
                        ZpButton::new(sid("flush-btn", key))
                            .small()
                            .disabled(!obs.enabled)
                            .label("立即写入")
                            .on_click(move |_, _, cx| {
                                store_flush.update(cx, |s, cx| {
                                    s.flush_observer_flow(pid_flush.clone(), cx);
                                });
                            }),
                    )
                    .into_any_element(),
            );
        }

        if has("protocol") {
            let cfg = protocol.config.clone();
            let store_lossy = self.store.clone();
            let cfg_lossy = cfg.clone();
            rows.push(
                SettingRow::new(sid("lossy", key), "跨协议转换")
                    .control(
                        SegmentedUnderline::new(
                            sid("lossy-seg", key),
                            vec![
                                SegmentItem::new("best_effort", "尽力兼容"),
                                SegmentItem::new("strict", "严格校验"),
                            ],
                            cfg.lossy_mode.as_str(),
                        )
                        .on_select(move |val: &SharedString, _, cx| {
                            let mut next = cfg_lossy.clone();
                            next.lossy_mode = ProtocolLossyMode::parse(val.as_ref())
                                .unwrap_or(ProtocolLossyMode::BestEffort);
                            store_lossy.update(cx, |s, cx| s.save_protocol_flow(next, cx));
                        }),
                    )
                    .into_any_element(),
            );
            let store_hdr = self.store.clone();
            rows.push(
                SettingRow::new(sid("warn-header", key), "在响应头标出有损转换")
                    .control(
                        Switch::new(sid("warn-header-switch", key))
                            .small()
                            .checked(cfg.expose_warning_header)
                            .accessibility_label("在响应头标出有损转换")
                            .on_change(move |&next, _, cx| {
                                let mut next_cfg = cfg.clone();
                                next_cfg.expose_warning_header = next;
                                store_hdr.update(cx, |s, cx| s.save_protocol_flow(next_cfg, cx));
                            }),
                    )
                    .into_any_element(),
            );
        }

        rows
    }
}
