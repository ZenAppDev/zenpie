use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::{get, post};
use tokio::sync::watch;
use zenpie_agent::skills_discovery::{RepositorySkills, Review};
use zenpie_api::{
    AdoptExternalSkillRequest, AdoptExternalSkillResult, ExternalSkill,
    ExternalSkillCleanupRequest, ImportSkillFilesRequest, RepositorySkillsDto, SearchPage,
    SkillFindingDto, SkillReviewDto, SkillsBatchInstallRequest, SkillsBatchInstallResponse,
    SkillsConfirmRequest, SkillsDiscoverRequest, SkillsReviewRequest, SkillsSafeUpdateResponse,
    SkillsSearchRequest, SkillsSummariesRequest, SkillsWarningsRequest, paths,
};
use zenpie_x::json::{Value, json};

use super::Shared;
use super::admin::{AdminError, AdminResult};
use super::state::PeerLocality;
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

pub(crate) fn admin_routes() -> Router<Arc<Shared>> {
    Router::new()
        .route(paths::SKILLS_EXTERNAL, get(scan_external))
        .route(paths::SKILLS_EXTERNAL_ADOPT, post(adopt_external))
        .route(paths::SKILLS_EXTERNAL_CLEANUP, post(cleanup_external))
        .route(paths::SKILLS_IMPORT_FILES, post(import_skill_files))
        .route(paths::SKILLS_SEARCH, post(search_skills))
        .route(paths::SKILLS_DISCOVER, post(discover_skills))
        .route(paths::SKILLS_REVIEW, post(review_skill))
        .route(paths::SKILLS_CONFIRM, post(confirm_skill))
        .route(paths::SKILLS_BATCH_INSTALL, post(batch_install_skills))
        .route(paths::SKILLS_WARNINGS, post(skill_warnings))
        .route(paths::SKILLS_SUMMARIES, post(skill_summaries))
        .route(paths::SKILLS_UPDATE_SAFE, post(update_safe_skills))
}

async fn scan_external(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
) -> AdminResult<Vec<ExternalSkill>> {
    let host = s.require_local_host(peer)?;
    let res = tokio::task::spawn_blocking(move || host.scan_external_skills())
        .await
        .map_err(|e| {
            AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string())
        })?;
    res.map(Json).map_err(host_err)
}

async fn adopt_external(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<AdoptExternalSkillRequest>,
) -> AdminResult<AdoptExternalSkillResult> {
    let host = s.require_local_host(peer)?;
    let out = tokio::task::spawn_blocking(move || host.adopt_external_skill(req))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(host_err)?;
    s.emit("skills.changed", json!({"adopted": out.id}));
    Ok(Json(out))
}

async fn import_skill_files(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<ImportSkillFilesRequest>,
) -> AdminResult<AdoptExternalSkillResult> {
    let host = s.require_local_host(peer)?;
    let out = tokio::task::spawn_blocking(move || host.import_skill_files(req))
        .await
        .map_err(|e| AdminError::new(StatusCode::INTERNAL_SERVER_ERROR, "io_error", e.to_string()))?
        .map_err(host_err)?;
    s.emit("skills.changed", json!({"adopted": out.id}));
    Ok(Json(out))
}

