//! Right workspace Tab 2 (`可用模型 (enabled/total)`) on `模型供应商`:
//! - Eliminates modal-on-modal `ProviderModelsSheetView` nesting
//! - Full-height inline model list with search, capability chips (`全部 | 已启用 | 深度思考 | 视觉理解 | 联网搜索`),
//!   `全选 / 仅推荐 / 清空` batch buttons, context/format tags (`128K`, `1M`), and 1-click switches!

use std::collections::BTreeSet;

use gpui_kit::base::Disableable;
use gpui_kit::component::IconName;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::switch::Switch;
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{ProviderModelFetchStatus, ProviderModelItem};

use super::ProviderDetailTab;
use super::catalog::{
    ModelCapabilityFilter, ProviderBrandGroup, model_has_reasoning, model_has_vision,
    model_has_web_search, recommended_model_ids,
};
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    c, dot, info_pill, mono, scroll_column, subtle_pill, text, tonal_section, weight,
};
use crate::ui::key_sheet::{
    compute_model_selection_request, format_context_tokens, format_protocol_name,
    format_reasoning_summary, sheet_error_box,
};
use crate::ui::motion::{mount_gated_shimmer, state_layer_hover, themed_pill_tab_bar};
use crate::ui::state::LiveMatrix;

#[derive(Clone, PartialEq)]
pub(super) struct ModelsTabSnapshot {
    pub(super) group_key: String,
    pub(super) plugin_id: String,
    pub(super) active_provider_id: String,
    pub(super) active_provider_name: String,
    pub(super) variants: Vec<(String, String, Option<String>, usize, usize)>,
    pub(super) models: Vec<ProviderModelItem>,
    pub(super) selection_mode: String,
    pub(super) fetch_status: Option<ProviderModelFetchStatus>,
    pub(super) fetch_error: Option<String>,
    pub(super) refreshing: bool,
}

/// Strong window-scoped view for Tab 2 (`可用模型`).
pub(super) struct ProviderModelsTabView {
    shell: WeakEntity<ShellView>,
    tx: UnboundedSender<Command>,
    palette: Palette,
    snap: ModelsTabSnapshot,
    enabled_set: BTreeSet<String>,
    prefer_allowlist: bool,
    cap_filter: ModelCapabilityFilter,
    search_query: String,
    search_input: Option<Entity<InputState>>,
    _search_sub: Option<Subscription>,
}

impl ProviderModelsTabView {
    pub(super) fn new(
        shell: WeakEntity<ShellView>,
        tx: UnboundedSender<Command>,
        palette: Palette,
        snap: ModelsTabSnapshot,
    ) -> Self {
        let enabled_set: BTreeSet<String> = snap
            .models
            .iter()
            .filter(|m| m.enabled)
            .map(|m| m.id.clone())
            .collect();
        let prefer_allowlist = snap.selection_mode == "allowlist";
        Self {
            shell,
            tx,
            palette,
            snap,
            enabled_set,
            prefer_allowlist,
            cap_filter: ModelCapabilityFilter::All,
            search_query: String::new(),
            search_input: None,
            _search_sub: None,
        }
    }

    pub(super) fn sync(
        &mut self,
        tx: UnboundedSender<Command>,
        palette: Palette,
        next: ModelsTabSnapshot,
    ) -> bool {
        self.tx = tx;
        let mut changed = false;
        if self.palette != palette {
            self.palette = palette;
            changed = true;
        }
        let target_changed = self.snap.group_key != next.group_key
            || self.snap.active_provider_id != next.active_provider_id;
        let catalog_changed =
            self.snap.models != next.models || self.snap.selection_mode != next.selection_mode;
        if target_changed || catalog_changed {
            self.enabled_set = next
                .models
                .iter()
                .filter(|m| m.enabled)
                .map(|m| m.id.clone())
                .collect();
            self.prefer_allowlist = next.selection_mode == "allowlist";
            if target_changed {
                self.cap_filter = ModelCapabilityFilter::All;
            }
            changed = true;
        }
        if self.snap != next {
            self.snap = next;
            changed = true;
        }
        changed
    }

