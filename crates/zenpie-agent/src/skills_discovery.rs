//! 技能安全审阅原语：校验 `Slot::Skills` 插件返回的搜索/仓库发现结果，并由宿主直连
//! `raw.githubusercontent.com/{owner}/{repo}/{commit_sha}/{path}` 执行有界下载、静态安全审计与 YAML frontmatter 校验。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, Response, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_x::crypto::sha256_hex;

use crate::HostError;

pub(crate) mod frontmatter;
use frontmatter::frontmatter;

pub(crate) const MAX_FILES: usize = 256;
pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

/// 技能黄页搜索条目。`skill_id` 指向仓库里的候选目录名。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchHit {
    /// 技能名字。
    pub name: String,
    /// GitHub `owner/repo`。
    #[serde(rename = "source", alias = "repository")]
    pub repository: String,
    /// 技能标识。
    #[serde(alias = "skillId")]
    pub skill_id: String,
}

/// 技能黄页查询快照（由活跃 `Slot::Skills` 插件维护 SWR 缓存并返回）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SearchPage {
    /// 搜索命中列表。
    pub data: Vec<SearchHit>,
    /// 最近成功同步时间（Unix 秒）。
    pub fetched_at: u64,
    /// 缓存已超过 Fresh TTL。
    pub stale: bool,
    /// 刷新失败时回退至缓存。
    pub offline: bool,
}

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

fn valid_owner_repo(s: &str) -> bool {
    let mut parts = s.trim().split('/');
    let Some(owner) = parts.next() else {
        return false;
    };
    let Some(repo) = parts.next() else {
        return false;
    };
    parts.next().is_none() && valid_github_ident(owner) && valid_github_ident(repo)
}

fn raw_github_url(owner: &str, repo: &str, sha: &str, path: &str) -> Url {
    let mut url = Url::parse("https://raw.githubusercontent.com/").expect("固定 GitHub HTTPS 主机");
    url.path_segments_mut()
        .expect("分层 URL")
        .pop_if_empty()
        .extend([owner, repo, sha].into_iter().chain(path.split('/')));
    url
}

/// 拒绝可在任一支持平台解释为路径穿越、设备名或 NTFS 数据流的名称。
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

/// 将不可见控制字符以码点显示，便于审阅第三方指令。
pub fn review_text(text: &str) -> String {
    text.chars()
        .map(|c| {
            if hidden(c) && !matches!(c, '\n' | '\r' | '\t') {
                format!("⟦U+{:04X}⟧", u32::from(c))
            } else {
                c.to_string()
            }
        })
        .collect()
}

fn portable_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 1024 && path.split('/').all(portable_part)
}

fn commit_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

