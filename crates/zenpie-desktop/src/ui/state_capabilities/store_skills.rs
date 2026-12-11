//! 能力页 Skills 发现目录、GitHub 候选、本地 `SKILL.md` 审阅与确认安装的 `DesktopStore` 命令桥接。

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::Context;
use zenpie_agent::{
    AdoptExternalSkillRequest, AdoptMode, ExternalSkill, ExternalSkillOrigin, ExternalSkillStatus,
    skills_discovery,
};
use zenpie_decl::{LoadMode, Targets};

use super::intake_parse::synthesize_demo_skill_review;
use crate::demo::DemoMode;
use crate::hub;
use crate::matrix::Capability;
use crate::ui::components::StatusTone;
use crate::ui::state::{DesktopStore, IntakeDraftState, IntakeTab};

impl DesktopStore {
    /// 搜索 skills.sh 技能发现目录（`SkillsSearch`）。
    pub fn search_skills_hub(&mut self, query: &str, force: bool, cx: &mut Context<Self>) {
        let q = query.trim().to_string();
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::SkillHub;
            draft.query = q.clone();
            draft.skill_candidates = None;
            draft.skill_review = None;
            draft.error = None;
        }

        if is_demo {
            let needle = q.to_ascii_lowercase();
            let filtered: Vec<skills_discovery::SearchHit> = self
                .model
                .demo_skills_search
                .iter()
                .filter(|hit| {
                    needle.is_empty()
                        || hit.name.to_ascii_lowercase().contains(&needle)
                        || hit.repository.to_ascii_lowercase().contains(&needle)
                        || hit.skill_id.to_ascii_lowercase().contains(&needle)
                })
                .cloned()
                .collect();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.skill_search_results = filtered;
                d.loading = false;
            }
        } else {
            if q.chars().count() < 2 {
                if let Some(d) = self.model.intake_drawer.as_mut() {
                    d.error = Some("搜索关键词至少需要 2 个字符".into());
                    d.loading = false;
                }
                cx.notify();
                return;
            }
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.send_hub_request(
                "skill:search",
                hub::Request::SkillsSearch { query: q, force },
            );
        }
        cx.notify();
    }

    /// 从 GitHub 仓库发现技能候选或直达单个 `SKILL.md` 审阅（`SkillsDiscover`）。
    pub fn discover_github_skills(
        &mut self,
        repository: &str,
        skill: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let repo = repository.trim().to_string();
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::SkillHub;
            draft.query = repo.clone();
            draft.skill_candidates = None;
            draft.skill_review = None;
            draft.error = None;
        }

        if is_demo {
            let review = if skill.is_none()
                && repo.contains("zenpie-skills")
                && let Some(sample) = self.model.demo_sample_skill_review.clone()
            {
                Some(sample)
            } else {
                let target_name = skill
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .or_else(|| repo.trim_end_matches('/').rsplit('/').next())
                    .unwrap_or("custom-skill");
                let subpath = format!("skills/{target_name}");
                synthesize_demo_skill_review(&repo, &subpath, target_name)
                    .or_else(|| self.model.demo_sample_skill_review.clone())
            };
            let mut rev_name: Option<String> = None;
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = false;
                match review {
                    Some(rev) => {
                        rev_name = Some(rev.name().to_string());
                        d.skill_review = Some(rev);
                        d.status_message =
                            Some("已拉取 SKILL.md，请审阅全文并勾选目标 Agent".into());
                    }
                    None => {
                        d.error = Some("未能在演示数据中构造技能审阅内容".into());
                    }
                }
            }
            if let Some(rn) = rev_name {
                self.model
                    .apply_origin_agent_preselection(Capability::Skills, &rn);
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            let tool_hint = skill.as_deref().unwrap_or("skill");
            self.model
                .apply_origin_agent_preselection(Capability::Skills, tool_hint);
            self.send_hub_request(
                "skill:discover",
                hub::Request::SkillsDiscover {
                    repository: repo,
                    skill,
                },
            );
        }
        cx.notify();
    }

    /// 从已锁定提交的 GitHub 候选列表中选择子目录进入 `SKILL.md` 审阅（`SkillsReview`）。
    pub fn review_skill_candidate(
        &mut self,
        repository: Arc<skills_discovery::RepositorySkills>,
        path: String,
        cx: &mut Context<Self>,
    ) {
        if let Some(draft) = self.model.intake_drawer.as_mut() {
            draft.loading = true;
            draft.error = None;
        }
        if self.model.is_demo() {
            let name = path.rsplit('/').next().unwrap_or("custom-skill");
            let review = synthesize_demo_skill_review(&repository.repository(), &path, name)
                .or_else(|| self.model.demo_sample_skill_review.clone());
            let rev_name = review.as_ref().map(|r| r.name().to_string());
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = false;
                d.skill_review = review;
            }
            if let Some(rn) = rev_name {
                self.model
                    .apply_origin_agent_preselection(Capability::Skills, &rn);
            }
        } else {
            self.model
                .apply_origin_agent_preselection(Capability::Skills, &path);
            self.send_hub_request(
                "skill:review",
                hub::Request::SkillsReview { repository, path },
            );
        }
        cx.notify();
    }

    /// 审阅本地技能目录中的 `SKILL.md`（`SkillsInspectLocal`）。
    pub fn inspect_local_skill_path(
        &mut self,
        raw_path: &str,
        expanded_path: PathBuf,
        cx: &mut Context<Self>,
    ) {
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::LocalSkill;
            draft.query = raw_path.trim().to_string();
            draft.skill_candidates = None;
            draft.skill_review = None;
            draft.error = None;
        }

        if is_demo {
            let result = if expanded_path.is_dir() {
                skills_discovery::review_local_dir(&expanded_path)
                    .map(Arc::new)
                    .map_err(|e| e.to_string())
            } else {
                let dir_name = expanded_path
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("local-skill");
                synthesize_demo_skill_review(&format!("local:{}", raw_path.trim()), "", dir_name)
                    .ok_or_else(|| "无法解析本地技能目录".to_string())
            };
            let mut rev_name: Option<String> = None;
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = false;
                match result {
                    Ok(review) => {
                        rev_name = Some(review.name().to_string());
                        d.skill_review = Some(review);
                        d.status_message =
                            Some("已读取本地 SKILL.md，请审阅后选择目标 Agent".into());
                    }
                    Err(err) => {
                        d.error = Some(err);
                    }
                }
            }
            if let Some(rn) = rev_name {
                self.model
                    .apply_origin_agent_preselection(Capability::Skills, &rn);
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.model
                .apply_origin_agent_preselection(Capability::Skills, raw_path);
            self.send_hub_request(
                "skill:inspect_local",
                hub::Request::SkillsInspectLocal {
                    path: expanded_path,
                },
            );
        }
        cx.notify();
    }

    /// 确认导入已审阅的 `SKILL.md` 到本机技能库并分配至勾选的目标 Agent（`SkillsConfirm`）。
    pub fn confirm_skill_review(&mut self, cx: &mut Context<Self>) -> Result<String, String> {
        let Some(draft) = self.model.intake_drawer.as_ref() else {
            return Err("当前没有待确认的技能审阅".into());
        };
        let Some(review) = draft.skill_review.clone() else {
            return Err("请先审阅 SKILL.md 内容".into());
        };
        let agents: Vec<String> = draft
            .selected_agents
            .iter()
            .filter(|aid| {
                self.model
                    .eligibility()
                    .check(aid, Capability::Skills, review.name())
                    .is_eligible()
            })
            .cloned()
            .collect();
        if agents.is_empty() {
            let err = "请至少勾选一个支持 Skills 的目标 Agent".to_string();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.error = Some(err.clone());
            }
            cx.notify();
            return Err(err);
        }

        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }
        let name = review.name().to_string();
        if self.model.is_demo() {
            let installed_id = self.model.install_demo_skill(&review, agents);
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("{installed_id} 已加入本机技能库"),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
                d.error = None;
            }
            self.send_hub_request(
                "skill:confirm",
                hub::Request::SkillsConfirm {
                    plugin: "skills-hub".to_string(),
                    review,
                    agents,
                },
            );
        }
        cx.notify();
        Ok(name)
    }

    /// 打开本地技能与外部目录收编页签（仅展示透明说明与目录范围，绝不自动触发磁盘扫描）。
    pub fn open_external_skills_intake(&mut self, cx: &mut Context<Self>) {
        self.open_intake_drawer(IntakeTab::LocalSkill, cx);
        if let Some(d) = self.model.intake_drawer.as_mut() {
            d.skill_review = None;
            d.error = None;
        }
        cx.notify();
    }

    /// 用户显式点击「开始扫描本机外部技能」后才执行的只读外部技能探测。
    pub fn scan_external_skills_flow(&mut self, cx: &mut Context<Self>) {
        let demo_mode = self.model.mode.demo_mode();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::LocalSkill;
            draft.skill_review = None;
            draft.error = None;
            draft.status_message = None;
        }

        if let Some(mode) = demo_mode {
            let items = if matches!(mode, DemoMode::Empty) {
                Vec::new()
            } else {
                let mut rows = vec![
                    ExternalSkill {
                        id: "code-review-checklist".into(),
                        name: "代码审阅清单".into(),
                        description: "PR 合入前的架构、安全边界与测试覆盖自检规程".into(),
                        primary_path: PathBuf::from("~/.claude/skills/code-review-checklist"),
                        origins: vec![ExternalSkillOrigin {
                            source_label: "Claude Code".into(),
                            agent_id: Some("agent-claude".into()),
                            path: PathBuf::from("~/.claude/skills/code-review-checklist"),
                            is_symlink: false,
                            link_target: None,
                        }],
                        status: ExternalSkillStatus::Unmanaged,
                        file_count: 3,
                        total_bytes: 12_480,
                        already_in_library: false,
                        skill_md_preview: None,
                    },
                    ExternalSkill {
                        id: "rust-perf-triage".into(),
                        name: "Rust 性能诊断".into(),
                        description: "Flamegraph 采样与分配热点定位流程".into(),
                        primary_path: PathBuf::from("~/.codex/skills/rust-perf-triage"),
                        origins: vec![
                            ExternalSkillOrigin {
                                source_label: "Codex".into(),
                                agent_id: Some("agent-codex".into()),
                                path: PathBuf::from("~/.codex/skills/rust-perf-triage"),
                                is_symlink: false,
                                link_target: None,
                            },
                            ExternalSkillOrigin {
                                source_label: "OpenCode".into(),
                                agent_id: Some("agent-opencode".into()),
                                path: PathBuf::from("~/.config/opencode/skills/rust-perf-triage"),
                                is_symlink: true,
                                link_target: Some("~/.codex/skills/rust-perf-triage".into()),
                            },
                        ],
                        status: ExternalSkillStatus::Unmanaged,
                        file_count: 2,
                        total_bytes: 6_144,
                        already_in_library: false,
                        skill_md_preview: None,
                    },
                ];
                if matches!(mode, DemoMode::WorstCase) {
                    rows.push(ExternalSkill {
                        id: "legacy-broken-skill".into(),
                        name: "legacy-broken-skill".into(),
                        description: String::new(),
                        primary_path: PathBuf::from("~/.claude/skills/legacy-broken-skill"),
                        origins: vec![ExternalSkillOrigin {
                            source_label: "Claude Code".into(),
                            agent_id: Some("agent-claude".into()),
                            path: PathBuf::from("~/.claude/skills/legacy-broken-skill"),
                            is_symlink: true,
                            link_target: Some("/tmp/removed-repo/skills/legacy".into()),
                        }],
                        status: ExternalSkillStatus::BrokenLink {
                            reason: "符号链接指向的目标目录已不存在".into(),
                        },
                        file_count: 0,
                        total_bytes: 0,
                        already_in_library: false,
                        skill_md_preview: None,
                    });
                }
                rows
            };
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.selected_external_paths = items
                    .iter()
                    .filter(|item| matches!(item.status, ExternalSkillStatus::Unmanaged))
                    .map(|item| item.primary_path.clone())
                    .collect();
                d.external_skills = items;
                d.external_skills_scanned = true;
                d.loading = false;
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.send_hub_request("skill:external_scan", hub::Request::SkillsScanExternal);
        }
        cx.notify();
    }

    /// 切换单条已扫描外部技能的勾选状态。
    pub fn toggle_external_skill_path(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(d) = self.model.intake_drawer.as_mut()
            && !d.selected_external_paths.remove(&path)
        {
            d.selected_external_paths.insert(path);
        }
        cx.notify();
    }

    /// 全选或清空所有有效可收编的外部技能。
    pub fn select_all_valid_external_skills(&mut self, select_all: bool, cx: &mut Context<Self>) {
        if let Some(d) = self.model.intake_drawer.as_mut() {
            d.selected_external_paths.clear();
            if select_all {
                for item in &d.external_skills {
                    if matches!(item.status, ExternalSkillStatus::Unmanaged) {
                        d.selected_external_paths.insert(item.primary_path.clone());
                    }
                }
            }
        }
        cx.notify();
    }

    /// 切换外部技能收编模式（保留原文件复制 vs 迁入共管）。
    pub fn set_external_adopt_mode(&mut self, mode: AdoptMode, cx: &mut Context<Self>) {
        if let Some(d) = self.model.intake_drawer.as_mut() {
            d.external_adopt_mode = mode;
        }
        cx.notify();
    }

    /// 将用户显式勾选的有效外部技能一键收编进 ZenPie 受管技能库。
    pub fn adopt_selected_external_skills_flow(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Result<usize, String> {
        let Some(draft) = self.model.intake_drawer.as_ref() else {
            return Err("当前未打开外部技能收编面板".into());
        };
        let valid_selected: Vec<ExternalSkill> = draft
            .external_skills
            .iter()
            .filter(|item| {
                matches!(item.status, ExternalSkillStatus::Unmanaged)
                    && draft.selected_external_paths.contains(&item.primary_path)
            })
            .cloned()
            .collect();
        if valid_selected.is_empty() {
            let err = "请至少选择一项有效的未纳管外部技能".to_string();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.error = Some(err.clone());
            }
            cx.notify();
            return Err(err);
        }

        let agents: Vec<String> = draft
            .selected_agents
            .iter()
            .filter(|aid| {
                self.model
                    .eligibility()
                    .check(aid, Capability::Skills, "external-skill")
                    .is_eligible()
            })
            .cloned()
            .collect();
        let mode = draft.external_adopt_mode;
        let conflict_policy = draft.external_conflict_policy;
        let count = valid_selected.len();

        if self.model.is_demo() {
            for item in &valid_selected {
                self.model.install_demo_external_skill(
                    &item.id,
                    &item.name,
                    &item.description,
                    agents.clone(),
                );
            }
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("已收编 {count} 项本机技能至受管技能库"),
                StatusTone::Live,
                cx,
            );
        } else {
            let targets = if agents.is_empty() {
                Targets::Specific { agents: Vec::new() }
            } else {
                Targets::Specific { agents }
            };
            let requests = valid_selected
                .into_iter()
                .map(|item| AdoptExternalSkillRequest {
                    source_path: item.primary_path,
                    skill_id: Some(item.id),
                    desired_id: None,
                    origins_to_migrate: item.origins.into_iter().map(|o| o.path).collect(),
                    mode,
                    conflict_policy,
                    targets: targets.clone(),
                    load_mode: LoadMode::Dynamic,
                })
                .collect();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
                d.error = None;
            }
            self.send_hub_request(
                "skill:external_adopt",
                hub::Request::SkillsAdoptExternal { requests },
            );
        }
        cx.notify();
        Ok(count)
    }
}
