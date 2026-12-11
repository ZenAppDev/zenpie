//! OAuth 设备码浏览器授权分区与自定义 `provider-std` 供应商 CRUD 抽屉。

use gpui_kit::component::input::InputState;
use gpui_kit::component::{IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    App, ClipboardItem, Context, Entity, Focusable as _, InteractiveElement as _, IntoElement,
    ParentElement as _, RenderOnce, SharedString, Styled, Window, div,
};
use zenpie_api::PoolStatus;

use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SectionLabel, SegmentItem, SegmentedUnderline, ZpButton,
    ZpButtonVariant, ZpInput,
};
use crate::ui::state::{CustomProviderDraft, OAuthFlowStage};
use crate::ui::state_models::normalize_std_protocol;

use super::ModelsView;
use super::projection::register_test_target;

fn oauth_method_label(method: &str) -> &'static str {
    match method.trim().to_ascii_lowercase().as_str() {
        "oauth_device" | "device_code" => "设备码登录",
        "subscription" => "订阅授权",
        _ => "浏览器授权",
    }
}

/// 无状态自定义 `provider-std` 实例信息栏子视图。
#[derive(IntoElement)]
struct DrawerCustomStdBar {
    instance_id: String,
    view: Entity<ModelsView>,
}

impl RenderOnce for DrawerCustomStdBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let view_for_edit = self.view;
        let edit_id = self.instance_id.clone();

        h_flex()
            .id("models-drawer-custom-std-bar")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .border_b_1()
            .border_color(c.line)
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(
                        div()
                            .flex_shrink_0()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("自定义实例"),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(self.instance_id),
                    ),
            )
            .child(register_test_target(
                div().id("models-drawer-edit-custom-wrap").child(
                    ZpButton::new("models-drawer-edit-custom")
                        .small()
                        .ghost()
                        .label("编辑配置")
                        .on_click(move |_, window, cx| {
                            view_for_edit.update(cx, |this, cx| {
                                this.open_edit_custom_provider(&edit_id, window, cx);
                            });
                        }),
                ),
            ))
    }
}

/// 无状态 468px 自定义 `provider-std` 供应商表单抽屉子视图。
#[derive(IntoElement)]
struct CustomProviderDrawerView {
    editing_id: Option<String>,
    saving: bool,
    error_msg: Option<String>,
    active_protocol: &'static str,
    delete_armed: bool,
    closing: bool,
    presence_progress: f32,
    label_input: Entity<InputState>,
    id_input: Entity<InputState>,
    url_input: Entity<InputState>,
    key_input: Entity<InputState>,
    view: Entity<ModelsView>,
}

impl RenderOnce for CustomProviderDrawerView {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();

        let content_key = match self.editing_id.as_deref() {
            Some(id) => SharedString::from(format!("custom:edit:{id}")),
            None => SharedString::from("custom:new"),
        };
        let is_edit = self.editing_id.is_some();
        let title = if is_edit {
            "编辑自定义供应商"
        } else {
            "添加自定义供应商"
        };
        let saving = self.saving;
        let delete_armed = self.delete_armed;

        let view_for_proto = self.view.clone();
        let view_for_save = self.view.clone();
        let view_for_cancel = self.view.clone();
        let view_for_delete = self.view.clone();
        let view_for_close = self.view;

