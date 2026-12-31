use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use zenpie_x::crypto::sha256_hex;
use zenpie_x::http::{Client, Response};
use zenpie_x::json::Value;
use zenpie_x::url::Url;

pub use zenpie_api::{SearchHit, SearchPage};

use crate::HostError;

pub(crate) mod frontmatter;
use frontmatter::frontmatter;

pub(crate) const MAX_FILES: usize = 256;
pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;
const MAX_BINARY_FILE_BYTES: usize = 4 * 1024 * 1024;
const MAX_SUMMARY_SOURCE: usize = 512 * 1024;
const SUMMARY_TIMEOUT: Duration = Duration::from_secs(6);
const TIMEOUT: Duration = Duration::from_secs(10);

fn bad(message: impl Into<String>) -> HostError {
    HostError::Skill(message.into())
}

fn err(error: impl std::fmt::Display) -> HostError {
    bad(error.to_string())
}

fn valid_github_ident(s: &str) -> bool {
    portable_part(s)
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

pub(crate) fn valid_owner_repo(s: &str) -> bool {
    let mut parts = s.trim().split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(repo) = parts.next() else {
        return false;
    };
    parts.next().is_none() && valid_github_ident(owner) && valid_github_ident(repo)
}

pub(crate) fn normalize_github_repo_slug(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let rest = if let Some(r) = trimmed.strip_prefix("git@github.com:") {
        r
    } else if let Some(r) = trimmed
        .strip_prefix("https://github.com/")
        .or_else(|| trimmed.strip_prefix("http://github.com/"))
        .or_else(|| trimmed.strip_prefix("ssh://git@github.com/"))
        .or_else(|| trimmed.strip_prefix("git://github.com/"))
        .or_else(|| trimmed.strip_prefix("github.com/"))
    {
        r
    } else if !trimmed.contains("://") && !trimmed.contains('@') && !trimmed.contains(':') {
        trimmed
    } else {
        return None;
    };
    let rest = rest
        .split(['?', '#'])
        .next()
        .unwrap_or(rest)
        .trim_matches('/');
    let mut parts = rest.split('/');
    let owner = parts.next()?;
    let repo = parts.next()?;
    let repo = repo.strip_suffix(".git").unwrap_or(repo);
    let slug = format!("{owner}/{repo}");
    valid_owner_repo(&slug).then_some(slug)
}

fn raw_github_url(owner: &str, repo: &str, sha: &str, path: &str) -> Url {
    let encoded_path = [owner, repo, sha]
        .into_iter()
        .chain(path.split('/'))
        .map(zenpie_x::percent_encode)
        .collect::<Vec<_>>()
        .join("/");
    Url::parse(&format!("https://raw.githubusercontent.com/{encoded_path}"))
        .expect("固定 GitHub HTTPS 主机")
}

pub(super) fn portable_part(value: &str) -> bool {
    if value.is_empty()
        || value.len() > 255
        || value.ends_with(['.', ' '])
        || value.contains(['/', '\\', ':', '*', '?', '"', '<', '>', '|'])
        || value.chars().any(hidden)
    {
        return false;
    }
    let stem = value
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !["COM", "LPT"].iter().any(|prefix| {
        stem.strip_prefix(prefix).is_some_and(|n| {
            matches!(
                n,
                "0" | "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
            )
        })
    })
}

fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(
            c,
            '\u{00ad}'
                | '\u{061c}'
                | '\u{200b}'..='\u{200f}'
                | '\u{202a}'..='\u{202e}'
                | '\u{2060}'..='\u{206f}'
                | '\u{feff}'
        )
}

fn portable_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 1024 && path.split('/').all(portable_part)
}

