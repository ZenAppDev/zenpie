//! 智能接入抽屉的官方 MCP 目录、Skills 发现与本地技能导入标签页。

use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled, div,
};
use zenpie_agent::{AdoptMode, ExternalSkillStatus};

use crate::hub::find_installed_mcp_server;
use crate::matrix::Capability;
use crate::theme::{ZpTextStyled as _, zp_fonts, zp_tokens};
use crate::tokens::px_to_rems;
use crate::ui::components::{
    OverflowTooltipText, SegmentItem, SegmentedUnderline, ZpButton, ZpCheckbox, ZpInput,
};
use crate::ui::state::IntakeDraftState;

use super::{CapabilitiesView, register_test_target};

impl CapabilitiesView {
    pub(super) fn render_intake_mcp_registry_tab(
        &self,
        draft: &IntakeDraftState,
        cx: &mut Context<Self>,
    ) -> (gpui_kit::AnyElement, Option<gpui_kit::AnyElement>) {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let fonts = zp_fonts(cx);

        if let Some(ref preview) = draft.mcp_preview {
            let store_back = self.store.clone();
            let store_footer_back = self.store.clone();
            let active_ep = preview
                .endpoints
                .get(self.registry_endpoint_ix)
                .or_else(|| preview.endpoints.first())
                .cloned();
            let short_sha: String = preview.sha256.chars().take(16).collect();

            let mut panel = v_flex()
                .id("cap-catalog-mcp-preview")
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
                                    div()
                                        .text_color(c.ink)
                                        .zp_text(tokens.typography.headline, &fonts)
                                        .child(preview.listing.title.clone()),
                                )
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.mono, &fonts)
                                        .child(format!(
                                            "{}@{}（{short_sha}…）",
                                            preview.listing.name, preview.listing.version
                                        )),
                                ),
                        )
                        .child(
                            ZpButton::new("cap-catalog-mcp-back")
                                .ghost()
                                .small()
                                .label("返回列表")
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_back.update(cx, |s, cx| {
                                        s.clear_intake_mcp_preview(cx);
                                    });
                                }),
                        ),
                );

            if let Some(ref ep) = active_ep {
                panel = panel.child(
                    v_flex()
                        .w_full()
                        .gap(tokens.spacing.xs)
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child(format!("Streamable HTTP 端点（主机：{}）", ep.host)),
                        )
                        .child(
                            OverflowTooltipText::new("cap-catalog-ep-url", ep.url.clone())
                                .role(tokens.typography.mono)
                                .color(c.ink_2)
                                .w_full(),
                        ),
                );
                for field in &ep.headers {
                    if let Some(inp) = self.registry_header_inputs.get(&field.name) {
                        panel = panel.child(
                            v_flex()
                                .w_full()
                                .gap(tokens.spacing.xxs)
                                .child(
                                    div()
                                        .text_color(c.ink_3)
                                        .zp_text(tokens.typography.label, &fonts)
                                        .child(if field.required {
                                            format!("{}（必填）", field.name)
                                        } else {
                                            format!("{}（可选）", field.name)
                                        }),
                                )
                                .child(ZpInput::new(
                                    SharedString::from(format!("cap-catalog-hdr-{}", field.name)),
                                    inp,
                                )),
                        );
                    }
                }
            }

            let body = panel
                .child(self.render_intake_agent_selector(
                    Capability::Mcp,
                    &preview.listing.name,
                    draft,
                    cx,
                ))
                .into_any_element();
            let footer = h_flex()
                .w_full()
                .items_center()
                .justify_between()
                .gap(tokens.spacing.sm)
                .child(
                    ZpButton::new("cap-catalog-mcp-footer-back")
                        .ghost()
                        .label("返回列表")
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_footer_back.update(cx, |s, cx| {
                                s.clear_intake_mcp_preview(cx);
                            });
                        }),
                )
                .child(register_test_target(
                    div().id("cap-catalog-mcp-confirm-wrap").child(
                        ZpButton::new("cap-catalog-mcp-confirm")
                            .primary()
                            .label("确认添加 MCP")
                            .disabled(draft.loading || active_ep.is_none())
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.stop_propagation();
                                let _ = this.confirm_registry_mcp_preview(cx);
                            })),
                    ),
                ))
                .into_any_element();
            return (body, Some(footer));
        }

        let installed = self.store.read(cx).model().mcp_servers().to_vec();
        let mut sec = v_flex()
            .id("cap-catalog-mcp-list")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(div().flex_1().min_w_0().child(ZpInput::new(
                        "cap-catalog-mcp-query",
                        &self.catalog_query_input,
                    )))
                    .child(
                        ZpButton::new("cap-catalog-mcp-search-btn")
                            .small()
                            .label("搜索")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.submit_catalog_query(window, cx);
                            })),
                    ),
            );

        if draft.mcp_search_results.is_empty() {
            sec = sec.child(
                div()
                    .py(tokens.spacing.md)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(if draft.loading {
                        "正在查询官方 MCP 注册表…"
                    } else {
                        "未找到匹配的官方 MCP 服务"
                    }),
            );
        } else {
            for (ix, item) in draft.mcp_search_results.iter().enumerate() {
                let is_installed = find_installed_mcp_server(
                    &installed,
                    None,
                    None,
                    Some(&item.name),
                    Some(&item.title),
                )
                .is_some();
                let store_prev = self.store.clone();
                let name_for_prev = item.name.clone();
                let ver_for_prev = item.version.clone();
                sec = sec.child(
                    h_flex()
                        .id(SharedString::from(format!("cap-catalog-mcp-row-{ix}")))
                        .w_full()
                        .py(tokens.spacing.sm)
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
                                    h_flex()
                                        .min_w_0()
                                        .items_center()
                                        .gap(tokens.spacing.xs)
                                        .child(
                                            OverflowTooltipText::new(
                                                SharedString::from(format!(
                                                    "cap-catalog-mcp-title-{ix}"
                                                )),
                                                item.title.clone(),
                                            )
                                            .role(tokens.typography.name)
                                            .color(c.ink),
                                        )
                                        .when(is_installed, |el| {
                                            el.child(
                                                div()
                                                    .flex_shrink_0()
                                                    .whitespace_nowrap()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child("已安装"),
                                            )
                                        }),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("cap-catalog-mcp-desc-{ix}")),
                                        if item.description.trim().is_empty() {
                                            item.name.clone()
                                        } else {
                                            item.description.clone()
                                        },
                                    )
                                    .role(tokens.typography.label)
                                    .color(c.ink_3)
                                    .w_full(),
                                ),
                        )
                        .child(register_test_target(
                            div()
                                .id(SharedString::from(format!(
                                    "cap-catalog-mcp-preview-wrap-{ix}"
                                )))
                                .flex_shrink_0()
                                .child(
                                    ZpButton::new(SharedString::from(format!(
                                        "cap-catalog-mcp-preview-{ix}"
                                    )))
                                    .small()
                                    .label("审阅")
                                    .on_click(
                                        move |_, _, cx| {
                                            cx.stop_propagation();
                                            store_prev.update(cx, |s, cx| {
                                                s.preview_mcp_listing(
                                                    &name_for_prev,
                                                    &ver_for_prev,
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        )),
                );
            }
        }
        (sec.into_any_element(), None)
    }

    pub(super) fn render_intake_skill_hub_tab(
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

        if let Some(ref repo) = draft.skill_candidates {
            let short_commit: String = repo.commit().chars().take(12).collect();
            let mut cand_box = v_flex()
                .id("cap-catalog-skill-candidates")
                .w_full()
                .px(tokens.spacing.xl)
                .py(tokens.spacing.lg)
                .gap(tokens.spacing.sm)
                .child(
                    div()
                        .text_color(c.ink)
                        .zp_text(tokens.typography.headline, &fonts)
                        .child("选择要审阅的技能目录"),
                )
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.mono, &fonts)
                        .child(format!("{} @ {short_commit}", repo.repository())),
                );
            for (ix, path) in repo.candidates().iter().enumerate() {
                let label = if path.is_empty() {
                    "仓库根目录（SKILL.md）".to_string()
                } else {
                    path.clone()
                };
                let repo_clone = repo.clone();
                let path_clone = path.clone();
                let store_rev = self.store.clone();
                cand_box = cand_box.child(
                    h_flex()
                        .id(SharedString::from(format!("cap-catalog-skill-cand-{ix}")))
                        .w_full()
                        .h(px_to_rems(36.0))
                        .px(tokens.spacing.sm)
                        .border_b_1()
                        .border_color(c.line)
                        .items_center()
                        .justify_between()
                        .hover(move |s| s.bg(c.hover_on(c.slab)))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            store_rev.update(cx, |s, cx| {
                                s.review_skill_candidate(
                                    repo_clone.clone(),
                                    path_clone.clone(),
                                    cx,
                                );
                            });
                        })
                        .child(
                            div()
                                .text_color(c.ink)
                                .zp_text(tokens.typography.mono, &fonts)
                                .child(label),
                        )
                        .child(
                            div()
                                .text_color(c.ink_3)
                                .zp_text(tokens.typography.label, &fonts)
                                .child("审阅 SKILL.md"),
                        ),
                );
            }
            return (cand_box.into_any_element(), None);
        }

        let mut sec = v_flex()
            .id("cap-catalog-skill-list")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.md)
            .gap(tokens.spacing.sm)
            .child(
                h_flex()
                    .w_full()
                    .items_center()
                    .gap(tokens.spacing.sm)
                    .child(div().flex_1().min_w_0().child(ZpInput::new(
                        "cap-catalog-skill-query",
                        &self.catalog_query_input,
                    )))
                    .child(
                        ZpButton::new("cap-catalog-skill-search-btn")
                            .small()
                            .label("搜索 / 拉取")
                            .on_click(cx.listener(|this, _, window, cx| {
                                cx.stop_propagation();
                                this.submit_catalog_query(window, cx);
                            })),
                    ),
            );

        if draft.skill_search_results.is_empty() {
            sec = sec.child(
                div()
                    .py(tokens.spacing.md)
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(if draft.loading {
                        "正在搜索技能目录…"
                    } else {
                        "输入关键词搜索 skills.sh，或直接输入 owner/repo 拉取仓库"
                    }),
            );
        } else {
            for (ix, hit) in draft.skill_search_results.iter().enumerate() {
                let store_disc = self.store.clone();
                let repo = hit.repository.clone();
                let sid = hit.skill_id.clone();
                sec = sec.child(
                    h_flex()
                        .id(SharedString::from(format!("cap-catalog-skill-hit-{ix}")))
                        .w_full()
                        .py(tokens.spacing.sm)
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
                                        .text_color(c.ink)
                                        .zp_text(tokens.typography.name, &fonts)
                                        .child(hit.name.clone()),
                                )
                                .child(
                                    OverflowTooltipText::new(
                                        SharedString::from(format!("cap-catalog-skill-repo-{ix}")),
                                        hit.repository.clone(),
                                    )
                                    .role(tokens.typography.mono)
                                    .color(c.ink_3)
                                    .w_full(),
                                ),
                        )
                        .child(
                            ZpButton::new(SharedString::from(format!(
                                "cap-catalog-skill-review-btn-{ix}"
                            )))
                            .small()
                            .label("审阅")
                            .on_click(move |_, _, cx| {
                                cx.stop_propagation();
                                store_disc.update(cx, |s, cx| {
                                    s.discover_github_skills(&repo, Some(sid.clone()), cx);
                                });
                            }),
                        ),
                );
            }
        }
        (sec.into_any_element(), None)
    }

    pub(super) fn render_intake_local_skill_tab(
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

        let valid_count = draft
            .external_skills
            .iter()
            .filter(|s| matches!(s.status, ExternalSkillStatus::Unmanaged))
            .count();
        let selected_valid_count = draft
            .external_skills
            .iter()
            .filter(|s| {
                matches!(s.status, ExternalSkillStatus::Unmanaged)
                    && draft.selected_external_paths.contains(&s.primary_path)
            })
            .count();

        let mut external_section = v_flex()
            .id("cap-external-skills-section")
            .w_full()
            .pb(tokens.spacing.md)
            .border_b_1()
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
                            .text_color(c.ink)
                            .zp_text(tokens.typography.headline, &fonts)
                            .child("扫描并收编本机外部技能"),
                    )
                    .when(draft.external_skills_scanned, |el| {
                        let store_rescan = self.store.clone();
                        el.child(
                            ZpButton::new("intake-rescan-external-skills")
                                .ghost()
                                .small()
                                .label(if draft.loading {
                                    "扫描中…"
                                } else {
                                    "重新扫描"
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_rescan
                                        .update(cx, |s, cx| s.scan_external_skills_flow(cx));
                                }),
                        )
                    }),
            );

        if !draft.external_skills_scanned {
            let store_scan = self.store.clone();
            external_section = external_section
                .child(
                    div()
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("扫描范围"),
                )
                .child(
                    div()
                        .w_full()
                        .px(tokens.spacing.sm)
                        .py(tokens.spacing.xs)
                        .border_l_2()
                        .border_color(c.line_strong)
                        .text_color(c.ink_2)
                        .zp_text(tokens.typography.mono, &fonts)
                        .children(
                            [
                                "~/.agents/skills",
                                "~/.claude/skills",
                                "~/.codex/skills",
                                "~/.config/opencode/skills",
                                "~/.pi/agent/skills",
                            ]
                            .map(|path| div().child(path)),
                        ),
                )
                .child(register_test_target(
                    div()
                        .id("intake-trigger-external-skill-scan")
                        .pt(tokens.spacing.xxs)
                        .child(
                            ZpButton::new("intake-trigger-external-skill-scan-btn")
                                .secondary()
                                .small()
                                .disabled(draft.loading)
                                .label(if draft.loading {
                                    "正在扫描本机目录…"
                                } else {
                                    "开始扫描本机外部技能"
                                })
                                .on_click(move |_, _, cx| {
                                    cx.stop_propagation();
                                    store_scan.update(cx, |s, cx| s.scan_external_skills_flow(cx));
                                }),
                        ),
                ));
        } else {
            let store_select_all = self.store.clone();
            let all_valid_selected = valid_count > 0 && selected_valid_count == valid_count;
            let mode_id = match draft.external_adopt_mode {
                AdoptMode::CopyOnly => "copy",
                AdoptMode::MoveIntoManaged => "move",
            };
            let store_mode = self.store.clone();

            external_section = external_section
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
                                .zp_tabular_nums()
                                .child(format!(
                                    "发现 {} 项外部技能（可收编 {} 项，已选 {} 项）",
                                    draft.external_skills.len(),
                                    valid_count,
                                    selected_valid_count
                                )),
                        )
                        .when(valid_count > 0, |el| {
                            el.child(
                                ZpButton::new("intake-external-toggle-all")
                                    .ghost()
                                    .small()
                                    .label(if all_valid_selected {
                                        "清空"
                                    } else {
                                        "全选有效项"
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        store_select_all.update(cx, |s, cx| {
                                            s.select_all_valid_external_skills(
                                                !all_valid_selected,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                        }),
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
                                .child("收编方式"),
                        )
                        .child(
                            SegmentedUnderline::new(
                                "intake-external-adopt-mode",
                                vec![
                                    SegmentItem::new("copy", "复制入库（保留原件）"),
                                    SegmentItem::new("move", "迁入共管（仅留真源）"),
                                ],
                                mode_id,
                            )
                            .on_select(
                                move |sel: &SharedString, _, cx| {
                                    let next = if sel.as_ref() == "move" {
                                        AdoptMode::MoveIntoManaged
                                    } else {
                                        AdoptMode::CopyOnly
                                    };
                                    store_mode
                                        .update(cx, |s, cx| s.set_external_adopt_mode(next, cx));
                                },
                            ),
                        ),
                );

            if draft.external_skills.is_empty() {
                external_section = external_section.child(
                    div()
                        .py(tokens.spacing.sm)
                        .text_color(c.ink_3)
                        .zp_text(tokens.typography.label, &fonts)
                        .child("未在外部全局目录发现尚未纳管的技能"),
                );
            } else {
                let mut list_box = v_flex().w_full().border_t_1().border_color(c.line);
                for (idx, item) in draft.external_skills.iter().enumerate() {
                    let is_valid = matches!(item.status, ExternalSkillStatus::Unmanaged);
                    let checked =
                        is_valid && draft.selected_external_paths.contains(&item.primary_path);
                    let item_path = item.primary_path.clone();
                    let store_toggle = self.store.clone();
                    let origins_label = item
                        .origins
                        .iter()
                        .map(|o| o.source_label.as_str())
                        .collect::<Vec<_>>()
                        .join("、");
                    let path_text = item.primary_path.display().to_string();
                    let status_note = match &item.status {
                        ExternalSkillStatus::Unmanaged => None,
                        ExternalSkillStatus::BrokenLink { reason } => {
                            Some((format!("失效链接：{reason}"), c.warn_fg))
                        }
                        ExternalSkillStatus::InvalidSkill { reason } => {
                            Some((format!("无法收编：{reason}"), c.err_fg))
                        }
                    };

                    list_box = list_box.child(
                        h_flex()
                            .id(("cap-external-skill-row", idx))
                            .w_full()
                            .py(tokens.spacing.xs)
                            .px(tokens.spacing.xs)
                            .border_b_1()
                            .border_color(c.line)
                            .items_center()
                            .gap(tokens.spacing.sm)
                            .when(is_valid, |el| {
                                el.hover(move |s| s.bg(c.hover_on(c.slab)))
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        store_toggle.update(cx, |s, cx| {
                                            s.toggle_external_skill_path(item_path.clone(), cx);
                                        });
                                    })
                            })
                            .child(
                                ZpCheckbox::new(("cap-external-skill-chk", idx), checked)
                                    .focusable(false)
                                    .disabled(!is_valid),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .gap(tokens.spacing.xxs)
                                    .child(
                                        h_flex()
                                            .w_full()
                                            .items_center()
                                            .justify_between()
                                            .gap(tokens.spacing.xs)
                                            .child(
                                                OverflowTooltipText::new(
                                                    ("cap-external-skill-name", idx),
                                                    item.name.clone(),
                                                )
                                                .role(tokens.typography.control)
                                                .color(if is_valid { c.ink } else { c.ink_3 })
                                                .flex_1(),
                                            )
                                            .child(
                                                div()
                                                    .flex_shrink_0()
                                                    .text_color(c.ink_3)
                                                    .zp_text(tokens.typography.label, &fonts)
                                                    .child(origins_label),
                                            ),
                                    )
                                    .child(
                                        OverflowTooltipText::new(
                                            ("cap-external-skill-path", idx),
                                            path_text,
                                        )
                                        .role(tokens.typography.mono)
                                        .color(c.ink_3)
                                        .w_full(),
                                    )
                                    .when_some(status_note, |el, (note, tone_color)| {
                                        el.child(
                                            div()
                                                .text_color(tone_color)
                                                .zp_text(tokens.typography.label, &fonts)
                                                .child(note),
                                        )
                                    }),
                            ),
                    );
                }
                external_section = external_section.child(list_box);
                if valid_count > 0 {
                    external_section = external_section.child(self.render_intake_agent_selector(
                        Capability::Skills,
                        "external-skill",
                        draft,
                        cx,
                    ));
                }
            }
        }

        let manual_section = v_flex()
            .w_full()
            .gap(tokens.spacing.sm)
            .child(
                div()
                    .text_color(c.ink)
                    .zp_text(tokens.typography.control, &fonts)
                    .child("从指定本地目录导入技能"),
            )
            .child(div().w_full().child(ZpInput::new(
                "cap-catalog-local-path",
                &self.catalog_query_input,
            )))
            .child(
                div()
                    .text_color(c.ink_3)
                    .zp_text(tokens.typography.label, &fonts)
                    .child(
                        "支持 ~/... 或绝对目录路径；将完整展示 SKILL.md 与静态审计结果后再确认导入",
                    ),
            );

        let body = v_flex()
            .id("cap-catalog-local-skill")
            .w_full()
            .px(tokens.spacing.xl)
            .py(tokens.spacing.lg)
            .gap(tokens.spacing.md)
            .child(external_section)
            .child(manual_section)
            .into_any_element();

        let store_adopt = self.store.clone();
        let footer = h_flex()
            .w_full()
            .items_center()
            .justify_between()
            .gap(tokens.spacing.sm)
            .child(
                ZpButton::new("cap-catalog-local-cancel")
                    .ghost()
                    .label("取消")
                    .on_click(cx.listener(|this, _, window, cx| {
                        cx.stop_propagation();
                        this.close_drawer_direct(window, cx);
                    })),
            )
            .child(
                h_flex()
                    .items_center()
                    .gap(tokens.spacing.xs)
                    .child(register_test_target(
                        div().id("cap-catalog-local-inspect-wrap").child(
                            ZpButton::new("cap-catalog-local-inspect-btn")
                                .secondary()
                                .label("读取目录")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.submit_catalog_query(window, cx);
                                })),
                        ),
                    ))
                    .when(selected_valid_count > 0, |el| {
                        el.child(register_test_target(
                            div().id("intake-confirm-adopt-external-skills").child(
                                ZpButton::new("intake-confirm-adopt-external-skills-btn")
                                    .primary()
                                    .disabled(draft.loading)
                                    .label(format!("一键收编所选（{selected_valid_count}）"))
                                    .on_click(move |_, _, cx| {
                                        cx.stop_propagation();
                                        store_adopt.update(cx, |s, cx| {
                                            let _ = s.adopt_selected_external_skills_flow(cx);
                                        });
                                    }),
                            ),
                        ))
                    }),
            )
            .into_any_element();
        (body, Some(footer))
    }
}
