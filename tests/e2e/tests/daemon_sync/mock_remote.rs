use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::StatusCode;
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{Value, json};
use zenpie_desktop::client::AdminClient;
use zenpie_e2e::{GuestVariant, PluginSpec, guest_wasm};
use zenpie_host::{Activation, Slot};

fn b64_encode(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (u32::from(c[0]) << 16)
            | (u32::from(*c.get(1).unwrap_or(&0)) << 8)
            | u32::from(*c.get(2).unwrap_or(&0));
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    let val = |b: u8| -> Option<u32> {
        Some(match b {
            b'A'..=b'Z' => b - b'A',
            b'a'..=b'z' => b - b'a' + 26,
            b'0'..=b'9' => b - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let bytes: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if !bytes.len().is_multiple_of(4) {
        return Err("invalid base64 length".into());
    }
    let mut out = Vec::with_capacity(bytes.len() / 4 * 3);
    for chunk in bytes.chunks(4) {
        let pad = chunk.iter().rev().take_while(|b| **b == b'=').count();
        let mut n = 0u32;
        for (i, b) in chunk.iter().enumerate() {
            let v = if *b == b'=' {
                0
            } else {
                val(*b).ok_or_else(|| "invalid base64 char".to_string())?
            };
            n |= v << (18 - 6 * i);
        }
        let all = [(n >> 16) as u8, (n >> 8) as u8, n as u8];
        out.extend_from_slice(&all[..3 - pad]);
    }
    Ok(out)
}

#[derive(Default)]
struct RepoInner {
    seq: u64,
    branches: BTreeMap<String, String>,
    branch_counts: BTreeMap<String, u64>,
    commits: BTreeMap<String, BTreeMap<String, Vec<u8>>>,
}

#[derive(Clone)]
pub(crate) struct MockSyncRemote {
    url: String,
    inner: Arc<Mutex<RepoInner>>,
}

impl MockSyncRemote {
    pub(crate) const REPO: &'static str = "e2e/mock-sync";

    pub(crate) async fn start() -> Self {
        let inner = Arc::new(Mutex::new(RepoInner::default()));
        let app = Router::new()
            .route("/check", post(api_check))
            .route("/fetch", post(api_fetch))
            .route("/read-tree", post(api_read_tree))
            .route("/commit-push", post(api_commit_push))
            .with_state(Arc::clone(&inner));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock remote");
        let addr = listener.local_addr().expect("local addr");
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Self {
            url: format!("http://{addr}"),
            inner,
        }
    }

    pub(crate) fn repo(&self) -> String {
        Self::REPO.to_string()
    }

    pub(crate) fn base_url(&self) -> String {
        self.url.clone()
    }

    pub(crate) fn read_tree(&self, branch: &str) -> BTreeMap<String, Vec<u8>> {
        let guard = self.inner.lock().expect("lock");
        let Some(head) = guard.branches.get(branch) else {
            return BTreeMap::new();
        };
        guard.commits.get(head).cloned().unwrap_or_default()
    }

    pub(crate) fn commit_count(&self, branch: &str) -> u64 {
        let guard = self.inner.lock().expect("lock");
        *guard.branch_counts.get(branch).unwrap_or(&0)
    }

    pub(crate) fn push_direct(&self, branch: &str, files: BTreeMap<String, Vec<u8>>) -> String {
        let mut guard = self.inner.lock().expect("lock");
        guard.seq += 1;
        let sha = format!("{:040x}", guard.seq);
        guard.commits.insert(sha.clone(), files);
        guard.branches.insert(branch.to_string(), sha.clone());
        *guard.branch_counts.entry(branch.to_string()).or_insert(0) += 1;
        sha
    }
}

async fn api_check(
    State(state): State<Arc<Mutex<RepoInner>>>,
    Json(req): Json<Value>,
) -> Json<Value> {
    let branch = req
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("main");
    let head = state.lock().expect("lock").branches.get(branch).cloned();
    Json(json!({
        "ok": true,
        "slug": MockSyncRemote::REPO,
        "branch": branch,
        "private": true,
        "head_commit": head,
        "message": "连接成功：Mock 私有仓库",
    }))
}

async fn api_fetch(
    State(state): State<Arc<Mutex<RepoInner>>>,
    Json(req): Json<Value>,
) -> Json<Value> {
    let branch = req
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("main");
    let head = state.lock().expect("lock").branches.get(branch).cloned();
    Json(json!({
        "commit": head,
        "empty": head.is_none(),
    }))
}

async fn api_read_tree(
    State(state): State<Arc<Mutex<RepoInner>>>,
    Json(req): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let commit = req
        .get("commit")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let guard = state.lock().expect("lock");
    let Some(files) = guard.commits.get(commit) else {
        return Err((
            StatusCode::NOT_FOUND,
            Json(json!({"error": format!("commit {commit} not found")})),
        ));
    };
    let mut encoded = serde_json::Map::new();
    for (k, v) in files {
        encoded.insert(k.clone(), Value::String(b64_encode(v)));
    }
    Ok(Json(json!({
        "cached": true,
        "files": Value::Object(encoded),
    })))
}

async fn api_commit_push(
    State(state): State<Arc<Mutex<RepoInner>>>,
    Json(req): Json<Value>,
) -> Result<Json<Value>, (StatusCode, Json<Value>)> {
    let branch = req
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_string();
    let base_commit = req
        .get("base_commit")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty());

    let mut decoded = BTreeMap::new();
    if let Some(obj) = req.get("files").and_then(Value::as_object) {
        for (path, b64_val) in obj {
            let Some(s) = b64_val.as_str() else {
                continue;
            };
            let bytes =
                b64_decode(s).map_err(|e| (StatusCode::BAD_REQUEST, Json(json!({"error": e}))))?;
            decoded.insert(path.clone(), bytes);
        }
    }

    let mut guard = state.lock().expect("lock");
    let current = guard.branches.get(&branch).map(String::as_str);
    if current != base_commit {
        return Ok(Json(json!({
            "commit": null,
            "non_fast_forward": true,
        })));
    }
    guard.seq += 1;
    let sha = format!("{:040x}", guard.seq);
    guard.commits.insert(sha.clone(), decoded);
    guard.branches.insert(branch.clone(), sha.clone());
    *guard.branch_counts.entry(branch).or_insert(0) += 1;
    Ok(Json(json!({
        "commit": sha,
        "non_fast_forward": false,
    })))
}

pub(crate) fn install_sync_plugin(home: &Path, base_url: &str) {
    let plugins_dir = home.join("data/plugins");
    fs::create_dir_all(&plugins_dir).expect("mkdir plugins");
    let mut spec = PluginSpec::new("e2e-sync-backend", Slot::Tools);
    spec.activation = Activation::Eager;
    spec.capabilities.http_allow_hosts = vec!["127.0.0.1".into()];
    spec.capabilities.storage = true;
    spec.custom_entry_bytes = Some(guest_wasm(GuestVariant::Gateway).to_vec());
    let plugin_dir = plugins_dir.join("e2e-sync-backend");
    spec.write_to_dir(&plugin_dir);
    let data_dir = plugin_dir.join("data");
    fs::create_dir_all(&data_dir).expect("mkdir sync plugin data");
    fs::write(data_dir.join("mock_sync_base_url"), base_url).expect("write mock sync base_url");
}

pub(crate) async fn activate_sync_plugin(admin: &AdminClient) {
    admin
        .enable("e2e-sync-backend")
        .await
        .expect("enable sync plugin");
    let sha = admin
        .plugins()
        .await
        .expect("plugins")
        .into_iter()
        .find(|p| p.id == "e2e-sync-backend")
        .and_then(|p| p.sha256)
        .expect("sync plugin sha");
    admin
        .confirm("e2e-sync-backend", &sha)
        .await
        .expect("confirm sync plugin");
}