fn commit_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn non_empty_opt(s: Option<&str>) -> Option<String> {
    s.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

pub(super) fn parse_plugin_search_page(value: Value) -> Result<Option<SearchPage>, HostError> {
    if value.is_null() {
        return Ok(None);
    }
    let items_raw = value
        .get("items")
        .or_else(|| value.get("data"))
        .and_then(Value::as_array)
        .ok_or_else(|| bad("Skills 插件返回的搜索结果缺少 items 数组"))?;
    let mut data = Vec::with_capacity(items_raw.len());
    for raw in items_raw {
        let Ok(hit) = zenpie_x::json::from_value::<SearchHit>(raw.clone()) else {
            continue;
        };
        if valid_owner_repo(&hit.repository)
            && portable_part(&hit.skill_id)
            && hit.name.len() <= 256
        {
            data.push(hit);
        }
    }
    Ok(Some(SearchPage {
        data,
        fetched_at: value
            .get("fetched_at")
            .and_then(Value::as_u64)
            .unwrap_or_default(),
        stale: value.get("stale").and_then(Value::as_bool).unwrap_or(false),
        offline: value
            .get("offline")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        source_id: non_empty_opt(value.get("source_id").and_then(Value::as_str)),
        source_label: non_empty_opt(value.get("source_label").and_then(Value::as_str)),
    }))
}

#[derive(Debug, Clone, Deserialize)]
struct PluginBlob {
    path: String,
    #[serde(default)]
    size: Option<usize>,
    #[serde(default)]
    executable: bool,
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    kind: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct PluginCandidate {
    subpath: String,
    #[serde(default)]
    blobs: Vec<PluginBlob>,
}

#[derive(Debug, Clone, Deserialize)]
struct PluginDiscoverPayload {
    owner: String,
    repo: String,
    commit_sha: String,
    #[serde(default)]
    source_id: Option<String>,
    #[serde(default)]
    source_label: Option<String>,
    candidates: Vec<PluginCandidate>,
}

#[derive(Debug, Clone)]
struct CandidateBlob {
    path: String,
    size: Option<usize>,
    mode: String,
    kind: String,
}

#[derive(Debug, Clone)]
pub struct RepositorySkills {
    owner: String,
    repo: String,
    sha: String,
    source_id: Option<String>,
    source_label: Option<String>,
    candidates: Vec<String>,
    blobs_by_candidate: HashMap<String, Vec<CandidateBlob>>,
}

impl RepositorySkills {
    pub fn repository(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.repo)
    }

    pub fn owner_repo(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub(crate) fn repository_slug(&self) -> String {
        format!("{}/{}", self.owner, self.repo)
    }

    pub fn commit(&self) -> &str {
        &self.sha
    }

    pub fn candidates(&self) -> &[String] {
        &self.candidates
    }
}

pub(super) fn parse_plugin_discover(value: Value) -> Result<RepositorySkills, HostError> {
    let payload: PluginDiscoverPayload = zenpie_x::json::from_value(value)
        .map_err(|e| bad(format!("Skills 插件发现结果无效：{e}")))?;
    if !valid_github_ident(&payload.owner) || !valid_github_ident(&payload.repo) {
        return Err(bad("Skills 插件返回了非法的 GitHub owner/repo"));
    }
    if !commit_sha(&payload.commit_sha) {
        return Err(bad("Skills 插件未返回有效的 40 位十六进制提交 SHA"));
    }
    let mut blobs_by_candidate: HashMap<String, Vec<CandidateBlob>> = HashMap::new();
    for cand in payload.candidates {
        let trimmed = cand.subpath.trim();
        let norm_subpath = if trimmed.is_empty() || trimmed == "." {
            String::new()
        } else {
            if !portable_path(trimmed) {
                return Err(bad(format!("技能候选路径 `{trimmed}` 不合法")));
            }
            trimmed.to_owned()
        };
        let blobs = cand
            .blobs
            .into_iter()
            .map(|b| {
                let mode = b.mode.unwrap_or_else(|| {
                    if b.executable {
                        "100755".to_owned()
                    } else {
                        "100644".to_owned()
                    }
                });
                let kind = b.kind.unwrap_or_else(|| "blob".to_owned());
                CandidateBlob {
                    path: b.path,
                    size: b.size,
                    mode,
                    kind,
                }
            })
            .collect();
        blobs_by_candidate.insert(norm_subpath, blobs);
    }
    let mut candidates: Vec<String> = blobs_by_candidate.keys().cloned().collect();
    candidates.sort();
    if candidates.is_empty() {
        return Err(bad("该路径下未找到普通文件 SKILL.md"));
    }
    Ok(RepositorySkills {
        owner: payload.owner,
        repo: payload.repo,
        sha: payload.commit_sha,
        source_id: non_empty_opt(payload.source_id.as_deref()),
        source_label: non_empty_opt(payload.source_label.as_deref()),
        candidates,
        blobs_by_candidate,
    })
}

#[derive(Debug)]
pub struct Review {
    pub(super) metadata: Metadata,
    pub(super) files: HashMap<String, Vec<u8>>,
    findings: Vec<Finding>,
}

pub use zenpie_x::skill_folder::Finding;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Metadata {
    pub(super) name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) source_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) source_label: Option<String>,
    pub(super) summary: String,
    pub(super) repository: String,
    pub(super) subpath: String,
    pub(super) commit_sha: String,
    pub(super) content_sha256: String,
    pub(super) file_hashes: BTreeMap<String, String>,
}

