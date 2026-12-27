use std::sync::Arc;

use zenpie_api::{
    ApplyUpdateResult, BatchUpdateFailedItem, BatchUpdateReviewItem, CacheMode, PluginUpdateStatus,
    SafeBatchUpdateResult,
};
use zenpie_host::discovery::InstallState;

use crate::gateway::{GatewayError, Shared};

pub(crate) async fn run_safe_batch_update(
    s: &Arc<Shared>,
) -> Result<SafeBatchUpdateResult, GatewayError> {
    let mut applied = Vec::new();
    let mut needs_individual_review = Vec::new();
    let mut failed = Vec::new();
    let updates = s.check_updates_unified(CacheMode::ForceRefresh).await?;
    for status in updates {
        let PluginUpdateStatus::UpdateAvailable { id, latest, .. } = status else {
            continue;
        };
        let now = zenpie_x::now_unix_secs();
        if InstallState::is_auto_update_suppressed(&s.dirs.data, &id, &latest, now) {
            continue;
        }
        match s.preview_unified(&id, None).await {
            Ok(diff) => {
                if diff.requires_individual_confirmation || diff.kind_escalated {
                    s.discard_staged_unified(&id);
                    InstallState::record_auto_update_manual_review(&s.dirs.data, &id, &latest);
                    needs_individual_review.push(BatchUpdateReviewItem {
                        id,
                        version: latest,
                        reason: "需要确认新增权限或插件类型变化".into(),
                    });
                } else {
                    match s
                        .apply_staged_unified(&id, &diff.new_combined_sha256, None)
                        .await
                    {
                        Ok(res) => {
                            let ok = res
                                .get("applied")
                                .and_then(serde_json::Value::as_bool)
                                .unwrap_or(false);
                            let item = ApplyUpdateResult {
                                applied: ok,
                                id: Some(id.clone()),
                                version: res
                                    .get("version")
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_string),
                                rolled_back: res
                                    .get("rolled_back")
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_string),
                                reason: res
                                    .get("reason")
                                    .and_then(serde_json::Value::as_str)
                                    .map(str::to_string),
                            };
                            if ok {
                                InstallState::clear_auto_update_suppression(&s.dirs.data, &id);
                            } else {
                                InstallState::record_auto_update_failure(
                                    &s.dirs.data,
                                    &id,
                                    &latest,
                                    now,
                                );
                            }
                            applied.push(item);
                        }
                        Err(e) => {
                            InstallState::record_auto_update_failure(
                                &s.dirs.data,
                                &id,
                                &latest,
                                now,
                            );
                            failed.push(BatchUpdateFailedItem {
                                id,
                                error: e.to_string(),
                            });
                        }
                    }
                }
            }
            Err(e) => {
                InstallState::record_auto_update_failure(&s.dirs.data, &id, &latest, now);
                failed.push(BatchUpdateFailedItem {
                    id,
                    error: e.to_string(),
                });
            }
        }
    }
    Ok(SafeBatchUpdateResult {
        applied,
        needs_individual_review,
        failed,
    })
}