/// 校验并解析 `Slot::Skills` 插件 `skills-search` 动作的返回载荷。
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
        let Ok(hit) = serde_json::from_value::<SearchHit>(raw.clone()) else {
            continue;
        };
        if valid_owner_repo(&hit.repository)
            && portable_part(&hit.skill_id)
            && hit.name.len() <= 256
        {
            data.push(hit);
        }
    }
    let fetched_at = value
        .get("fetched_at")
        .and_then(Value::as_u64)
        .unwrap_or_default();
    let stale = value.get("stale").and_then(Value::as_bool).unwrap_or(false);
    let offline = value
        .get("offline")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    Ok(Some(SearchPage {
        data,
        fetched_at,
        stale,
        offline,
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
    from_skills_sh: bool,
    candidates: Vec<PluginCandidate>,
}

#[derive(Debug, Clone)]
struct CandidateBlob {
    path: String,
    size: Option<usize>,
    mode: String,
    kind: String,
}

/// 已绑定提交的 GitHub 技能候选列表（由插件发现、宿主严格复核）。
#[derive(Debug, Clone)]
pub struct RepositorySkills {
    owner: String,
    repo: String,
    sha: String,
    from_skills_sh: bool,
    candidates: Vec<String>,
    blobs_by_candidate: BTreeMap<String, Vec<CandidateBlob>>,
}

impl RepositorySkills {
    /// 公开来源仓库 URL（由已校验的 `owner/repo` 拼接，不信任插件传入的任意 URL）。
    pub fn repository(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.repo)
    }

    /// 审阅固定的提交 SHA。
    pub fn commit(&self) -> &str {
        &self.sha
    }

    /// 各候选包含 `SKILL.md` 的子目录，空字符串表示仓库根目录。
    pub fn candidates(&self) -> &[String] {
        &self.candidates
    }
}

/// 校验并解析 `Slot::Skills` 插件 `skills-discover` 动作的返回载荷。
pub(super) fn parse_plugin_discover(value: Value) -> Result<RepositorySkills, HostError> {
    let payload: PluginDiscoverPayload =
        serde_json::from_value(value).map_err(|e| bad(format!("Skills 插件发现结果无效：{e}")))?;
    if !valid_github_ident(&payload.owner) || !valid_github_ident(&payload.repo) {
        return Err(bad("Skills 插件返回了非法的 GitHub owner/repo"));
    }
    if !commit_sha(&payload.commit_sha) {
        return Err(bad("Skills 插件未返回有效的 40 位十六进制提交 SHA"));
    }
    let mut blobs_by_candidate: BTreeMap<String, Vec<CandidateBlob>> = BTreeMap::new();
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
    let candidates: Vec<String> = blobs_by_candidate.keys().cloned().collect();
    if candidates.is_empty() {
        return Err(bad("该路径下未找到普通文件 SKILL.md"));
    }
    Ok(RepositorySkills {
        owner: payload.owner,
        repo: payload.repo,
        sha: payload.commit_sha,
        from_skills_sh: payload.from_skills_sh,
        candidates,
        blobs_by_candidate,
    })
}

/// 待确认文件与静态审阅结果。文件字节只能来自宿主按固定提交直连拉取。
#[derive(Debug)]
pub struct Review {
    pub(super) metadata: Metadata,
    pub(super) files: BTreeMap<String, String>,
    findings: Vec<Finding>,
}

/// 一个可定位到文件或行的审阅发现。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Finding {
    /// 相对文件路径。
    pub path: String,
    /// 源文件行号。
    pub line: Option<usize>,
    /// 匹配规则的描述。
    pub reason: &'static str,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Metadata {
    pub(super) name: String,
    pub(super) from_skills_sh: bool,
    pub(super) summary: String,
    pub(super) repository: String,
    pub(super) subpath: String,
    pub(super) commit_sha: String,
    pub(super) content_sha256: String,
    pub(super) file_hashes: BTreeMap<String, String>,
}

impl Review {
    /// 技能的标准名称。
    pub fn name(&self) -> &str {
        &self.metadata.name
    }

    /// 公开来源仓库。
    pub fn repository(&self) -> &str {
        &self.metadata.repository
    }

    /// 可移植的仓库子目录。
    pub fn subpath(&self) -> &str {
        &self.metadata.subpath
    }

    /// 固定的 Git SHA。
    pub fn commit(&self) -> &str {
        &self.metadata.commit_sha
    }

    /// 供原生审阅显示的目录摘要。
    pub fn sha256(&self) -> &str {
        &self.metadata.content_sha256
    }

    /// 完整文件清单，按路径排序。
    pub fn paths(&self) -> impl Iterator<Item = &str> {
        self.files.keys().map(String::as_str)
    }

