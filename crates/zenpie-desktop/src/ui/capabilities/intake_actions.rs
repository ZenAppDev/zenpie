//! 能力页智能入库、官方目录查询与远程 MCP 服务表单保存操作。

use std::collections::BTreeMap;

use gpui_kit::{Context, Focusable as _, SharedString, Window};
use zenpie_api::{AddMcpServerRequest, UpdateMcpServerRequest};

use crate::hub::host_from_url;
use crate::ui::components::StatusTone;
use crate::ui::state::IntakeTab;
use crate::ui::state_capabilities::{
    DetectedIntake, expand_local_skill_path, parse_auth_header_lines,
};

use super::CapabilitiesView;
use super::helpers::find_mcp_server;

impl CapabilitiesView {
    /// 智能识别并提交行内输入（支持 `mcpServers` JSON、`http(s)://` MCP URL、GitHub 技能仓库与本地技能目录路径）。
    pub fn submit_intake(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.intake_input.read(cx).value();
        let trimmed = raw.trim().to_string();
        if trimmed.is_empty() {
            let input_focus = self.intake_input.read(cx).focus_handle(cx);
            window.focus(&input_focus, cx);
            self.intake_feedback = Some((
                SharedString::from("请先粘贴 mcpServers JSON、MCP URL、GitHub 仓库或本地技能路径"),
                StatusTone::Neutral,
            ));
            cx.notify();
            return;
        }

        let outcome = self
            .store
            .update(cx, |s, cx| s.start_smart_intake(&trimmed, cx));
        match outcome {
            Ok(detected) => {
                let msg = match &detected {
                    DetectedIntake::McpJson(reqs) => {
                        let names: Vec<String> =
                            reqs.iter().take(3).map(|r| r.label.clone()).collect();
                        let suffix = if reqs.len() > 3 {
                            format!(" 等 {} 项", reqs.len())
                        } else {
                            String::new()
                        };
                        format!("已识别：{}{suffix}", names.join("、"))
                    }
                    DetectedIntake::McpUrl { label, .. } => {
                        format!("已识别远程 MCP：{label}")
                    }
                    DetectedIntake::GitHubSkillRepo { repository } => {
                        format!("已打开技能仓库审阅：{repository}")
                    }
                    DetectedIntake::LocalSkillPath { raw_path, .. } => {
                        format!("已读取本地技能目录：{raw_path}")
                    }
                };
                self.intake_input.update(cx, |input, cx| {
                    input.set_value("", window, cx);
                });
                self.intake_drawer_error = None;
                self.intake_feedback = Some((SharedString::from(msg), StatusTone::Live));
                cx.notify();
            }
            Err(err) => {
                self.intake_feedback = Some((SharedString::from(err), StatusTone::Err));
                cx.notify();
            }
        }
    }

    /// 打开 468px 智能入库 / 官方目录抽屉。
    pub fn open_catalog_drawer(&mut self, tab: IntakeTab, cx: &mut Context<Self>) {
        self.intake_drawer_error = None;
        self.store.update(cx, |s, cx| s.open_intake_drawer(tab, cx));
        cx.notify();
    }

    /// 打开 468px 联网搜索引擎配置抽屉。
    pub fn open_search_drawer(&mut self, cx: &mut Context<Self>) {
        self.search_form_error = None;
        self.search_drawer_seeded = false;
        self.store.update(cx, |s, cx| s.open_search_drawer(cx));
        cx.notify();
    }

