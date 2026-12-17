use super::WorkbenchProps;
use super::paste_import::PasteImportState;
use crate::hub::{PreparedMcpSecret, Request, find_installed_mcp_server};
use crate::matrix::Capability;
use crate::tokens::type_scale;
use crate::ui::components::{label, tonal_section};
use cpui::Ui;
use serde_json::Value;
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
        tonal_section(ui, p).p(12.0).gap(6.0).children(|ui| {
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
                    .children(|ui| {
                        ui.column().w_fill().min_w(180.0).children(|ui| {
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

#[cfg(test)]
mod tests {
    use cpui::{App, Context, Offscreen, Theme};
    use zenpie_decl::{ActionSpec, Assignment, FieldKind, FieldSpec, LoadMode, Targets};

    use super::*;
    use crate::matrix::MatrixRow;
    use crate::matrix::paste::ParsedMcpServerItem;
    use crate::pages::Status;
    use crate::session::Command;
    use crate::tokens::DARK;
    use crate::ui::matrix::MatrixWorkbenchState;
    use crate::ui::matrix::paste_import::{ImportMode, PasteImportState};

    struct ManualSubmitApp {
        sheet: PasteImportState,
        props: WorkbenchProps,
        spec: ActionSpec,
        submit_parsed: bool,
    }

    impl App for ManualSubmitApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            if self.submit_parsed {
                self.sheet.submit_parsed_mcp_items(ui, &self.props);
            } else {
                self.sheet.submit_manual_form(ui, &self.props, &self.spec);
            }
        }
    }

    struct RemoteSkillInspectorApp {
        wb: MatrixWorkbenchState,
        props: WorkbenchProps,
        opened: bool,
    }

    impl App for RemoteSkillInspectorApp {
        fn ui(&mut self, ui: &mut Ui<'_>) {
            if !self.opened {
                self.opened = true;
                self.wb.open_inspector(ui, "remote-skill".into());
            }
            let _ = self.wb.render(ui, &self.props);
        }
    }

    fn test_props(
        workspace_is_local: bool,
        cap: Capability,
    ) -> (
        WorkbenchProps,
        tokio::sync::mpsc::UnboundedReceiver<Command>,
    ) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        let props = WorkbenchProps {
            palette: DARK,
            reduce_motion: true,
            key_sheet_open: false,
            hide_accounts: false,
            workspace_is_local,
            capability: cap,
            plugin_id: if cap == Capability::Mcp {
                "mcp".into()
            } else {
                "skills".into()
            },
            plugin_ui: None,
            plugin_ui_loading: false,
            plugin_ui_error: None,
            tx,
            rows: vec![MatrixRow {
                capability: cap,
                plugin_id: "skills".into(),
                assignment: Assignment {
                    id: "remote-skill".into(),
                    label: "Remote Skill".into(),
                    enabled: true,
                    targets: Targets::Global,
                    load_mode: LoadMode::Static,
                },
            }],
            agent_columns: Vec::new(),
            mcp_servers: Vec::new(),
            reflected_tools: Vec::new(),
            mcp_test_results: Default::default(),
            keypools: Vec::new(),
            peers: Vec::new(),
            external_skills: Vec::new(),
            external_skills_loading: false,
            current_entry_id: None,
            live_status: Status::Ok,
            live_message: None,
            mcp_curated_meta: Default::default(),
            skills_curated_meta: Default::default(),
        };
        (props, rx)
    }

    #[test]
    fn remote_mcp_blocks_stdio_in_manual_and_smart_paste() {
        let (props, mut rx) = test_props(false, Capability::Mcp);
        let mut ctx = Context::new(Theme::dark());
        let mut offscreen = Offscreen::new(960.0, 640.0, 1.0).expect("offscreen");

        let mut sheet = PasteImportState::new(Capability::Mcp, "mcp".into(), vec![], None, None);
        sheet.mode = ImportMode::ManualForm;
        sheet
            .manual_form
            .select
            .insert("transport".into(), "stdio".into());
        sheet
            .manual_form
            .text
            .insert("command".into(), "npx".into());
        let spec = ActionSpec {
            id: "add_mcp_server".into(),
            label: "手动填写".into(),
            inputs: vec![FieldSpec {
                key: "transport".into(),
                label: "连接方式".into(),
                kind: FieldKind::Select {
                    options: Vec::new(),
                },
                required: false,
                ..FieldSpec::default()
            }],
            ..ActionSpec::default()
        };

        let mut app = ManualSubmitApp {
            sheet,
            props,
            spec,
            submit_parsed: false,
        };
        ctx.frame(&mut offscreen, &mut app);
        assert!(
            app.sheet
                .error
                .as_deref()
                .is_some_and(|e| e.contains("不支持添加本地命令行（stdio）MCP")),
            "remote manual stdio should be rejected, got {:?}",
            app.sheet.error
        );
        assert!(rx.try_recv().is_err(), "no hub request should be sent");

        app.sheet.error = None;
        app.sheet.parsed_mcp_items = vec![ParsedMcpServerItem {
            id: "local-fs".into(),
            label: "Local FS".into(),
            transport: "stdio".into(),
            url: String::new(),
            command: "npx".into(),
            args: vec![
                "-y".into(),
                "@modelcontextprotocol/server-filesystem".into(),
            ],
            secrets: Vec::new(),
        }];
        app.submit_parsed = true;
        ctx.frame(&mut offscreen, &mut app);
        assert!(
            app.sheet
                .error
                .as_deref()
                .is_some_and(|e| e.contains("不支持导入本地命令行（stdio）MCP")),
            "remote smart-paste stdio should be rejected, got {:?}",
            app.sheet.error
        );
        assert!(rx.try_recv().is_err(), "no hub request should be sent");
    }

    #[test]
    fn remote_skills_inspector_allows_delete_and_requests_markdown() {
        let (props, mut rx) = test_props(false, Capability::Skills);
        let mut ctx = Context::new(Theme::dark());
        let mut offscreen = Offscreen::new(1100.0, 720.0, 1.0).expect("offscreen");
        let mut app = RemoteSkillInspectorApp {
            wb: MatrixWorkbenchState::default(),
            props,
            opened: false,
        };

        ctx.frame(&mut offscreen, &mut app);
        ctx.frame(&mut offscreen, &mut app);

        let mut saw_read_md = false;
        while let Ok(cmd) = rx.try_recv() {
            if matches!(cmd, Command::ReadSkillMarkdown { ref skill_id, .. } if skill_id == "remote-skill")
            {
                saw_read_md = true;
            }
        }
        assert!(
            saw_read_md,
            "remote skill inspector must request ReadSkillMarkdown"
        );
        let texts: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect();
        assert!(
            texts.iter().any(|t| t.contains("远程服务器 · 已安装")),
            "remote skill inspector must show remote status pill"
        );
        assert!(
            texts.iter().any(|t| t.contains("删除远程技能")),
            "remote skill inspector must expose delete button"
        );
    }

    #[test]
    fn local_skills_inspector_exposes_delete_and_omits_duplicate_title_chip() {
        let (mut props, _rx) = test_props(true, Capability::Skills);
        props.rows = vec![MatrixRow {
            capability: Capability::Skills,
            plugin_id: "skills-hub".into(),
            assignment: Assignment {
                id: "ai-sdk".into(),
                label: "ai-sdk".into(),
                enabled: true,
                targets: Targets::Global,
                load_mode: LoadMode::Dynamic,
            },
        }];

        struct LocalSkillInspectorApp {
            wb: MatrixWorkbenchState,
            props: WorkbenchProps,
            opened: bool,
        }
        impl cpui::App for LocalSkillInspectorApp {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                if !self.opened {
                    self.wb.open_inspector(ui, "ai-sdk".into());
                    self.opened = true;
                }
                let mut effects = Vec::new();
                self.wb
                    .render_inspector_sheet(ui, &self.props, &mut effects);
            }
        }

        let mut ctx = Context::new(Theme::dark());
        let mut offscreen = Offscreen::new(1100.0, 720.0, 1.0).expect("offscreen");
        let mut app = LocalSkillInspectorApp {
            wb: MatrixWorkbenchState::default(),
            props,
            opened: false,
        };
        ctx.frame(&mut offscreen, &mut app);
        ctx.frame(&mut offscreen, &mut app);

        let texts: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect();
        assert!(
            texts.iter().any(|t| t == "删除技能"),
            "local skill inspector must expose delete button, got {texts:?}"
        );
        let exact_title_count = texts.iter().filter(|t| t.as_str() == "ai-sdk").count();
        assert_eq!(
            exact_title_count, 1,
            "skill inspector header must not render duplicate skill name chip, got {texts:?}"
        );
    }

    #[test]
    fn external_skills_banner_and_in_page_drawer_group_items_and_expose_delete() {
        let (mut props, _rx) = test_props(true, Capability::Skills);
        props.reduce_motion = true;
        props.external_skills = vec![
            zenpie_agent::ExternalSkill {
                id: "unmanaged-one".into(),
                name: "unmanaged-one".into(),
                description: "External unmanaged skill".into(),
                primary_path: std::path::PathBuf::from("/tmp/agents/skills/unmanaged-one"),
                origins: vec![zenpie_agent::ExternalSkillOrigin {
                    source_label: "Claude Code".into(),
                    agent_id: Some("claude-code".into()),
                    path: std::path::PathBuf::from("/tmp/agents/skills/unmanaged-one"),
                    is_symlink: false,
                    link_target: None,
                }],
                status: zenpie_agent::ExternalSkillStatus::Unmanaged,
                file_count: 1,
                total_bytes: 128,
                already_in_library: false,
                skill_md_preview: None,
            },
            zenpie_agent::ExternalSkill {
                id: "code-review".into(),
                name: "code-review".into(),
                description: "Conflicting local skill".into(),
                primary_path: std::path::PathBuf::from("/tmp/codex/skills/code-review"),
                origins: vec![zenpie_agent::ExternalSkillOrigin {
                    source_label: "Codex".into(),
                    agent_id: Some("codex".into()),
                    path: std::path::PathBuf::from("/tmp/codex/skills/code-review"),
                    is_symlink: false,
                    link_target: None,
                }],
                status: zenpie_agent::ExternalSkillStatus::Unmanaged,
                file_count: 2,
                total_bytes: 256,
                already_in_library: true,
                skill_md_preview: None,
            },
            zenpie_agent::ExternalSkill {
                id: "legacy-link".into(),
                name: "legacy-link".into(),
                description: String::new(),
                primary_path: std::path::PathBuf::from("/tmp/claude/skills/legacy-link"),
                origins: vec![zenpie_agent::ExternalSkillOrigin {
                    source_label: "Claude Code".into(),
                    agent_id: Some("claude-code".into()),
                    path: std::path::PathBuf::from("/tmp/claude/skills/legacy-link"),
                    is_symlink: true,
                    link_target: Some("/nonexistent".into()),
                }],
                status: zenpie_agent::ExternalSkillStatus::BrokenLink {
                    reason: "软链目标不存在".into(),
                },
                file_count: 0,
                total_bytes: 0,
                already_in_library: false,
                skill_md_preview: None,
            },
        ];

        struct ExternalSkillsApp {
            wb: MatrixWorkbenchState,
            props: WorkbenchProps,
        }
        impl cpui::App for ExternalSkillsApp {
            fn ui(&mut self, ui: &mut Ui<'_>) {
                let _ = self.wb.render(ui, &self.props);
            }
        }

        let mut ctx = Context::new(Theme::light());
        let mut offscreen = Offscreen::new(1280.0, 760.0, 1.0).expect("offscreen");
        let mut app = ExternalSkillsApp {
            wb: MatrixWorkbenchState::default(),
            props,
        };

        // Closed state: top discovery banner is rendered, drawer is not open.
        ctx.frame(&mut offscreen, &mut app);
        assert!(app.wb.test_probes.external_skills_banner_rendered);
        assert!(!app.wb.test_probes.external_skills_drawer_rendered);

        let closed_texts: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect();
        assert!(
            closed_texts
                .iter()
                .any(|t| t.contains("发现 3 个未纳入 ZenPie 的本机技能")
                    && t.contains("1 个同名冲突")
                    && t.contains("1 个失效链接")),
            "top banner must summarize unmanaged/conflict/broken counts, got {closed_texts:?}"
        );

        // Open in-page drawer: renders grouped adoptable + attention cards, batch footer, and delete trigger.
        app.wb.open_external_skills_drawer();
        ctx.frame(&mut offscreen, &mut app);
        assert!(app.wb.test_probes.external_skills_drawer_rendered);
        assert_eq!(app.wb.test_probes.external_skills_adoptable_count, 1);
        assert_eq!(app.wb.test_probes.external_skills_attention_count, 2);

        let open_texts: Vec<String> = ctx
            .accessibility()
            .nodes
            .iter()
            .filter_map(|(_, n)| n.label().or_else(|| n.value()).map(str::to_string))
            .collect();
        for expected in [
            "未纳入 ZenPie 的技能",
            "可一键纳管 (1)",
            "需单独处理 (2)",
            "挪入共管 (1)",
            "处理冲突",
            "清理",
            "删除",
        ] {
            assert!(
                open_texts.iter().any(|t| t == expected),
                "in-page drawer must render `{expected}`, got {open_texts:?}"
            );
        }

        // Switching to remote workspace or MCP capability closes the in-page drawer.
        app.props.workspace_is_local = false;
        ctx.frame(&mut offscreen, &mut app);
        assert!(!app.wb.external_skills_drawer_open);
        assert!(!app.wb.test_probes.external_skills_drawer_rendered);
    }
}
