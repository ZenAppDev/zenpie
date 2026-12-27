use super::{MatrixWorkbenchState, WorkbenchProps};
use crate::ui::agents::model_list::render_checkbox;
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{
    c, dot, hairline_h, label, modal_window_sized, pointer_on_hover, scroll_column,
    state_layer_hover, status_color, status_pill, weight,
};
use crate::ui::motion::modal_progress;
use cpui::{Align, Container, Ui};
use cpui_icons::IconName;
use desktop_model::matrix::Capability;
use desktop_model::pages::Status;
use desktop_model::session::Command;
use desktop_model::tokens::{Palette, size, type_scale};
use std::collections::BTreeSet;
use std::path::PathBuf;
use zenpie_api::{
    AdoptConflictPolicy, AdoptExternalSkillRequest, AdoptMode, ExternalSkill, ExternalSkillStatus,
};
use zenpie_decl::{LoadMode, Targets};

pub const EXTERNAL_SKILLS_DRAWER_W: f32 = 620.0;

const CONFLICT_ACTIONS: [(&str, AdoptMode, AdoptConflictPolicy); 3] = [
    (
        "改名挪入",
        AdoptMode::MoveIntoManaged,
        AdoptConflictPolicy::Rename,
    ),
    (
        "覆盖本地",
        AdoptMode::MoveIntoManaged,
        AdoptConflictPolicy::OverwriteLocal,
    ),
    ("改名复制", AdoptMode::CopyOnly, AdoptConflictPolicy::Rename),
];

fn row_b<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().items_center().justify_between().gap(gap)
}

fn row_m<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().items_center().gap(gap)
}

fn wrap_r<'u, 'a>(ui: &'u mut Ui<'a>, gap: f32) -> Container<'u, 'a> {
    ui.row().w_fill().flex_wrap().items_center().gap(gap)
}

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
        let msg = if loading {
            "正在扫描本机 AI 工具全局技能目录…"
        } else {
            "未发现未纳入 ZenPie 的本机技能"
        };
        return (Status::Idle, msg.into());
    }
    let (mut conflicts, mut broken, mut invalid) = (0usize, 0usize, 0usize);
    for s in skills {
        match &s.status {
            ExternalSkillStatus::Unmanaged if s.already_in_library => conflicts += 1,
            ExternalSkillStatus::Unmanaged => {}
            ExternalSkillStatus::BrokenLink { .. } => broken += 1,
            ExternalSkillStatus::InvalidSkill { .. } => invalid += 1,
        }
    }
    let details: Vec<String> = [
        (conflicts, "个同名冲突"),
        (broken, "个失效链接"),
        (invalid, "个无效目录"),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(n, unit)| format!("{n} {unit}"))
    .collect();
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

fn status_meta(status: &ExternalSkillStatus) -> (Status, &'static str) {
    match status {
        ExternalSkillStatus::Unmanaged => (Status::Warn, "技能库已有同名"),
        ExternalSkillStatus::BrokenLink { .. } => (Status::Error, "失效软链"),
        ExternalSkillStatus::InvalidSkill { .. } => (Status::Warn, "无效技能"),
    }
}

fn render_origin_chips(ui: &mut Ui<'_>, p: &Palette, skill: &ExternalSkill) {
    for origin in &skill.origins {
        let chip = if origin.is_symlink {
            format!("{} · 软链", origin.source_label)
        } else {
            origin.source_label.clone()
        };
        ui.row()
            .px(6.0)
            .py(1.0)
            .rounded(4.0)
            .bg(c(p.surface_container))
            .show(|ui| {
                label(ui, type_scale::CAPTION, p.text_secondary, &chip);
            });
    }
}

#[inline(never)]
fn render_selection_checkbox(ui: &mut Ui<'_>, p: &Palette, checked: bool) -> bool {
    let hover_bg = state_layer_hover(p, false);
    let (_, resp) = ui
        .row()
        .size(24.0, 24.0)
        .rounded(6.0)
        .hover(|s| s.bg(hover_bg))
        .center()
        .show_with_response(|ui| render_checkbox(ui, p, checked));
    pointer_on_hover(ui, &resp);
    resp.clicked()
}

