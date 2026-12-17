//! 技能库「未纳入ZenPie的技能」发现与一键纳管卡片区块。

use std::path::PathBuf;

use cpui::Ui;
use cpui_icons::IconName;
use zenpie_agent::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptMode, ExternalSkill, ExternalSkillStatus,
};
use zenpie_decl::{LoadMode, Targets};

use super::{MatrixWorkbenchState, WorkbenchProps};
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, hairline_h, label, pointer_on_hover, state_layer_hover, status_pill, tonal_section, weight,
};
use crate::ui::state::format_bytes;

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

fn external_skill_delete_paths(skill: &ExternalSkill) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = skill.origins.iter().map(|o| o.path.clone()).collect();
    if paths.is_empty() {
        paths.push(skill.primary_path.clone());
    }
    paths
}

impl MatrixWorkbenchState {
    pub(super) fn render_external_skills_section(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        props: &WorkbenchProps,
    ) {
        let count = props.external_skills.len();
        let loading = props.external_skills_loading;
        let collapsed = self.external_skills_collapsed;

        tonal_section(ui, p)
            .p(14.0)
            .border(1.0, c(p.hairline))
            .gap(10.0)
            .children(|ui| {
                // Header row: 点击表头可展开/折叠，右侧仅保留「重新扫描」
                let hover_bg = state_layer_hover(p, false);
                ui.row()
                    .w_fill()
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        let (_, header_resp) = ui
                            .row()
                            .w_fill()
                            .min_w(0.0)
                            .items_center()
                            .gap(8.0)
                            .px(4.0)
                            .py(2.0)
                            .rounded(size::COMPACT_CONTROL_RADIUS)
                            .hover(|s| s.bg(hover_bg))
                            .children_with_response(|ui| {
                                ui.icon(if collapsed {
                                    IconName::ChevronRight
                                } else {
                                    IconName::ChevronDown
                                })
                                .size(14.0)
                                .text_color(c(p.text_tertiary));
                                ui.icon(IconName::FileText)
                                    .size(15.0)
                                    .text_color(c(p.accent_text));
                                label(
                                    ui,
                                    type_scale::BODY,
                                    p.text_primary,
                                    format!("未纳入ZenPie的技能 ({count})"),
                                )
                                .font_weight(weight(600))
                                .truncate();
                            });
                        pointer_on_hover(ui, &header_resp);
                        if header_resp.clicked() {
                            self.external_skills_collapsed = !self.external_skills_collapsed;
                            if self.external_skills_collapsed {
                                self.pending_delete_external_skill = None;
                            }
                        }

                        if ui
                            .button(if loading { "扫描中…" } else { "重新扫描" })
                            .icon(IconName::Refresh)
                            .ghost()
                            .disabled(loading)
                            .clicked()
                        {
                            let _ = props.tx.send(Command::ScanExternalSkills);
                        }
                    });

                if self.external_skills_collapsed {
                    return;
                }

                label(
                    ui,
                    type_scale::SUB,
                    p.text_secondary,
                    "已自动扫描本机 ~/.agents、Pi、Claude Code、Codex、OpenCode 等全局技能目录。推荐「挪入共管」：先备份原目录再迁入 ZenPie 受管库，便于统一分发与跨设备同步。",
                );

                if props.external_skills.is_empty() {
                    if loading {
                        label(
                            ui,
                            type_scale::SUB,
                            p.text_tertiary,
                            "正在扫描本机全局技能目录…",
                        );
                    }
                    return;
                }

                // External skills list card
                ui.column()
                    .w_fill()
                    .rounded(size::CONTROL_RADIUS)
                    .bg(c(p.canvas))
                    .border(1.0, c(p.hairline))
                    .children(|ui| {
                        for (idx, skill) in props.external_skills.iter().enumerate() {
                            if idx > 0 {
                                hairline_h(ui, p);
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

                            ui.key(("ext-skill", (idx, skill.id.as_str())), |ui| {
                                ui.row()
                                    .w_fill()
                                    .px(14.0)
                                    .py(10.0)
                                    .flex_wrap()
                                    .items_center()
                                    .justify_between()
                                    .gap(12.0)
                                    .children(|ui| {
                                        ui.column().w_fill().min_w(220.0).gap(4.0).children(|ui| {
                                            // Title + status badge
                                            ui.row()
                                                .w_fill()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(6.0)
                                                .children(|ui| {
                                                    label(
                                                        ui,
                                                        type_scale::BODY,
                                                        p.text_primary,
                                                        &skill.name,
                                                    )
                                                    .font_weight(weight(600));
                                                    if skill.name != skill.id {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_tertiary,
                                                            &skill.id,
                                                        );
                                                    }
                                                    match &skill.status {
                                                        ExternalSkillStatus::Unmanaged => {
                                                            if skill.already_in_library {
                                                                status_pill(
                                                                    ui,
                                                                    p,
                                                                    Status::Warn,
                                                                    "技能库已有同名",
                                                                );
                                                            }
                                                        }
                                                        ExternalSkillStatus::BrokenLink {
                                                            ..
                                                        } => {
                                                            status_pill(
                                                                ui,
                                                                p,
                                                                Status::Error,
                                                                "失效链接",
                                                            );
                                                        }
                                                        ExternalSkillStatus::InvalidSkill {
                                                            ..
                                                        } => {
                                                            status_pill(
                                                                ui,
                                                                p,
                                                                Status::Warn,
                                                                "无效技能",
                                                            );
                                                        }
                                                    }
                                                });

                                            label(
                                                ui,
                                                type_scale::SUB,
                                                p.text_secondary,
                                                &detail_line,
                                            )
                                            .w_fill()
                                            .line_clamp(2);

                                            // Origin chips + file count/size
                                            ui.row()
                                                .w_fill()
                                                .flex_wrap()
                                                .items_center()
                                                .gap(5.0)
                                                .children(|ui| {
                                                    for origin in &skill.origins {
                                                        let chip_label = if origin.is_symlink {
                                                            format!("{} · 软链", origin.source_label)
                                                        } else {
                                                            origin.source_label.clone()
                                                        };
                                                        ui.row()
                                                            .px(6.0)
                                                            .py(1.0)
                                                            .rounded(4.0)
                                                            .bg(c(p.surface_container_high))
                                                            .children(|ui| {
                                                                label(
                                                                    ui,
                                                                    type_scale::CAPTION,
                                                                    p.text_secondary,
                                                                    &chip_label,
                                                                );
                                                            });
                                                    }
                                                    if matches!(
                                                        skill.status,
                                                        ExternalSkillStatus::Unmanaged
                                                    ) {
                                                        label(
                                                            ui,
                                                            type_scale::CAPTION,
                                                            p.text_tertiary,
                                                            format!(
                                                                "{} 个文件 · {}",
                                                                skill.file_count,
                                                                format_bytes(
                                                                    skill.total_bytes
                                                                )
                                                            ),
                                                        );
                                                    }
                                                });
                                        });

                                        // Right action buttons
                                        let confirm_key = skill.primary_path.display().to_string();
                                        let confirming_delete = self
                                            .pending_delete_external_skill
                                            .as_deref()
                                            == Some(confirm_key.as_str());
                                        ui.row().flex_wrap().items_center().gap(6.0).children(|ui| {
                                            match &skill.status {
                                                ExternalSkillStatus::Unmanaged => {
                                                    if confirming_delete {
                                                        if ui.button("取消").ghost().clicked() {
                                                            self.pending_delete_external_skill =
                                                                None;
                                                        }
                                                        if ui.button("确认删除").danger().clicked()
                                                        {
                                                            self.pending_delete_external_skill =
                                                                None;
                                                            let _ = props.tx.send(
                                                                Command::DeleteExternalSkill {
                                                                    name: skill.name.clone(),
                                                                    paths:
                                                                        external_skill_delete_paths(
                                                                            skill,
                                                                        ),
                                                                },
                                                            );
                                                        }
                                                    } else {
                                                        if skill.already_in_library {
                                                            if ui
                                                                .button("改名挪入")
                                                                .primary()
                                                                .clicked()
                                                            {
                                                                let req = build_adopt_request(
                                                                    skill,
                                                                    AdoptMode::MoveIntoManaged,
                                                                    AdoptConflictPolicy::Rename,
                                                                );
                                                                let _ = props.tx.send(
                                                                    Command::AdoptExternalSkill(
                                                                        req,
                                                                    ),
                                                                );
                                                            }
                                                            if ui
                                                                .button("覆盖本地")
                                                                .outline()
                                                                .clicked()
                                                            {
                                                                let req = build_adopt_request(
                                                                    skill,
                                                                    AdoptMode::MoveIntoManaged,
                                                                    AdoptConflictPolicy::OverwriteLocal,
                                                                );
                                                                let _ = props.tx.send(
                                                                    Command::AdoptExternalSkill(
                                                                        req,
                                                                    ),
                                                                );
                                                            }
                                                            if ui
                                                                .button("改名复制")
                                                                .ghost()
                                                                .clicked()
                                                            {
                                                                let req = build_adopt_request(
                                                                    skill,
                                                                    AdoptMode::CopyOnly,
                                                                    AdoptConflictPolicy::Rename,
                                                                );
                                                                let _ = props.tx.send(
                                                                    Command::AdoptExternalSkill(
                                                                        req,
                                                                    ),
                                                                );
                                                            }
                                                        } else {
                                                            if ui
                                                                .button("挪入共管（推荐）")
                                                                .primary()
                                                                .clicked()
                                                            {
                                                                let req = build_adopt_request(
                                                                    skill,
                                                                    AdoptMode::MoveIntoManaged,
                                                                    AdoptConflictPolicy::Reject,
                                                                );
                                                                let _ = props.tx.send(
                                                                    Command::AdoptExternalSkill(
                                                                        req,
                                                                    ),
                                                                );
                                                            }
                                                            if ui
                                                                .button("仅复制")
                                                                .outline()
                                                                .clicked()
                                                            {
                                                                let req = build_adopt_request(
                                                                    skill,
                                                                    AdoptMode::CopyOnly,
                                                                    AdoptConflictPolicy::Reject,
                                                                );
                                                                let _ = props.tx.send(
                                                                    Command::AdoptExternalSkill(
                                                                        req,
                                                                    ),
                                                                );
                                                            }
                                                        }
                                                        if ui.button("删除").danger().clicked() {
                                                            self.pending_delete_external_skill =
                                                                Some(confirm_key.clone());
                                                        }
                                                    }
                                                }
                                                ExternalSkillStatus::BrokenLink { .. } => {
                                                    let link_path = skill
                                                        .origins
                                                        .first()
                                                        .map(|o| o.path.clone())
                                                        .unwrap_or_else(|| {
                                                            skill.primary_path.clone()
                                                        });
                                                    if ui
                                                        .button("清理失效链接")
                                                        .danger()
                                                        .clicked()
                                                    {
                                                        let _ = props.tx.send(
                                                            Command::RemoveBrokenExternalLink(
                                                                link_path,
                                                            ),
                                                        );
                                                    }
                                                }
                                                ExternalSkillStatus::InvalidSkill { .. } => {
                                                    if let Some(local_origin) =
                                                        skill.origins.iter().find(|o| {
                                                            o.agent_id.is_none()
                                                                && o.source_label == "本机目录"
                                                        })
                                                    {
                                                        let dir_path = local_origin.path.clone();
                                                        if ui
                                                            .button("删除无效目录")
                                                            .danger()
                                                            .clicked()
                                                        {
                                                            let _ = props.tx.send(
                                                                Command::RemoveInvalidLocalSkill(
                                                                    dir_path,
                                                                ),
                                                            );
                                                        }
                                                    } else if confirming_delete {
                                                        if ui.button("取消").ghost().clicked() {
                                                            self.pending_delete_external_skill =
                                                                None;
                                                        }
                                                        if ui.button("确认删除").danger().clicked()
                                                        {
                                                            self.pending_delete_external_skill =
                                                                None;
                                                            let _ = props.tx.send(
                                                                Command::DeleteExternalSkill {
                                                                    name: skill.name.clone(),
                                                                    paths:
                                                                        external_skill_delete_paths(
                                                                            skill,
                                                                        ),
                                                                },
                                                            );
                                                        }
                                                    } else if ui.button("删除").danger().clicked() {
                                                        self.pending_delete_external_skill =
                                                            Some(confirm_key.clone());
                                                    }
                                                }
                                            }
                                        });
                                    });
                            });
                        }
                    });
            });
    }
}
