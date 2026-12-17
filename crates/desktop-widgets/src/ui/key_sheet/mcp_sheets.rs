pub const ACTION_EDIT_MCP: &str = "edit_mcp_server";
use std::fmt;
use cpui::Ui;
use serde_json::{Map, json};
use tokio::sync::mpsc::UnboundedSender;
use zenpie_api::{McpServerInfo, PoolKeyStatus};
use zenpie_decl::PluginUiDescribe;
use super::mcp_oauth_fields::{
    OAuthClientSecretDraft, SecretRowDraft, seed_oauth_edit_form, seed_oauth_edit_initial,
};
use super::PendingHubCall;
use crate::hub::{Request, Response};
use crate::session::Command;
use crate::ui::plugins::decl_action_form::{DeclActionFormState, find_action};

#[derive(Debug)]
pub enum KeySheetMode {
    Add {
        plugin: String,
        pool: String,
    },
    Edit {
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    },
}

#[derive(Debug)]
pub struct SheetMeta {
    pub title: String,
    pub pending: Option<PendingHubCall>,
    pub error: Option<String>,
}

impl SheetMeta {
    pub fn new(title: String) -> Self {
        Self {
            title,
            pending: None,
            error: None,
        }
    }

    pub fn poll_mcp_edit(&mut self, ui: &mut Ui<'_>) -> Option<(String, bool)> {
        let res = self.pending.as_mut()?.poll(ui)?;
        self.pending = None;
        match res {
            Ok(Response::Added(msg)) => Some((msg, false)),
            Ok(_) => Some(("MCPs 设置已更新".into(), false)),
            Err(err) => {
                self.error = Some(err);
                None
            }
        }
    }

    pub fn dispatch(
        &mut self,
        tx: Option<&UnboundedSender<Command>>,
        req: Request,
        offline_msg: &'static str,
    ) -> Option<(String, bool)> {
        if let Some(sender) = tx {
            self.error = None;
            self.pending = Some(PendingHubCall::start(sender, req));
            None
        } else {
            self.error = Some(offline_msg.into());
            Some((offline_msg.into(), true))
        }
    }
}

pub struct SingleKeySheetState {
    pub meta: SheetMeta,
    pub mode: KeySheetMode,
    pub label: String,
    pub secret: String,
    pub weight: String,
    pub priority: String,
    pub done: Option<String>,
}

impl fmt::Debug for SingleKeySheetState {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SingleKeySheetState")
            .field("meta", &self.meta)
            .field("mode", &self.mode)
            .field("label", &self.label)
            .field("secret", &"<redacted>")
            .field("weight", &self.weight)
            .field("priority", &self.priority)
            .field("done", &self.done)
            .finish()
    }
}

#[derive(Debug)]
pub struct McpServerEditSheetState {
    pub meta: SheetMeta,
    pub server: McpServerInfo,
    pub form: DeclActionFormState,
    pub secrets: Vec<SecretRowDraft>,
    pub oauth_secret: OAuthClientSecretDraft,
    pub confirm_delete: bool,
}

#[derive(Debug, Default)]
pub struct KeySheetHost {
    pub single_key: Option<SingleKeySheetState>,
    pub mcp_edit: Option<McpServerEditSheetState>,
}

impl KeySheetHost {
    pub fn open_add_key(&mut self, plugin: String, pool: String, title: String) {
        self.single_key = Some(SingleKeySheetState {
            meta: SheetMeta::new(title),
            mode: KeySheetMode::Add { plugin, pool },
            label: "default".into(),
            secret: String::new(),
            weight: "1".into(),
            priority: "0".into(),
            done: None,
        });
    }

    pub fn open_edit_key(
        &mut self,
        plugin: String,
        pool: String,
        key: PoolKeyStatus,
    ) {
        self.single_key = Some(SingleKeySheetState {
            meta: SheetMeta::new(format!("修改密钥 · {pool}")),
            label: key.label.clone(),
            secret: String::new(),
            weight: key.weight.to_string(),
            priority: key.priority.to_string(),
            mode: KeySheetMode::Edit { plugin, pool, key },
            done: None,
        });
    }

    pub fn open_mcp_edit(
        &mut self,
        server: McpServerInfo,
        describe: Option<&PluginUiDescribe>,
    ) {
        let is_stdio = server.command.is_some();
        let secrets = if is_stdio {
            server
                .env
                .iter()
                .map(|item| SecretRowDraft {
                    name: item.name.clone(),
                    secret: String::new(),
                    bearer: false,
                    existing_pool: Some(item.pool.clone()),
                    existing_mask: item.keys.first().map(|k| k.masked.clone()),
                })
                .collect()
        } else {
            server
                .auth_headers
                .iter()
                .map(|h| SecretRowDraft {
                    name: h.name.clone(),
                    secret: String::new(),
                    bearer: h.bearer,
                    existing_pool: Some(h.pool.clone()),
                    existing_mask: h.keys.first().map(|k| k.masked.clone()),
                })
                .collect()
        };

        let mut initial = Map::new();
        initial.insert("label".into(), json!(server.label));
        initial.insert("url".into(), json!(server.url));
        initial.insert(
            "command".into(),
            json!(server.command.clone().unwrap_or_default()),
        );
        initial.insert("args".into(), json!(server.args));
        if !is_stdio {
            seed_oauth_edit_initial(&server, &mut initial);
        }
        let mut context = Map::new();
        context.insert(
            "transport".into(),
            json!(if is_stdio { "stdio" } else { "http" }),
        );
        context.insert("id".into(), json!(server.id));

        let inputs = describe
            .and_then(|d| find_action(d, ACTION_EDIT_MCP))
            .map(|a| a.inputs.as_slice())
            .unwrap_or(&[]);
        let mut form = DeclActionFormState::from_inputs(inputs, &initial, context);
        
        form.text
            .entry("label".into())
            .or_insert_with(|| server.label.clone());
        form.text
            .entry("url".into())
            .or_insert_with(|| server.url.clone());
        form.text
            .entry("command".into())
            .or_insert_with(|| server.command.clone().unwrap_or_default());
        form.text
            .entry("args".into())
            .or_insert_with(|| server.args.join("\n"));
        if !is_stdio {
            seed_oauth_edit_form(&server, &mut form);
        }

        self.mcp_edit = Some(McpServerEditSheetState {
            meta: SheetMeta::new(format!("编辑 MCPs · {}", server.label)),
            server,
            form,
            secrets,
            oauth_secret: OAuthClientSecretDraft::default(),
            confirm_delete: false,
        });
    }

    pub fn close_mcp_edit(&mut self, _ui: &mut Ui<'_>) {
        self.mcp_edit = None;
    }

    pub fn clear_all(&mut self) {
        self.single_key = None;
        self.mcp_edit = None;
    }

    pub fn has_open_sheet(&self) -> bool {
        self.single_key.is_some() || self.mcp_edit.is_some()
    }

    pub fn has_mcp_edit(&self) -> bool {
        self.mcp_edit.is_some()
    }
}
