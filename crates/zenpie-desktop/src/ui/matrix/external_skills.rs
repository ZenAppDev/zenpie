//! 技能库「本机全局技能（未纳入 ZenPie 共管）」发现与一键纳管卡片区块。

use gpui_kit::base::Disableable;
use gpui_kit::component::button::{Button, ButtonVariants};
use gpui_kit::component::{Icon, IconName};
use gpui_kit::prelude::FluentBuilder;
use gpui_kit::*;
use zenpie_agent::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptMode, ExternalSkill, ExternalSkillStatus,
};
use zenpie_decl::{LoadMode, Targets};

use super::{MatrixWorkbenchView, WorkbenchProps};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{c, status_pill, text, tonal_section, weight};

fn format_bytes_compact(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        let m = bytes as f64 / (1024.0 * 1024.0);
        format!("{m:.1} MB")
    } else if bytes >= 1024 {
        let k = bytes as f64 / 1024.0;
        format!("{k:.1} KB")
    } else {
        format!("{bytes} B")
    }
}

fn build_adopt_request(
    skill: &ExternalSkill,
    mode: AdoptMode,
    conflict_policy: AdoptConflictPolicy,
) -> AdoptExternalSkillRequest {
    let origins_to_migrate = if mode == AdoptMode::MoveIntoManaged {
        skill.origins.iter().map(|o| o.path.clone()).collect()
    } else {
        Vec::new()
    };
    AdoptExternalSkillRequest {
        source_path: skill.primary_path.clone(),
        skill_id: Some(skill.id.clone()),
        desired_id: None,
        origins_to_migrate,
        mode,
        conflict_policy,
        targets: Targets::Global,
        load_mode: LoadMode::Dynamic,
    }
}

