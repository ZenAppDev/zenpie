use super::{MatrixWorkbenchState, WorkbenchProps};
use crate::matrix::Capability;
use crate::pages::Status;
use crate::session::Command;
use crate::tokens::{Palette, size, type_scale};
use crate::ui::components::{
    c, dot, floating_page_drawer_sized, hairline_h, label, pointer_on_hover, scroll_column,
    state_layer_hover, status_color, status_pill, weight,
};
use crate::ui::motion::motion_for;
use cpui::{Key, Ui};
use cpui_icons::IconName;
use std::collections::BTreeSet;
use std::path::PathBuf;
use zenpie_agent::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptMode, ExternalSkill, ExternalSkillStatus,
};
use zenpie_decl::{LoadMode, Targets};

pub const EXTERNAL_SKILLS_DRAWER_W: f32 = 460.0;

pub fn build_adopt_request(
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

pub fn external_skill_delete_paths(skill: &ExternalSkill) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = skill.origins.iter().map(|o| o.path.clone()).collect();
    if paths.is_empty() {
        paths.push(skill.primary_path.clone());
    }
    paths
}

pub fn external_skill_key(skill: &ExternalSkill) -> String {
    skill.primary_path.display().to_string()
}

pub fn is_adoptable_external_skill(skill: &ExternalSkill) -> bool {
    matches!(skill.status, ExternalSkillStatus::Unmanaged) && !skill.already_in_library
}

pub fn summarize_external_skills_banner(
    skills: &[ExternalSkill],
    loading: bool,
) -> (Status, String) {
    if skills.is_empty() {
        return if loading {
            (Status::Idle, "正在扫描本机 Harness 全局技能目录…".into())
        } else {
            (Status::Idle, "未发现未纳入 ZenPie 的本机技能".into())
        };
    }

    let mut conflicts = 0usize;
    let mut broken = 0usize;
    let mut invalid = 0usize;
    for s in skills {
        match &s.status {
            ExternalSkillStatus::Unmanaged if s.already_in_library => conflicts += 1,
            ExternalSkillStatus::Unmanaged => {}
            ExternalSkillStatus::BrokenLink { .. } => broken += 1,
            ExternalSkillStatus::InvalidSkill { .. } => invalid += 1,
        }
    }

    let mut details = Vec::new();
    if conflicts > 0 {
        details.push(format!("{conflicts} 个同名冲突"));
    }
    if broken > 0 {
        details.push(format!("{broken} 个失效链接"));
    }
    if invalid > 0 {
        details.push(format!("{invalid} 个无效目录"));
    }

    let count = skills.len();
    let text = if details.is_empty() {
        format!("发现 {count} 个未纳入 ZenPie 的本机技能，可一键批量挪入共管")
    } else {
        format!(
            "发现 {count} 个未纳入 ZenPie 的本机技能（含 {}）",
            details.join("、")
        )
    };
    (Status::Warn, text)
}

fn render_origin_chips(ui: &mut Ui<'_>, p: &Palette, skill: &ExternalSkill) {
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
            .bg(c(p.surface_container))
            .children(|ui| {
                label(ui, type_scale::CAPTION, p.text_secondary, &chip_label);
            });
    }
}

