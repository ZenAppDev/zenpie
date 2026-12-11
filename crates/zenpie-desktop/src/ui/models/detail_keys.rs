//! 抽屉分区 1「密钥列表」、单把密钥行内编辑/轮换与持久化优先级排序动作。

use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, Focusable as _, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, Styled, Window, div,
};
use zenpie_api::{PoolKeyStatus, PoolStatus};

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    KeySegmentState, OverflowTooltipText, StatusTone, ZpButton, ZpButtonVariant, ZpInput,
};
use crate::ui::state::DangerAction;

use super::projection::{key_segment_cue, ordered_keys_and_segments, register_test_target};
use super::quota::format_request_count;
use super::{KeyInlineEditorMode, KeyInlineEditorState, ModelsView};

impl ModelsView {
    /// 打开指定密钥的行内编辑器（编辑备注或轮换密钥）。
    pub(super) fn open_key_inline_editor(
        &mut self,
        target: KeyInlineEditorState,
        current_label: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mode = target.mode;
        self.add_key_open = false;
        self.add_key_from_unmatched_intake = false;
        self.add_key_target_pool = None;
        self.add_key_error = None;
        self.key_inline_editor = Some(target);
        let initial_val = match mode {
            KeyInlineEditorMode::Label => current_label,
            KeyInlineEditorMode::RotateSecret => String::new(),
        };
        let placeholder = match mode {
            KeyInlineEditorMode::Label => "输入新备注名称",
            KeyInlineEditorMode::RotateSecret => "粘贴新的 API Key（保存后重置健康状态）",
        };
        self.key_editor_input.update(cx, |input, cx| {
            input.set_placeholder(placeholder, window, cx);
            input.set_value(initial_val, window, cx);
        });
        let fh = self.key_editor_input.read(cx).focus_handle(cx);
        window.focus(&fh, cx);
        cx.notify();
    }

