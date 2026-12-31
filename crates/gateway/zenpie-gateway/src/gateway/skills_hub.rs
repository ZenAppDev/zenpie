use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::http::StatusCode;
use tokio::sync::watch;
use zenpie_agent::skills_discovery::{RepositorySkills, Review};
use zenpie_api::{
    AdoptExternalSkillRequest, ExternalSkillCleanupRequest, ImportSkillFilesRequest,
    RepositorySkillsDto, SkillFindingDto, SkillReviewDto, SkillsBatchInstallRequest,
    SkillsBatchInstallResponse, SkillsConfirmRequest, SkillsDiscoverRequest, SkillsReviewRequest,
    SkillsSafeUpdateResponse, SkillsSearchRequest, SkillsSummariesRequest, SkillsWarningsRequest,
};
use zenpie_x::json::json;

use super::Shared;
use super::admin::AdminError;
use super::admin::rpc::{DispatchMatch, RpcRequest, RpcResult, finish_admin};
use crate::gateway::Json;

const MAX_CACHED_SESSIONS: usize = 32;

#[derive(Default)]
pub(crate) struct SkillsSessionStore {
    discoveries: Mutex<std::collections::VecDeque<(String, Arc<RepositorySkills>)>>,
    reviews: Mutex<std::collections::VecDeque<(String, Arc<Review>)>>,
}

impl SkillsSessionStore {
    pub(crate) fn new() -> Self {
        Self::default()
    }

    fn new_id(prefix: &str) -> String {
        let mut buf = [0u8; 8];
        let _ = zenpie_x::crypto::random_bytes(&mut buf);
        format!("{prefix}-{}", zenpie_x::crypto::hex_lower(&buf))
    }

    fn insert_discovery(&self, repo: Arc<RepositorySkills>) -> String {
        let id = Self::new_id("disc");
        let mut queue = self
            .discoveries
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        while queue.len() >= MAX_CACHED_SESSIONS {
            queue.pop_front();
        }
        queue.push_back((id.clone(), repo));
        id
    }

    fn get_discovery(&self, id: &str) -> Option<Arc<RepositorySkills>> {
        self.discoveries
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .rev()
            .find(|(k, _)| k == id)
            .map(|(_, v)| Arc::clone(v))
    }

    fn insert_review(&self, rev: Arc<Review>) -> String {
        let id = Self::new_id("rev");
        let mut queue = self.reviews.lock().unwrap_or_else(PoisonError::into_inner);
        while queue.len() >= MAX_CACHED_SESSIONS {
            queue.pop_front();
        }
        queue.push_back((id.clone(), rev));
        id
    }

    fn get_review(&self, id: &str) -> Option<Arc<Review>> {
        self.reviews
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .rev()
            .find(|(k, _)| k == id)
            .map(|(_, v)| Arc::clone(v))
    }

    fn remove_review(&self, id: &str) {
        self.reviews
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retain(|(k, _)| k != id);
    }
}

fn host_err(e: impl std::fmt::Display) -> AdminError {
    AdminError::new(StatusCode::BAD_REQUEST, "skill_error", e.to_string())
}

fn review_to_dto(session_id: String, review: &Review) -> SkillReviewDto {
    let mut files = BTreeMap::new();
    for p in review.paths() {
        if let Some(content) = review.file(p) {
            files.insert(p.to_string(), content.to_string());
        }
    }
    SkillReviewDto {
        session_id,
        name: review.name().to_string(),
        subpath: review.subpath().to_string(),
        commit: review.commit().to_string(),
        sha256: review.sha256().to_string(),
        paths: review.paths().map(str::to_string).collect(),
        findings: review
            .findings()
            .iter()
            .map(|f| SkillFindingDto {
                path: f.path.clone(),
                line: f.line,
                reason: f.reason.to_string(),
            })
            .collect(),
        files,
    }
}