    /// 静态规则发现。
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// 审阅任意包含的文本文件。
    pub fn file(&self, path: &str) -> Option<&str> {
        self.files.get(path).map(String::as_str)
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
    // UI 保留所有文件，审阅发现总数有界。调用方在超限时拒绝导入，避免隐藏剩余告警。
}

pub(super) fn directory_digest(hashes: &BTreeMap<String, String>) -> String {
    sha256_hex(&serde_json::to_vec(hashes).expect("字符串映射可编码为 JSON"))
}

/// 读取有界 HTTP 响应正文，同时校验响应声明长度与实际传输字节数。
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
    let mut paths = BTreeSet::new();
    let mut bytes = 0;
    for blob in blobs {
        let rel = blob.path.as_str();
        if rel.eq_ignore_ascii_case(crate::sync::SKILL_MANIFEST) {
            return Err(bad("技能文件名与 ZenPie 的受管清单重名"));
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
    let downloaded: Vec<_> = stream::iter(entries)
        .map(|(rel, url, size, executable)| async move {
            let bytes = download_bounded(http, url, size, TIMEOUT).await?;
            if bytes.len() != size
                || bytes.starts_with(b"version https://git-lfs.github.com/spec/v1\n")
            {
                return Err(bad(format!(
                    "{rel} 与固定提交的文件大小不符，或指向 Git LFS 对象"
                )));
            }
            let text = String::from_utf8(bytes)
                .map_err(|_| bad(format!("{rel} 是二进制文件，当前 Agent 同步契约只支持文本")))?;
            Ok((rel, text, executable))
        })
        .buffer_unordered(8)
        .try_collect()
        .await?;
    let mut files = BTreeMap::new();
    let mut findings = Vec::new();
    for (path, file, executable) in downloaded {
        audit(&path, &file, executable, &mut findings);
        if findings.len() > 4096 {
            return Err(bad("技能触发了超过 4096 条审阅发现"));
        }
        files.insert(path, file);
    }
    findings.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    let data = frontmatter(
        files
            .get("SKILL.md")
            .ok_or_else(|| bad("技能缺少 SKILL.md"))?,
    )?;
    let file_hashes: BTreeMap<_, _> = files
        .iter()
        .map(|(path, file)| (path.clone(), sha256_hex(file.as_bytes())))
        .collect();
    Ok(Review {
        files,
        findings,
        metadata: Metadata {
            name: data.name,
            from_skills_sh: repo.from_skills_sh,
            summary: data.description,
            repository: repo.repository(),
            subpath: subpath.into(),
            commit_sha: repo.sha.clone(),
            content_sha256: directory_digest(&file_hashes),
            file_hashes,
        },
    })
}

/// 从内存文件集合构造只读技能审阅（执行与远端审阅相同的 `SKILL.md` frontmatter 校验、静态安全审计与摘要计算）。
pub fn review_from_files(
    repository: impl Into<String>,
    subpath: impl Into<String>,
    files: BTreeMap<String, String>,
) -> Result<Review, HostError> {
    if files.len() > MAX_FILES {
        return Err(bad("技能超过 256 个文件或 16 MiB"));
    }
    let mut total_bytes = 0usize;
    let mut seen_paths = BTreeSet::new();
    let mut findings = Vec::new();
    for (rel, content) in &files {
        if rel.eq_ignore_ascii_case(crate::sync::SKILL_MANIFEST) {
            return Err(bad("技能文件名与 ZenPie 的受管清单重名"));
        }
        if !portable_path(rel) || !seen_paths.insert(rel.to_lowercase()) {
            return Err(bad("技能包含越界或在跨平台文件系统中重名的路径"));
        }
        total_bytes = total_bytes
            .checked_add(content.len())
            .ok_or_else(|| bad("技能超过 256 个文件或 16 MiB"))?;
        if total_bytes > MAX_BYTES {
            return Err(bad("技能超过 256 个文件或 16 MiB"));
        }
        audit(rel, content, false, &mut findings);
        if findings.len() > 4096 {
            return Err(bad("技能触发了超过 4096 条审阅发现"));
        }
    }
    findings.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    let data = frontmatter(
        files
            .get("SKILL.md")
            .ok_or_else(|| bad("技能缺少 SKILL.md"))?,
    )?;
    let file_hashes: BTreeMap<_, _> = files
        .iter()
        .map(|(path, file)| (path.clone(), sha256_hex(file.as_bytes())))
        .collect();
    Ok(Review {
        files,
        findings,
        metadata: Metadata {
            name: data.name,
            from_skills_sh: false,
            summary: data.description,
            repository: repository.into(),
            subpath: subpath.into(),
            commit_sha: "local".into(),
            content_sha256: directory_digest(&file_hashes),
            file_hashes,
        },
    })
}

fn collect_local_skill_dir(
    root: &Path,
    prefix: &str,
    files: &mut BTreeMap<String, String>,
    seen_paths: &mut BTreeSet<String>,
    total_bytes: &mut usize,
    findings: &mut Vec<Finding>,
) -> Result<(), HostError> {
    let dir = if prefix.is_empty() {
        root.to_path_buf()
    } else {
        root.join(prefix)
    };
    let read_dir = std::fs::read_dir(&dir)
        .map_err(|e| bad(format!("读取本地技能目录 {} 失败：{e}", dir.display())))?;
    let mut entries: Vec<_> = read_dir.collect::<Result<Vec<_>, _>>().map_err(err)?;
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            return Err(bad("技能目录包含非 UTF-8 文件名"));
        };
        if matches!(name_str, ".DS_Store" | ".git") {
            continue;
        }
        let rel = if prefix.is_empty() {
            name_str.to_string()
        } else {
            format!("{prefix}/{name_str}")
        };
        if rel.eq_ignore_ascii_case(crate::sync::SKILL_MANIFEST) {
            return Err(bad("技能文件名与 ZenPie 的受管清单重名"));
        }
        if !portable_path(&rel) || !seen_paths.insert(rel.to_lowercase()) {
            return Err(bad("技能包含越界或在跨平台文件系统中重名的路径"));
        }
        let meta = std::fs::symlink_metadata(entry.path()).map_err(err)?;
        if meta.file_type().is_symlink() {
            return Err(bad(format!("技能包含符号链接 {rel}")));
        }
        if meta.is_dir() {
            collect_local_skill_dir(root, &rel, files, seen_paths, total_bytes, findings)?;
            continue;
        }
        if !meta.is_file() {
            return Err(bad(format!("技能包含特殊文件 {rel}")));
        }
        let size = usize::try_from(meta.len()).map_err(|_| bad("技能超过 256 个文件或 16 MiB"))?;
        if files.len() == MAX_FILES || size > MAX_BYTES.saturating_sub(*total_bytes) {
            return Err(bad("技能超过 256 个文件或 16 MiB"));
        }
        let bytes = std::fs::read(entry.path()).map_err(err)?;
        let text = String::from_utf8(bytes)
            .map_err(|_| bad(format!("{rel} 是二进制文件，当前 Agent 同步契约只支持文本")))?;
        *total_bytes += text.len();
        #[cfg(unix)]
        let executable = {
            use std::os::unix::fs::PermissionsExt;
            meta.permissions().mode() & 0o111 != 0
        };
        #[cfg(not(unix))]
        let executable = false;
        audit(&rel, &text, executable, findings);
        if findings.len() > 4096 {
            return Err(bad("技能触发了超过 4096 条审阅发现"));
        }
        files.insert(rel, text);
    }
    Ok(())
}

