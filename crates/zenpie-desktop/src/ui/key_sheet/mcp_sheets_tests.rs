use serde_json::json;
use zenpie_api::{McpServerEnvInfo, McpServerInfo, PoolKeyStatus};
use zenpie_decl::{ActionSpec, ActionStyle, FieldKind, FieldSpec, PluginUiDescribe, VisibleWhen};

use super::{KeySheetHost, SecretRowDraft, build_mcp_prepare_payload, next_default_env_name};
use crate::shell::PageId;
use crate::tokens::ThemeMode;
use crate::ui::ShellView;
use crate::ui::state::LiveMatrix;

fn mcp_hub_edit_describe() -> PluginUiDescribe {
    PluginUiDescribe {
        actions: vec![ActionSpec {
            id: "edit_mcp_server".into(),
            label: "编辑 MCP 服务".into(),
            description: None,
            style: ActionStyle::Primary,
            confirm: None,
            inputs: vec![
                FieldSpec {
                    key: "label".into(),
                    label: "显示名称".into(),
                    description: None,
                    kind: FieldKind::Text,
                    required: true,
                    default: None,
                    placeholder: None,
                    group: None,
                    visible_when: None,
                    advanced: false,
                },
                FieldSpec {
                    key: "url".into(),
                    label: "服务地址".into(),
                    description: None,
                    kind: FieldKind::Text,
                    required: true,
                    default: None,
                    placeholder: None,
                    group: None,
                    visible_when: Some(VisibleWhen {
                        field: "transport".into(),
                        equals: json!("http"),
                    }),
                    advanced: false,
                },
                FieldSpec {
                    key: "command".into(),
                    label: "启动命令".into(),
                    description: None,
                    kind: FieldKind::Text,
                    required: true,
                    default: None,
                    placeholder: None,
                    group: None,
                    visible_when: Some(VisibleWhen {
                        field: "transport".into(),
                        equals: json!("stdio"),
                    }),
                    advanced: false,
                },
                FieldSpec {
                    key: "args".into(),
                    label: "启动参数".into(),
                    description: None,
                    kind: FieldKind::StringList,
                    required: false,
                    default: None,
                    placeholder: None,
                    group: None,
                    visible_when: Some(VisibleWhen {
                        field: "transport".into(),
                        equals: json!("stdio"),
                    }),
                    advanced: false,
                },
            ],
        }],
        ..PluginUiDescribe::default()
    }
}

fn sample_stdio_server() -> McpServerInfo {
    McpServerInfo {
        plugin_id: "mcp-hub".into(),
        id: "computer-use".into(),
        label: "Computer Use".into(),
        url: String::new(),
        command: Some("uvx".into()),
        args: vec!["mcp-server".into(), "--profile".into(), "default".into()],
        env: vec![McpServerEnvInfo {
            name: "API_KEY".into(),
            pool: "mcp-computer-use-env-0".into(),
            keys: vec![PoolKeyStatus {
                id: 1,
                label: "API_KEY".into(),
                masked: "sk-****99".into(),
                health: "healthy".into(),
                weight: 1,
                priority: 0,
                cooldown_secs: None,
            }],
        }],
        auth_pool: None,
        auth_headers: Vec::new(),
        source: None,
        canonical_slug: None,
        oauth: None,
    }
}

#[test]
fn plugin_driven_stdio_edit_sheet_handles_visible_when_and_encrypted_env_crud() {
    let desc = mcp_hub_edit_describe();
    let inputs = &desc.actions[0].inputs;
    let mut host = KeySheetHost::default();
    host.open_mcp_edit(sample_stdio_server(), Some(&desc));
    let st = host.mcp_edit.as_mut().expect("opened");

    // VisibleWhen driven by fixed context {"transport": "stdio"}: url hidden, command/args visible
    assert!(!st.form.is_visible(&inputs[1], inputs));
    assert!(st.form.is_visible(&inputs[2], inputs));
    assert!(st.form.is_visible(&inputs[3], inputs));

    // 1. Preserve existing secret untouched when editing label/args
    st.form
        .text
        .insert("label".into(), "Computer Use v2".into());
    st.form
        .text
        .insert("args".into(), "mcp-server\n--profile\nprod value".into());
    let (values, secrets) = build_mcp_prepare_payload(st, inputs).expect("keep existing");
    assert_eq!(values["transport"], json!("stdio"));
    assert_eq!(values["label"], json!("Computer Use v2"));
    assert_eq!(values["command"], json!("uvx"));
    assert_eq!(
        values["args"],
        json!(["mcp-server", "--profile", "prod value"])
    );
    assert!(!values.contains_key("url"));
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].name, "API_KEY");
    assert_eq!(
        secrets[0].existing_pool.as_deref(),
        Some("mcp-computer-use-env-0")
    );
    assert_eq!(secrets[0].secret, None);
    assert_eq!(secrets[0].metadata_json()["keep_existing"], json!(true));

    // 2. Rotate existing secret while preserving spaces; Debug redacts secret
    st.secrets[0].secret = "rotated secret value".into();
    let (_, rotated) = build_mcp_prepare_payload(st, inputs).expect("rotate");
    assert_eq!(rotated[0].secret.as_deref(), Some("rotated secret value"));
    assert_eq!(rotated[0].metadata_json()["has_value"], json!(true));
    let dbg = format!("{:?}", st.secrets[0]);
    assert!(!dbg.contains("rotated secret value"));
    assert!(dbg.contains("<redacted>"));

    // 3. New env var uses non-colliding default name & requires value
    let next_name = next_default_env_name(&st.secrets);
    assert_eq!(next_name, "API_KEY_2");
    st.secrets.push(SecretRowDraft {
        name: next_name,
        secret: String::new(),
        bearer: false,
        existing_pool: None,
        existing_mask: None,
    });
    assert!(build_mcp_prepare_payload(st, inputs).is_err());

    // 4. Existing pool with missing mask cannot be left blank
    st.secrets.truncate(1);
    st.secrets[0].secret.clear();
    st.secrets[0].existing_mask = None;
    assert!(build_mcp_prepare_payload(st, inputs).is_err());

    // 5. Deleting all env vars produces empty secrets list
    st.secrets.clear();
    let (_, cleared) = build_mcp_prepare_payload(st, inputs).expect("clear env");
    assert!(cleared.is_empty());
}

#[test]
fn open_mcp_server_editor_blocks_when_mcp_hub_is_not_installed() {
    let (mut live, _rx) = LiveMatrix::new_for_test();
    live.mcp_enabled = false;
    let mut shell = ShellView::new(PageId::Mcp, ThemeMode::Light, false);
    shell.capabilities.clear();
    shell.live = Some(live);

    shell.open_mcp_server_editor(sample_stdio_server());
    assert!(
        shell.models_ui.key_sheets.mcp_edit.is_none(),
        "MCP edit sheet must stay blocked when mcp-hub is not installed"
    );
}
