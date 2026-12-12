//! 能力页纯 `DesktopModel` 状态转换与本地演示写入操作。

use zenpie_agent::skills_discovery;
use zenpie_api::{
    AddMcpServerRequest, McpServerAuthHeaderInfo, McpServerInfo, PoolKeyStatus, PoolStatus,
    UpdateMcpServerRequest,
};
use zenpie_decl::{Assignment, LoadMode, Targets};

use super::intake_parse::mask_secret_preview;
use crate::demo::DemoSkillMeta;
use crate::hub::canonical_mcp_slug;
use crate::matrix::{Capability, MatrixRow};
use crate::ui::components::StatusTone;
use crate::ui::state::{DesktopModel, IntakeDraftState, IntakeTab};

impl DesktopModel {
    /// 查询联网搜索插件某个搜索引擎 KeyPool 当前已配置的密钥数量。
    pub fn search_pool_key_count(&self, pool: &str) -> usize {
        self.keypools
            .iter()
            .find(|kp| {
                kp.plugin == crate::matrix::WEB_SEARCH_PLUGIN_ID
                    && kp.pool.eq_ignore_ascii_case(pool)
            })
            .map_or(0, |kp| kp.keys.len())
    }

    /// 打开 468px 联网搜索引擎配置抽屉（经全局单抽屉互斥底座自动关闭其他右侧抽屉）。
    pub fn open_search_drawer(&mut self) {
        self.close_all_right_drawers();
        self.search_drawer_open = true;
    }

    /// 关闭联网搜索引擎配置抽屉。
    pub fn close_search_drawer(&mut self) {
        self.search_drawer_open = false;
    }

    /// 打开 468px 智能入库 / 官方目录抽屉（经全局单抽屉互斥底座自动关闭其他右侧抽屉）。
    pub fn open_intake_drawer(&mut self, tab: IntakeTab) {
        let mut draft = self.intake_drawer.take().unwrap_or_default();
        self.close_all_right_drawers();
        draft.tab = tab;
        draft.error = None;
        if self.is_demo() {
            if draft.mcp_search_results.is_empty() {
                draft.mcp_search_results = self.demo_mcp_registry.clone();
            }
            if draft.skill_search_results.is_empty() {
                draft.skill_search_results = self.demo_skills_search.clone();
            }
        }
        self.intake_drawer = Some(draft);
    }

