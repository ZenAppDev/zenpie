use super::WorkbenchProps;
use super::paste_import::PasteImportState;
use crate::ui::components::ContainerDynExt;
use crate::ui::components::{label, tonal_section};
use cpui::Ui;
use desktop_model::hub::{PreparedMcpSecret, Request, find_installed_mcp_server};
use desktop_model::matrix::Capability;
use desktop_model::tokens::type_scale;
use zenpie_api::json::Value;
use zenpie_api::{AddMcpServerRequest, McpAuthHeaderInput, McpEnvInput};
use zenpie_decl::ActionSpec;

impl PasteImportState {
    pub fn render_parsed_mcp_preview(
        &self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        jump_existing: &mut Option<String>,
    ) {
        let p = &props.palette;
        tonal_section(ui, p).p(12.0).gap(6.0).show(|ui| {
            label(
                ui,
                type_scale::SUB,
                p.text_primary,
                format!("识别到 {} 个 MCPs：", self.parsed_mcp_items.len()),
            );
            for item in &self.parsed_mcp_items {
                let is_remote_stdio = !props.workspace_is_local && item.command_opt().is_some();
                let dup = find_installed_mcp_server(
                    &props.mcp_servers,
                    item.id_opt(),
                    (!item.url.is_empty()).then_some(item.url.as_str()),
                    None,
                    None,
                );
                let endpoint = item.endpoint();
                let line = if is_remote_stdio {
                    format!(
                        "· {} ({}) — 远程服务器不支持本地命令行（stdio），将跳过",
                        item.label, endpoint
                    )
                } else {
                    match dup {
                        Some(ex) => {
                            format!("· {} ({}) — 已添加（{}）", item.label, endpoint, ex.id)
                        }
                        None => format!("· {} ({})", item.label, endpoint),
                    }
                };
                ui.row()
                    .w_fill()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap(8.0)
                    .show(|ui| {
                        ui.column().w_fill().min_w(180.0).show(|ui| {
                            label(
                                ui,
                                type_scale::SUB,
                                if is_remote_stdio {
                                    p.warn
                                } else {
                                    p.text_secondary
                                },
                                &line,
                            )
                            .w_fill();
                        });
                        if let Some(ex) = dup
                            && !is_remote_stdio
                            && ui.button("去管理").outline().clicked()
                        {
                            *jump_existing = Some(ex.id.clone());
                        }
                    });
            }
        });
    }

    pub fn submit_parsed_mcp_items(&mut self, ui: &mut Ui<'_>, props: &WorkbenchProps) {
        let agents: Vec<String> = self.selected_agents.iter().cloned().collect();
        let mut requests = Vec::new();
        let mut skipped_dup = Vec::new();
        let mut skipped_stdio = Vec::new();

        for (item_index, item) in self.parsed_mcp_items.iter().enumerate() {
            if !props.workspace_is_local && item.command_opt().is_some() {
                skipped_stdio.push(item.label.clone());
                continue;
            }
            if let Some(dup) = find_installed_mcp_server(
                &props.mcp_servers,
                item.id_opt(),
                (!item.url.is_empty()).then_some(item.url.as_str()),
                None,
                None,
            ) {
                skipped_dup.push(dup.label.clone());
                continue;
            }
            let mut auth_headers = Vec::new();
            let mut env = Vec::new();
            for row in self
                .paste_secrets
                .iter()
                .filter(|r| r.item_index == item_index)
            {
                let name = row.name.trim().to_string();
                let is_env = row.kind == "env";
                let secret = if is_env {
                    row.secret.clone()
                } else {
                    row.secret.trim().to_string()
                };
                if name.is_empty() && secret.is_empty() {
                    continue;
                }
                if name.is_empty() || secret.is_empty() {
                    self.error = Some(format!("{} 存在未填写完整的密钥或环境变量行", item.label));
                    return;
                }
                if is_env {
                    env.push(McpEnvInput {
                        name: name.clone(),
                        pool: None,
                        secret: Some(secret),
                        label: Some(name),
                    });
                } else {
                    auth_headers.push(McpAuthHeaderInput {
                        name: name.clone(),
                        bearer: row.bearer,
                        pool: None,
                        secret: Some(secret),
                        label: Some(name),
                    });
                }
            }
            requests.push(AddMcpServerRequest {
                plugin_id: Some(self.plugin.clone()),
                id: item.id_opt().map(str::to_string),
                label: item.label.clone(),
                url: item.url.clone(),
                command: item.command_opt().map(str::to_string),
                args: item.args.clone(),
                env,
                auth_headers,
                agents: agents.clone(),
                oauth: None,
            });
        }

        if requests.is_empty() {
            if !skipped_stdio.is_empty() && skipped_dup.is_empty() {
                self.error = Some(format!(
                    "远程服务器工作区不支持导入本地命令行（stdio）MCP（{}），请仅粘贴 HTTP / SSE 远程 MCP 配置，或切回本机工作区。",
                    skipped_stdio.join("、")
                ));
            } else if !skipped_stdio.is_empty() {
                self.error = Some(format!(
                    "无可导入项：{} 为本地命令行（stdio）不支持远程服务器，{} 已添加过。",
                    skipped_stdio.join("、"),
                    skipped_dup.join("、")
                ));
            } else {
                self.error = Some(format!(
                    "识别到的服务均已添加过（{}），可直接在矩阵列表中管理。",
                    skipped_dup.join("、")
                ));
            }
            return;
        }
        if requests.len() == 1 {
            self.send_hub(ui, props, Request::McpAddManual(requests.remove(0)));
        } else {
            self.send_hub(ui, props, Request::McpImportBatch(requests));
        }
    }

