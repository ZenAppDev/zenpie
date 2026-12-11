//! 能力页 Skills 发现目录、GitHub 候选、本地 `SKILL.md` 审阅与确认安装的 `DesktopStore` 命令桥接。

use std::path::PathBuf;
use std::sync::Arc;

use gpui_kit::Context;
use zenpie_agent::skills_discovery;

use super::intake_parse::synthesize_demo_skill_review;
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
}