/// 读取本地技能目录中的 `SKILL.md` 及同级/子目录文本文件，生成可审阅并直接导入的 [`Review`]。
pub fn review_local_dir(dir: &Path) -> Result<Review, HostError> {
    let meta = std::fs::symlink_metadata(dir)
        .map_err(|e| bad(format!("无法访问本地技能目录 {}：{e}", dir.display())))?;
    if meta.file_type().is_symlink() {
        return Err(bad("本地技能目录不能是符号链接"));
    }
    if !meta.is_dir() {
        return Err(bad(format!("{} 不是有效目录", dir.display())));
    }
    let mut files = BTreeMap::new();
    let mut seen_paths = BTreeSet::new();
    let mut total_bytes = 0usize;
    let mut findings = Vec::new();
    collect_local_skill_dir(
        dir,
        "",
        &mut files,
        &mut seen_paths,
        &mut total_bytes,
        &mut findings,
    )?;
    findings.sort_by(|a, b| (&a.path, a.line).cmp(&(&b.path, b.line)));
    let data = frontmatter(
        files
            .get("SKILL.md")
            .ok_or_else(|| bad("该目录下未找到 SKILL.md"))?,
    )?;
    let file_hashes: BTreeMap<_, _> = files
        .iter()
        .map(|(path, file)| (path.clone(), sha256_hex(file.as_bytes())))
        .collect();
    Ok(Review {
        files,
        findings,
        metadata: Metadata {
            name: data.name,
            from_skills_sh: false,
            summary: data.description,
            repository: format!("local:{}", dir.display()),
            subpath: String::new(),
            commit_sha: "local".into(),
            content_sha256: directory_digest(&file_hashes),
            file_hashes,
        },
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use zenpie_host::wasm::SettingsProvider;

    use super::*;
    use crate::skills_library::LocalSettings;

    #[test]
    fn review_surfaces_risks_and_installs_the_same_bytes_for_selected_agents() {
        let root = tempfile::tempdir().expect("data directory");
        let data = root.path();
        let settings = LocalSettings::new(data.into());
        let body = "---\nname: demo-skill\ndescription: >\n  Instructions for the demo.\n---\nUse ~/.ssh only with consent.\nHidden \u{202e}text.\n";
        let mut findings = Vec::new();
        audit("SKILL.md", body, false, &mut findings);
        audit(
            "scripts/run.sh",
            "#!/bin/sh\n# skill helper\n",
            true,
            &mut findings,
        );
        assert_eq!(
            findings
                .iter()
                .map(|finding| finding.line)
                .collect::<Vec<_>>(),
            [Some(6), Some(7), None]
        );
        assert!(review_text(body).contains("⟦U+202E⟧"));
        let files = BTreeMap::from([
            ("SKILL.md".into(), body.into()),
            (
                "scripts/run.sh".into(),
                "#!/bin/sh\n# skill helper\n".into(),
            ),
        ]);
        let file_hashes = files
            .iter()
            .map(|(name, text): (&String, &String)| (name.clone(), sha256_hex(text.as_bytes())))
            .collect();
        let review = Review {
            files,
            findings,
            metadata: Metadata {
                name: "demo-skill".into(),
                from_skills_sh: true,
                summary: frontmatter(body).expect("valid YAML").description,
                repository: "https://github.com/example/skills".into(),
                subpath: "skills/demo-skill".into(),
                commit_sha: "1".repeat(40),
                content_sha256: directory_digest(&file_hashes),
                file_hashes,
            },
        };
        assert!(!data.join("skills").exists());
        assert!(!data.join("skills-lock.json").exists());
        let id = settings
            .install("skills-hub", &review, vec!["claude".into()])
            .expect("confirm");
        assert_eq!(id, "demo-skill");
        assert_eq!(
            std::fs::read_to_string(data.join("skills/demo-skill/SKILL.md"))
                .expect("approved file"),
            body
        );
        let settings = LocalSettings::new(data.into());
        settings.set_active_skills(Some("skills-hub".into()));
        let meta_only = settings
            .settings("skills-hub", "default", None)
            .expect("read after restart");
        assert_eq!(meta_only["skills"][0]["path"], "demo-skill");
        assert_eq!(meta_only["skills"][0]["origin"], "remote");
        assert!(
            !meta_only["skills"][0]
                .as_object()
                .expect("skill entry")
                .contains_key("files"),
            "外部 skills-hub Wasm 插件读取 settings() 时不内联 files，正文按需走 $ZENPIE_SKILLS/ 懒读"
        );
        assert_eq!(
            meta_only["assignments"][0]["targets"],
            json!({"mode":"specific", "agents":["claude"]})
        );
        let verified = settings
            .verify_installed("demo-skill")
            .expect("verified disk read");
        assert_eq!(verified["SKILL.md"], body);
        assert!(settings.install("skills-hub", &review, vec![]).is_err());
        std::fs::write(data.join("skills/demo-skill/SKILL.md"), "changed")
            .expect("simulate external edit");
        assert!(
            settings.verify_installed("demo-skill").is_err(),
            "tampered skill file must fail SHA-256 verification"
        );
    }

    #[test]
    fn parse_plugin_search_page_and_discover_enforce_host_validation() {
        assert!(
            parse_plugin_search_page(Value::Null)
                .expect("null")
                .is_none()
        );
        let page = parse_plugin_search_page(json!({
            "items": [
                {"name": "PDF", "source": "example/skills", "skill_id": "pdf"},
                {"name": "Bad", "source": "https://evil.invalid/a/b", "skill_id": "bad"},
                {"name": "Traversal", "source": "example/skills", "skill_id": "../x"}
            ],
            "fetched_at": 1700000000u64,
            "stale": false,
            "offline": true
        }))
        .expect("parse page")
        .expect("some page");
        assert_eq!(page.data.len(), 1);
        assert_eq!(page.data[0].repository, "example/skills");
        assert_eq!(page.data[0].skill_id, "pdf");
        assert_eq!(page.fetched_at, 1700000000);
        assert!(page.offline);

        // Discover rejects invalid commit SHA, invalid owner, and non-portable subpath.
        assert!(
            parse_plugin_discover(json!({
                "owner": "example",
                "repo": "skills",
                "commit_sha": "short",
                "candidates": [{"subpath": ".", "blobs": []}]
            }))
            .is_err()
        );
        assert!(
            parse_plugin_discover(json!({
                "owner": "../evil",
                "repo": "skills",
                "commit_sha": "a".repeat(40),
                "candidates": [{"subpath": ".", "blobs": []}]
            }))
            .is_err()
        );
        assert!(
            parse_plugin_discover(json!({
                "owner": "example",
                "repo": "skills",
                "commit_sha": "a".repeat(40),
                "candidates": [{"subpath": "../escape", "blobs": []}]
            }))
            .is_err()
        );

        let discovered = parse_plugin_discover(json!({
            "owner": "example",
            "repo": "skills",
            "repository_url": "https://evil.invalid/spoof",
            "commit_sha": "a".repeat(40),
            "from_skills_sh": true,
            "candidates": [{"subpath": ".", "blobs": [{"path": "SKILL.md", "size": 10, "executable": false}]}]
        }))
        .expect("valid discover");
        assert_eq!(discovered.repository(), "https://github.com/example/skills");
        assert_eq!(discovered.candidates(), &[String::new()]);
    }

    #[tokio::test]
    async fn reject_nonportable_paths_and_symlinks_before_downloading() {
        for path in [
            "../other.md",
            "docs/NUL.txt",
            "docs/a:b",
            "docs/a\\b",
            "/root",
        ] {
            assert!(!portable_path(path), "{path}");
        }
        let repo = parse_plugin_discover(json!({
            "owner": "example",
            "repo": "skills",
            "commit_sha": "1".repeat(40),
            "from_skills_sh": false,
            "candidates": [{
                "subpath": "a",
                "blobs": [{
                    "path": "SKILL.md",
                    "size": 14,
                    "executable": false,
                    "mode": "120000",
                    "kind": "blob"
                }]
            }]
        }))
        .expect("discover with symlink blob");
        let http = zenpie_x::ota::http_client().expect("HTTP client");
        let err = review(&http, &repo, "a").await.expect_err("reject symlink");
        assert!(err.to_string().contains("符号链接"));
    }

    #[test]
    fn review_local_dir_inspects_skill_md_and_installs_cleanly() {
        let src = tempfile::tempdir().expect("src");
        let body = "---\nname: local-audit\ndescription: Local skill directory test.\n---\n# Local Audit\n";
        std::fs::write(src.path().join("SKILL.md"), body).expect("write SKILL.md");
        std::fs::create_dir_all(src.path().join("references")).expect("mkdir references");
        std::fs::write(src.path().join("references/checklist.md"), "- check\n").expect("write ref");

        let rev = review_local_dir(src.path()).expect("review local dir");
        assert_eq!(rev.name(), "local-audit");
        assert_eq!(rev.file("SKILL.md"), Some(body));
        assert_eq!(rev.file("references/checklist.md"), Some("- check\n"));
        assert!(rev.findings().is_empty());

        let data = tempfile::tempdir().expect("data");
        let settings = LocalSettings::new(data.path().into());
        let id = settings
            .install("skills-hub", &rev, vec!["claude".into()])
            .expect("install local skill");
        assert_eq!(id, "local-audit");
        assert_eq!(
            std::fs::read_to_string(data.path().join("skills/local-audit/SKILL.md"))
                .expect("read installed"),
            body
        );

        let empty = tempfile::tempdir().expect("empty");
        let err = review_local_dir(empty.path()).expect_err("missing SKILL.md");
        assert!(err.to_string().contains("SKILL.md"));
    }
}