        let form_body = v_flex()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.lg)
            // 1. 展示名称
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("展示名称"),
                    )
                    .child(
                        ZpInput::new("models-custom-label-input", &self.label_input)
                            .disabled(saving),
                    ),
            )
            // 2. 实例 ID
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(if is_edit {
                                "实例 ID（已锁定）"
                            } else {
                                "实例 ID"
                            }),
                    )
                    .child(
                        ZpInput::new("models-custom-id-input", &self.id_input)
                            .disabled(saving || is_edit),
                    ),
            )
            // 3. 协议选择（OpenAI / Anthropic / Gemini）
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("上游协议"),
                    )
                    .child(register_test_target(
                        div().id("models-custom-protocol-segment-wrap").child(
                            SegmentedUnderline::new(
                                "models-custom-protocol-segment",
                                vec![
                                    SegmentItem::new("openai", "OpenAI"),
                                    SegmentItem::new("anthropic", "Anthropic"),
                                    SegmentItem::new("gemini", "Gemini"),
                                ],
                                self.active_protocol,
                            )
                            .on_select(
                                move |selected: &SharedString, _, cx| {
                                    view_for_proto.update(cx, |this, cx| {
                                        this.custom_protocol_draft =
                                            normalize_std_protocol(selected.as_ref()).to_string();
                                        this.store.update(cx, |s, cx| {
                                            s.set_custom_provider_protocol(selected.as_ref(), cx);
                                        });
                                        cx.notify();
                                    });
                                },
                            ),
                        ),
                    )),
            )
            // 4. Base URL
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("Base URL"),
                    )
                    .child(
                        ZpInput::new("models-custom-url-input", &self.url_input).disabled(saving),
                    ),
            )
            // 5. 可选首把 API Key（仅新增模式显示）
            .when(!is_edit, |this| {
                this.child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("初始 API Key（可选）"),
                        )
                        .child(
                            ZpInput::new("models-custom-key-input", &self.key_input)
                                .disabled(saving),
                        ),
                )
            })
            // 校验或保存错误
            .when_some(self.error_msg, |this, err| {
                this.child(
                    div()
                        .id("models-custom-provider-error")
                        .w_full()
                        .px(tokens.spacing.md)
                        .py(tokens.spacing.sm)
                        .rounded(tokens.radius.md)
                        .bg(c.err_soft)
                        .border_1()
                        .border_color(c.err_line)
                        .text_color(c.err_fg)
                        .zp_text(tokens.typography.label, &fonts)
                        .child(err),
                )
            });

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(if let Some(del_id) = self.editing_id {
                register_test_target(
                    div().id("models-custom-delete-wrap").child(
                        ZpButton::new("models-custom-delete")
                            .small()
                            .with_variant(if delete_armed {
                                ZpButtonVariant::Danger
                            } else {
                                ZpButtonVariant::Ghost
                            })
                            .confirm_pending(delete_armed)
                            .fixed_width(px_to_rems(88.0).to_pixels(rem_size))
                            .label(if delete_armed {
                                "确认删除"
                            } else {
                                "删除供应商"
                            })
                            .on_click(move |_, window, cx| {
                                view_for_delete.update(cx, |this, cx| {
                                    this.click_delete_custom_provider_in_drawer(
                                        &del_id, window, cx,
                                    );
                                });
                            }),
                    ),
                )
                .into_any_element()
            } else {
                div().flex_1().into_any_element()
            })
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(register_test_target(
                        div().id("models-custom-cancel-wrap").child(
                            ZpButton::new("models-custom-cancel")
                                .small()
                                .ghost()
                                .disabled(saving)
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    view_for_cancel.update(cx, |this, cx| {
                                        this.close_drawer_direct(window, cx);
                                    });
                                }),
                        ),
                    ))
                    .child(register_test_target(
                        div().id("models-custom-save-wrap").child(
                            ZpButton::new("models-custom-save")
                                .small()
                                .primary()
                                .fixed_width(px_to_rems(88.0).to_pixels(window.rem_size()))
                                .disabled(saving)
                                .label(if saving {
                                    "保存中…"
                                } else {
                                    "保存供应商"
                                })
                                .on_click(move |_, window, cx| {
                                    view_for_save.update(cx, |this, cx| {
                                        this.submit_custom_provider(window, cx);
                                    });
                                }),
                        ),
                    )),
            );

        let drawer = DetailDrawer::new("models-detail-drawer", title)
            .subtitle("自定义兼容供应商")
            .content_key(content_key)
            .presence_progress(self.presence_progress)
            .closing(self.closing)
            .on_close(move |_, window, cx| {
                view_for_close.update(cx, |this, cx| {
                    this.close_drawer_direct(window, cx);
                });
            })
            .child(form_body)
            .footer(footer);

        let host = div()
            .id("models-custom-drawer-host")
            .absolute()
            .top_0()
            .right_0()
            .bottom_0()
            .child(drawer);
        if self.closing {
            host.into_any_element()
        } else {
            register_test_target(host).into_any_element()
        }
    }
}