    fn persist_selection(&self) {
        let all_ids: Vec<String> = self.snap.models.iter().map(|m| m.id.clone()).collect();
        let req = compute_model_selection_request(
            &self.snap.plugin_id,
            &self.snap.active_provider_id,
            self.prefer_allowlist,
            &all_ids,
            &self.enabled_set,
        );
        let _ = self.tx.send(Command::UpdateProviderModelsSelection(req));
    }

    fn filtered_indices(&self) -> Vec<usize> {
        let q = self.search_query.trim().to_ascii_lowercase();
        self.snap
            .models
            .iter()
            .enumerate()
            .filter(|(_, m)| {
                let is_on = self.enabled_set.contains(&m.id);
                let cap_ok = match self.cap_filter {
                    ModelCapabilityFilter::All => true,
                    ModelCapabilityFilter::Enabled => is_on,
                    ModelCapabilityFilter::Reasoning => model_has_reasoning(m),
                    ModelCapabilityFilter::Vision => model_has_vision(m),
                    ModelCapabilityFilter::WebSearch => model_has_web_search(m),
                };
                if !cap_ok {
                    return false;
                }
                if q.is_empty() {
                    return true;
                }
                m.id.to_ascii_lowercase().contains(&q)
                    || m.name.to_ascii_lowercase().contains(&q)
                    || m.owned_by
                        .as_deref()
                        .is_some_and(|o| o.to_ascii_lowercase().contains(&q))
            })
            .map(|(idx, _)| idx)
            .collect()
    }
}