fn render_selection_checkbox(ui: &mut Ui<'_>, p: &Palette, checked: bool) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = ui
        .row()
        .size(24.0, 24.0)
        .rounded(6.0)
        .hover(|s| s.bg(hover_bg))
        .center()
        .children_with_response(|ui| {
            if checked {
                ui.row()
                    .size(16.0, 16.0)
                    .rounded(4.0)
                    .bg(c(p.accent))
                    .border(1.0, c(p.accent))
                    .center()
                    .children(|ui| {
                        ui.icon(IconName::Check)
                            .size(11.0)
                            .text_color(c(p.on_primary));
                    });
            } else {
                ui.row()
                    .size(16.0, 16.0)
                    .rounded(4.0)
                    .bg(c(p.canvas))
                    .border(1.0, c(p.border_strong));
            }
        });
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

impl MatrixWorkbenchState {
    pub fn render_external_skills_banner(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        props: &WorkbenchProps,
    ) {
        #[cfg(any(test, feature = "test-probes"))]
        {
            self.test_probes.external_skills_banner_rendered = true;
        }

        let (dot_status, summary) =
            summarize_external_skills_banner(&props.external_skills, props.external_skills_loading);
        let hover_bg = state_layer_hover(p, false);
        let cta_text = if props.external_skills.is_empty() && props.external_skills_loading {
            "查看进度"
        } else {
            "审阅并纳管"
        };

        let (_, banner_resp) = ui
            .row()
            .w_fill()
            .px(14.0)
            .py(10.0)
            .rounded(size::CARD_RADIUS)
            .bg(c(p.surface_container_low))
            .border(1.0, c(p.hairline))
            .hover(|s| s.bg(hover_bg))
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(12.0)
            .children_with_response(|ui| {
                ui.row()
                    .w_fill()
                    .min_w(220.0)
                    .items_center()
                    .gap(8.0)
                    .children(|ui| {
                        dot(ui, p, dot_status);
                        label(ui, type_scale::SUB, p.text_primary, &summary)
                            .font_weight(weight(500))
                            .w_fill();
                    });
                ui.row().items_center().gap(4.0).children(|ui| {
                    label(ui, type_scale::SUB, p.accent_text, cta_text).font_weight(weight(600));
                    ui.icon(IconName::ArrowRight)
                        .size(13.0)
                        .text_color(c(p.accent_text));
                });
            });
        pointer_on_hover(ui, &banner_resp);
        if banner_resp.clicked() {
            self.open_external_skills_drawer();
        }
    }

    pub fn render_external_skills_sheet(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        if props.capability != Capability::Skills || !props.workspace_is_local {
            self.close_external_skills_drawer();
            return;
        }

        let is_open = self.external_skills_drawer_open;
        let progress = ui.animate_with(
            "external-skills-slide-over",
            if is_open { 1.0 } else { 0.0 },
            motion_for(props.reduce_motion, 0.18),
        );
        if progress <= 0.0 {
            return;
        }

        let p = props.palette;
        let loading = props.external_skills_loading;
        let total_count = props.external_skills.len();

        let adoptable: Vec<&ExternalSkill> = props
            .external_skills
            .iter()
            .filter(|s| is_adoptable_external_skill(s))
            .collect();
        let attention: Vec<&ExternalSkill> = props
            .external_skills
            .iter()
            .filter(|s| !is_adoptable_external_skill(s))
            .collect();

        let adoptable_keys: BTreeSet<String> =
            adoptable.iter().map(|s| external_skill_key(s)).collect();
        self.deselected_external_skills
            .retain(|k| adoptable_keys.contains(k));

        let selected_count = adoptable
            .iter()
            .filter(|s| {
                !self
                    .deselected_external_skills
                    .contains(&external_skill_key(s))
            })
            .count();
        let all_selected = !adoptable.is_empty() && selected_count == adoptable.len();

        #[cfg(any(test, feature = "test-probes"))]
        if is_open {
            self.test_probes.external_skills_drawer_rendered = true;
            self.test_probes.external_skills_adoptable_count = adoptable.len();
            self.test_probes.external_skills_attention_count = attention.len();
        }

        let slide_offset = 24.0 * (1.0 - progress);
        let mut close_requested = false;
        let mut trigger_batch_adopt = false;
        let mut toggle_select_all = false;
        let mut adopt_single: Option<AdoptExternalSkillRequest> = None;
        let mut delete_single: Option<(String, Vec<PathBuf>)> = None;
        let mut remove_broken: Option<PathBuf> = None;
        let mut remove_invalid_local: Option<PathBuf> = None;

        let drawer = floating_page_drawer_sized(
            ui,
            &p,
            EXTERNAL_SKILLS_DRAWER_W,
            slide_offset,
            progress,
            |ui| {
                ui.row()
                    .w_fill()
                    .px(20.0)
                    .py(16.0)
                    .items_center()
                    .justify_between()
                    .gap(12.0)
                    .children(|ui| {
                        ui.column().w_fill().min_w(0.0).gap(3.0).children(|ui| {
                            ui.row().items_center().gap(8.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::GROUP,
                                    p.text_primary,
                                    "未纳入 ZenPie 的技能",
                                )
                                .font_weight(weight(600))
                                .truncate();
                                ui.row()
                                    .px(6.0)
                                    .py(1.0)
                                    .rounded(6.0)
                                    .bg(c(p.surface_container_high))
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::CAPTION,
                                            p.text_secondary,
                                            total_count,
                                        )
                                        .font_weight(weight(600));
                                    });
                            });
                            label(
                                ui,
                                type_scale::CAPTION,
                                p.text_secondary,
                                "已自动扫描本机 Harness 目录，勾选即可统一纳管",
                            );
                        });
                        ui.row().items_center().gap(4.0).children(|ui| {
                            let refresh_resp = ui
                                .button(if loading {
                                    "扫描中…"
                                } else {
                                    "重新扫描"
                                })
                                .icon(IconName::Refresh)
                                .ghost()
                                .icon_only()
                                .tooltip(if loading {
                                    "正在扫描本机技能目录…"
                                } else {
                                    "重新扫描"
                                })
                                .disabled(loading)
                                .response();
                            if refresh_resp.clicked() {
                                let _ = props.tx.send(Command::ScanExternalSkills);
                            }
                            let close_resp = ui
                                .button("关闭")
                                .icon(IconName::Close)
                                .ghost()
                                .icon_only()
                                .tooltip("关闭")
                                .response();
                            if close_resp.clicked() {
                                close_requested = true;
                            }
                        });
                    });
                hairline_h(ui, &p);

                scroll_column(ui)
                    .px(20.0)
                    .py(16.0)
                    .gap(18.0)
                    .children(|ui| {
                        if props.external_skills.is_empty() {
                            ui.column()
                                .w_fill()
                                .py(32.0)
                                .items_center()
                                .gap(10.0)
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        if loading {
                                            "正在扫描本机 Harness 全局技能目录…"
                                        } else {
                                            "本机外部目录中的技能已全部处理完毕"
                                        },
                                    );
                                    if !loading && ui.button("重新扫描").outline().clicked() {
                                        let _ = props.tx.send(Command::ScanExternalSkills);
                                    }
                                });
                            return;
                        }

                        if !adoptable.is_empty() {
                            ui.column().w_fill().gap(8.0).children(|ui| {
                                ui.row()
                                    .w_fill()
                                    .items_center()
                                    .justify_between()
                                    .gap(8.0)
                                    .children(|ui| {
                                        label(
                                            ui,
                                            type_scale::SUB,
                                            p.text_primary,
                                            format!("可一键纳管 ({})", adoptable.len()),
                                        )
                                        .font_weight(weight(600));

                                        let hover_bg = state_layer_hover(&p, false);
                                        let (_, sel_resp) = ui
                                            .row()
                                            .px(6.0)
                                            .py(2.0)
                                            .rounded(size::COMPACT_CONTROL_RADIUS)
                                            .hover(|s| s.bg(hover_bg))
                                            .children_with_response(|ui| {
                                                label(
                                                    ui,
                                                    type_scale::CAPTION,
                                                    p.text_secondary,
                                                    if all_selected { "取消全选" } else { "全选" },
                                                )
                                                .font_weight(weight(500));
                                            });
                                        pointer_on_hover(ui, &sel_resp);
                                        if sel_resp.clicked() {
                                            toggle_select_all = true;
                                        }
                                    });

                                for (idx, skill) in adoptable.iter().enumerate() {
                                    let key = external_skill_key(skill);
                                    let is_selected =
                                        !self.deselected_external_skills.contains(&key);
                                    let confirming_delete = self
                                        .pending_delete_external_skill
                                        .as_deref()
                                        == Some(key.as_str());

                                    ui.key(("ext-adoptable", (idx, skill.id.as_str())), |ui| {
                                        ui.row()
                                            .w_fill()
                                            .px(12.0)
                                            .py(10.0)
                                            .rounded(10.0)
                                            .bg(c(p.canvas))
                                            .border(1.0, c(p.hairline))
                                            .items_center()
                                            .justify_between()
                                            .gap(10.0)
                                            .children(|ui| {
                                                if render_selection_checkbox(ui, &p, is_selected) {
                                                    if is_selected {
                                                        self.deselected_external_skills
                                                            .insert(key.clone());
                                                    } else {
                                                        self.deselected_external_skills
                                                            .remove(&key);
                                                    }
                                                }

                                                ui.column()
                                                    .w_fill()
                                                    .min_w(0.0)
                                                    .gap(4.0)
                                                    .children(|ui| {
                                                        label(
                                                            ui,
                                                            type_scale::BODY,
                                                            p.text_primary,
                                                            &skill.name,
                                                        )
                                                        .font_weight(weight(600))
                                                        .truncate();
                                                        if !skill.description.trim().is_empty() {
                                                            label(
                                                                ui,
                                                                type_scale::CAPTION,
                                                                p.text_secondary,
                                                                skill.description.trim(),
                                                            )
                                                            .w_fill()
                                                            .line_clamp(1);
                                                        }
                                                        ui.row()
                                                            .w_fill()
                                                            .flex_wrap()
                                                            .items_center()
                                                            .gap(5.0)
                                                            .children(|ui| {
                                                                render_origin_chips(ui, &p, skill);
                                                            });
                                                    });

                                                ui.row().items_center().gap(4.0).children(|ui| {
                                                    if confirming_delete {
                                                        if ui.button("取消").ghost().clicked() {
                                                            self.pending_delete_external_skill =
                                                                None;
                                                        }
                                                        if ui
                                                            .button("确认删除")
                                                            .danger()
                                                            .clicked()
                                                        {
                                                            self.pending_delete_external_skill =
                                                                None;
                                                            delete_single = Some((
                                                                skill.name.clone(),
                                                                external_skill_delete_paths(skill),
                                                            ));
                                                        }
                                                    } else {
                                                        if ui.button("挪入").ghost().clicked() {
                                                            adopt_single = Some(
                                                                build_adopt_request(
                                                                    skill,
                                                                    AdoptMode::MoveIntoManaged,
                                                                    AdoptConflictPolicy::Reject,
                                                                ),
                                                            );
                                                        }
                                                        let del_resp = ui
                                                            .button("删除")
                                                            .icon(IconName::Trash)
                                                            .ghost()
                                                            .icon_only()
                                                            .tooltip("删除未纳管目录")
                                                            .response();
                                                        if del_resp.clicked() {
                                                            self.pending_delete_external_skill =
                                                                Some(key.clone());
                                                        }
                                                    }
                                                });
                                            });
                                    });
                                }
                            });
                        }

                        if !attention.is_empty() {
                            ui.column().w_fill().gap(8.0).children(|ui| {
                                label(
                                    ui,
                                    type_scale::SUB,
                                    p.text_primary,
                                    format!("需单独处理 ({})", attention.len()),
                                )
                                .font_weight(weight(600));

                                for (idx, skill) in attention.iter().enumerate() {
                                    let key = external_skill_key(skill);
                                    let confirming_delete = self
                                        .pending_delete_external_skill
                                        .as_deref()
                                        == Some(key.as_str());
                                    let conflict_expanded = self
                                        .expanded_conflict_skill
                                        .as_deref()
                                        == Some(key.as_str());
                                    let accent_status = match &skill.status {
                                        ExternalSkillStatus::BrokenLink { .. } => Status::Error,
                                        ExternalSkillStatus::Unmanaged
                                        | ExternalSkillStatus::InvalidSkill { .. } => Status::Warn,
                                    };
                                    let accent_bar_color = status_color(&p, accent_status);

                                    ui.key(("ext-attention", (idx, skill.id.as_str())), |ui| {
                                        ui.row()
                                            .w_fill()
                                            .rounded(10.0)
                                            .bg(c(p.canvas))
                                            .border(1.0, c(p.hairline))
                                            .overflow_hidden()
                                            .children(|ui| {
                                                ui.column()
                                                    .w(3.0)
                                                    .h_fill()
                                                    .bg(c(accent_bar_color));

                                                ui.column()
                                                    .w_fill()
                                                    .min_w(0.0)
                                                    .px(12.0)
                                                    .py(10.0)
                                                    .gap(6.0)
                                                    .children(|ui| {
                                                        ui.row()
                                                            .w_fill()
                                                            .items_center()
                                                            .justify_between()
                                                            .gap(8.0)
                                                            .children(|ui| {
                                                                ui.row()
                                                                    .w_fill()
                                                                    .min_w(0.0)
                                                                    .items_center()
                                                                    .gap(6.0)
                                                                    .children(|ui| {
                                                                        dot(ui, &p, accent_status);
                                                                        label(
                                                                            ui,
                                                                            type_scale::BODY,
                                                                            p.text_primary,
                                                                            &skill.name,
                                                                        )
                                                                        .font_weight(weight(600))
                                                                        .truncate();
                                                                    });

                                                                ui.row()
                                                                    .items_center()
                                                                    .gap(4.0)
                                                                    .children(|ui| match &skill.status {
                                                                        ExternalSkillStatus::Unmanaged => {
                                                                            if confirming_delete {
                                                                                if ui.button("取消").ghost().clicked() {
                                                                                    self.pending_delete_external_skill = None;
                                                                                }
                                                                                if ui.button("确认删除").danger().clicked() {
                                                                                    self.pending_delete_external_skill = None;
                                                                                    delete_single = Some((
                                                                                        skill.name.clone(),
                                                                                        external_skill_delete_paths(skill),
                                                                                    ));
                                                                                }
                                                                            } else {
                                                                                if ui
                                                                                    .button("处理冲突")
                                                                                    .icon(if conflict_expanded {
                                                                                        IconName::ChevronUp
                                                                                    } else {
                                                                                        IconName::ChevronDown
                                                                                    })
                                                                                    .outline()
                                                                                    .clicked()
                                                                                {
                                                                                    self.expanded_conflict_skill = if conflict_expanded {
                                                                                        None
                                                                                    } else {
                                                                                        Some(key.clone())
                                                                                    };
                                                                                }
                                                                                let del_resp = ui
                                                                                    .button("删除")
                                                                                    .icon(IconName::Trash)
                                                                                    .ghost()
                                                                                    .icon_only()
                                                                                    .tooltip("删除未纳管目录")
                                                                                    .response();
                                                                                if del_resp.clicked() {
                                                                                    self.pending_delete_external_skill =
                                                                                        Some(key.clone());
                                                                                }
                                                                            }
                                                                        }
                                                                        ExternalSkillStatus::BrokenLink { .. } => {
                                                                            let link_path = skill
                                                                                .origins
                                                                                .first()
                                                                                .map(|o| o.path.clone())
                                                                                .unwrap_or_else(|| skill.primary_path.clone());
                                                                            if ui.button("清理").outline().clicked() {
                                                                                remove_broken = Some(link_path);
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
                                                                                if ui.button("清理").outline().clicked() {
                                                                                    remove_invalid_local = Some(dir_path);
                                                                                }
                                                                            } else if confirming_delete {
                                                                                if ui.button("取消").ghost().clicked() {
                                                                                    self.pending_delete_external_skill = None;
                                                                                }
                                                                                if ui.button("确认删除").danger().clicked() {
                                                                                    self.pending_delete_external_skill = None;
                                                                                    delete_single = Some((
                                                                                        skill.name.clone(),
                                                                                        external_skill_delete_paths(skill),
                                                                                    ));
                                                                                }
                                                                            } else {
                                                                                let del_resp = ui
                                                                                    .button("删除")
                                                                                    .icon(IconName::Trash)
                                                                                    .ghost()
                                                                                    .icon_only()
                                                                                    .tooltip("删除无效目录")
                                                                                    .response();
                                                                                if del_resp.clicked() {
                                                                                    self.pending_delete_external_skill =
                                                                                        Some(key.clone());
                                                                                }
                                                                            }
                                                                        }
                                                                    });
                                                            });

                                                        ui.row()
                                                            .w_fill()
                                                            .flex_wrap()
                                                            .items_center()
                                                            .gap(5.0)
                                                            .children(|ui| {
                                                                match &skill.status {
                                                                    ExternalSkillStatus::Unmanaged => {
                                                                        status_pill(
                                                                            ui,
                                                                            &p,
                                                                            Status::Warn,
                                                                            "技能库已有同名",
                                                                        );
                                                                    }
                                                                    ExternalSkillStatus::BrokenLink { .. } => {
                                                                        status_pill(
                                                                            ui,
                                                                            &p,
                                                                            Status::Error,
                                                                            "失效软链",
                                                                        );
                                                                    }
                                                                    ExternalSkillStatus::InvalidSkill { .. } => {
                                                                        status_pill(
                                                                            ui,
                                                                            &p,
                                                                            Status::Warn,
                                                                            "无效技能",
                                                                        );
                                                                    }
                                                                }
                                                                render_origin_chips(ui, &p, skill);
                                                            });

                                                        match &skill.status {
                                                            ExternalSkillStatus::BrokenLink {
                                                                reason,
                                                            }
                                                            | ExternalSkillStatus::InvalidSkill {
                                                                reason,
                                                            } => {
                                                                if !reason.trim().is_empty() {
                                                                    label(
                                                                        ui,
                                                                        type_scale::CAPTION,
                                                                        p.text_secondary,
                                                                        reason.trim(),
                                                                    )
                                                                    .w_fill()
                                                                    .line_clamp(2);
                                                                }
                                                            }
                                                            ExternalSkillStatus::Unmanaged
                                                                if conflict_expanded =>
                                                            {
                                                                hairline_h(ui, &p);
                                                                ui.row()
                                                                    .w_fill()
                                                                    .flex_wrap()
                                                                    .items_center()
                                                                    .gap(6.0)
                                                                    .children(|ui| {
                                                                        if ui
                                                                            .button("改名挪入")
                                                                            .primary()
                                                                            .clicked()
                                                                        {
                                                                            self.expanded_conflict_skill = None;
                                                                            adopt_single = Some(
                                                                                build_adopt_request(
                                                                                    skill,
                                                                                    AdoptMode::MoveIntoManaged,
                                                                                    AdoptConflictPolicy::Rename,
                                                                                ),
                                                                            );
                                                                        }
                                                                        if ui
                                                                            .button("覆盖本地")
                                                                            .outline()
                                                                            .clicked()
                                                                        {
                                                                            self.expanded_conflict_skill = None;
                                                                            adopt_single = Some(
                                                                                build_adopt_request(
                                                                                    skill,
                                                                                    AdoptMode::MoveIntoManaged,
                                                                                    AdoptConflictPolicy::OverwriteLocal,
                                                                                ),
                                                                            );
                                                                        }
                                                                        if ui
                                                                            .button("改名复制")
                                                                            .ghost()
                                                                            .clicked()
                                                                        {
                                                                            self.expanded_conflict_skill = None;
                                                                            adopt_single = Some(
                                                                                build_adopt_request(
                                                                                    skill,
                                                                                    AdoptMode::CopyOnly,
                                                                                    AdoptConflictPolicy::Rename,
                                                                                ),
                                                                            );
                                                                        }
                                                                    });
                                                            }
                                                            ExternalSkillStatus::Unmanaged => {}
                                                        }
                                                    });
                                            });
                                    });
                                }
                            });
                        }
                    });

                if !adoptable.is_empty() {
                    hairline_h(ui, &p);
                    ui.row()
                        .w_fill()
                        .px(20.0)
                        .py(12.0)
                        .bg(c(p.surface_container_low))
                        .flex_wrap()
                        .items_center()
                        .justify_between()
                        .gap(10.0)
                        .children(|ui| {
                            ui.row()
                                .flex_wrap()
                                .items_center()
                                .gap(10.0)
                                .children(|ui| {
                                    label(
                                        ui,
                                        type_scale::SUB,
                                        p.text_secondary,
                                        format!("已选 {selected_count} 项"),
                                    )
                                    .font_weight(weight(500));
                                    ui.checkbox(
                                        &mut self.external_skills_copy_only,
                                        "仅复制（保留原目录）",
                                    );
                                });
                            let action_label = if self.external_skills_copy_only {
                                format!("仅复制 ({selected_count})")
                            } else {
                                format!("挪入共管 ({selected_count})")
                            };
                            if ui
                                .button(action_label)
                                .primary()
                                .disabled(selected_count == 0)
                                .clicked()
                            {
                                trigger_batch_adopt = true;
                            }
                        });
                }
            },
        );

        if toggle_select_all {
            if all_selected {
                for s in &adoptable {
                    self.deselected_external_skills
                        .insert(external_skill_key(s));
                }
            } else {
                self.deselected_external_skills.clear();
            }
        }

        if trigger_batch_adopt {
            let mode = if self.external_skills_copy_only {
                AdoptMode::CopyOnly
            } else {
                AdoptMode::MoveIntoManaged
            };
            for skill in &adoptable {
                let key = external_skill_key(skill);
                if !self.deselected_external_skills.contains(&key) {
                    let req = build_adopt_request(skill, mode, AdoptConflictPolicy::Reject);
                    let _ = props.tx.send(Command::AdoptExternalSkill(req));
                }
            }
        }
        if let Some(req) = adopt_single {
            let _ = props.tx.send(Command::AdoptExternalSkill(req));
        }
        if let Some((name, paths)) = delete_single {
            let _ = props.tx.send(Command::DeleteExternalSkill { name, paths });
        }
        if let Some(path) = remove_broken {
            let _ = props.tx.send(Command::RemoveBrokenExternalLink(path));
        }
        if let Some(path) = remove_invalid_local {
            let _ = props.tx.send(Command::RemoveInvalidLocalSkill(path));
        }

        if is_open && drawer.outside_clicked {
            close_requested = true;
        }
        if is_open
            && !props.key_sheet_open
            && self.paste_sheet.is_none()
            && !self.mcp_sources_open
            && self.skills_directory.modal.is_none()
            && ui.take_key(Key::Escape)
        {
            close_requested = true;
        }
        if close_requested {
            self.close_external_skills_drawer();
        }
    }
}