impl Review {
    pub fn name(&self) -> &str {
        &self.metadata.name
    }

    pub fn subpath(&self) -> &str {
        &self.metadata.subpath
    }

    pub fn commit(&self) -> &str {
        &self.metadata.commit_sha
    }

    pub fn sha256(&self) -> &str {
        &self.metadata.content_sha256
    }

    pub(crate) fn summary(&self) -> &str {
        &self.metadata.summary
    }

    pub(crate) fn repository(&self) -> &str {
        &self.metadata.repository
    }

    pub fn paths(&self) -> impl Iterator<Item = &str> {
        let mut paths: Vec<&str> = self.files.keys().map(String::as_str).collect();
        paths.sort_unstable();
        paths.into_iter()
    }

    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    pub fn file(&self, path: &str) -> Option<&str> {
        self.files
            .get(path)
            .and_then(|bytes| std::str::from_utf8(bytes).ok())
    }
}

pub(crate) fn audit(path: &str, file: &str, executable: bool, findings: &mut Vec<Finding>) {
    let ext = Path::new(path)
        .extension()
        .and_then(|s| s.to_str())
        .unwrap_or_default()
        .to_ascii_lowercase();
    if executable
        || path.split('/').any(|p| p.eq_ignore_ascii_case("scripts"))
        || matches!(
            ext.as_str(),
            "sh" | "bash"
                | "zsh"
                | "fish"
                | "ps1"
                | "bat"
                | "cmd"
                | "py"
                | "js"
                | "mjs"
                | "cjs"
                | "rb"
                | "pl"
                | "exe"
                | "com"
        )
    {
        findings.push(Finding {
            path: path.into(),
            line: None,
            reason: "脚本或可执行文件",
        });
    }
    for (i, line) in file.lines().enumerate() {
        let mut flag = |reason| {
            if findings.len() <= 4096 {
                findings.push(Finding {
                    path: path.into(),
                    line: Some(i + 1),
                    reason,
                });
            }
        };
        if line.chars().any(|c| hidden(c) && c != '\t') {
            flag("隐藏字符或双向文本控制符");
        }
        let line = line.to_ascii_lowercase();
        if [
            ".ssh",
            ".aws",
            ".gnupg",
            ".kube",
            ".netrc",
            "credentials",
            "/etc/shadow",
        ]
        .iter()
        .any(|s| line.contains(s))
        {
            flag("敏感路径或凭据引用");
        }
        if let Some((download, execute)) = line.split_once('|')
            && [
                "curl",
                "wget",
                "invoke-webrequest",
                "invoke-restmethod",
                "iwr ",
                "irm ",
            ]
            .iter()
            .any(|cmd| download.contains(cmd))
            && execute
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
                .any(|word| {
                    matches!(
                        word,
                        "sh" | "bash"
                            | "zsh"
                            | "fish"
                            | "iex"
                            | "invoke-expression"
                            | "powershell"
                            | "pwsh"
                            | "python"
                            | "python3"
                            | "node"
                    )
                })
        {
            flag("下载后通过管道执行");
        }
    }
}