    /// 名称或地址与已保存的值不同时提交编辑表单。
    pub(super) fn commit_mcp_fields_if_changed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(server_id) = self.editing_mcp_server_id.clone() else {
            return;
        };
        let Some(server) = find_mcp_server(self.store.read(cx).model(), &server_id).cloned() else {
            return;
        };
        let label = self.mcp_edit_label.read(cx).value().trim().to_string();
        let url = self.mcp_edit_url.read(cx).value().trim().to_string();
        if label != server.label || url != server.url {
            let _ = self.save_mcp_server_edit(&server_id, window, cx);
        }
    }

    /// 保存当前选中远程 MCP 服务的编辑表单（展示名、端点地址与可选 `Header: Value` 鉴权头）。
    pub fn save_mcp_server_edit(
        &mut self,
        server_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let Some(existing_server) =
            find_mcp_server(self.store.read(cx).model(), server_id).cloned()
        else {
            return Err("未找到目标远程 MCP 服务".into());
        };
        let label = self.mcp_edit_label.read(cx).value().trim().to_string();
        let url = self.mcp_edit_url.read(cx).value().trim().to_string();
        let raw_headers = self.mcp_edit_headers.read(cx).value().to_string();

        if label.is_empty() {
            let err = "服务展示名称不能为空".to_string();
            self.mcp_edit_error = Some(SharedString::from(err.clone()));
            cx.notify();
            return Err(err);
        }
        if url.is_empty() || url.chars().any(char::is_whitespace) || host_from_url(&url).is_none() {
            let err = "端点地址必须以 http:// 或 https:// 开头并包含有效主机名".to_string();
            self.mcp_edit_error = Some(SharedString::from(err.clone()));
            cx.notify();
            return Err(err);
        }

        let auth_headers = if raw_headers.trim().is_empty() {
            None
        } else {
            match parse_auth_header_lines(&raw_headers, &existing_server.auth_headers) {
                Ok(parsed) => Some(parsed),
                Err(err) => {
                    self.mcp_edit_error = Some(SharedString::from(err.clone()));
                    cx.notify();
                    return Err(err);
                }
            }
        };

        let req = UpdateMcpServerRequest {
            plugin_id: Some(existing_server.plugin_id),
            label: Some(label),
            url: Some(url),
            auth_headers,
        };
        let res = self
            .store
            .update(cx, |s, cx| s.update_mcp_server(server_id, req, cx));
        match res {
            Ok(()) => {
                self.mcp_edit_error = None;
                self.mcp_edit_headers.update(cx, |ta, cx| {
                    ta.set_value("", window, cx);
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.mcp_edit_error = Some(SharedString::from(err.clone()));
                cx.notify();
                Err(err)
            }
        }
    }

    /// 在智能接入抽屉内填充一键示例模板并聚焦多行粘贴框。
    pub fn fill_smart_paste_template(
        &mut self,
        template: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.intake_drawer_error = None;
        self.smart_paste_input.update(cx, |ta, cx| {
            ta.set_value(template, window, cx);
        });
        let focus = self.smart_paste_input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        cx.notify();
    }

    /// 识别并提交智能接入抽屉内的多行粘贴内容。
    pub fn submit_drawer_smart_paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let raw = self.smart_paste_input.read(cx).value().trim().to_string();
        if raw.is_empty() {
            self.intake_drawer_error = Some(SharedString::from(
                "请先粘贴 mcpServers JSON、MCP URL、GitHub owner/repo 或本地技能路径",
            ));
            let focus = self.smart_paste_input.read(cx).focus_handle(cx);
            window.focus(&focus, cx);
            cx.notify();
            return;
        }
        let outcome = self
            .store
            .update(cx, |s, cx| s.start_smart_intake(&raw, cx));
        match outcome {
            Ok(_) => {
                self.intake_drawer_error = None;
                self.smart_paste_input.update(cx, |ta, cx| {
                    ta.set_value("", window, cx);
                });
                cx.notify();
            }
            Err(err) => {
                self.intake_drawer_error = Some(SharedString::from(err));
                cx.notify();
            }
        }
    }

    /// 在智能接入抽屉中提交当前目录搜索 / GitHub 仓库发现 / 本地技能路径检查。
    pub fn submit_catalog_query(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let query = self.catalog_query_input.read(cx).value().trim().to_string();
        let tab = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .map_or(IntakeTab::McpRegistry, |d| d.tab);
        self.intake_drawer_error = None;
        match tab {
            IntakeTab::McpRegistry => {
                self.store
                    .update(cx, |s, cx| s.search_mcp_registry(&query, false, cx));
            }
            IntakeTab::SkillHub => {
                if query.contains('/') || query.starts_with("https://github.com/") {
                    self.store
                        .update(cx, |s, cx| s.discover_github_skills(&query, None, cx));
                } else {
                    self.store
                        .update(cx, |s, cx| s.search_skills_hub(&query, false, cx));
                }
            }
            IntakeTab::LocalSkill => {
                if query.is_empty() {
                    self.intake_drawer_error = Some(SharedString::from(
                        "请输入包含 SKILL.md 的本地目录路径（例如 ~/skills/my-skill）",
                    ));
                    cx.notify();
                    return;
                }
                let expanded = expand_local_skill_path(&query);
                self.store.update(cx, |s, cx| {
                    s.inspect_local_skill_path(&query, expanded, cx);
                });
            }
            IntakeTab::Smart => {
                if !query.is_empty() {
                    let res = self
                        .store
                        .update(cx, |s, cx| s.start_smart_intake(&query, cx));
                    if let Err(err) = res {
                        self.intake_drawer_error = Some(SharedString::from(err));
                        cx.notify();
                    }
                }
            }
        }
    }

    /// 确认提交智能入库抽屉中的手动单条 MCP 服务（`McpAddManual`）。
    pub fn confirm_manual_mcp_intake(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Result<(), String> {
        let label = self.manual_mcp_label.read(cx).value().trim().to_string();
        let url = self.manual_mcp_url.read(cx).value().trim().to_string();
        let raw_headers = self.manual_mcp_headers.read(cx).value().to_string();
        let auth_headers = if raw_headers.trim().is_empty() {
            Vec::new()
        } else {
            match parse_auth_header_lines(&raw_headers, &[]) {
                Ok(h) => h,
                Err(err) => {
                    self.intake_drawer_error = Some(SharedString::from(err.clone()));
                    cx.notify();
                    return Err(err);
                }
            }
        };
        let initial_id = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .and_then(|d| d.parsed_mcp_batch.first())
            .and_then(|r| r.id.clone());
        let req = AddMcpServerRequest {
            plugin_id: Some("mcp-hub".to_string()),
            id: initial_id,
            label,
            url,
            auth_headers,
            agents: Vec::new(),
        };
        let res = self
            .store
            .update(cx, |s, cx| s.confirm_intake_mcp_manual(req, cx));
        match res {
            Ok(()) => {
                self.intake_drawer_error = None;
                self.manual_mcp_seeded_url = None;
                self.manual_mcp_headers.update(cx, |ta, cx| {
                    ta.set_value("", window, cx);
                });
                cx.notify();
                Ok(())
            }
            Err(err) => {
                self.intake_drawer_error = Some(SharedString::from(err.clone()));
                cx.notify();
                Err(err)
            }
        }
    }

    /// 确认添加官方 MCP 目录审阅详情（`McpConfirm`）。
    pub fn confirm_registry_mcp_preview(&mut self, cx: &mut Context<Self>) -> Result<(), String> {
        let Some(preview) = self
            .store
            .read(cx)
            .model()
            .intake_drawer()
            .and_then(|d| d.mcp_preview.clone())
        else {
            return Err("当前没有可确认的 MCP 审阅详情".into());
        };
        let Some(endpoint) = preview
            .endpoints
            .get(self.registry_endpoint_ix)
            .or_else(|| preview.endpoints.first())
        else {
            return Err("该 MCP 服务不包含可用的 Streamable HTTP 端点".into());
        };

        let mut headers = BTreeMap::new();
        for field in &endpoint.headers {
            let val = self
                .registry_header_inputs
                .get(&field.name)
                .map(|inp| inp.read(cx).value().trim().to_string())
                .unwrap_or_default();
            if field.required && val.is_empty() {
                let err = format!("请填写必填请求头「{}」", field.name);
                self.intake_drawer_error = Some(SharedString::from(err.clone()));
                cx.notify();
                return Err(err);
            }
            if !val.is_empty() {
                headers.insert(field.name.clone(), val);
            }
        }

        let res = self.store.update(cx, |s, cx| {
            s.confirm_mcp_preview(endpoint.url.clone(), headers, cx)
        });
        if let Err(ref err) = res {
            self.intake_drawer_error = Some(SharedString::from(err.clone()));
        } else {
            self.intake_drawer_error = None;
        }
        cx.notify();
        res
    }
}