impl Render for ProviderModelsTabView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.search_input.is_none() {
            let input = cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("搜索模型 ID 或名称…")
                    .default_value(self.search_query.clone())
            });
            let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
                if matches!(event, InputEvent::Change) {
                    this.search_query = state.read(cx).value().to_string();
                    cx.notify();
                }
            });
            self.search_input = Some(input);
            self._search_sub = Some(sub);
        }

        let p = self.palette;
        let hover_bg = state_layer_hover(&p, false);
        let total = self.snap.models.len();
        let enabled_count = self
            .snap
            .models
            .iter()
            .filter(|m| self.enabled_set.contains(&m.id))
            .count();
        let filtered = self.filtered_indices();

        // Optional multi-plan selector strip
        let plan_strip =
            (self.snap.variants.len() > 1).then(|| {
                let mut pills = div().flex().flex_wrap().gap(px(6.));
                let gkey = self.snap.group_key.clone();
                for (v_idx, (prov_id, title, reg, en_cnt, tot_cnt)) in
                    self.snap.variants.iter().enumerate()
                {
                    let active = prov_id == &self.snap.active_provider_id;
                    let pid_click = prov_id.clone();
                    let gkey_click = gkey.clone();
                    let shell_weak = self.shell.clone();
                    let lbl = match reg {
                        Some(r) => format!("{title} · {r}"),
                        None => title.clone(),
                    };
                    pills =
                        pills.child(
                            div()
                                .id(SharedString::from(format!("models-plan-pill-{v_idx}")))
                                .px(px(10.))
                                .py(px(5.))
                                .rounded(px(size::COMPACT_TRACK_RADIUS))
                                .cursor_pointer()
                                .bg(if active {
                                    c(p.primary_container)
                                } else {
                                    c(p.surface_container)
                                })
                                .when(!active, move |d| d.hover(move |h| h.bg(hover_bg)))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .child(
                                    text(
                                        type_scale::SUB,
                                        if active {
                                            p.on_primary_container
                                        } else {
                                            p.text_primary
                                        },
                                        lbl,
                                    )
                                    .font_weight(weight(if active { 600 } else { 500 })),
                                )
                                .child(subtle_pill(&p, format!("{en_cnt}/{tot_cnt}")))
                                .on_click(move |_, _, cx| {
                                    if let Some(shell) = shell_weak.upgrade() {
                                        shell.update(cx, |this, cx| {
                                            this.models_ui
                                                .borrow_mut()
                                                .selected_plan_by_group
                                                .insert(gkey_click.clone(), pid_click.clone());
                                            cx.notify();
                                        });
                                    }
                                }),
                        );
                }
                pills
            });

        // Search + Refresh top bar
        let has_query = !self.search_query.trim().is_empty();
        let pl_ref = self.snap.plugin_id.clone();
        let pr_ref = self.snap.active_provider_id.clone();
        let search_row = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(10.))
            .child(
                div()
                    .debug_selector(|| "provider-models-search-bar".to_string())
                    .flex_1()
                    .max_w(px(360.))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .when_some(self.search_input.as_ref(), |d, input| {
                        d.child(div().flex_1().min_w_0().child(Input::new(input)))
                    })
                    .when(has_query, |d| {
                        d.child(
                            Button::new("pm-inline-clear-search")
                                .icon(IconName::Close)
                                .ghost()
                                .compact()
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(inp) = &this.search_input {
                                        inp.update(cx, |s, cx| {
                                            s.set_value(String::new(), window, cx);
                                        });
                                    }
                                    this.search_query.clear();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(text(
                        type_scale::SUB,
                        p.text_secondary,
                        format!("已启用 {enabled_count} / 共 {total} 个模型"),
                    ))
                    .child(
                        Button::new("pm-inline-refresh")
                            .label(if self.snap.refreshing {
                                "刷新中…"
                            } else {
                                "刷新列表"
                            })
                            .icon(IconName::RefreshCw)
                            .outline()
                            .compact()
                            .disabled(self.snap.refreshing)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let _ = this.tx.send(Command::RefreshProviderModels {
                                    plugin_id: Some(pl_ref.clone()),
                                    provider_id: Some(pr_ref.clone()),
                                    sync_routes: true,
                                });
                                cx.notify();
                            })),
                    ),
            );

        // Capability chips + Batch buttons (`全选 / 仅推荐 / 清空`)
        let cap_idx = ModelCapabilityFilter::ALL
            .iter()
            .position(|&f| f == self.cap_filter)
            .unwrap_or(0);
        let entity_weak = cx.entity().downgrade();
        let cap_bar = themed_pill_tab_bar(
            "pm-capability-chips",
            ModelCapabilityFilter::ALL.map(|f| f.label()),
            cap_idx,
            move |&idx, _window, cx| {
                if let Some(view) = entity_weak.upgrade() {
                    view.update(cx, |this, cx| {
                        this.cap_filter = ModelCapabilityFilter::ALL
                            .get(idx)
                            .copied()
                            .unwrap_or_default();
                        cx.notify();
                    });
                }
            },
        );

        let batch_row = div()
            .flex()
            .items_center()
            .justify_between()
            .flex_wrap()
            .gap(px(8.))
            .child(cap_bar)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("pm-batch-all-on")
                            .label("全选")
                            .outline()
                            .compact()
                            .disabled(total == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefer_allowlist = false;
                                this.enabled_set =
                                    this.snap.models.iter().map(|m| m.id.clone()).collect();
                                this.persist_selection();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pm-batch-recommended")
                            .label("仅推荐")
                            .outline()
                            .compact()
                            .disabled(total == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefer_allowlist = true;
                                this.enabled_set = recommended_model_ids(&this.snap.models);
                                this.persist_selection();
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("pm-batch-clear")
                            .label("清空")
                            .ghost()
                            .compact()
                            .disabled(total == 0)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.prefer_allowlist = true;
                                this.enabled_set.clear();
                                this.persist_selection();
                                cx.notify();
                            })),
                    ),
            );

        let mut top_controls = div()
            .flex_none()
            .px(px(24.))
            .pt(px(14.))
            .pb(px(10.))
            .border_b_1()
            .border_color(c(p.hairline))
            .flex()
            .flex_col()
            .gap(px(10.));
        if let Some(strip) = plan_strip {
            top_controls = top_controls.child(strip);
        }
        top_controls = top_controls.child(search_row).child(batch_row);
        if let Some(err) = &self.snap.fetch_error {
            top_controls = top_controls.child(sheet_error_box(err, cx));
        }

        // Scrollable full-height inline model list
        let mut list = scroll_column("provider-models-inline-scroll")
            .px(px(24.))
            .py(px(14.))
            .gap(px(10.));

        if let Some(shimmer) = mount_gated_shimmer(
            &p,
            "provider-models-loading-shimmer",
            "正在获取模型列表…",
            self.snap.refreshing,
            self.snap.models.is_empty(),
        ) {
            list = list.child(tonal_section(&p).p(px(20.)).child(shimmer));
        } else if self.snap.models.is_empty() {
            let shell_weak = self.shell.clone();
            let is_unconfigured =
                self.snap.fetch_status == Some(ProviderModelFetchStatus::Unconfigured);
            let empty_msg = match self.snap.fetch_status {
                Some(ProviderModelFetchStatus::Unconfigured) => format!(
                    "请先在「密钥与接入」中为 {} 添加 API 密钥或完成账号登录，之后自动同步模型列表。",
                    self.snap.active_provider_name
                ),
                Some(ProviderModelFetchStatus::Unsupported) => {
                    "该供应商未提供在线模型列表，可在「路由与转发」中直接填写模型名称创建路线。"
                        .to_string()
                }
                _ => "暂无模型列表数据，可点击右上角「刷新列表」重新获取。".to_string(),
            };
            list = list.child(
                tonal_section(&p)
                    .p(px(20.))
                    .gap(px(10.))
                    .child(text(type_scale::SUB, p.text_secondary, empty_msg))
                    .when(is_unconfigured, |d| {
                        d.child(
                            div().flex().child(
                                Button::new("pm-empty-goto-keys")
                                    .label("去添加密钥")
                                    .primary()
                                    .compact()
                                    .on_click(move |_, _, cx| {
                                        if let Some(shell) = shell_weak.upgrade() {
                                            shell.update(cx, |this, cx| {
                                                this.models_ui.borrow_mut().provider_tab =
                                                    ProviderDetailTab::Keys;
                                                cx.notify();
                                            });
                                        }
                                    }),
                            ),
                        )
                    }),
            );
        } else if filtered.is_empty() {
            list = list.child(tonal_section(&p).p(px(20.)).child(text(
                type_scale::SUB,
                p.text_secondary,
                "没有符合当前搜索或能力筛选条件的模型。",
            )));
        } else {
            let mut container = tonal_section(&p).overflow_hidden();
            for (pos, idx) in filtered.into_iter().enumerate() {
                let Some(m) = self.snap.models.get(idx) else {
                    continue;
                };
                let is_on = self.enabled_set.contains(&m.id);
                let model_id = m.id.clone();
                let toggle_id = model_id.clone();
                let display_name = (!m.name.trim().is_empty()
                    && !m.name.eq_ignore_ascii_case(&m.id))
                .then(|| m.name.clone());

                let ctx_tag = m
                    .limit
                    .as_ref()
                    .and_then(|l| l.context)
                    .map(format_context_tokens);
                let has_think = model_has_reasoning(m);
                let has_vis = model_has_vision(m);
                let has_web = model_has_web_search(m);
                let reasoning_note = format_reasoning_summary(&m.reasoning_efforts);

                let mut tags = div().flex().items_center().flex_wrap().gap(px(5.));
                if let Some(ctx_str) = ctx_tag {
                    tags = tags.child(info_pill(&p, ctx_str));
                }
                for proto in m.protocols.iter().take(3) {
                    tags = tags.child(subtle_pill(&p, format_protocol_name(proto)));
                }
                if has_think {
                    tags = tags.child(subtle_pill(&p, "深度思考"));
                }
                if has_vis {
                    tags = tags.child(subtle_pill(&p, "视觉理解"));
                }
                if has_web {
                    tags = tags.child(subtle_pill(&p, "联网搜索"));
                }

                container = container.child(
                    div()
                        .flex_shrink_0()
                        .min_h(px(50.))
                        .px(px(14.))
                        .py(px(9.))
                        .debug_selector(move || format!("provider-model-row-{pos}"))
                        .when(pos > 0, |d| d.border_t_1().border_color(c(p.hairline)))
                        .hover(move |d| d.bg(hover_bg))
                        .flex()
                        .items_center()
                        .justify_between()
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
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap(px(8.))
                                        .child(dot(
                                            &p,
                                            if is_on {
                                                crate::pages::Status::Ok
                                            } else {
                                                crate::pages::Status::Idle
                                            },
                                        ))
                                        .child(
                                            mono(
                                                if is_on {
                                                    p.text_primary
                                                } else {
                                                    p.text_secondary
                                                },
                                                model_id,
                                                cx,
                                            )
                                            .font_weight(weight(if is_on { 600 } else { 400 })),
                                        )
                                        .when_some(display_name, |d, name| {
                                            d.child(text(type_scale::SUB, p.text_secondary, name))
                                        }),
                                )
                                .child(
                                    div()
                                        .pl(px(15.))
                                        .flex()
                                        .items_center()
                                        .flex_wrap()
                                        .gap(px(6.))
                                        .child(tags)
                                        .when_some(reasoning_note, |d, note| {
                                            d.child(text(
                                                type_scale::CAPTION,
                                                p.text_tertiary,
                                                note,
                                            ))
                                        }),
                                ),
                        )
                        .child(
                            Switch::new(SharedString::from(format!("pm-inline-sw-{idx}")))
                                .checked(is_on)
                                .on_click(cx.listener(move |this, checked: &bool, _, cx| {
                                    if *checked {
                                        this.enabled_set.insert(toggle_id.clone());
                                    } else {
                                        this.enabled_set.remove(&toggle_id);
                                    }
                                    this.persist_selection();
                                    cx.notify();
                                })),
                        ),
                );
            }
            list = list.child(container);
        }

        div()
            .size_full()
            .min_h_0()
            .flex()
            .flex_col()
            .child(top_controls)
            .child(list)
    }
}