impl MatrixWorkbenchView {
    pub(super) fn render_external_skills_section(
        &self,
        p: &Palette,
        props: &WorkbenchProps,
        cx: &mut Context<Self>,
    ) -> Div {
        let count = props.external_skills.len();
        let loading = props.external_skills_loading;
        let collapsed = self.external_skills_collapsed;
        let tx_refresh = props.tx.clone();

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        Icon::new(IconName::BookOpen)
                            .size(px(15.))
                            .text_color(c(p.accent_text)),
                    )
                    .child(
                        text(
                            type_scale::BODY,
                            p.text_primary,
                            format!("本机全局技能（未纳入 ZenPie 共管，{count}）"),
                        )
                        .font_weight(weight(600)),
                    ),
            )
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        Button::new("ext-skills-refresh")
                            .label(if loading {
                                "扫描中…"
                            } else {
                                "重新扫描"
                            })
                            .icon(IconName::RefreshCw)
                            .ghost()
                            .compact()
                            .disabled(loading)
                            .on_click(move |_, _, _| {
                                let _ = tx_refresh.send(Command::ScanExternalSkills);
                            }),
                    )
                    .child(
                        Button::new("ext-skills-toggle-collapse")
                            .label(if collapsed { "展开" } else { "收起" })
                            .ghost()
                            .compact()
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.external_skills_collapsed = !this.external_skills_collapsed;
                                cx.notify();
                            })),
                    ),
            );

        let mut card = tonal_section(p)
            .debug_selector(|| "matrix-external-skills-section".to_string())
            .p(px(14.))
            .border_1()
            .border_color(c(p.hairline))
            .gap(px(10.))
            .child(header);

        if collapsed {
            return card;
        }

        card = card.child(text(
            type_scale::SUB,
            p.text_secondary,
            "已自动扫描本机 ~/.agents、Pi、Claude Code、Codex、OpenCode 等全局技能目录。推荐「挪入共管」：先备份原目录再迁入 ZenPie 受管库，便于统一分发与跨设备同步。",
        ));

        if props.external_skills.is_empty() {
            if loading {
                card = card.child(text(
                    type_scale::SUB,
                    p.text_tertiary,
                    "正在扫描本机全局技能目录…",
                ));
            }
            return card;
        }

        let mut list = div()
            .flex()
            .flex_col()
            .rounded(px(size::CONTROL_RADIUS))
            .bg(c(p.canvas))
            .border_1()
            .border_color(c(p.hairline))
            .overflow_hidden();

        for (idx, skill) in props.external_skills.iter().enumerate() {
            let mut origin_chips = div().flex().items_center().flex_wrap().gap(px(5.));
            for origin in &skill.origins {
                let chip_label = if origin.is_symlink {
                    format!("{} · 软链", origin.source_label)
                } else {
                    origin.source_label.clone()
                };
                origin_chips = origin_chips.child(
                    div()
                        .px(px(6.))
                        .py(px(1.))
                        .rounded(px(4.))
                        .bg(c(p.surface_container_high))
                        .child(text(type_scale::CAPTION, p.text_secondary, chip_label)),
                );
            }
            if matches!(skill.status, ExternalSkillStatus::Unmanaged) {
                origin_chips = origin_chips.child(text(
                    type_scale::CAPTION,
                    p.text_tertiary,
                    format!(
                        "{} 个文件 · {}",
                        skill.file_count,
                        format_bytes_compact(skill.total_bytes)
                    ),
                ));
            }

            let mut title_row = div().flex().items_center().flex_wrap().gap(px(6.)).child(
                text(type_scale::BODY, p.text_primary, skill.name.clone()).font_weight(weight(600)),
            );
            if skill.name != skill.id {
                title_row =
                    title_row.child(text(type_scale::CAPTION, p.text_tertiary, skill.id.clone()));
            }
            match &skill.status {
                ExternalSkillStatus::Unmanaged => {
                    if skill.already_in_library {
                        title_row = title_row.child(status_pill(p, Status::Warn, "技能库已有同名"));
                    }
                }
                ExternalSkillStatus::BrokenLink { .. } => {
                    title_row = title_row.child(status_pill(p, Status::Error, "失效链接"));
                }
                ExternalSkillStatus::InvalidSkill { .. } => {
                    title_row = title_row.child(status_pill(p, Status::Warn, "无效技能"));
                }
            }

            let detail_line = match &skill.status {
                ExternalSkillStatus::Unmanaged => {
                    if skill.description.trim().is_empty() {
                        skill.primary_path.display().to_string()
                    } else {
                        skill.description.clone()
                    }
                }
                ExternalSkillStatus::BrokenLink { reason } => {
                    format!("失效原因：{reason}")
                }
                ExternalSkillStatus::InvalidSkill { reason } => {
                    format!("无法纳管：{reason}")
                }
            };

            let actions: Div = match &skill.status {
                ExternalSkillStatus::Unmanaged => {
                    let mut bar = div().flex_none().flex().items_center().gap(px(6.));
                    if skill.already_in_library {
                        let tx1 = props.tx.clone();
                        let req_rename = build_adopt_request(
                            skill,
                            AdoptMode::MoveIntoManaged,
                            AdoptConflictPolicy::Rename,
                        );
                        let tx2 = props.tx.clone();
                        let req_overwrite = build_adopt_request(
                            skill,
                            AdoptMode::MoveIntoManaged,
                            AdoptConflictPolicy::OverwriteLocal,
                        );
                        let tx3 = props.tx.clone();
                        let req_copy = build_adopt_request(
                            skill,
                            AdoptMode::CopyOnly,
                            AdoptConflictPolicy::Rename,
                        );
                        bar = bar
                            .child(
                                Button::new(SharedString::from(format!("ext-adopt-rename-{idx}")))
                                    .label("改名挪入")
                                    .primary()
                                    .compact()
                                    .on_click(move |_, _, _| {
                                        let _ = tx1
                                            .send(Command::AdoptExternalSkill(req_rename.clone()));
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("ext-adopt-ow-{idx}")))
                                    .label("覆盖本地")
                                    .outline()
                                    .compact()
                                    .on_click(move |_, _, _| {
                                        let _ = tx2.send(Command::AdoptExternalSkill(
                                            req_overwrite.clone(),
                                        ));
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("ext-copy-rename-{idx}")))
                                    .label("改名复制")
                                    .ghost()
                                    .compact()
                                    .on_click(move |_, _, _| {
                                        let _ =
                                            tx3.send(Command::AdoptExternalSkill(req_copy.clone()));
                                    }),
                            );
                    } else {
                        let tx_move = props.tx.clone();
                        let req_move = build_adopt_request(
                            skill,
                            AdoptMode::MoveIntoManaged,
                            AdoptConflictPolicy::Reject,
                        );
                        let tx_copy = props.tx.clone();
                        let req_copy = build_adopt_request(
                            skill,
                            AdoptMode::CopyOnly,
                            AdoptConflictPolicy::Reject,
                        );
                        bar = bar
                            .child(
                                Button::new(SharedString::from(format!("ext-adopt-move-{idx}")))
                                    .label("挪入共管（推荐）")
                                    .primary()
                                    .compact()
                                    .on_click(move |_, _, _| {
                                        let _ = tx_move
                                            .send(Command::AdoptExternalSkill(req_move.clone()));
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("ext-adopt-copy-{idx}")))
                                    .label("仅复制")
                                    .outline()
                                    .compact()
                                    .on_click(move |_, _, _| {
                                        let _ = tx_copy
                                            .send(Command::AdoptExternalSkill(req_copy.clone()));
                                    }),
                            );
                    }
                    bar
                }
                ExternalSkillStatus::BrokenLink { .. } => {
                    let tx_rm = props.tx.clone();
                    let link_path = skill
                        .origins
                        .first()
                        .map(|o| o.path.clone())
                        .unwrap_or_else(|| skill.primary_path.clone());
                    div().flex_none().child(
                        Button::new(SharedString::from(format!("ext-rm-broken-{idx}")))
                            .label("清理失效链接")
                            .danger()
                            .outline()
                            .compact()
                            .on_click(move |_, _, _| {
                                let _ = tx_rm
                                    .send(Command::RemoveBrokenExternalLink(link_path.clone()));
                            }),
                    )
                }
                ExternalSkillStatus::InvalidSkill { .. } => {
                    if let Some(local_origin) = skill
                        .origins
                        .iter()
                        .find(|o| o.agent_id.is_none() && o.source_label == "本机目录")
                    {
                        let tx_rm = props.tx.clone();
                        let dir_path = local_origin.path.clone();
                        div().flex_none().child(
                            Button::new(SharedString::from(format!("ext-rm-invalid-{idx}")))
                                .label("删除无效目录")
                                .danger()
                                .outline()
                                .compact()
                                .on_click(move |_, _, _| {
                                    let _ = tx_rm
                                        .send(Command::RemoveInvalidLocalSkill(dir_path.clone()));
                                }),
                        )
                    } else {
                        div().flex_none().child(text(
                            type_scale::CAPTION,
                            p.text_tertiary,
                            "不可直接纳管",
                        ))
                    }
                }
            };

            list = list.child(
                div()
                    .px(px(14.))
                    .py(px(10.))
                    .when(idx > 0, |d| d.border_t_1().border_color(c(p.hairline)))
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
                            .gap(px(4.))
                            .child(title_row)
                            .child(
                                text(type_scale::SUB, p.text_secondary, detail_line)
                                    .whitespace_nowrap()
                                    .overflow_hidden()
                                    .text_ellipsis(),
                            )
                            .child(origin_chips),
                    )
                    .child(actions),
            );
        }

        card.child(list)
    }
}
