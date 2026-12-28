use std::sync::Arc;

use zenpie_api::PluginState;
use zenpie_x::json::{Value, json};

use crate::gateway::Shared;

pub(crate) async fn install_recommended_plugins(s: &Arc<Shared>, ids: &[String]) -> Value {
    let mut installed = Vec::new();
    let mut failed = Vec::new();
    let existing = s.plugin_infos();
    for id in ids {
        let trimmed = id.trim();
        if trimmed.is_empty() {
            continue;
        }
        if existing
            .iter()
            .any(|p| p.id == trimmed && matches!(p.state, PluginState::Active { .. }))
        {
            continue;
        }
        match s.preview_unified(trimmed, None).await {
            Ok(diff) => {
                let sha = diff.new_combined_sha256.clone();
                let enable = diff.from_version.is_none().then_some(true);
                match s.apply_staged_unified(&diff.id, &sha, enable).await {
                    Ok(res) if res.get("applied").and_then(Value::as_bool) == Some(true) => {
                        installed.push(diff.id);
                    }
                    Ok(res) => {
                        let reason = res
                            .get("reason")
                            .and_then(Value::as_str)
                            .unwrap_or("应用失败")
                            .to_string();
                        failed.push(json!({"id": trimmed, "error": reason}));
                    }
                    Err(e) => {
                        s.discard_staged_unified(&diff.id);
                        failed.push(json!({"id": trimmed, "error": e.to_string()}));
                    }
                }
            }
            Err(e) => {
                failed.push(json!({"id": trimmed, "error": e.to_string()}));
            }
        }
    }
    json!({"ok": failed.is_empty(), "installed": installed, "failed": failed})
}