    pub fn submit_manual_form(
        &mut self,
        ui: &mut Ui<'_>,
        props: &WorkbenchProps,
        action_spec: &ActionSpec,
    ) {
        let values = match self.manual_form.build_values(&action_spec.inputs) {
            Ok(v) => v,
            Err(err) => {
                self.error = Some(err);
                return;
            }
        };

        match self.capability {
            Capability::Skills => {
                let repository = values
                    .get("repository")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .unwrap_or("")
                    .to_string();
                let skill = values
                    .get("skill")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                self.send_hub(ui, props, Request::SkillsDiscover { repository, skill });
            }
            Capability::Mcp => {
                let transport = values
                    .get("transport")
                    .and_then(Value::as_str)
                    .unwrap_or("http");
                if !props.workspace_is_local && transport == "stdio" {
                    self.error = Some(
                        "远程服务器工作区不支持添加本地命令行（stdio）MCP，请切换为 HTTP / SSE 远程地址，或切回本机工作区后再添加。"
                            .into(),
                    );
                    return;
                }
                let auth_mode = values
                    .get("auth_mode")
                    .and_then(Value::as_str)
                    .unwrap_or("headers");
                let target_kind = if transport == "stdio" {
                    "env"
                } else {
                    "header"
                };
                let mut secrets = Vec::new();
                if transport != "stdio" && auth_mode == "oauth" {
                    let cs = self.oauth_client_secret.trim();
                    if !cs.is_empty() {
                        secrets.push(PreparedMcpSecret {
                            kind: "oauth_client_secret".into(),
                            name: "oauth_client_secret".into(),
                            bearer: false,
                            secret: Some(cs.to_string()),
                            existing_pool: None,
                            has_existing_secret: false,
                        });
                    }
                } else if transport == "stdio" || auth_mode != "none" {
                    for row in self.manual_secrets.iter().filter(|r| r.kind == target_kind) {
                        let name = row.name.trim().to_string();
                        let secret = if target_kind == "env" {
                            row.secret.clone()
                        } else {
                            row.secret.trim().to_string()
                        };
                        if name.is_empty() || secret.is_empty() {
                            self.error = Some("请补全名称与密钥/环境变量值，或移除空白行".into());
                            return;
                        }
                        secrets.push(PreparedMcpSecret {
                            kind: target_kind.to_string(),
                            name,
                            bearer: row.bearer,
                            secret: Some(secret),
                            existing_pool: None,
                            has_existing_secret: false,
                        });
                    }
                }
                self.send_hub(
                    ui,
                    props,
                    Request::McpPrepareAndAdd {
                        plugin_id: self.plugin.clone(),
                        values,
                        secrets,
                        agents: self.selected_agents.iter().cloned().collect(),
                    },
                );
            }
        }
    }
}