    /// 按双入口上下文总线边界应用目标 Agent 预选：
    /// - 若来自工作台指定 Agent 的「+ 添加能力」（`intake_origin_agent = Some(origin)`），仅预选该 Agent（需已接管且支持该能力）；
    /// - 否则（直接从能力页或 `⌘K` 进货）严格保持 0 预选。
    pub(crate) fn apply_origin_agent_preselection(
        &mut self,
        capability: Capability,
        tool_id: &str,
    ) {
        let eligible_origin = self.intake_origin_agent.clone().and_then(|aid| {
            self.find_agent(&aid).and_then(|agent| {
                (agent.is_managed()
                    && self
                        .eligibility
                        .check(&agent.agent_id, capability, tool_id)
                        .is_eligible())
                .then(|| agent.agent_id.clone())
            })
        });
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.selected_agents.clear();
            if let Some(agent_id) = eligible_origin {
                draft.selected_agents.insert(agent_id);
            }
        }
    }

    /// 清除智能导入解析出的 MCP 批次，返回抽屉内粘贴输入态。
    pub fn clear_intake_parsed_batch(&mut self) {
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.parsed_mcp_batch.clear();
            draft.status_message = None;
            draft.error = None;
        }
    }

    /// 切换智能入库抽屉分页。
    pub fn set_intake_tab(&mut self, tab: IntakeTab) {
        let is_demo = self.is_demo();
        let draft = self
            .intake_drawer
            .get_or_insert_with(IntakeDraftState::default);
        draft.tab = tab;
        draft.error = None;
        if is_demo {
            if tab == IntakeTab::McpRegistry && draft.mcp_search_results.is_empty() {
                draft.mcp_search_results = self.demo_mcp_registry.clone();
            }
            if tab == IntakeTab::SkillHub && draft.skill_search_results.is_empty() {
                draft.skill_search_results = self.demo_skills_search.clone();
            }
        }
    }

    /// 关闭智能入库 / 官方目录抽屉。
    pub fn close_intake_drawer(&mut self) {
        self.intake_drawer = None;
    }

    /// 切换导入审阅抽屉中的目标 Agent 勾选状态。
    pub fn toggle_intake_agent(&mut self, agent_id: &str) {
        let draft = self
            .intake_drawer
            .get_or_insert_with(IntakeDraftState::default);
        if !draft.selected_agents.remove(agent_id) {
            draft.selected_agents.insert(agent_id.to_string());
        }
    }

    /// 清除当前审阅中的 MCP 预览，返回官方目录列表。
    pub fn clear_intake_mcp_preview(&mut self) {
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.mcp_preview = None;
            draft.error = None;
        }
    }

    /// 清除当前审阅中的 `SKILL.md` 审阅详情，返回候选列表或搜索结果。
    pub fn clear_intake_skill_review(&mut self) {
        if let Some(draft) = self.intake_drawer.as_mut() {
            draft.skill_review = None;
            draft.error = None;
        }
    }

    /// 持久化修改单条能力的加载方式（`LoadMode::Static` 常驻 / `LoadMode::Dynamic` 按需）。
    pub fn set_capability_load_mode(
        &mut self,
        capability: Capability,
        tool_id: &str,
        mode: LoadMode,
    ) -> Option<MatrixRow> {
        let row = self
            .matrix_rows
            .iter_mut()
            .find(|r| r.capability == capability && r.assignment.id == tool_id)?;
        if row.assignment.load_mode == mode {
            return None;
        }
        row.assignment.load_mode = mode;
        let updated = row.clone();
        if capability == Capability::Mcp {
            if let Some(existing) = self
                .mcp_config
                .assignments
                .iter_mut()
                .find(|a| a.id == tool_id)
            {
                existing.load_mode = mode;
            } else {
                self.mcp_config.assignments.push(updated.assignment.clone());
            }
        }
        let label = if updated.assignment.label.trim().is_empty() {
            updated.assignment.id.clone()
        } else {
            updated.assignment.label.clone()
        };
        let mode_text = if mode == LoadMode::Dynamic {
            "按需加载"
        } else {
            "常驻加载"
        };
        self.mark_event_lit(format!("load_mode:{tool_id}"));
        self.show_toast(
            format!("已将 {label} 切换为{mode_text}"),
            StatusTone::Neutral,
        );
        Some(updated)
    }

    /// 本地更新远程 MCP 服务配置（展示名、端点 URL 与鉴权头掩码预览）。
    pub fn update_mcp_server_local(
        &mut self,
        server_id: &str,
        req: &UpdateMcpServerRequest,
    ) -> Option<McpServerInfo> {
        let idx = self.mcp_servers.iter().position(|s| s.id == server_id)?;
        if let Some(ref label) = req.label
            && !label.trim().is_empty()
        {
            self.mcp_servers[idx].label = label.trim().to_string();
        }
        if let Some(ref url) = req.url
            && !url.trim().is_empty()
        {
            self.mcp_servers[idx].url = url.trim().to_string();
        }
        if let Some(ref headers) = req.auth_headers {
            let next_headers: Vec<McpServerAuthHeaderInfo> = headers
                .iter()
                .map(|h| {
                    let pool = h
                        .pool
                        .clone()
                        .unwrap_or_else(|| format!("{server_id}-{}", h.name.to_ascii_lowercase()));
                    let existing_keys = self.mcp_servers[idx]
                        .auth_headers
                        .iter()
                        .find(|old| old.name.eq_ignore_ascii_case(&h.name))
                        .map(|old| old.keys.clone())
                        .unwrap_or_default();
                    let keys = if let Some(ref secret) = h.secret {
                        vec![PoolKeyStatus {
                            id: 1,
                            label: h.label.clone().unwrap_or_else(|| h.name.clone()),
                            masked: mask_secret_preview(secret),
                            health: "healthy".into(),
                            cooldown_secs: None,
                            weight: 1,
                            priority: 0,
                        }]
                    } else {
                        existing_keys
                    };
                    McpServerAuthHeaderInfo {
                        name: h.name.to_ascii_lowercase(),
                        pool,
                        bearer: h.bearer,
                        keys,
                    }
                })
                .collect();
            self.mcp_servers[idx].auth_headers = next_headers;
        }
        let updated = self.mcp_servers[idx].clone();

        if let Some(cfg_srv) = self
            .mcp_config
            .servers
            .iter_mut()
            .find(|s| s.id == server_id)
        {
            *cfg_srv = updated.clone();
        }
        if let Some(row) = self
            .matrix_rows
            .iter_mut()
            .find(|r| r.capability == Capability::Mcp && r.assignment.id == server_id)
        {
            row.assignment.label = updated.label.clone();
        }
        if let Some(a) = self
            .mcp_config
            .assignments
            .iter_mut()
            .find(|a| a.id == server_id)
        {
            a.label = updated.label.clone();
        }

        self.mark_event_lit(format!("mcp:{server_id}"));
        self.show_toast(
            format!("已保存 MCP 服务「{}」配置", updated.label),
            StatusTone::Live,
        );
        Some(updated)
    }

    /// 本地（演示模式）将一条新增 MCP 服务写入 `mcp_servers` 与 `matrix_rows`。
    pub(in crate::ui) fn upsert_demo_mcp_server(
        &mut self,
        req: &AddMcpServerRequest,
    ) -> McpServerInfo {
        let id = req
            .id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| {
                let slug = canonical_mcp_slug(&req.label);
                if slug.is_empty() {
                    "custom-mcp".to_string()
                } else {
                    slug
                }
            });
        let label = if req.label.trim().is_empty() {
            id.clone()
        } else {
            req.label.trim().to_string()
        };
        let auth_headers: Vec<McpServerAuthHeaderInfo> = req
            .auth_headers
            .iter()
            .map(|h| McpServerAuthHeaderInfo {
                name: h.name.to_ascii_lowercase(),
                pool: h.pool.clone().unwrap_or_else(|| id.clone()),
                bearer: h.bearer,
                keys: h
                    .secret
                    .as_deref()
                    .map(|sec| {
                        vec![PoolKeyStatus {
                            id: 1,
                            label: h.label.clone().unwrap_or_else(|| h.name.clone()),
                            masked: mask_secret_preview(sec),
                            health: "healthy".into(),
                            cooldown_secs: None,
                            weight: 1,
                            priority: 0,
                        }]
                    })
                    .unwrap_or_default(),
            })
            .collect();
        let info = McpServerInfo {
            plugin_id: req
                .plugin_id
                .clone()
                .unwrap_or_else(|| "mcp-hub".to_string()),
            id: id.clone(),
            label: label.clone(),
            url: req.url.trim().to_string(),
            auth_pool: (!auth_headers.is_empty()).then(|| id.clone()),
            auth_headers,
            source: Some(serde_json::json!({"kind": "manual"})),
        };

        if let Some(existing) = self.mcp_servers.iter_mut().find(|s| s.id == id) {
            *existing = info.clone();
        } else {
            self.mcp_servers.push(info.clone());
        }
        if let Some(existing) = self.mcp_config.servers.iter_mut().find(|s| s.id == id) {
            *existing = info.clone();
        } else {
            self.mcp_config.servers.push(info.clone());
        }

        // 新增能力遵循 PRODUCT.md：若未显式勾选目标 Agent，默认不自动放宽已有白名单
        let assignment = Assignment {
            id: id.clone(),
            label,
            enabled: !req.agents.is_empty(),
            targets: Targets::Specific {
                agents: req.agents.clone(),
            },
            load_mode: LoadMode::Static,
        };
        let row = MatrixRow {
            capability: Capability::Mcp,
            plugin_id: info.plugin_id.clone(),
            assignment: assignment.clone(),
        };
        self.upsert_matrix_row(row);
        if let Some(existing) = self.mcp_config.assignments.iter_mut().find(|a| a.id == id) {
            *existing = assignment;
        } else {
            self.mcp_config.assignments.push(assignment);
        }
        // 新增 MCP 尚未落盘至任何 Agent 原生配置：为所有受管 Agent 写入 false 基线，确保分配即进入待写入
        let managed_ids: Vec<String> = self
            .managed_agents()
            .into_iter()
            .map(|a| a.agent_id.clone())
            .collect();
        for agent_id in managed_ids {
            self.synced_assignments
                .entry((agent_id, Capability::Mcp, id.clone()))
                .or_insert(false);
        }
        self.recompute_pending_assignments();
        self.newly_added_highlight_id = Some(id.clone());
        self.mark_event_lit(format!("mcp:{id}"));
        info
    }

    /// 本地（演示模式）安装审阅通过的 Skill，写入 `skills` 与 `matrix_rows`。
    pub(in crate::ui) fn install_demo_skill(
        &mut self,
        review: &skills_discovery::Review,
        agents: Vec<String>,
    ) -> String {
        let id = review.name().to_string();
        let summary = review
            .file("SKILL.md")
            .and_then(|body| {
                body.lines()
                    .find_map(|line| line.trim().strip_prefix("description:"))
                    .map(|s| s.trim().to_string())
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("来自 {} 的技能", review.repository()));

        let meta = DemoSkillMeta {
            id: id.clone(),
            name: id.clone(),
            summary,
            source_path: format!("~/.zenpie/data/skills/{id}/SKILL.md"),
        };
        if let Some(existing) = self.skills.iter_mut().find(|s| s.id == id) {
            *existing = meta;
        } else {
            self.skills.push(meta);
        }

        let row = MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".to_string(),
            assignment: Assignment {
                id: id.clone(),
                label: id.clone(),
                enabled: !agents.is_empty(),
                targets: Targets::Specific { agents },
                load_mode: LoadMode::Static,
            },
        };
        self.upsert_matrix_row(row);
        // 新增 Skill 尚未落盘至任何 Agent 原生配置：为所有受管 Agent 写入 false 基线，确保分配即进入待写入
        let managed_ids: Vec<String> = self
            .managed_agents()
            .into_iter()
            .map(|a| a.agent_id.clone())
            .collect();
        for agent_id in managed_ids {
            self.synced_assignments
                .entry((agent_id, Capability::Skills, id.clone()))
                .or_insert(false);
        }
        self.recompute_pending_assignments();
        self.newly_added_highlight_id = Some(id.clone());
        self.mark_event_lit(format!("skill:{id}"));
        id
    }

    /// 本地（演示模式）收编外部全局技能写入 `skills` 与 `matrix_rows`。
    pub(in crate::ui) fn install_demo_external_skill(
        &mut self,
        id: &str,
        name: &str,
        description: &str,
        agents: Vec<String>,
    ) -> String {
        let id = id.to_string();
        let meta = DemoSkillMeta {
            id: id.clone(),
            name: if name.trim().is_empty() {
                id.clone()
            } else {
                name.to_string()
            },
            summary: if description.trim().is_empty() {
                "从本机外部目录收编".to_string()
            } else {
                description.to_string()
            },
            source_path: format!("~/.zenpie/data/skills/local/{id}/SKILL.md"),
        };
        if let Some(existing) = self.skills.iter_mut().find(|s| s.id == id) {
            *existing = meta;
        } else {
            self.skills.push(meta);
        }

        let row = MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".to_string(),
            assignment: Assignment {
                id: id.clone(),
                label: id.clone(),
                enabled: !agents.is_empty(),
                targets: Targets::Specific { agents },
                load_mode: LoadMode::Static,
            },
        };
        self.upsert_matrix_row(row);
        let managed_ids: Vec<String> = self
            .managed_agents()
            .into_iter()
            .map(|a| a.agent_id.clone())
            .collect();
        for agent_id in managed_ids {
            self.synced_assignments
                .entry((agent_id, Capability::Skills, id.clone()))
                .or_insert(false);
        }
        self.recompute_pending_assignments();
        self.newly_added_highlight_id = Some(id.clone());
        self.mark_event_lit(format!("skill:{id}"));
        id
    }

    /// 本地（演示模式）记录新写入的 `mcp-hub` 搜索引擎 KeyPool 密钥掩码。
    pub(in crate::ui) fn record_demo_search_pool_keys(
        &mut self,
        keys: &[(String, String, String)],
    ) {
        for (pool, label, secret) in keys {
            let masked = mask_secret_preview(secret);
            if let Some(existing) = self.keypools.iter_mut().find(|kp| {
                kp.plugin == crate::matrix::WEB_SEARCH_PLUGIN_ID
                    && kp.pool.eq_ignore_ascii_case(pool)
            }) {
                let next_id = existing.keys.iter().map(|k| k.id).max().unwrap_or(0) + 1;
                existing.keys.push(PoolKeyStatus {
                    id: next_id,
                    label: label.clone(),
                    masked,
                    health: "healthy".into(),
                    cooldown_secs: None,
                    weight: 1,
                    priority: existing.keys.len() as u32,
                });
            } else {
                self.keypools.push(PoolStatus {
                    plugin: crate::matrix::WEB_SEARCH_PLUGIN_ID.into(),
                    pool: pool.clone(),
                    strategy: "failover".into(),
                    keys: vec![PoolKeyStatus {
                        id: 1,
                        label: label.clone(),
                        masked,
                        health: "healthy".into(),
                        cooldown_secs: None,
                        weight: 1,
                        priority: 0,
                    }],
                });
            }
        }
    }
}
