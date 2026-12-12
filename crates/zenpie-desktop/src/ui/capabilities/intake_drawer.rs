//! 能力页智能入库与官方目录抽屉（468px）外壳、智能导入标签页、Agent 勾选与 SKILL.md 审阅面板。

use gpui_kit::component::input::Textarea;
use gpui_kit::component::{Icon, IconName, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div, svg,
};
use zenpie_agent::skills_discovery;

use crate::demo::{DemoAgent, EligibilityResult};
use crate::hub::find_installed_mcp_server;
use crate::icons::agent_icon_path;
use crate::matrix::Capability;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    DetailDrawer, OverflowTooltipText, SegmentItem, SegmentedUnderline, ZpButton, ZpButtonVariant,
    ZpCheckbox, ZpInput,
};
use crate::ui::state::{IntakeDraftState, IntakeTab};

use super::{
    CapabilitiesView, SMART_PASTE_TEMPLATE_GITHUB_SKILL, SMART_PASTE_TEMPLATE_LOCAL_SKILL,
    SMART_PASTE_TEMPLATE_MCP_JSON, SMART_PASTE_TEMPLATE_MCP_URL, register_test_target,
};

impl CapabilitiesView {
    // ---------------------------------------------------------------- 7. Smart Intake & Official Catalog Drawer (468px)

    pub(super) fn render_intake_agent_selector(
        &self,
        capability: Capability,
        tool_id: &str,
        draft: &IntakeDraftState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let model = self.store.read(cx).model();
        let managed: Vec<DemoAgent> = model.managed_agents().into_iter().cloned().collect();
        let origin_hint = model
            .intake_origin_agent()
            .filter(|aid| draft.selected_agents.contains(*aid))
            .and_then(|aid| model.find_agent(aid))
            .map(|a| format!("已预选 {}", a.name));

        let mut box_el = v_flex().w_full().gap(tokens.spacing.xs).child(
            h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.control, &fonts)
                        .child("分配目标 Agent"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .zp_tabular_nums()
                        .child(match origin_hint {
                            Some(hint) => {
                                format!("{hint}，已选 {} 项", draft.selected_agents.len())
                            }
                            None => format!("已选 {} 项", draft.selected_agents.len()),
                        }),
                ),
        );