pub(crate) fn directory_digest(hashes: &BTreeMap<String, String>) -> String {
    sha256_hex(&zenpie_x::json::to_vec(hashes).expect("字符串映射可编码为 JSON"))
}

async fn limited_body(mut response: Response, max: usize) -> Result<Vec<u8>, HostError> {
    let too_large = || bad(format!("响应超过 {max} 字节"));
    if response
        .content_length()
        .is_some_and(|len| len > max as u64)
    {
        return Err(too_large());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| err(e.without_url()))? {
        if chunk.len() > max - body.len() {
            return Err(too_large());
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

async fn download_bounded(
    client: &Client,
    url: Url,
    max: usize,
    timeout: Duration,
) -> Result<Vec<u8>, HostError> {
    let response = client
        .get(url)
        .timeout(timeout)
        .send()
        .await
        .map_err(|e| err(e.without_url()))?
        .error_for_status()
        .map_err(|e| err(e.without_url()))?;
    limited_body(response, max).await
}

/// What the skills say they are for, by their paths. One that cannot be read is left out.
pub(crate) async fn summaries(
    http: &Client,
    repo: &RepositorySkills,
    paths: &[String],
) -> BTreeMap<String, String> {
    let limit = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
    let mut set = tokio::task::JoinSet::new();
    for path in paths
        .iter()
        .filter(|p| repo.blobs_by_candidate.contains_key(*p))
    {
        let file = if path.is_empty() {
            "SKILL.md".to_owned()
        } else {
            format!("{path}/SKILL.md")
        };
        let url = raw_github_url(&repo.owner, &repo.repo, &repo.sha, &file);
        let (http, limit, path) = (http.clone(), std::sync::Arc::clone(&limit), path.clone());
        set.spawn(async move {
            let _permit = limit.acquire_owned().await.ok()?;
            let body = download_bounded(&http, url, MAX_SUMMARY_SOURCE, SUMMARY_TIMEOUT)
                .await
                .ok()?;
            let text = std::str::from_utf8(&body).ok()?;
            let about = frontmatter::parse_frontmatter_lenient(text)
                .ok()??
                .description?;
            Some((path, about.chars().take(1024).collect()))
        });
    }
    let mut all = BTreeMap::new();
    while let Some(done) = set.join_next().await {
        all.extend(done.ok().flatten());
    }
    all
}

pub(super) async fn review(
    http: &Client,
    repo: &RepositorySkills,
    subpath: &str,
) -> Result<Review, HostError> {
    let Some(blobs) = repo.blobs_by_candidate.get(subpath) else {
        return Err(bad("请从已锁定提交中选择技能目录"));
    };
    if !commit_sha(&repo.sha) || !valid_github_ident(&repo.owner) || !valid_github_ident(&repo.repo)
    {
        return Err(bad("技能仓库来源或提交 SHA 无效"));
    }
    let mut entries = Vec::new();
    let mut paths = HashSet::new();
    let mut bytes = 0;
    for blob in blobs {
        let rel = blob.path.as_str();
        if rel.eq_ignore_ascii_case(crate::sync::SKILL_MANIFEST) {
            return Err(bad("技能文件名与 ZenPie 的受管清单重名"));
        }
        if zenpie_x::skill_folder::is_ignored_skill_runtime_path(rel) {
            continue;
        }
        if !portable_path(rel) || !paths.insert(rel.to_lowercase()) {
            return Err(bad("技能包含越界或在跨平台文件系统中重名的路径"));
        }
        if blob.kind == "tree" {
            continue;
        }
        if blob.kind != "blob" || !matches!(blob.mode.as_str(), "100644" | "100755") {
            return Err(bad(format!("技能包含符号链接、子模块或其他特殊文件 {rel}")));
        }
        let size = blob.size.ok_or_else(|| bad("GitHub 缺少文件大小"))?;
        if entries.len() == MAX_FILES || size > MAX_BYTES - bytes {
            return Err(bad("技能超过 256 个文件或 16 MiB"));
        }
        bytes += size;
        let full_path = if subpath.is_empty() {
            rel.to_owned()
        } else {
            format!("{subpath}/{rel}")
        };
        entries.push((
            rel.to_owned(),
            raw_github_url(&repo.owner, &repo.repo, &repo.sha, &full_path),
            size,
            blob.mode == "100755",
        ));
    }
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(8));
    let mut set = tokio::task::JoinSet::new();
    for (rel, url, size, executable) in entries {
        let http = http.clone();
        let sem = std::sync::Arc::clone(&sem);
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.map_err(|_| bad("下载已取消"))?;
            let bytes = download_bounded(&http, url, size, TIMEOUT).await?;
            if bytes.len() != size
                || bytes.starts_with(b"version https://git-lfs.github.com/spec/v1\n")
            {
                return Err(bad(format!(
                    "{rel} 与固定提交的文件大小不符，或指向 Git LFS 对象"
                )));
            }
            if rel == "SKILL.md" && std::str::from_utf8(&bytes).is_err() {
                return Err(bad("SKILL.md 不是有效的 UTF-8 文本"));
            }
            if std::str::from_utf8(&bytes).is_err() && bytes.len() > MAX_BINARY_FILE_BYTES {
                return Err(bad(format!("{rel} 二进制附属文件超过 4 MiB 上限")));
            }
            Ok((rel, bytes, executable))
        });
    }
    let mut downloaded = Vec::new();
    while let Some(joined) = set.join_next().await {
        downloaded.push(joined.map_err(|e| bad(format!("下载任务失败：{e}")))??);
    }
    let mut files = HashMap::new();
    let mut findings = Vec::new();
    for (path, bytes, executable) in downloaded {
        if let Ok(text) = std::str::from_utf8(&bytes) {
            audit(&path, text, executable, &mut findings);
        } else {
            if executable {
                findings.push(Finding {
                    path: path.clone(),
                    line: None,
                    reason: "脚本或可执行文件",
                });
            }
            findings.push(Finding {
                path: path.clone(),
                line: None,
                reason: "二进制附属文件（跳过文本审计）",
            });
        }
        if findings.len() > 4096 {
            return Err(bad("技能触发了超过 4096 条审阅发现"));
        }
        files.insert(path, bytes);
    }
    zenpie_x::sort::sort_by(&mut findings, |a, b| {
        (&a.path, a.line).cmp(&(&b.path, b.line))
    });
    let skill_md_bytes = files
        .get("SKILL.md")
        .ok_or_else(|| bad("技能缺少 SKILL.md"))?;
    let skill_md =
        std::str::from_utf8(skill_md_bytes).map_err(|_| bad("SKILL.md 不是有效的 UTF-8 文本"))?;
    let data = frontmatter(skill_md)?;
    let file_hashes: BTreeMap<_, _> = files
        .iter()
        .map(|(path, bytes)| (path.clone(), sha256_hex(bytes)))
        .collect();
    Ok(Review {
        files,
        findings,
        metadata: Metadata {
            name: data.name,
            source_id: repo.source_id.clone(),
            source_label: repo.source_label.clone(),
            summary: data.description,
            repository: repo.repository(),
            subpath: subpath.into(),
            commit_sha: repo.sha.clone(),
            content_sha256: directory_digest(&file_hashes),
            file_hashes,
        },
    })
}