pub(super) fn build_models_tab_snapshot(
    live: &LiveMatrix,
    group: &ProviderBrandGroup,
    active_provider_id: &str,
) -> ModelsTabSnapshot {
    let active_var = group
        .variants
        .iter()
        .find(|v| v.cap.provider_id == active_provider_id)
        .or_else(|| group.variants.first());
    let active_pid = active_var
        .map(|v| v.cap.provider_id.clone())
        .unwrap_or_else(|| active_provider_id.to_string());
    let active_name = active_var
        .map(|v| {
            if v.cap.name.trim().is_empty() {
                v.cap.provider_id.clone()
            } else {
                v.cap.name.clone()
            }
        })
        .unwrap_or_else(|| group.title.clone());

    let variants = group
        .variants
        .iter()
        .map(|v| {
            (
                v.cap.provider_id.clone(),
                v.plan_title.clone(),
                v.region_badge.clone(),
                v.enabled_models,
                v.total_models,
            )
        })
        .collect();

    let entry = live
        .provider_models
        .providers
        .iter()
        .find(|e| e.plugin_id == group.plugin_id && e.provider_id == active_pid);

    ModelsTabSnapshot {
        group_key: group.key.clone(),
        plugin_id: group.plugin_id.clone(),
        active_provider_id: active_pid,
        active_provider_name: active_name,
        variants,
        models: entry.map(|e| e.models.clone()).unwrap_or_default(),
        selection_mode: entry
            .map(|e| e.selection_mode.clone())
            .unwrap_or_else(|| "all".into()),
        fetch_status: entry.map(|e| e.status),
        fetch_error: entry.and_then(|e| e.error.clone()),
        refreshing: live.provider_models_refreshing,
    }
}