impl ModelsView {
    /// 打开 468px「添加自定义供应商」抽屉并重置输入框。
    pub fn open_add_custom_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.armed_delete_custom_provider = None;
        self.custom_protocol_draft = "openai".to_string();
        self.custom_label_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.custom_id_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.custom_url_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.custom_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.store
            .update(cx, |s, cx| s.open_custom_provider_drawer_new(cx));
        let label_fh = self.custom_label_input.read(cx).focus_handle(cx);
        window.focus(&label_fh, cx);
        cx.notify();
    }

    /// 打开 468px「编辑自定义供应商」抽屉并回填已有实例字段。
    pub fn open_edit_custom_provider(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(inst) = self.store.read(cx).model().find_provider_std_instance(id) else {
            return;
        };
        self.clear_remove_provider_arm();
        self.key_inline_editor = None;
        self.armed_delete_custom_provider = None;
        self.custom_protocol_draft = inst.protocol.clone();
        self.custom_label_input.update(cx, |input, cx| {
            input.set_value(inst.label.clone(), window, cx)
        });
        self.custom_id_input
            .update(cx, |input, cx| input.set_value(inst.id.clone(), window, cx));
        self.custom_url_input.update(cx, |input, cx| {
            input.set_value(inst.base_url.clone(), window, cx)
        });
        self.custom_key_input
            .update(cx, |input, cx| input.set_value("", window, cx));
        self.store
            .update(cx, |s, cx| s.open_custom_provider_drawer_edit(&inst.id, cx));
        let label_fh = self.custom_label_input.read(cx).focus_handle(cx);
        window.focus(&label_fh, cx);
        cx.notify();
    }

    /// 提交自定义 `provider-std` 供应商表单（新增或编辑）。
    pub fn submit_custom_provider(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let editing_id = self
            .store
            .read(cx)
            .model()
            .custom_provider_drawer()
            .and_then(|d| d.editing_id.clone());
        let id = editing_id.unwrap_or_else(|| self.custom_id_input.read(cx).value().to_string());
        let label = self.custom_label_input.read(cx).value().to_string();
        let base_url = self.custom_url_input.read(cx).value().to_string();
        let protocol = normalize_std_protocol(&self.custom_protocol_draft).to_string();
        let raw_key = self.custom_key_input.read(cx).value().to_string();
        let initial_key = (!raw_key.trim().is_empty()).then_some(raw_key.as_str());

        let result = self.store.update(cx, |s, cx| {
            s.save_custom_provider(&id, &label, &protocol, &base_url, initial_key, cx)
        });
        if result.is_ok() {
            self.custom_key_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.armed_delete_custom_provider = None;
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// 编辑抽屉内的两段确认删除自定义 `provider-std` 实例。
    fn click_delete_custom_provider_in_drawer(
        &mut self,
        id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.armed_delete_custom_provider.as_deref() == Some(id) {
            self.armed_delete_custom_provider = None;
            self.store
                .update(cx, |s, cx| s.delete_provider_std_instance(id, cx));
            if self.selected_pool.as_deref() == Some(id) {
                self.selected_pool = None;
            }
            window.focus(&self.focus_handle, cx);
        } else {
            self.armed_delete_custom_provider = Some(id.to_string());
        }
        cx.notify();
    }

    /// 复制 OAuth 设备码到系统剪贴板并给出明确提示。
    fn copy_oauth_code(&mut self, code: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(code.to_string()));
        self.oauth_copied_feedback = true;
        self.trigger_local_lit("oauth:copy", cx);
        cx.notify();
    }

    /// 提交 OAuth 第二步「完成授权入池」。
    pub fn submit_oauth_finish(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let callback = self.oauth_callback_input.read(cx).value().to_string();
        let res = self
            .store
            .update(cx, |s, cx| s.finish_provider_oauth(&callback, None, cx));
        if res.is_ok() {
            self.oauth_callback_input
                .update(cx, |input, cx| input.set_value("", window, cx));
            self.oauth_copied_feedback = false;
        }
        cx.notify();
    }

    /// 自定义 `provider-std` 供应商实例信息栏：展示实例 ID 并提供「编辑配置」入口。
    pub(super) fn render_drawer_custom_std_bar(
        &self,
        pool: &PoolStatus,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let inst = self
            .store
            .read(cx)
            .model()
            .find_provider_std_instance(&pool.pool);
        let instance_id = inst
            .as_ref()
            .map_or_else(|| pool.pool.clone(), |i| i.id.clone());

        DrawerCustomStdBar {
            instance_id,
            view: cx.entity().clone(),
        }
    }

    /// 抽屉 OAuth / 设备码浏览器授权分区（仅对支持 OAuth 鉴权的供应商展示）。
    pub(super) fn render_drawer_oauth_section(
        &self,
        pool: &PoolStatus,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let rem_size = window.rem_size();
        let oauth_primary_variant = if self.add_key_open || self.key_inline_editor.is_some() {
            ZpButtonVariant::Default
        } else {
            ZpButtonVariant::Primary
        };
        let model = self.store.read(cx).model();

        let active_flow = model
            .oauth_flow()
            .filter(|f| f.provider == pool.pool && f.plugin == pool.plugin)
            .cloned();
        let method = model.provider_oauth_method(&pool.plugin, &pool.pool);

        let store_for_start = self.store.clone();
        let start_plugin = pool.plugin.clone();
        let start_provider = pool.pool.clone();
        let start_method = method.clone();

        let store_for_cancel = self.store.clone();
        let view_for_copy = cx.entity().clone();
        let view_for_finish = cx.entity().clone();
        let copied = self.oauth_copied_feedback;

        let method_label = method.as_deref().map(oauth_method_label);
        v_flex()
            .id("models-drawer-oauth-section")
            .w_full()
            .child(
                SectionLabel::new("账号授权").when_some(method_label, |this, m| {
                    this.trailing(
                        div()
                            .whitespace_nowrap()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child(m),
                    )
                }),
            )
            .child(
                v_flex()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .py(tokens.spacing.sm)
                    .gap(tokens.spacing.sm)
                    .child(match active_flow {
                        None => h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.md)
                            .child(div().flex_1())
                            .child(register_test_target(
                                div().id("models-oauth-start-wrap").child(
                                    ZpButton::new("models-oauth-start")
                                        .small()
                                        .with_variant(oauth_primary_variant)
                                        .icon(IconName::ExternalLink)
                                        .label("浏览器授权登录")
                                        .on_click(move |_, _, cx| {
                                            store_for_start.update(cx, |s, cx| {
                                                s.start_provider_oauth(
                                                    &start_plugin,
                                                    &start_provider,
                                                    start_method.as_deref(),
                                                    cx,
                                                );
                                            });
                                        }),
                                ),
                            ))
                            .into_any_element(),
                        Some(flow) if flow.stage == OAuthFlowStage::Authorizing => h_flex()
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .text_color(c.ink_2)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .child("正在获取设备授权码…"),
                            )
                            .child(register_test_target(
                                div().id("models-oauth-cancel-wrap").child(
                                    ZpButton::new("models-oauth-cancel")
                                        .small()
                                        .ghost()
                                        .label("取消")
                                        .on_click(move |_, _, cx| {
                                            store_for_cancel.update(cx, |s, cx| {
                                                s.cancel_provider_oauth(cx);
                                            });
                                        }),
                                ),
                            ))
                            .into_any_element(),
                        Some(flow) if flow.stage == OAuthFlowStage::Succeeded => h_flex()
                            .id("models-oauth-succeeded")
                            .w_full()
                            .items_center()
                            .justify_between()
                            .gap(tokens.spacing.sm)
                            .child(
                                h_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .items_center()
                                    .gap(tokens.spacing.sm)
                                    .child(
                                        div()
                                            .size(tokens.layout.status_dot_size)
                                            .flex_shrink_0()
                                            .rounded(tokens.radius.full)
                                            .bg(c.live),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_color(c.live_fg)
                                            .zp_text(tokens.typography.control, &fonts)
                                            .child("授权凭据已加密入池"),
                                    ),
                            )
                            .child(register_test_target(
                                div().id("models-oauth-dismiss-wrap").child(
                                    ZpButton::new("models-oauth-dismiss")
                                        .small()
                                        .ghost()
                                        .label("完成授权")
                                        .on_click(move |_, _, cx| {
                                            store_for_cancel.update(cx, |s, cx| {
                                                s.cancel_provider_oauth(cx);
                                            });
                                        }),
                                ),
                            ))
                            .into_any_element(),
                        Some(flow) => {
                            let is_finishing = flow.stage == OAuthFlowStage::Finishing;
                            let code_opt = flow.user_code.clone();
                            let uri_opt = flow.verification_uri.clone();
                            let err_opt = flow.error.clone();
                            let expires_text = flow
                                .expires_in_secs
                                .filter(|&s| s > 0)
                                .map(|s| format!("有效期 {} 分钟", s.div_ceil(60)));

                            v_flex()
                                .id("models-oauth-active-panel")
                                .w_full()
                                .p(tokens.spacing.md)
                                .rounded(tokens.radius.md)
                                .bg(c.bench)
                                .border_t_1()
                                .border_color(c.line)
                                .gap(tokens.spacing.sm)
                                .when_some(code_opt, |this, code| {
                                    let copy_code = code.clone();
                                    this.child(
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
                                                            .text_color(c.ink_3)
                                                            .zp_text(
                                                                tokens.typography.label,
                                                                &fonts,
                                                            )
                                                            .child("设备授权码"),
                                                    )
                                                    .child(register_test_target(
                                                        div()
                                                            .id("models-oauth-user-code")
                                                            .min_w_0()
                                                            .truncate()
                                                            .text_color(c.ink)
                                                            .zp_text(tokens.typography.mono, &fonts)
                                                            .child(code),
                                                    )),
                                            )
                                            .child(register_test_target(
                                                div().id("models-oauth-copy-code-wrap").child(
                                                    ZpButton::new("models-oauth-copy-code")
                                                        .small()
                                                        .icon(if copied {
                                                            IconName::Check
                                                        } else {
                                                            IconName::Copy
                                                        })
                                                        .fixed_width(
                                                            px_to_rems(88.0).to_pixels(rem_size),
                                                        )
                                                        .label(if copied {
                                                            "已复制"
                                                        } else {
                                                            "复制授权码"
                                                        })
                                                        .on_click(move |_, _, cx| {
                                                            view_for_copy.update(cx, |this, cx| {
                                                                this.copy_oauth_code(
                                                                    &copy_code, cx,
                                                                );
                                                            });
                                                        }),
                                                ),
                                            )),
                                    )
                                })
                                .when_some(uri_opt, |this, uri| {
                                    let open_uri = uri.clone();
                                    this.child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(tokens.spacing.sm)
                                            .child(
                                                OverflowTooltipText::new("models-oauth-uri", uri)
                                                    .role(tokens.typography.mono)
                                                    .color(c.ink_2)
                                                    .flex_1(),
                                            )
                                            .child(register_test_target(
                                                div().id("models-oauth-open-link-wrap").child(
                                                    ZpButton::new("models-oauth-open-link")
                                                        .small()
                                                        .ghost()
                                                        .icon(IconName::ExternalLink)
                                                        .label("打开验证页")
                                                        .on_click(move |_, _, cx| {
                                                            cx.open_url(&open_uri);
                                                        }),
                                                ),
                                            )),
                                    )
                                })
                                .when_some(expires_text, |this, exp| {
                                    this.child(
                                        div()
                                            .text_color(c.ink_3)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child(exp),
                                    )
                                })
                                .child(
                                    ZpInput::new(
                                        "models-oauth-callback-input",
                                        &self.oauth_callback_input,
                                    )
                                    .disabled(is_finishing),
                                )
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .justify_end()
                                        .gap(tokens.spacing.sm)
                                        .child(register_test_target(
                                            div().id("models-oauth-cancel-wrap").child(
                                                ZpButton::new("models-oauth-cancel")
                                                    .small()
                                                    .ghost()
                                                    .disabled(is_finishing)
                                                    .label("取消")
                                                    .on_click(move |_, _, cx| {
                                                        store_for_cancel.update(cx, |s, cx| {
                                                            s.cancel_provider_oauth(cx);
                                                        });
                                                    }),
                                            ),
                                        ))
                                        .child(register_test_target(
                                            div().id("models-oauth-finish-wrap").child(
                                                ZpButton::new("models-oauth-finish")
                                                    .small()
                                                    .with_variant(oauth_primary_variant)
                                                    .fixed_width(
                                                        px_to_rems(100.0)
                                                            .to_pixels(window.rem_size()),
                                                    )
                                                    .disabled(is_finishing)
                                                    .label(if is_finishing {
                                                        "验证中…"
                                                    } else {
                                                        "完成授权入池"
                                                    })
                                                    .on_click(move |_, window, cx| {
                                                        view_for_finish.update(cx, |this, cx| {
                                                            this.submit_oauth_finish(window, cx);
                                                        });
                                                    }),
                                            ),
                                        )),
                                )
                                // 校验报错置于操作行下方，防止点击「完成授权入池」后按钮被向下推离指针
                                .when_some(err_opt, |this, err| {
                                    this.child(
                                        div()
                                            .id("models-oauth-error")
                                            .w_full()
                                            .px(tokens.spacing.sm)
                                            .py(tokens.spacing.xs)
                                            .rounded(tokens.radius.sm)
                                            .bg(c.err_soft)
                                            .border_1()
                                            .border_color(c.err_line)
                                            .text_color(c.err_fg)
                                            .zp_text(tokens.typography.label, &fonts)
                                            .child(err),
                                    )
                                })
                                .into_any_element()
                        }
                    }),
            )
    }

    pub(super) fn render_custom_provider_drawer(
        &self,
        draft: &CustomProviderDraft,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let editing_id = draft.editing_id.clone();
        let delete_armed = editing_id
            .as_deref()
            .is_some_and(|id| self.armed_delete_custom_provider.as_deref() == Some(id));

        CustomProviderDrawerView {
            editing_id,
            saving: draft.saving,
            error_msg: draft.error.clone(),
            active_protocol: normalize_std_protocol(&self.custom_protocol_draft),
            delete_armed,
            closing,
            presence_progress,
            label_input: self.custom_label_input.clone(),
            id_input: self.custom_id_input.clone(),
            url_input: self.custom_url_input.clone(),
            key_input: self.custom_key_input.clone(),
            view: cx.entity().clone(),
        }
    }
}