        if managed.is_empty() {
            box_el = box_el.child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child("当前没有已接管的 Agent"),
            );
            return box_el;
        }

        for agent in managed {
            let elig = model
                .eligibility()
                .check(&agent.agent_id, capability, tool_id);
            let unsupported_reason = match elig {
                EligibilityResult::Eligible => None,
                EligibilityResult::Unsupported { reason } => Some(reason),
            };
            let checked =
                unsupported_reason.is_none() && draft.selected_agents.contains(&agent.agent_id);
            let agent_id = agent.agent_id.clone();
            let store_toggle = self.store.clone();

            box_el = box_el.child(
                h_flex()
                    .id(SharedString::from(format!(
                        "cap-intake-agent-{}-{}",
                        capability.slot(),
                        agent.agent_id
                    )))
                    .w_full()
                    .h(tokens.height.group_header)
                    .px(tokens.spacing.sm)
                    .rounded(tokens.radius.sm)
                    .items_center()
                    .justify_between()
                    .gap(tokens.spacing.sm)
                    .when(unsupported_reason.is_none(), |el| {
                        el.hover(move |s| s.bg(c.hover_on(c.slab)))
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_toggle
                                    .update(cx, |s, cx| s.toggle_intake_agent(&agent_id, cx));
                            })
                    })
                    .child(
                        h_flex()
                            .flex_1()
                            .min_w_0()
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .child(
                                ZpCheckbox::new(
                                    SharedString::from(format!(
                                        "cap-intake-agent-chk-{}",
                                        agent.agent_id
                                    )),
                                    checked,
                                )
                                .focusable(false)
                                .disabled(unsupported_reason.is_some()),
                            )
                            .child(
                                svg()
                                    .path(agent_icon_path(&agent.agent_id))
                                    .size(px_to_rems(13.0))
                                    .text_color(if unsupported_reason.is_some() {
                                        c.ink_4
                                    } else {
                                        c.ink_2
                                    })
                                    .flex_shrink_0(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    SharedString::from(format!(
                                        "cap-intake-agent-name-{}",
                                        agent.agent_id
                                    )),
                                    agent.name,
                                )
                                .role(tokens.typography.control)
                                .color(if unsupported_reason.is_some() {
                                    c.ink_3
                                } else {
                                    c.ink
                                })
                                .flex_1(),
                            ),
                    )
                    .when_some(unsupported_reason, |el, reason| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .whitespace_nowrap()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(reason),
                        )
                    }),
            );
        }

        box_el
    }

    pub(super) fn render_skill_review_panel(
        &self,
        review: &skills_discovery::Review,
        draft: &IntakeDraftState,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        let skill_md_raw = review.file("SKILL.md").unwrap_or("");
        let skill_md_safe = skills_discovery::review_text(skill_md_raw);
        let file_paths: Vec<String> = review.paths().map(ToString::to_string).collect();
        let short_commit: String = review.commit().chars().take(12).collect();
        let short_sha: String = review.sha256().chars().take(16).collect();
        let findings = review.findings();
        let store_back = self.store.clone();

        v_flex()
            .id("cap-skill-review-panel")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.md)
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
                                OverflowTooltipText::new(
                                    "cap-skill-review-name",
                                    review.name().to_string(),
                                )
                                .role(tokens.typography.headline)
                                .color(c.ink)
                                .w_full(),
                            )
                            .child(
                                OverflowTooltipText::new(
                                    "cap-skill-review-repo",
                                    format!("{}@{short_commit}", review.repository()),
                                )
                                .role(tokens.typography.mono)
                                .color(c.ink_3)
                                .w_full(),
                            ),
                    )
                    .child(
                        ZpButton::new("cap-skill-review-back")
                            .ghost()
                            .small()
                            .label("返回")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_back.update(cx, |s, cx| s.clear_intake_skill_review(cx));
                            }),
                    ),
            )
            // 摘要与文件列表
            .child(
                v_flex().w_full().gap(tokens.spacing.xs).child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(format!(
                            "{} 个文件：{}（SHA-256 {short_sha}…）",
                            file_paths.len(),
                            file_paths.join("、")
                        )),
                ),
            )
            // 静态安全审计发现
            .child(if findings.is_empty() {
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(
                        Icon::new(IconName::CircleCheck)
                            .size(px_to_rems(13.0))
                            .text_color(c.ink_3),
                    )
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("静态审计未发现脚本、敏感路径或隐藏字符"),
                    )
                    .into_any_element()
            } else {
                let mut warn_box = v_flex()
                    .w_full()
                    .p(tokens.spacing.sm)
                    .rounded(tokens.radius.md)
                    .bg(c.warn_soft)
                    .border_1()
                    .border_color(c.warn_line)
                    .gap(tokens.spacing.xs)
                    .child(
                        h_flex()
                            .items_center()
                            .gap(tokens.spacing.xs)
                            .child(
                                Icon::new(IconName::TriangleAlert)
                                    .size(px_to_rems(13.0))
                                    .text_color(c.warn_fg),
                            )
                            .child(
                                div()
                                    .text_color(c.warn_fg)
                                    .zp_text(tokens.typography.control, &fonts)
                                    .zp_tabular_nums()
                                    .child(format!("静态审计提示（{} 项）", findings.len())),
                            ),
                    );
                for f in findings.iter().take(6) {
                    let loc = match f.line {
                        Some(ln) => format!("{}:{ln}", f.path),
                        None => f.path.clone(),
                    };
                    warn_box = warn_box.child(
                        div()
                            .text_color(c.warn_fg)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(format!("{loc}：{}", f.reason)),
                    );
                }
                warn_box.into_any_element()
            })
            // 完整 SKILL.md 审阅正文
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("SKILL.md 全文审阅"),
                    )
                    .child(
                        div()
                            .id("cap-skill-md-content")
                            .w_full()
                            .max_h(px_to_rems(220.0))
                            .p(tokens.spacing.md)
                            .rounded(tokens.radius.md)
                            .bg(c.bench)
                            .border_1()
                            .border_color(c.line)
                            .overflow_y_scroll()
                            .text_color(c.ink_2)
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(skill_md_safe),
                    ),
            )
            // 目标 Agent 勾选（主确认按钮已提升至吸底 DetailDrawer::footer）
            .child(self.render_intake_agent_selector(Capability::Skills, review.name(), draft, cx))
    }

    pub(super) fn render_skill_review_with_footer(
        &self,
        review: &skills_discovery::Review,
        draft: &IntakeDraftState,
        cx: &mut Context<Self>,
    ) -> (gpui_kit::AnyElement, Option<gpui_kit::AnyElement>) {
        let tokens = zp_tokens(cx);
        let store_back = self.store.clone();
        let store_confirm = self.store.clone();
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("cap-skill-review-footer-back")
                    .ghost()
                    .label("返回")
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        store_back.update(cx, |s, cx| s.clear_intake_skill_review(cx));
                    }),
            )
            .child(register_test_target(
                div().id("cap-intake-confirm-skill-wrap").child(
                    ZpButton::new("cap-intake-confirm-skill")
                        .primary()
                        .label("确认导入技能")
                        .disabled(draft.loading)
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            let _ = store_confirm.update(cx, |s, cx| s.confirm_skill_review(cx));
                        }),
                ),
            ))
            .into_any_element();
        (
            self.render_skill_review_panel(review, draft, cx)
                .into_any_element(),
            Some(footer),
        )
    }

    fn render_intake_smart_tab(
        &self,
        draft: &IntakeDraftState,
        cx: &mut Context<Self>,
    ) -> (gpui_kit::AnyElement, Option<gpui_kit::AnyElement>) {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        if let Some(ref review) = draft.skill_review {
            return self.render_skill_review_with_footer(review, draft, cx);
        }

        if draft.parsed_mcp_batch.len() == 1 {
            let store_reset = self.store.clone();
            let body = v_flex()
                .id("cap-intake-manual-mcp")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("添加 Streamable HTTP 远程 MCP"),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("服务名称"),
                        )
                        .child(ZpInput::new(
                            "cap-intake-manual-label",
                            &self.manual_mcp_label,
                        )),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("端点地址"),
                        )
                        .child(ZpInput::new("cap-intake-manual-url", &self.manual_mcp_url)),
                )
                .child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("鉴权请求头（可选，每行 Header: Value）"),
                        )
                        .child(
                            div()
                                .w_full()
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(
                                    Textarea::new(&self.manual_mcp_headers)
                                        .h(px_to_rems(68.0))
                                        .bordered(true)
                                        .appearance(true),
                                ),
                        ),
                )
                .child(
                    self.render_intake_agent_selector(
                        Capability::Mcp,
                        draft.parsed_mcp_batch[0]
                            .id
                            .as_deref()
                            .unwrap_or("custom-mcp"),
                        draft,
                        cx,
                    ),
                )
                .into_any_element();
            let footer = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    ZpButton::new("cap-intake-manual-back")
                        .ghost()
                        .label("重新粘贴")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_reset.update(cx, |s, cx| s.clear_intake_parsed_batch(cx));
                        }),
                )
                .child(register_test_target(
                    div().id("cap-intake-confirm-manual-wrap").child(
                        ZpButton::new("cap-intake-confirm-manual")
                            .primary()
                            .label("添加远程 MCP")
                            .disabled(draft.loading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                let _ = this.confirm_manual_mcp_intake(window, cx);
                            })),
                    ),
                ))
                .into_any_element();
            return (body, Some(footer));
        }

        if !draft.parsed_mcp_batch.is_empty() {
            let installed = self.store.read(cx).model().mcp_servers().to_vec();
            let store_batch = self.store.clone();
            let store_reset = self.store.clone();
            let mut list = v_flex()
                .id("cap-intake-batch-mcp")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.md)
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .zp_tabular_nums()
                        .child(format!(
                            "批量导入 {} 个远程 MCP 服务",
                            draft.parsed_mcp_batch.len()
                        )),
                );
            for (ix, req) in draft.parsed_mcp_batch.iter().enumerate() {
                let dup = find_installed_mcp_server(
                    &installed,
                    req.id.as_deref(),
                    Some(&req.url),
                    None,
                    Some(&req.label),
                )
                .is_some();
                list = list.child(
                    v_flex()
                        .id(SharedString::from(format!("cap-intake-batch-item-{ix}")))
                        .w_full()
                        .py(tokens.spacing.sm)
                        .border_b_1()
                        .border_color(c.line)
                        .gap(tokens.spacing.xxs)
                        .child(
                            h_flex()
                                .w_full()
                                .items_center()
                                .justify_between()
                                .gap(tokens.spacing.sm)
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("cap-intake-batch-label-{ix}")),
                                        req.label.clone(),
                                    )
                                    .role(tokens.typography.name)
                                    .color(c.ink)
                                    .flex_1(),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .whitespace_nowrap()
                                        .text_color(if dup { c.warn_fg } else { c.ink_3 })
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(if dup {
                                            "已存在（将更新）"
                                        } else if req.auth_headers.is_empty() {
                                            "无鉴权头"
                                        } else {
                                            "含鉴权头"
                                        }),
                                ),
                        )
                        .child(
                            OverflowTooltipText::new(
                                SharedString::from(format!("cap-intake-batch-url-{ix}")),
                                req.url.clone(),
                            )
                            .role(tokens.typography.mono)
                            .color(c.ink_3)
                            .w_full(),
                        ),
                );
            }
            list = list.child(self.render_intake_agent_selector(
                Capability::Mcp,
                "batch-mcp",
                draft,
                cx,
            ));
            let footer = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    ZpButton::new("cap-intake-batch-back")
                        .ghost()
                        .label("重新粘贴")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_reset.update(cx, |s, cx| s.clear_intake_parsed_batch(cx));
                        }),
                )
                .child(register_test_target(
                    div().id("cap-intake-confirm-batch-wrap").child(
                        ZpButton::new("cap-intake-confirm-batch")
                            .primary()
                            .label("确认批量导入")
                            .disabled(draft.loading)
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                let _ =
                                    store_batch.update(cx, |s, cx| s.confirm_intake_mcp_batch(cx));
                            }),
                    ),
                ))
                .into_any_element();
            return (list.into_any_element(), Some(footer));
        }

        let smart_paste_has_text = !self.smart_paste_input.read(cx).value().trim().is_empty();
        let templates = h_flex()
            .w_full()
            .flex_wrap()
            .items_center()
            .gap(tokens.spacing.xs)
            .child(register_test_target(
                div().id("cap-intake-tpl-mcp-json-wrap").child(
                    ZpButton::new("cap-intake-tpl-mcp-json")
                        .secondary()
                        .small()
                        .label("MCP JSON")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.fill_smart_paste_template(
                                SMART_PASTE_TEMPLATE_MCP_JSON,
                                window,
                                cx,
                            );
                        })),
                ),
            ))
            .child(register_test_target(
                div().id("cap-intake-tpl-mcp-url-wrap").child(
                    ZpButton::new("cap-intake-tpl-mcp-url")
                        .secondary()
                        .small()
                        .label("MCP URL")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.fill_smart_paste_template(
                                SMART_PASTE_TEMPLATE_MCP_URL,
                                window,
                                cx,
                            );
                        })),
                ),
            ))
            .child(register_test_target(
                div().id("cap-intake-tpl-github-skill-wrap").child(
                    ZpButton::new("cap-intake-tpl-github-skill")
                        .secondary()
                        .small()
                        .label("GitHub Skill")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.fill_smart_paste_template(
                                SMART_PASTE_TEMPLATE_GITHUB_SKILL,
                                window,
                                cx,
                            );
                        })),
                ),
            ))
            .child(register_test_target(
                div().id("cap-intake-tpl-local-skill-wrap").child(
                    ZpButton::new("cap-intake-tpl-local-skill")
                        .secondary()
                        .small()
                        .label("本地目录")
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.fill_smart_paste_template(
                                SMART_PASTE_TEMPLATE_LOCAL_SKILL,
                                window,
                                cx,
                            );
                        })),
                ),
            ));

        let body = v_flex()
            .id("cap-intake-smart-paste-panel")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.md)
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("粘贴配置或来源地址"),
                    )
                    .child(register_test_target(
                        div()
                            .id("cap-intake-smart-paste-wrap")
                            .w_full()
                            .zp_text(tokens.typography.mono, &fonts)
                            .child(
                                Textarea::new(&self.smart_paste_input)
                                    .h(px_to_rems(136.0))
                                    .bordered(true)
                                    .appearance(true),
                            ),
                    )),
            )
            .child(
                v_flex()
                    .w_full()
                    .gap(tokens.spacing.xs)
                    .child(
                        div()
                            .text_color(c.ink_3)
                            .zp_text(tokens.typography.label, &fonts)
                            .child("点击填入示例模板"),
                    )
                    .child(templates),
            )
            .into_any_element();

        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("cap-intake-smart-cancel")
                    .ghost()
                    .label("取消")
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_drawer_direct(window, cx);
                    })),
            )
            .child(register_test_target(
                div().id("cap-intake-drawer-submit-wrap").child(
                    ZpButton::new("cap-intake-drawer-submit")
                        .with_variant(if smart_paste_has_text {
                            ZpButtonVariant::Primary
                        } else {
                            ZpButtonVariant::Default
                        })
                        .label("识别并继续")
                        .disabled(draft.loading)
                        .on_click(cx.listener(|this, _, window, cx| {
                            cx.stop_propagation();
                            this.submit_drawer_smart_paste(window, cx);
                        })),
                ),
            ))
            .into_any_element();

        (body, Some(footer))
    }

    pub(super) fn render_intake_drawer(
        &self,
        closing: bool,
        presence_progress: f32,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);
        let draft = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .cloned()
            .unwrap_or_default();

        let tab_id = match draft.tab {
            IntakeTab::Smart => "smart",
            IntakeTab::McpRegistry => "mcp-registry",
            IntakeTab::SkillHub => "skill-hub",
            IntakeTab::LocalSkill => "local-skill",
        };
        let store_tab = self.store.clone();
        let tabs_bar = div()
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.sm)
            .border_b_1()
            .border_color(c.line)
            .child(
                SegmentedUnderline::new(
                    "cap-intake-tabs",
                    vec![
                        SegmentItem::new("smart", "智能导入"),
                        SegmentItem::new("mcp-registry", "MCP 目录"),
                        SegmentItem::new("skill-hub", "Skills 发现"),
                        SegmentItem::new("local-skill", "本地技能"),
                    ],
                    tab_id,
                )
                .on_select(move |selected: &SharedString, _, cx| {
                    let next = match selected.as_ref() {
                        "mcp-registry" => IntakeTab::McpRegistry,
                        "skill-hub" => IntakeTab::SkillHub,
                        "local-skill" => IntakeTab::LocalSkill,
                        _ => IntakeTab::Smart,
                    };
                    store_tab.update(cx, |s, cx| s.set_intake_tab(next, cx));
                }),
            );

        let combined_error = self
            .intake_drawer_error
            .clone()
            .or_else(|| draft.error.clone().map(SharedString::from));

        let (body_el, footer_el) = match draft.tab {
            IntakeTab::Smart => self.render_intake_smart_tab(&draft, cx),
            IntakeTab::McpRegistry => self.render_intake_mcp_registry_tab(&draft, cx),
            IntakeTab::SkillHub => self.render_intake_skill_hub_tab(&draft, cx),
            IntakeTab::LocalSkill => self.render_intake_local_skill_tab(&draft, cx),
        };

        let mut drawer = DetailDrawer::new("cap-detail-drawer", "智能接入与目录")
            .icon_path("icons/globe.svg")
            .subtitle("JSON / MCP URL / GitHub / 本地 SKILL.md")
            .content_key(SharedString::from(format!("intake:{tab_id}")))
            .instant_swap(self.keyboard_nav_active)
            .instant_open(self.keyboard_nav_active)
            .presence_progress(presence_progress)
            .closing(closing)
            .on_close(cx.listener(|this, _, window, cx| {
                this.close_drawer_direct(window, cx);
            }))
            .sub_header(tabs_bar);

        if let Some(err) = combined_error {
            drawer = drawer.child(
                div()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.sm)
                    .text_color(c.err_fg)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(err),
            );
        } else if let Some(ref msg) = draft.status_message {
            drawer = drawer.child(
                div()
                    .w_full()
                    .px(tokens.spacing.xl)
                    .pt(tokens.spacing.sm)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(msg.clone()),
            );
        }

        drawer = drawer.child(body_el);
        if let Some(footer) = footer_el {
            drawer = drawer.footer(footer);
        }
        drawer
    }
}