#[inline(never)]
pub(crate) async fn dispatch_admin(method: &str, segs: &[&str], req: &RpcRequest) -> DispatchMatch {
    match segs {
        ["skills", "external"] => match method {
            "GET" => DispatchMatch::Handled(scan_external(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "external", "adopt"] => match method {
            "POST" => DispatchMatch::Handled(adopt_external(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "external", "cleanup"] => match method {
            "POST" => DispatchMatch::Handled(cleanup_external(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "import-files"] => match method {
            "POST" => DispatchMatch::Handled(import_skill_files(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "search"] => match method {
            "POST" => DispatchMatch::Handled(search_skills(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "discover"] => match method {
            "POST" => DispatchMatch::Handled(discover_skills(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "review"] => match method {
            "POST" => DispatchMatch::Handled(review_skill(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "confirm"] => match method {
            "POST" => DispatchMatch::Handled(confirm_skill(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "batch-install"] => match method {
            "POST" => DispatchMatch::Handled(batch_install_skills(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "warnings"] => match method {
            "POST" => DispatchMatch::Handled(skill_warnings(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "summaries"] => match method {
            "POST" => DispatchMatch::Handled(skill_summaries(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        ["skills", "update-safe"] => match method {
            "POST" => DispatchMatch::Handled(update_safe_skills(req).await),
            _ => DispatchMatch::MethodNotAllowed,
        },
        _ => DispatchMatch::NotFound,
    }
}

async fn scan_external(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let res = tokio::task::spawn_blocking(move || host.scan_external_skills())
        .await
        .map_err(|e| {
            AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
        })?;
    finish_admin(res.map(Json).map_err(host_err))
}

async fn adopt_external(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: AdoptExternalSkillRequest = req.json()?;
    let out = tokio::task::spawn_blocking(move || host.adopt_external_skill(body))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(host_err)?;
    s.emit("skills.changed", json!({"adopted": out.id}));
    finish_admin(Ok(Json(out)))
}

async fn import_skill_files(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: ImportSkillFilesRequest = req.json()?;
    let out = tokio::task::spawn_blocking(move || host.import_skill_files(body))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(host_err)?;
    s.emit("skills.changed", json!({"adopted": out.id}));
    finish_admin(Ok(Json(out)))
}

async fn cleanup_external(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: ExternalSkillCleanupRequest = req.json()?;
    let res = tokio::task::spawn_blocking(move || match body {
        ExternalSkillCleanupRequest::RemoveBrokenLink { path } => host
            .remove_broken_external_link(&path)
            .map(|_| json!({"ok": true})),
        ExternalSkillCleanupRequest::RemoveInvalidLocal { path } => host
            .remove_invalid_local_skill(&path)
            .map(|_| json!({"ok": true})),
        ExternalSkillCleanupRequest::DeleteExternal { paths, .. } => host
            .remove_external_skill(&paths)
            .map(|n| json!({"ok": true, "removed": n})),
    })
    .await
    .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?;
    let val = res.map_err(host_err)?;
    s.emit("skills.changed", json!({"cleanup": true}));
    finish_admin(Ok(Json(val)))
}

async fn search_skills(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: SkillsSearchRequest = req.json()?;
    let page = host
        .search_skills(&body.query, body.force)
        .await
        .map_err(host_err)?;
    finish_admin(Ok(Json(page)))
}

async fn discover_skills(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: SkillsDiscoverRequest = req.json()?;
    let repo = host
        .discover_skills(&body.repository, body.skill.as_deref())
        .await
        .map_err(host_err)?;
    let dto = RepositorySkillsDto {
        session_id: String::new(),
        repository: repo.repository(),
        commit: repo.commit().to_string(),
        candidates: repo.candidates().to_vec(),
    };
    let sid = s.skills_sessions.insert_discovery(Arc::new(repo));
    finish_admin(Ok(Json(RepositorySkillsDto {
        session_id: sid,
        ..dto
    })))
}

async fn review_skill(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: SkillsReviewRequest = req.json()?;
    let repo = s
        .skills_sessions
        .get_discovery(&body.discovery_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "技能发现会话已过期，请重新扫描仓库",
            )
        })?;
    let review = host
        .review_skill(&repo, &body.path)
        .await
        .map_err(host_err)?;
    let arc_rev = Arc::new(review);
    let sid = s.skills_sessions.insert_review(Arc::clone(&arc_rev));
    finish_admin(Ok(Json(review_to_dto(sid, &arc_rev))))
}

async fn confirm_skill(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: SkillsConfirmRequest = req.json()?;
    let review = s
        .skills_sessions
        .get_review(&body.review_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "技能审阅会话已过期，请重新审阅",
            )
        })?;
    let plugin = body
        .plugin
        .clone()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| host.active_skills_plugin())
        .ok_or_else(|| host_err("尚未启用 Skills 总控插件"))?;
    let name = host
        .install_skill(&plugin, &review, body.agents)
        .map_err(host_err)?;
    s.skills_sessions.remove_review(&body.review_id);
    s.emit("skills.changed", json!({"installed": name}));
    finish_admin(Ok(Json(json!({"ok": true, "id": name}))))
}

async fn batch_install_skills(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: SkillsBatchInstallRequest = req.json()?;
    let repo = s
        .skills_sessions
        .get_discovery(&body.discovery_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "技能发现会话已过期，请重新扫描仓库",
            )
        })?;
    let plugin = body
        .plugin
        .clone()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| host.active_skills_plugin())
        .ok_or_else(|| host_err("尚未启用 Skills 总控插件"))?;
    let mut installed = Vec::new();
    let mut failed = Vec::new();
    for path in body.paths {
        match host.review_skill(&repo, &path).await {
            Ok(review) => match host.install_skill(&plugin, &review, body.agents.clone()) {
                Ok(name) => installed.push(name),
                Err(e) => failed.push(format!("{path}: {e}")),
            },
            Err(e) => failed.push(format!("{path}: {e}")),
        }
    }
    if !installed.is_empty() {
        s.emit(
            "skills.changed",
            json!({"batch_installed": installed.len()}),
        );
    }
    finish_admin(Ok(Json(SkillsBatchInstallResponse { installed, failed })))
}

async fn skill_warnings(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: SkillsWarningsRequest = req.json()?;
    let Some(repo) = s.skills_sessions.get_discovery(&body.discovery_id) else {
        let empty: BTreeMap<String, Vec<String>> = BTreeMap::new();
        return finish_admin(Ok(Json(empty)));
    };
    finish_admin(Ok(Json(host.skill_warnings(&repo, &body.skills).await)))
}

async fn skill_summaries(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    let body: SkillsSummariesRequest = req.json()?;
    let Some(repo) = s.skills_sessions.get_discovery(&body.discovery_id) else {
        let empty: BTreeMap<String, String> = BTreeMap::new();
        return finish_admin(Ok(Json(empty)));
    };
    finish_admin(Ok(Json(host.skill_summaries(&repo, &body.paths).await)))
}

const INITIAL_SKILLS_SYNC_DELAY: Duration = Duration::from_secs(25);
const PERIODIC_SKILLS_SYNC_INTERVAL: Duration = Duration::from_secs(30 * 60);

async fn run_skills_safe_update(
    s: &Arc<Shared>,
    host: Arc<zenpie_agent::LocalHost>,
    background: bool,
) -> Result<SkillsSafeUpdateResponse, AdminError> {
    let _guard = if background {
        match s.skills_update_lock.try_lock() {
            Ok(g) => g,
            Err(_) => return Ok(SkillsSafeUpdateResponse::default()),
        }
    } else {
        s.skills_update_lock.lock().await
    };
    let res = host.update_skills_safe().await.map_err(host_err)?;
    if !res.bound.is_empty() || !res.updated.is_empty() {
        s.emit(
            "skills.changed",
            json!({
                "bound": res.bound.len(),
                "updated": res.updated.len(),
            }),
        );
    }
    Ok(res)
}

async fn update_safe_skills(req: &RpcRequest) -> RpcResult {
    let s = req.shared();
    let host = s.require_local_host(req.peer_locality)?;
    finish_admin(Ok(Json(run_skills_safe_update(&s, host, false).await?)))
}

async fn wait_shutdown(rx: &mut watch::Receiver<bool>) {
    let _ = rx.wait_for(|stop| *stop).await;
}

async fn run_background_skills_sync_pass(shared: &Arc<Shared>) {
    if !shared.local_host_enabled
        || shared.safe_mode
        || !shared.ota.sync_prefs_from_disk().auto_update_skills
    {
        return;
    }
    let Some(host) = shared.local_host.clone() else {
        return;
    };
    if let Err(e) = run_skills_safe_update(shared, host, true).await {
        tracing::debug!(error = ?e, "background skills auto-update failed");
    }
}

pub(crate) async fn background_skills_sync_loop(
    shared: Arc<Shared>,
    mut shutdown: watch::Receiver<bool>,
) {
    let mut tick = tokio::time::interval_at(
        tokio::time::Instant::now() + INITIAL_SKILLS_SYNC_DELAY,
        PERIODIC_SKILLS_SYNC_INTERVAL,
    );
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = wait_shutdown(&mut shutdown) => break,
            _ = tick.tick() => {
                run_background_skills_sync_pass(&shared).await;
            }
            () = shared.skills_sync_wake.notified() => {
                run_background_skills_sync_pass(&shared).await;
            }
        }
    }
}