#[inline(never)]
fn render_delete_controls(
    ui: &mut Ui<'_>,
    (confirming, key, trash_tip): (bool, &str, &str),
    pending: &mut Option<String>,
    skill: &ExternalSkill,
    delete_single: &mut Option<(String, Vec<PathBuf>)>,
    extra: &mut dyn FnMut(&mut Ui<'_>),
) {
    if confirming {
        if ui.button("取消").ghost().clicked() {
            *pending = None;
        }
        if ui.button("确认删除").danger().clicked() {
            *pending = None;
            *delete_single = Some((skill.name.clone(), external_skill_delete_paths(skill)));
        }
        return;
    }
    extra(ui);
    let del = ui.button("删除").icon(IconName::Trash).ghost().icon_only();
    if del.tooltip(trash_tip).response().clicked() {
        *pending = Some(key.to_string());
    }
}

#[inline(never)]
fn render_skill_card(
    ui: &mut Ui<'_>,
    p: &Palette,
    accent: Option<u32>,
    body: &mut dyn FnMut(&mut Ui<'_>),
) {
    let base = ui
        .row()
        .w_fill()
        .rounded(10.0)
        .bg(c(p.canvas))
        .border(1.0, c(p.hairline));
    if let Some(bar_col) = accent {
        base.overflow_hidden().show(|ui| {
            ui.column().w(3.0).h_fill().bg(c(bar_col));
            ui.column()
                .w_fill()
                .min_w(0.0)
                .px(12.0)
                .py(10.0)
                .gap(6.0)
                .show(|ui| body(ui));
        });
    } else {
        base.px(12.0)
            .py(10.0)
            .items_center()
            .justify_between()
            .gap(10.0)
            .show(|ui| body(ui));
    }
}

impl MatrixWorkbenchState {
    pub fn render_external_skills_banner(
        &mut self,
        ui: &mut Ui<'_>,
        p: &Palette,
        props: &WorkbenchProps,
    ) {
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
            .items_center()
            .justify_between()
            .gap(12.0)
            .show_with_response(|ui| {
                row_m(ui, 8.0).w_fill().min_w(0.0).show(|ui| {
                    dot(ui, p, dot_status);
                    label(ui, type_scale::SUB, p.text_primary, &summary)
                        .font_weight(weight(500))
                        .w_fill();
                });
                row_m(ui, 4.0).show(|ui| {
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
        let progress = modal_progress(
            ui,
            "external-skills-slide-over",
            is_open,
            props.reduce_motion,
        );
        if progress <= 0.0 {
            return;
        }

        let p = props.palette;
        let loading = props.external_skills_loading;
        let total_count = props.external_skills.len();
        let (adoptable, attention): (Vec<_>, Vec<_>) = props
            .external_skills
            .iter()
            .partition(|s| is_adoptable_external_skill(s));
        let keys: BTreeSet<String> = adoptable.iter().map(|s| external_skill_key(s)).collect();
        self.deselected_external_skills.retain(|k| keys.contains(k));
        let selected_count = keys.difference(&self.deselected_external_skills).count();
        let all_selected = !adoptable.is_empty() && selected_count == adoptable.len();

        let (mut close_req, mut batch_adopt, mut toggle_all) = (false, false, false);
        let mut adopt_single: Option<AdoptExternalSkillRequest> = None;
        let mut delete_single: Option<(String, Vec<PathBuf>)> = None;
        let (mut remove_broken, mut remove_invalid_local) = (None, None);
        let allow_escape = is_open
            && !props.key_sheet_open
            && self.paste_sheet.is_none()
            && !self.mcp_sources_open
            && self.skills_directory.modal.is_none();

        let w = EXTERNAL_SKILLS_DRAWER_W;
        let modal = modal_window_sized(ui, &p, w, 660.0, progress, allow_escape, |ui| {
            row_b(ui, 12.0).px(20.0).py(15.0).show(|ui| {
                ui.column().w_fill().min_w(0.0).gap(3.0).show(|ui| {
                    row_m(ui, 8.0).show(|ui| {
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
                            .show(|ui| {
                                label(ui, type_scale::CAPTION, p.text_secondary, total_count)
                                    .font_weight(weight(600));
                            });
                    });
                    let sub = "已自动扫描本机 AI 工具目录，勾选即可统一纳管";
                    label(ui, type_scale::CAPTION, p.text_secondary, sub);
                });
                row_m(ui, 4.0).show(|ui| {
                    let (r_lbl, r_tip) = if loading {
                        ("扫描中…", "正在扫描本机技能目录…")
                    } else {
                        ("重新扫描", "重新扫描")
                    };
                    let refresh = ui.button(r_lbl).icon(IconName::Refresh).ghost().icon_only();
                    if refresh
                        .tooltip(r_tip)
                        .disabled(loading)
                        .response()
                        .clicked()
                    {
                        let _ = props.tx.send(Command::ScanExternalSkills);
                    }
                    let close = ui.button("关闭").icon(IconName::Close).ghost().icon_only();
                    if close.tooltip("关闭").response().clicked() {
                        close_req = true;
                    }
                });
            });
            hairline_h(ui, &p);

            scroll_column(ui).px(20.0).py(16.0).gap(18.0).show(|ui| {
                if props.external_skills.is_empty() {
                    let msg = if loading {
                        "正在扫描本机 AI 工具全局技能目录…"
                    } else {
                        "本机外部目录中的技能已全部处理完毕"
                    };
                    ui.column()
                        .w_fill()
                        .py(32.0)
                        .items_center()
                        .gap(10.0)
                        .show(|ui| {
                            label(ui, type_scale::SUB, p.text_secondary, msg)
                                .w_fill()
                                .text_align(Align::Center);
                            if !loading && ui.button("重新扫描").outline().clicked() {
                                let _ = props.tx.send(Command::ScanExternalSkills);
                            }
                        });
                    return;
                }

                if !adoptable.is_empty() {
                    ui.column().w_fill().gap(8.0).show(|ui| {
                        row_b(ui, 8.0).show(|ui| {
                            let hdr = format!("可一键纳管 ({})", adoptable.len());
                            label(ui, type_scale::SUB, p.text_primary, hdr)
                                .font_weight(weight(600));
                            let hover_bg = state_layer_hover(&p, false);
                            let sel_lbl = if all_selected {
                                "取消全选"
                            } else {
                                "全选"
                            };
                            let (_, sel_resp) = ui
                                .row()
                                .px(6.0)
                                .py(2.0)
                                .rounded(size::COMPACT_CONTROL_RADIUS)
                                .hover(|s| s.bg(hover_bg))
                                .show_with_response(|ui| {
                                    label(ui, type_scale::CAPTION, p.text_secondary, sel_lbl)
                                        .font_weight(weight(500));
                                });
                            pointer_on_hover(ui, &sel_resp);
                            if sel_resp.clicked() {
                                toggle_all = true;
                            }
                        });
                        for (idx, skill) in adoptable.iter().enumerate() {
                            let key = external_skill_key(skill);
                            let selected = !self.deselected_external_skills.contains(&key);
                            let confirming =
                                self.pending_delete_external_skill.as_deref() == Some(key.as_str());
                            ui.key(("ext-adoptable", (idx, skill.id.as_str())), |ui| {
                                render_skill_card(ui, &p, None, &mut |ui| {
                                    if render_selection_checkbox(ui, &p, selected) {
                                        if selected {
                                            self.deselected_external_skills.insert(key.clone());
                                        } else {
                                            self.deselected_external_skills.remove(&key);
                                        }
                                    }
                                    ui.column().w_fill().min_w(0.0).gap(4.0).show(|ui| {
                                        label(ui, type_scale::BODY, p.text_primary, &skill.name)
                                            .font_weight(weight(600))
                                            .truncate();
                                        let desc = skill.description.trim();
                                        if !desc.is_empty() {
                                            label(ui, type_scale::CAPTION, p.text_secondary, desc)
                                                .w_fill()
                                                .line_clamp(1);
                                        }
                                        wrap_r(ui, 5.0)
                                            .show(|ui| render_origin_chips(ui, &p, skill));
                                    });
                                    row_m(ui, 4.0).show(|ui| {
                                        render_delete_controls(
                                            ui,
                                            (confirming, &key, "删除未纳管目录"),
                                            &mut self.pending_delete_external_skill,
                                            skill,
                                            &mut delete_single,
                                            &mut |ui| {
                                                if ui.button("挪入").ghost().clicked() {
                                                    adopt_single = Some(build_adopt_request(
                                                        skill,
                                                        AdoptMode::MoveIntoManaged,
                                                        AdoptConflictPolicy::Reject,
                                                    ));
                                                }
                                            },
                                        );
                                    });
                                });
                            });
                        }
                    });
                }

                if !attention.is_empty() {
                    ui.column().w_fill().gap(8.0).show(|ui| {
                        let hdr = format!("需单独处理 ({})", attention.len());
                        label(ui, type_scale::SUB, p.text_primary, hdr).font_weight(weight(600));
                        for (idx, skill) in attention.iter().enumerate() {
                            let key = external_skill_key(skill);
                            let confirming =
                                self.pending_delete_external_skill.as_deref() == Some(key.as_str());
                            let expanded =
                                self.expanded_conflict_skill.as_deref() == Some(key.as_str());
                            let (st, pill_lbl) = status_meta(&skill.status);
                            ui.key(("ext-attention", (idx, skill.id.as_str())), |ui| {
                                render_skill_card(ui, &p, Some(status_color(&p, st)), &mut |ui| {
                                    row_b(ui, 8.0).show(|ui| {
                                        row_m(ui, 6.0).w_fill().min_w(0.0).show(|ui| {
                                            dot(ui, &p, st);
                                            label(
                                                ui,
                                                type_scale::BODY,
                                                p.text_primary,
                                                &skill.name,
                                            )
                                            .font_weight(weight(600))
                                            .truncate();
                                        });
                                        row_m(ui, 4.0).show(|ui| match &skill.status {
                                            ExternalSkillStatus::Unmanaged => {
                                                render_delete_controls(
                                                    ui,
                                                    (confirming, &key, "删除未纳管目录"),
                                                    &mut self.pending_delete_external_skill,
                                                    skill,
                                                    &mut delete_single,
                                                    &mut |ui| {
                                                        let icon = if expanded {
                                                            IconName::ChevronUp
                                                        } else {
                                                            IconName::ChevronDown
                                                        };
                                                        let b = ui.button("处理冲突").icon(icon);
                                                        if b.outline().clicked() {
                                                            self.expanded_conflict_skill =
                                                                (!expanded).then(|| key.clone());
                                                        }
                                                    },
                                                );
                                            }
                                            ExternalSkillStatus::BrokenLink { .. } => {
                                                if ui.button("清理").outline().clicked() {
                                                    let path = skill
                                                        .origins
                                                        .first()
                                                        .map_or(&skill.primary_path, |o| &o.path)
                                                        .clone();
                                                    remove_broken = Some(path);
                                                }
                                            }
                                            ExternalSkillStatus::InvalidSkill { .. } => {
                                                let local = skill.origins.iter().find(|o| {
                                                    o.agent_id.is_none()
                                                        && o.source_label == "本机目录"
                                                });
                                                if let Some(origin) = local {
                                                    if ui.button("清理").outline().clicked() {
                                                        remove_invalid_local =
                                                            Some(origin.path.clone());
                                                    }
                                                } else {
                                                    render_delete_controls(
                                                        ui,
                                                        (confirming, &key, "删除无效目录"),
                                                        &mut self.pending_delete_external_skill,
                                                        skill,
                                                        &mut delete_single,
                                                        &mut |_| {},
                                                    );
                                                }
                                            }
                                        });
                                    });
                                    wrap_r(ui, 5.0).show(|ui| {
                                        status_pill(ui, &p, st, pill_lbl);
                                        render_origin_chips(ui, &p, skill);
                                    });
                                    match &skill.status {
                                        ExternalSkillStatus::BrokenLink { reason }
                                        | ExternalSkillStatus::InvalidSkill { reason } => {
                                            let r = reason.trim();
                                            if !r.is_empty() {
                                                label(ui, type_scale::CAPTION, p.text_secondary, r)
                                                    .w_fill()
                                                    .line_clamp(2);
                                            }
                                        }
                                        ExternalSkillStatus::Unmanaged if expanded => {
                                            hairline_h(ui, &p);
                                            wrap_r(ui, 6.0).show(|ui| {
                                                for (i, &(lbl, mode, pol)) in
                                                    CONFLICT_ACTIONS.iter().enumerate()
                                                {
                                                    let btn = ui.button(lbl);
                                                    let hit = match i {
                                                        0 => btn.primary().clicked(),
                                                        1 => btn.outline().clicked(),
                                                        _ => btn.ghost().clicked(),
                                                    };
                                                    if hit {
                                                        self.expanded_conflict_skill = None;
                                                        let r =
                                                            build_adopt_request(skill, mode, pol);
                                                        adopt_single = Some(r);
                                                    }
                                                }
                                            });
                                        }
                                        ExternalSkillStatus::Unmanaged => {}
                                    }
                                });
                            });
                        }
                    });
                }
            });

            if !adoptable.is_empty() {
                hairline_h(ui, &p);
                row_b(ui, 10.0)
                    .px(20.0)
                    .py(12.0)
                    .bg(c(p.surface_container_low))
                    .flex_wrap()
                    .show(|ui| {
                        row_m(ui, 10.0).flex_wrap().show(|ui| {
                            let txt = format!("已选 {selected_count} 项");
                            label(ui, type_scale::SUB, p.text_secondary, txt)
                                .font_weight(weight(500));
                            ui.checkbox(
                                &mut self.external_skills_copy_only,
                                "仅复制（保留原目录）",
                            );
                        });
                        let act_lbl = if self.external_skills_copy_only {
                            format!("仅复制 ({selected_count})")
                        } else {
                            format!("挪入共管 ({selected_count})")
                        };
                        if ui
                            .button(act_lbl)
                            .primary()
                            .disabled(selected_count == 0)
                            .clicked()
                        {
                            batch_adopt = true;
                        }
                    });
            }
        });

        if toggle_all {
            if all_selected {
                self.deselected_external_skills.extend(keys);
            } else {
                self.deselected_external_skills.clear();
            }
        }
        if batch_adopt {
            let mode = if self.external_skills_copy_only {
                AdoptMode::CopyOnly
            } else {
                AdoptMode::MoveIntoManaged
            };
            for skill in adoptable {
                if !self
                    .deselected_external_skills
                    .contains(&external_skill_key(skill))
                {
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
        if close_req || (is_open && modal.should_close()) {
            self.close_external_skills_drawer();
        }
    }
}