async fn cleanup_external(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<ExternalSkillCleanupRequest>,
) -> AdminResult<Value> {
    let host = s.require_local_host(peer)?;
    let res = tokio::task::spawn_blocking(move || match req {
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
    Ok(Json(val))
}

async fn search_skills(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SkillsSearchRequest>,
) -> AdminResult<Option<SearchPage>> {
    let host = s.require_local_host(peer)?;
    let page = host
        .search_skills(&req.query, req.force)
        .await
        .map_err(host_err)?;
    Ok(Json(page))
}

async fn discover_skills(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SkillsDiscoverRequest>,
) -> AdminResult<RepositorySkillsDto> {
    let host = s.require_local_host(peer)?;
    let repo = host
        .discover_skills(&req.repository, req.skill.as_deref())
        .await
        .map_err(host_err)?;
    let dto = RepositorySkillsDto {
        session_id: String::new(),
        repository: repo.repository(),
        commit: repo.commit().to_string(),
        candidates: repo.candidates().to_vec(),
    };
    let sid = s.skills_sessions.insert_discovery(Arc::new(repo));
    Ok(Json(RepositorySkillsDto {
        session_id: sid,
        ..dto
    }))
}

async fn review_skill(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SkillsReviewRequest>,
) -> AdminResult<SkillReviewDto> {
    let host = s.require_local_host(peer)?;
    let repo = s
        .skills_sessions
        .get_discovery(&req.discovery_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "技能发现会话已过期，请重新扫描仓库",
            )
        })?;
    let review = host
        .review_skill(&repo, &req.path)
        .await
        .map_err(host_err)?;
    let arc_rev = Arc::new(review);
    let sid = s.skills_sessions.insert_review(Arc::clone(&arc_rev));
    Ok(Json(review_to_dto(sid, &arc_rev)))
}

async fn confirm_skill(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SkillsConfirmRequest>,
) -> AdminResult<Value> {
    let host = s.require_local_host(peer)?;
    let review = s
        .skills_sessions
        .get_review(&req.review_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "技能审阅会话已过期，请重新审阅",
            )
        })?;
    let plugin = req
        .plugin
        .clone()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| host.active_skills_plugin())
        .ok_or_else(|| host_err("尚未启用 Skills 总控插件"))?;
    let name = host
        .install_skill(&plugin, &review, req.agents)
        .map_err(host_err)?;
    s.skills_sessions.remove_review(&req.review_id);
    s.emit("skills.changed", json!({"installed": name}));
    Ok(Json(json!({"ok": true, "id": name})))
}

async fn batch_install_skills(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SkillsBatchInstallRequest>,
) -> AdminResult<SkillsBatchInstallResponse> {
    let host = s.require_local_host(peer)?;
    let repo = s
        .skills_sessions
        .get_discovery(&req.discovery_id)
        .ok_or_else(|| {
            AdminError::new(
                StatusCode::NOT_FOUND,
                "not_found",
                "技能发现会话已过期，请重新扫描仓库",
            )
        })?;
    let plugin = req
        .plugin
        .clone()
        .filter(|p| !p.trim().is_empty())
        .or_else(|| host.active_skills_plugin())
        .ok_or_else(|| host_err("尚未启用 Skills 总控插件"))?;
    let mut installed = Vec::new();
    let mut failed = Vec::new();
    for path in req.paths {
        match host.review_skill(&repo, &path).await {
            Ok(review) => match host.install_skill(&plugin, &review, req.agents.clone()) {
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
    Ok(Json(SkillsBatchInstallResponse { installed, failed }))
}

async fn skill_warnings(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SkillsWarningsRequest>,
) -> AdminResult<BTreeMap<String, Vec<String>>> {
    let host = s.require_local_host(peer)?;
    let Some(repo) = s.skills_sessions.get_discovery(&req.discovery_id) else {
        return Ok(Json(BTreeMap::new()));
    };
    Ok(Json(host.skill_warnings(&repo, &req.skills).await))
}

async fn skill_summaries(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
    Json(req): Json<SkillsSummariesRequest>,
) -> AdminResult<BTreeMap<String, String>> {
    let host = s.require_local_host(peer)?;
    let Some(repo) = s.skills_sessions.get_discovery(&req.discovery_id) else {
        return Ok(Json(BTreeMap::new()));
    };
    Ok(Json(host.skill_summaries(&repo, &req.paths).await))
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

async fn update_safe_skills(
    State(s): State<Arc<Shared>>,
    peer: PeerLocality,
) -> AdminResult<SkillsSafeUpdateResponse> {
    let host = s.require_local_host(peer)?;
    Ok(Json(run_skills_safe_update(&s, host, false).await?))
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