    /// 取消单把密钥行内编辑。
    pub(super) fn cancel_key_inline_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.key_inline_editor = None;
        self.key_editor_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        window.focus(&self.focus_handle, cx);
        cx.notify();
    }

    /// 提交单把密钥备注修改或密钥轮换（`UpdatePoolKey`）。
    pub(super) fn submit_key_inline_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(editor) = self.key_inline_editor.clone() else {
            return;
        };
        let raw = self.key_editor_input.read(cx).value().to_string();
        let (label_arg, secret_arg) = match editor.mode {
            KeyInlineEditorMode::Label => (Some(raw.as_str()), None),
            KeyInlineEditorMode::RotateSecret => (None, Some(raw.as_str())),
        };
        let res = self.store.update(cx, |s, cx| {
            s.update_pool_key(
                &editor.plugin,
                &editor.pool,
                editor.key_id,
                label_arg,
                secret_arg,
                cx,
            )
        });
        match res {
            Ok(()) => {
                self.key_inline_editor = None;
                self.key_editor_input
                    .update(cx, |input, cx| input.set_value("", window, cx));
                window.focus(&self.focus_handle, cx);
            }
            Err(err) => {
                if let Some(active) = self.key_inline_editor.as_mut() {
                    active.error = Some(err);
                }
            }
        }
        cx.notify();
    }

    /// 抽屉内「上移」单把密钥优先级（调用 `store.update_pool_key_priority` 持久化到 `zenpied` 并更新池内顺序）。
    pub(super) fn move_key_up(&mut self, pool_id: &str, key_id: u64, cx: &mut Context<Self>) {
        let Some((plugin_id, mut sorted_keys)) = ({
            let model = self.store.read(cx).model();
            model.find_pool(pool_id).map(|pool| {
                let mut keys = pool.keys.clone();
                keys.sort_by_key(|k| (k.priority, k.id));
                (pool.plugin.clone(), keys)
            })
        }) else {
            return;
        };

        let Some(pos) = sorted_keys.iter().position(|k| k.id == key_id) else {
            return;
        };
        if pos == 0 {
            return;
        }
        sorted_keys.swap(pos, pos - 1);

        // 归一化交换后的优先级并持久化到后端（先更新被顺延的密钥，最后更新上移目标密钥以获得干净提示）
        let mut updates: Vec<(u64, u32)> = Vec::new();
        for (idx, key) in sorted_keys.iter().enumerate() {
            let next_prio = idx as u32;
            if key.id != key_id && key.priority != next_prio {
                updates.push((key.id, next_prio));
            }
        }
        updates.push((key_id, (pos - 1) as u32));

        self.store.update(cx, |s, cx| {
            for (kid, prio) in updates {
                let _ = s.update_pool_key_priority(&plugin_id, pool_id, kid, prio, cx);
            }
        });
        self.trigger_local_lit(&format!("keyorder:{pool_id}"), cx);
        cx.notify();
    }

    /// 抽屉分区 1：密钥列表（`15px Headline ink` 标题 + 行内折叠 `+ 添加密钥` 表单 + 单行 `40px` 密集行 + 悬停/聚焦浮层操作，零常驻 236px 空白槽位）。
    pub(super) fn render_drawer_keys_section(
        &self,
        pool: &PoolStatus,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let is_failover = !pool.strategy.eq_ignore_ascii_case("round_robin");
        let row_hover_bg = c.hover_on(c.slab);
        let (
            ordered_snapshots,
            supports_api_key,
            show_demo_429_toggle,
            demo_429_active,
            picker_pools,
        ) = {
            let model = self.store.read(cx).model();
            let ordered = ordered_keys_and_segments(model, pool);
            let snapshots: Vec<(PoolKeyStatus, KeySegmentState, u64, Option<String>, bool)> =
                ordered
                    .into_iter()
                    .map(|(key, seg_state)| {
                        let meta = model.key_meta(&pool.plugin, &pool.pool, key.id);
                        let requests = meta.map_or(0, |m| m.requests);
                        let last_error = meta.and_then(|m| m.last_error.clone());
                        let danger_action = DangerAction::RemovePoolKey {
                            plugin: pool.plugin.clone(),
                            pool: pool.pool.clone(),
                            key_id: key.id,
                        };
                        let is_armed = model.is_danger_armed(&danger_action);
                        (key, seg_state, requests, last_error, is_armed)
                    })
                    .collect();
            let is_oauth_only = model.is_provider_oauth_capable(&pool.plugin, &pool.pool)
                && !model.provider_capabilities().iter().any(|cap| {
                    cap.plugin_id == pool.plugin
                        && cap.provider_id == pool.pool
                        && cap.auth.iter().any(|a| a.eq_ignore_ascii_case("api_key"))
                });
            let show_429 = model.is_demo() && pool.pool == "anthropic";
            let demo_429 = model.is_demo_429_simulated();
            let pickers: Vec<(String, String, String)> = if self.add_key_from_unmatched_intake {
                model
                    .visible_model_pools()
                    .into_iter()
                    .filter(|p| {
                        !self.removed_pools.contains(&p.pool)
                            && !model.is_provider_oauth_capable(&p.plugin, &p.pool)
                    })
                    .map(|p| {
                        let disp = model.resolve_pool_display_name(&p.pool);
                        (p.plugin, p.pool, disp)
                    })
                    .collect()
            } else {
                Vec::new()
            };
            (snapshots, !is_oauth_only, show_429, demo_429, pickers)
        };

        let action_btn_w = px_to_rems(44.0).to_pixels(rem_size);
        let remove_btn_w = px_to_rems(68.0).to_pixels(rem_size);
        let pinned_key_state =
            window.use_keyed_state("models-pinned-key-actions", cx, |_, _| None::<SharedString>);
        let pinned_key_uid = pinned_key_state.read(cx).clone();

        let mut key_rows = Vec::with_capacity(ordered_snapshots.len());
        for (idx, (key, seg_state, requests, last_error, is_armed)) in
            ordered_snapshots.into_iter().enumerate()
        {
            let req_text = format_request_count(requests);
            let (cue_text, cue_tone) = key_segment_cue(seg_state, key.cooldown_secs);
            let cue_color = match cue_tone {
                StatusTone::Err => c.err_fg,
                StatusTone::Warn => c.warn_fg,
                StatusTone::Live => c.live_fg,
                StatusTone::Neutral => match seg_state {
                    KeySegmentState::Active => c.ink_2,
                    _ => c.ink_3,
                },
            };

            let danger_action = DangerAction::RemovePoolKey {
                plugin: pool.plugin.clone(),
                pool: pool.pool.clone(),
                key_id: key.id,
            };

            let key_uid = SharedString::from(format!("{}:{}:{}", pool.plugin, pool.pool, key.id));
            let row_group = SharedString::from(format!("models-krow-{key_uid}"));
            let masked_text = if key.masked.trim().is_empty() {
                "••••".to_string()
            } else {
                key.masked.clone()
            };
            // 仅在限流 / 异常时行内展示脱敏错误并附完整 Tooltip
            let inline_error = if matches!(
                seg_state,
                KeySegmentState::RateLimited | KeySegmentState::Error
            ) {
                last_error
            } else {
                None
            };
            let error_color = if matches!(seg_state, KeySegmentState::Error) {
                c.err_fg
            } else {
                c.warn_fg
            };

            // 单把密钥 4×12px 迷你状态竖条
            let (seg_w, seg_h) = tokens.layout.meter_small;
            let mini_seg = div()
                .w(seg_w)
                .h(seg_h)
                .flex_shrink_0()
                .rounded(tokens.radius.px)
                .map(|el| match seg_state {
                    KeySegmentState::Active => el.bg(c.ink),
                    KeySegmentState::Standby => el.bg(c.ink).opacity(0.28),
                    KeySegmentState::Disabled => el.border_1().border_color(c.line_strong),
                    KeySegmentState::RateLimited => el.bg(c.warn),
                    KeySegmentState::Error => el.bg(c.err),
                });

            let key_text_color = match seg_state {
                KeySegmentState::Active | KeySegmentState::RateLimited | KeySegmentState::Error => {
                    c.ink
                }
                KeySegmentState::Standby | KeySegmentState::Disabled => c.ink_3,
            };

            let view_for_up = cx.entity().clone();
            let up_pool = pool.pool.clone();
            let up_key_id = key.id;

            let view_for_label = cx.entity().clone();
            let label_plugin = pool.plugin.clone();
            let label_pool = pool.pool.clone();
            let label_key_id = key.id;
            let current_key_label = key.label.clone();

            let view_for_rotate = cx.entity().clone();
            let rotate_plugin = pool.plugin.clone();
            let rotate_pool = pool.pool.clone();
            let rotate_key_id = key.id;
            let rotate_current_label = key.label.clone();

            let store_for_remove = self.store.clone();
            let remove_action = danger_action.clone();

            let active_editor = self.key_inline_editor.as_ref().filter(|ed| {
                ed.plugin == pool.plugin && ed.pool == pool.pool && ed.key_id == key.id
            });
            let is_editing_this_key = active_editor.is_some();
            let key_label_text = key.label.trim().to_string();

            let row_focus = window
                .use_keyed_state(
                    SharedString::from(format!("models-key-row-fh-{key_uid}")),
                    cx,
                    |_, cx| cx.focus_handle(),
                )
                .read(cx)
                .clone();
            let is_menu_pinned = pinned_key_uid.as_ref() == Some(&key_uid);
            let actions_pinned = is_armed
                || is_editing_this_key
                || is_menu_pinned
                || row_focus.contains_focused(window, cx);
            let pinned_state_for_more = pinned_key_state.clone();
            let key_uid_for_more = key_uid.clone();

            let main_row = h_flex()
                .id(SharedString::from(format!("models-key-row-{key_uid}")))
                .group(row_group.clone())
                .track_focus(&row_focus)
                .relative()
                .w_full()
                .min_h(tokens.height.dense_row)
                .px(tokens.spacing.xl)
                .py(tokens.spacing.xs)
                .items_center()
                .gap(tokens.spacing.sm)
                .hover(move |s| s.bg(row_hover_bg))
                // 1. 01 序号（故障转移模式显示，均衡轮询留白保持对齐）
                .child(
                    div()
                        .w(px_to_rems(20.0))
                        .flex_shrink_0()
                        .whitespace_nowrap()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .zp_tabular_nums()
                        .child(if is_failover {
                            format!("{:02}", idx + 1)
                        } else {
                            String::new()
                        }),
                )
                // 2. 迷你状态竖条
                .child(mini_seg)
                // 3. 脱敏密钥 + 完整备注 + 行内 429 报错（静止态享受整行剩余宽度，零 236px 空白预留）
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap(tokens.spacing.xxs)
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("models-key-masked-{key_uid}")),
                                masked_text,
                            )
                            .role(tokens.typography.mono)
                            .color(key_text_color)
                            .w_full(),
                        )
                        .when(!key_label_text.is_empty(), |this| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("models-key-label-{key_uid}")),
                                    key_label_text,
                                )
                                .role(tokens.typography.label)
                                .color(c.ink_3)
                                .w_full(),
                            )
                        })
                        .when_some(inline_error, |this, err| {
                            this.child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!("models-key-err-{key_uid}")),
                                    err,
                                )
                                .role(tokens.typography.label)
                                .color(error_color)
                                .w_full(),
                            )
                        }),
                )
                // 4. 静止态紧凑状态与请求数（仅占自身自然宽度，悬停/聚焦/武装时平滑隐去）
                .child(
                    h_flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap(tokens.spacing.sm)
                        .opacity(if actions_pinned { 0.0 } else { 1.0 })
                        .group_hover(row_group.clone(), |s| s.opacity(0.0))
                        .child(
                            div()
                                .whitespace_nowrap()
                                .text_color(cue_color)
                                .zp_text(tokens.typography.label, &fonts)
                                .zp_tabular_nums()
                                .child(cue_text),
                        )
                        .child(
                            div()
                                .min_w(px_to_rems(44.0))
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_right()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.mono, &fonts)
                                .zp_tabular_nums()
                                .child(req_text),
                        ),
                )
                // 5. 悬停/聚焦/固定操作条（让出右侧 28px 常驻 `···` 触发器，零遮挡与零裁切）
                .child(
                    h_flex()
                        .absolute()
                        .right(px_to_rems(52.0))
                        .top_0()
                        .bottom_0()
                        .pl(tokens.spacing.sm)
                        .bg(if actions_pinned { c.slab } else { row_hover_bg })
                        .justify_end()
                        .items_center()
                        .gap(tokens.spacing.xs)
                        .opacity(if actions_pinned { 1.0 } else { 0.0 })
                        .group_hover(row_group, |s| s.opacity(1.0).bg(row_hover_bg))
                        .when(is_failover, |this| {
                            this.child(register_test_target(
                                div()
                                    .id(SharedString::from(format!("models-key-up-{}", key.id)))
                                    .child(
                                        ZpButton::new(SharedString::from(format!(
                                            "models-key-up-btn-{key_uid}"
                                        )))
                                        .small()
                                        .ghost()
                                        .fixed_width(action_btn_w)
                                        .disabled(idx == 0)
                                        .label("上移")
                                        .on_click(
                                            move |_, _, cx| {
                                                view_for_up.update(cx, |this, cx| {
                                                    this.move_key_up(&up_pool, up_key_id, cx);
                                                });
                                            },
                                        ),
                                    ),
                            ))
                        })
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!(
                                    "models-key-edit-label-{}",
                                    key.id
                                )))
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "models-key-edit-label-btn-{key_uid}"
                                    )))
                                    .small()
                                    .ghost()
                                    .fixed_width(action_btn_w)
                                    .selected(matches!(
                                        active_editor.map(|e| e.mode),
                                        Some(KeyInlineEditorMode::Label)
                                    ))
                                    .label("备注")
                                    .tooltip("编辑备注")
                                    .on_click(
                                        move |_, window, cx| {
                                            view_for_label.update(cx, |this, cx| {
                                                this.open_key_inline_editor(
                                                    KeyInlineEditorState {
                                                        plugin: label_plugin.clone(),
                                                        pool: label_pool.clone(),
                                                        key_id: label_key_id,
                                                        mode: KeyInlineEditorMode::Label,
                                                        error: None,
                                                    },
                                                    current_key_label.clone(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ))
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!("models-key-rotate-{}", key.id)))
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "models-key-rotate-btn-{key_uid}"
                                    )))
                                    .small()
                                    .ghost()
                                    .fixed_width(action_btn_w)
                                    .selected(matches!(
                                        active_editor.map(|e| e.mode),
                                        Some(KeyInlineEditorMode::RotateSecret)
                                    ))
                                    .label("轮换")
                                    .tooltip("轮换密钥")
                                    .on_click(
                                        move |_, window, cx| {
                                            view_for_rotate.update(cx, |this, cx| {
                                                this.open_key_inline_editor(
                                                    KeyInlineEditorState {
                                                        plugin: rotate_plugin.clone(),
                                                        pool: rotate_pool.clone(),
                                                        key_id: rotate_key_id,
                                                        mode: KeyInlineEditorMode::RotateSecret,
                                                        error: None,
                                                    },
                                                    rotate_current_label.clone(),
                                                    window,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ))
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!("models-key-remove-{}", key.id)))
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "models-key-remove-btn-{key_uid}"
                                    )))
                                    .small()
                                    .with_variant(if is_armed {
                                        ZpButtonVariant::Danger
                                    } else {
                                        ZpButtonVariant::Ghost
                                    })
                                    .confirm_pending(is_armed)
                                    .fixed_width(remove_btn_w)
                                    .label(if is_armed { "确认移除" } else { "移除" })
                                    .on_click(
                                        move |_, _, cx| {
                                            store_for_remove.update(cx, |s, cx| {
                                                s.trigger_danger_action(remove_action.clone(), cx);
                                            });
                                        },
                                    ),
                                ),
                        )),
                )
                // 6. 常驻低对比 `···` 触发器（固定槽位不挤动数字，提示每把密钥可点击展开管理）
                .child(register_test_target(
                    div()
                        .id(SharedString::from(format!("models-key-more-{}", key.id)))
                        .flex_shrink_0()
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "models-key-more-btn-{key_uid}"
                            )))
                            .small()
                            .ghost()
                            .icon_only()
                            .icon(IconName::Ellipsis)
                            .selected(is_menu_pinned)
                            .tooltip(if is_menu_pinned {
                                "收起密钥操作"
                            } else {
                                "管理此密钥"
                            })
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                pinned_state_for_more.update(cx, |slot, cx| {
                                    if slot.as_ref() == Some(&key_uid_for_more) {
                                        *slot = None;
                                    } else {
                                        *slot = Some(key_uid_for_more.clone());
                                    }
                                    cx.notify();
                                });
                            }),
                        ),
                ));

            let inline_editor_panel =
                active_editor.map(|ed| self.render_key_inline_editor_panel(key.id, ed, cx));

            key_rows.push(
                v_flex()
                    .w_full()
                    .child(main_row)
                    .when_some(inline_editor_panel, |this, panel| this.child(panel)),
            );
        }

        let store_for_demo_429 = self.store.clone();
        let view_for_toggle_add = cx.entity().clone();
        let add_btn_plugin = pool.plugin.clone();
        let add_btn_pool = pool.pool.clone();
        let add_open_now = self.add_key_open;

        // 行内折叠 `+ 添加密钥` 表单（API Key 供应商常驻可用，未匹配输入条时附带供应商选择器以防明文丢失）
        let add_key_panel = (supports_api_key && self.add_key_open)
            .then(|| self.render_add_key_inline_panel(pool, picker_pools, cx));

        v_flex()
            .w_full()
            .py(tokens.spacing.lg)
            .border_b_1()
            .border_color(c.line)
            .gap(tokens.spacing.xs)
            .child(
                h_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pb(tokens.spacing.xs)
                    .items_baseline()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("密钥列表"),
                    )
                    .child(
                        h_flex()
                            .items_baseline()
                            .gap(tokens.spacing.sm)
                            .when(supports_api_key, |this| {
                                this.child(register_test_target(
                                    div().id("models-drawer-add-key-toggle-wrap").child(
                                        ZpButton::new("models-drawer-add-key-toggle")
                                            .small()
                                            .ghost()
                                            .icon(IconName::Plus)
                                            .selected(add_open_now)
                                            .label("添加密钥")
                                            .on_click(move |_, window, cx| {
                                                view_for_toggle_add.update(cx, |this, cx| {
                                                    if this.add_key_open {
                                                        this.close_add_key_form(window, cx);
                                                    } else {
                                                        this.open_add_key_form(
                                                            &add_btn_plugin,
                                                            &add_btn_pool,
                                                            window,
                                                            cx,
                                                        );
                                                    }
                                                });
                                            }),
                                    ),
                                ))
                            })
                            .when(show_demo_429_toggle, |this| {
                                this.child(register_test_target(
                                    div().id("models-drawer-demo-429-wrap").child(
                                        ZpButton::new("models-drawer-demo-429")
                                            .small()
                                            .ghost()
                                            .fixed_width(px_to_rems(68.0).to_pixels(rem_size))
                                            .label(if demo_429_active {
                                                "恢复正常"
                                            } else {
                                                "模拟限流"
                                            })
                                            .tooltip(if demo_429_active {
                                                "结束演示 429 限流并恢复主密钥"
                                            } else {
                                                "模拟主密钥触发 429 限流并切换备用"
                                            })
                                            .on_click(move |_, _, cx| {
                                                store_for_demo_429.update(cx, |s, cx| {
                                                    s.toggle_demo_429_simulation(cx);
                                                });
                                            }),
                                    ),
                                ))
                            })
                            .child(
                                div()
                                    .pr(px_to_rems(32.0))
                                    .whitespace_nowrap()
                                    .text_color(c.ink_3)
                                    .zp_text(tokens.typography.label, &fonts)
                                    .child("今日请求"),
                            ),
                    ),
            )
            .when_some(add_key_panel, |this, panel| this.child(panel))
            .when(key_rows.is_empty(), |this| {
                this.child(
                    div()
                        .px(tokens.spacing.xl)
                        .py(tokens.spacing.sm)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.body, &fonts)
                        .child("暂无密钥"),
                )
            })
            .children(key_rows)
    }

    fn render_key_inline_editor_panel(
        &self,
        key_id: u64,
        ed: &KeyInlineEditorState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let view_for_save = cx.entity().clone();
        let view_for_cancel = cx.entity().clone();
        let (title_label, save_label) = match ed.mode {
            KeyInlineEditorMode::Label => ("编辑备注", "保存备注"),
            KeyInlineEditorMode::RotateSecret => {
                ("轮换密钥（保存后自动重置健康与 429 冷却状态）", "确认轮换")
            }
        };
        let ed_err = ed.error.clone();

        v_flex()
            .id(SharedString::from(format!("models-key-editor-{key_id}")))
            .w_full()
            .px(tokens.spacing.xl)
            .pb(tokens.spacing.sm)
            .child(
                v_flex()
                    .w_full()
                    .p(tokens.spacing.sm)
                    .rounded(tokens.radius.md)
                    .bg(c.bench)
                    .border_t_1()
                    .border_color(c.line)
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(title_label),
                    )
                    .child(ZpInput::new(
                        "models-key-editor-input",
                        &self.key_editor_input,
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(register_test_target(
                                div().id("models-key-editor-cancel-wrap").child(
                                    ZpButton::new("models-key-editor-cancel")
                                        .small()
                                        .ghost()
                                        .label("取消")
                                        .on_click(move |_, window, cx| {
                                            view_for_cancel.update(cx, |this, cx| {
                                                this.cancel_key_inline_editor(window, cx);
                                            });
                                        }),
                                ),
                            ))
                            .child(register_test_target(
                                div().id("models-key-editor-save-wrap").child(
                                    ZpButton::new("models-key-editor-save")
                                        .small()
                                        .primary()
                                        .label(save_label)
                                        .on_click(move |_, window, cx| {
                                            view_for_save.update(cx, |this, cx| {
                                                this.submit_key_inline_editor(window, cx);
                                            });
                                        }),
                                ),
                            )),
                    )
                    .when_some(ed_err, |this, err| {
                        this.child(
                            div()
                                .text_color(c.err_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(err),
                        )
                    }),
            )
    }

    fn render_add_key_inline_panel(
        &self,
        pool: &PoolStatus,
        picker_pools: Vec<(String, String, String)>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let active_target_pool = self
            .add_key_target_pool
            .as_ref()
            .map(|(_, pid)| pid.as_str())
            .unwrap_or(pool.pool.as_str());
        let picker_chips: Vec<_> = picker_pools
            .into_iter()
            .map(|(p_plugin, p_pool, p_label)| {
                let selected = p_pool == active_target_pool;
                let view_for_pick = cx.entity().clone();
                let pick_plugin = p_plugin.clone();
                let pick_pool = p_pool.clone();
                register_test_target(
                    div()
                        .id(SharedString::from(format!("models-add-key-pick-{p_pool}")))
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "models-add-key-pick-btn-{p_pool}"
                            )))
                            .small()
                            .selected(selected)
                            .label(p_label)
                            .on_click(move |_, _, cx| {
                                view_for_pick.update(cx, |this, cx| {
                                    this.select_add_key_target_pool(&pick_plugin, &pick_pool, cx);
                                });
                            }),
                        ),
                )
            })
            .collect();

        let view_for_cancel = cx.entity().clone();
        let view_for_submit = cx.entity().clone();
        let add_err = self.add_key_error.clone();

        v_flex()
            .id("models-add-key-form")
            .w_full()
            .px(tokens.spacing.xl)
            .pb(tokens.spacing.sm)
            .child(
                v_flex()
                    .w_full()
                    .p(tokens.spacing.sm)
                    .rounded(tokens.radius.md)
                    .bg(c.bench)
                    .border_t_1()
                    .border_color(c.line)
                    .gap(tokens.spacing.xs)
                    .when(!picker_chips.is_empty(), |this| {
                        this.child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("选择目标供应商"),
                        )
                        .child(
                            h_flex()
                                .w_full()
                                .flex_wrap()
                                .gap(tokens.spacing.xs)
                                .children(picker_chips),
                        )
                    })
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("API Key（密文输入，经本机网关加密写入）"),
                    )
                    .child(ZpInput::new(
                        "models-add-key-secret-input",
                        &self.add_key_secret_input,
                    ))
                    .child(ZpInput::new(
                        "models-add-key-label-input",
                        &self.add_key_label_input,
                    ))
                    .child(
                        h_flex()
                            .w_full()
                            .justify_end()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(register_test_target(
                                div().id("models-add-key-cancel-wrap").child(
                                    ZpButton::new("models-add-key-cancel")
                                        .small()
                                        .ghost()
                                        .label("取消")
                                        .on_click(move |_, window, cx| {
                                            view_for_cancel.update(cx, |this, cx| {
                                                this.close_add_key_form(window, cx);
                                            });
                                        }),
                                ),
                            ))
                            .child(register_test_target(
                                div().id("models-add-key-submit-wrap").child(
                                    ZpButton::new("models-add-key-submit")
                                        .small()
                                        .primary()
                                        .label("添加密钥")
                                        .on_click(move |_, window, cx| {
                                            view_for_submit.update(cx, |this, cx| {
                                                this.submit_add_key(window, cx);
                                            });
                                        }),
                                ),
                            )),
                    )
                    .when_some(add_err, |this, err| {
                        this.child(
                            div()
                                .id("models-add-key-error")
                                .text_color(c.err_fg)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(err),
                        )
                    }),
            )
    }
}
