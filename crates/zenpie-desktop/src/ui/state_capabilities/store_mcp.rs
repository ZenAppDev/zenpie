//! 能力页联网搜索源、MCP 维护、智能入库入口与官方 MCP 注册表的 `DesktopStore` 命令桥接。

use std::collections::BTreeMap;

use gpui_kit::Context;
use zenpie_api::{
    AddMcpServerRequest, AddPoolKeyRequest, McpAuthHeaderInput, UpdateMcpServerRequest,
    mcp_registry,
};
use zenpie_decl::LoadMode;

use super::{DetectedIntake, classify_intake_input};
use crate::hub::{
    self, SearchSourceDraft, canonical_mcp_slug, host_from_url, search_sources_to_dto,
};
use crate::matrix::Capability;
use crate::session::Command;
use crate::ui::components::StatusTone;
use crate::ui::state::{DesktopStore, IntakeDraftState, IntakeTab, StoreEvent};

impl DesktopStore {
    /// 打开 468px 联网搜索引擎配置抽屉。
    pub fn open_search_drawer(&mut self, cx: &mut Context<Self>) {
        self.model.open_search_drawer();
        cx.notify();
    }

    /// 关闭 468px 联网搜索引擎配置抽屉。
    pub fn close_search_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.search_drawer_open {
            self.model.close_search_drawer();
            cx.notify();
        }
    }

    /// 保存 5 引擎联网搜索源配置及可选内联 API 密钥（经 `SaveSearchSources` / `SaveMcpSearch`）。
    pub(crate) fn save_search_sources_with_keys(
        &mut self,
        sources: Vec<SearchSourceDraft>,
        inline_keys: Vec<(String, String, String)>,
        cx: &mut Context<Self>,
    ) {
        let dto = search_sources_to_dto(&sources);
        self.model.save_search_config(dto.clone());
        if self.model.is_demo() {
            self.model.record_demo_search_pool_keys(&inline_keys);
            if !inline_keys.is_empty() {
                self.emit_toast("联网搜索源与密钥已保存", StatusTone::Live, cx);
            } else if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
        } else if let Some((first, rest)) = inline_keys.split_first() {
            self.send_hub_request(
                "search:save",
                hub::Request::SaveSearchSources {
                    plugin_id: crate::matrix::WEB_SEARCH_PLUGIN_ID.to_string(),
                    sources,
                    initial_api_key: Some(first.clone()),
                },
            );
            for (pool, label, secret) in rest {
                self.send_hub_request(
                    "search:add_key",
                    hub::Request::AddPoolKey {
                        plugin: crate::matrix::WEB_SEARCH_PLUGIN_ID.to_string(),
                        pool: pool.clone(),
                        req: AddPoolKeyRequest {
                            label: label.clone(),
                            secret: secret.clone(),
                            weight: 1,
                            priority: 0,
                        },
                    },
                );
            }
        } else {
            self.send_command(Command::SaveMcpSearch(dto));
        }
        cx.notify();
    }

    /// 持久化修改单条能力的加载方式（`常驻` / `按需`），实时模式同步发送 `Command::SaveMatrix`。
    pub fn set_capability_load_mode(
        &mut self,
        capability: Capability,
        tool_id: &str,
        mode: LoadMode,
        cx: &mut Context<Self>,
    ) {
        if let Some(updated_row) = self
            .model
            .set_capability_load_mode(capability, tool_id, mode)
        {
            if !self.model.is_demo() {
                self.send_command(Command::SaveMatrix(updated_row));
            }
            if let Some(toast) = self.model.toast.clone() {
                cx.emit(StoreEvent::ToastShown(toast));
            }
            cx.notify();
        }
    }

    /// 保存远程 MCP 服务编辑（展示名、端点 URL 与可选鉴权头），经 `hub::Request::McpUpdateServer`。
    pub fn update_mcp_server(
        &mut self,
        server_id: &str,
        req: UpdateMcpServerRequest,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        if let Some(ref label) = req.label
            && label.trim().is_empty()
        {
            return Err("服务名称不能为空".into());
        }
        if let Some(ref url) = req.url {
            let trimmed = url.trim();
            if trimmed.is_empty()
                || trimmed.chars().any(char::is_whitespace)
                || host_from_url(trimmed).is_none()
            {
                return Err("端点地址必须以 http:// 或 https:// 开头并包含有效主机名".into());
            }
        }

        self.model.update_mcp_server_local(server_id, &req);
        if !self.model.is_demo() {
            self.send_hub_request(
                "mcp:update",
                hub::Request::McpUpdateServer {
                    id: server_id.to_string(),
                    req,
                },
            );
        }
        if let Some(toast) = self.model.toast.clone() {
            cx.emit(StoreEvent::ToastShown(toast));
        }
        cx.notify();
        Ok(())
    }

    /// 打开 468px 智能接入 / 官方目录抽屉。
    pub fn open_intake_drawer(&mut self, tab: IntakeTab, cx: &mut Context<Self>) {
        self.model.open_intake_drawer(tab);
        if !self.model.is_demo() && tab == IntakeTab::McpRegistry {
            let empty = self
                .model
                .intake_drawer
                .as_ref()
                .is_none_or(|d| d.mcp_search_results.is_empty());
            if empty {
                self.search_mcp_registry("", false, cx);
                return;
            }
        }
        cx.notify();
    }

    /// 切换智能接入抽屉分页。
    pub fn set_intake_tab(&mut self, tab: IntakeTab, cx: &mut Context<Self>) {
        self.model.set_intake_tab(tab);
        if !self.model.is_demo() && tab == IntakeTab::McpRegistry {
            let empty = self
                .model
                .intake_drawer
                .as_ref()
                .is_none_or(|d| d.mcp_search_results.is_empty());
            if empty {
                self.search_mcp_registry("", false, cx);
                return;
            }
        }
        cx.notify();
    }

    /// 关闭智能接入 / 官方目录抽屉。
    pub fn close_intake_drawer(&mut self, cx: &mut Context<Self>) {
        if self.model.intake_drawer.is_some() {
            self.model.close_intake_drawer();
            cx.notify();
        }
    }

    /// 切换导入审阅抽屉的目标 Agent 勾选。
    pub fn toggle_intake_agent(&mut self, agent_id: &str, cx: &mut Context<Self>) {
        self.model.toggle_intake_agent(agent_id);
        cx.notify();
    }

    /// 返回官方 MCP 注册表列表。
    pub fn clear_intake_mcp_preview(&mut self, cx: &mut Context<Self>) {
        self.model.clear_intake_mcp_preview();
        cx.notify();
    }

    /// 返回 Skills 候选或搜索结果。
    pub fn clear_intake_skill_review(&mut self, cx: &mut Context<Self>) {
        self.model.clear_intake_skill_review();
        cx.notify();
    }

    /// 清除智能导入解析出的 MCP 批次，返回抽屉内粘贴输入态。
    pub fn clear_intake_parsed_batch(&mut self, cx: &mut Context<Self>) {
        self.model.clear_intake_parsed_batch();
        cx.notify();
    }

    /// 按 4 种格式智能识别输入，并打开对应审阅 / 预览流程。
    pub fn start_smart_intake(
        &mut self,
        raw: &str,
        cx: &mut Context<Self>,
    ) -> Result<DetectedIntake, String> {
        let detected = classify_intake_input(raw)?;
        match &detected {
            DetectedIntake::McpJson(reqs) => {
                self.model.open_intake_drawer(IntakeTab::Smart);
                if let Some(draft) = self.model.intake_drawer.as_mut() {
                    draft.raw_input = raw.trim().to_string();
                    draft.parsed_mcp_batch = reqs.clone();
                    draft.mcp_preview = None;
                    draft.skill_candidates = None;
                    draft.skill_review = None;
                    draft.loading = false;
                    draft.error = None;
                    draft.status_message = Some(format!(
                        "已解析 {} 个远程 MCP 服务，请核对后确认导入",
                        reqs.len()
                    ));
                }
                let first_id = reqs
                    .first()
                    .and_then(|r| r.id.as_deref())
                    .unwrap_or("batch-mcp");
                self.model
                    .apply_origin_agent_preselection(Capability::Mcp, first_id);
            }
            DetectedIntake::McpUrl { id, label, url } => {
                self.model.open_intake_drawer(IntakeTab::Smart);
                if let Some(draft) = self.model.intake_drawer.as_mut() {
                    draft.raw_input = url.clone();
                    draft.parsed_mcp_batch = vec![AddMcpServerRequest {
                        plugin_id: Some("mcp-hub".to_string()),
                        id: Some(id.clone()),
                        label: label.clone(),
                        url: url.clone(),
                        auth_headers: Vec::new(),
                        agents: Vec::new(),
                    }];
                    draft.mcp_preview = None;
                    draft.skill_candidates = None;
                    draft.skill_review = None;
                    draft.loading = false;
                    draft.error = None;
                    draft.status_message = Some("已识别 Streamable HTTP MCP 端点".into());
                }
                self.model
                    .apply_origin_agent_preselection(Capability::Mcp, id);
            }
            DetectedIntake::GitHubSkillRepo { repository } => {
                self.model.open_intake_drawer(IntakeTab::SkillHub);
                self.discover_github_skills(repository, None, cx);
                return Ok(detected);
            }
            DetectedIntake::LocalSkillPath {
                raw_path,
                expanded_path,
            } => {
                self.model.open_intake_drawer(IntakeTab::LocalSkill);
                self.inspect_local_skill_path(raw_path, expanded_path.clone(), cx);
                return Ok(detected);
            }
        }
        cx.notify();
        Ok(detected)
    }

    /// 确认导入手动单条 MCP 服务（`McpAddManual`）。
    pub fn confirm_intake_mcp_manual(
        &mut self,
        mut req: AddMcpServerRequest,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let trimmed_url = req.url.trim();
        if trimmed_url.is_empty()
            || trimmed_url.chars().any(char::is_whitespace)
            || host_from_url(trimmed_url).is_none()
        {
            return Err("MCP 端点地址必须以 http:// 或 https:// 开头并包含有效主机名".into());
        }
        if req.label.trim().is_empty() {
            return Err("服务名称不能为空".into());
        }
        if let Some(draft) = self.model.intake_drawer.as_ref()
            && !draft.selected_agents.is_empty()
        {
            req.agents = draft.selected_agents.iter().cloned().collect();
        }
        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }
        if self.model.is_demo() {
            let info = self.model.upsert_demo_mcp_server(&req);
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("已添加远程 MCP 服务「{}」", info.label),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(draft) = self.model.intake_drawer.as_mut() {
                draft.loading = true;
                draft.error = None;
            }
            self.send_hub_request("mcp:add_manual", hub::Request::McpAddManual(req));
        }
        cx.notify();
        Ok(())
    }

    /// 确认批量导入解析出的 `mcpServers` JSON 服务列表（`McpImportBatch`）。
    pub fn confirm_intake_mcp_batch(&mut self, cx: &mut Context<Self>) -> Result<usize, String> {
        let Some(draft) = self.model.intake_drawer.as_ref() else {
            return Err("当前没有待导入的 MCP 服务".into());
        };
        if draft.parsed_mcp_batch.is_empty() {
            return Err("待导入 MCP 服务列表为空".into());
        }
        let selected_agents: Vec<String> = draft.selected_agents.iter().cloned().collect();
        let mut reqs = draft.parsed_mcp_batch.clone();
        if !selected_agents.is_empty() {
            for r in &mut reqs {
                r.agents = selected_agents.clone();
            }
        }
        let count = reqs.len();
        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }

        if self.model.is_demo() {
            let mut labels = Vec::with_capacity(count);
            let mut first_id: Option<String> = None;
            for req in &reqs {
                let info = self.model.upsert_demo_mcp_server(req);
                if first_id.is_none() {
                    first_id = Some(info.id.clone());
                }
                labels.push(info.label);
            }
            if first_id.is_some() {
                self.model.set_newly_added_highlight(first_id);
            }
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("已导入 {count} 个 MCP 服务：{}", labels.join("、")),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(draft) = self.model.intake_drawer.as_mut() {
                draft.loading = true;
                draft.error = None;
            }
            self.send_hub_request("mcp:import_batch", hub::Request::McpImportBatch(reqs));
        }
        cx.notify();
        Ok(count)
    }

    /// 搜索官方 MCP 注册表（`McpSearch`），同时支持实时模式与离线演示模式。
    pub fn search_mcp_registry(&mut self, query: &str, force: bool, cx: &mut Context<Self>) {
        let q = query.trim().to_string();
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.tab = IntakeTab::McpRegistry;
            draft.query = q.clone();
            draft.mcp_preview = None;
            draft.error = None;
        }

        if is_demo {
            let needle = q.to_ascii_lowercase();
            let filtered: Vec<mcp_registry::Listing> = self
                .model
                .demo_mcp_registry
                .iter()
                .filter(|item| {
                    needle.is_empty()
                        || item.title.to_ascii_lowercase().contains(&needle)
                        || item.name.to_ascii_lowercase().contains(&needle)
                        || item.description.to_ascii_lowercase().contains(&needle)
                })
                .cloned()
                .collect();
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.mcp_search_results = filtered;
                d.loading = false;
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.send_hub_request(
                "mcp:search",
                hub::Request::McpSearch(mcp_registry::Search {
                    query: q,
                    source: None,
                    cursor: None,
                    cache_only: false,
                    force,
                }),
            );
        }
        cx.notify();
    }

    /// 审阅官方 MCP 注册表条目固定版本详情（`McpPreview`）。
    pub fn preview_mcp_listing(&mut self, name: &str, version: &str, cx: &mut Context<Self>) {
        let is_demo = self.model.is_demo();
        {
            let draft = self
                .model
                .intake_drawer
                .get_or_insert_with(IntakeDraftState::default);
            draft.error = None;
        }

        if is_demo {
            let listing = self
                .model
                .demo_mcp_registry
                .iter()
                .find(|l| l.name == name)
                .cloned()
                .unwrap_or_else(|| mcp_registry::Listing {
                    name: name.to_string(),
                    version: version.to_string(),
                    title: canonical_mcp_slug(name),
                    description: "官方 MCP 注册表服务".into(),
                    streamable_http: true,
                    source: None,
                    attribution: None,
                });
            let slug = canonical_mcp_slug(&listing.name);
            let host = format!("mcp.{slug}.example.com");
            let preview = mcp_registry::Preview {
                listing,
                endpoints: vec![mcp_registry::Endpoint {
                    url: format!("https://{host}/mcp"),
                    host,
                    headers: vec![mcp_registry::HeaderField {
                        name: "Authorization".into(),
                        description: "服务访问令牌（可选，经 KeyPool 加密保存）".into(),
                        required: false,
                        bearer: true,
                    }],
                }],
                unavailable: Vec::new(),
                sha256: "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855".into(),
                attribution: None,
            };
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.mcp_preview = Some(preview);
                d.loading = false;
            }
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
            }
            self.send_hub_request(
                "mcp:preview",
                hub::Request::McpPreview(mcp_registry::PreviewRequest {
                    name: name.to_string(),
                    version: version.to_string(),
                    source: None,
                }),
            );
        }
        self.model
            .apply_origin_agent_preselection(Capability::Mcp, name);
        cx.notify();
    }

    /// 确认并添加审阅通过的官方 MCP 服务（`McpConfirm`）。
    pub fn confirm_mcp_preview(
        &mut self,
        url: String,
        headers: BTreeMap<String, String>,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(draft) = self.model.intake_drawer.as_ref() else {
            return Err("当前没有可确认的 MCP 审阅详情".into());
        };
        let Some(preview) = draft.mcp_preview.clone() else {
            return Err("请先选择要添加的 MCP 服务".into());
        };
        let agents: Vec<String> = draft.selected_agents.iter().cloned().collect();
        if let Some(origin) = self.model.take_intake_origin_agent() {
            let _ = self.model.select_agent(&origin);
        }

        if self.model.is_demo() {
            let slug = canonical_mcp_slug(&preview.listing.name);
            let auth_headers: Vec<McpAuthHeaderInput> = headers
                .into_iter()
                .filter(|(_, v)| !v.trim().is_empty())
                .map(|(k, v)| {
                    let bearer = k.eq_ignore_ascii_case("authorization");
                    McpAuthHeaderInput {
                        name: k.clone(),
                        bearer,
                        pool: None,
                        secret: Some(v.trim().to_string()),
                        label: Some(k),
                    }
                })
                .collect();
            let req = AddMcpServerRequest {
                plugin_id: Some("mcp-hub".to_string()),
                id: Some(slug),
                label: preview.listing.title.clone(),
                url,
                auth_headers,
                agents,
            };
            let info = self.model.upsert_demo_mcp_server(&req);
            self.model.close_intake_drawer();
            self.emit_toast(
                format!("已从官方目录添加 MCP 服务「{}」", info.label),
                StatusTone::Live,
                cx,
            );
        } else {
            if let Some(d) = self.model.intake_drawer.as_mut() {
                d.loading = true;
                d.error = None;
            }
            self.send_hub_request(
                "mcp:confirm",
                hub::Request::McpConfirm(mcp_registry::Confirm {
                    plugin_id: "mcp-hub".to_string(),
                    record: mcp_registry::PreviewRequest {
                        name: preview.listing.name,
                        version: preview.listing.version,
                        source: preview.listing.source.clone(),
                    },
                    sha256: preview.sha256,
                    url,
                    agents,
                    headers,
                }),
            );
        }
        cx.notify();
        Ok(())
    }
}
