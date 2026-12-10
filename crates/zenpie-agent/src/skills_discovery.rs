//! skills.sh 搜索与 GitHub 固定提交的只读审阅。

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Duration;

use futures_util::{StreamExt, TryStreamExt, stream};
use reqwest::{Client, StatusCode, Url};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use zenpie_host::catalog_cache::{
    CatalogCache, CatalogSnapshot, DETAIL_TTL, SEARCH_TTL, download_bounded,
};
use zenpie_host::discovery::DiscoveryError;
use zenpie_host::package::sha256_hex;

use crate::HostError;

const MAX_FILES: usize = 256;
pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(10);

/// skills.sh 的一个搜索结果。`skill_id` 指向仓库里的候选目录名。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    /// 技能名字。
    pub name: String,
    /// GitHub `owner/repo`。
    #[serde(rename = "source")]
    pub repository: String,
    /// skills.sh 的技能标识。
    pub skill_id: String,
}

#[derive(Deserialize)]
struct SearchResults {
    skills: Vec<SearchHit>,
}

/// skills.sh 查询快照。
pub type SearchPage = CatalogSnapshot<Vec<SearchHit>>;

fn bad(message: impl Into<String>) -> HostError {
    HostError::Skill(message.into())
}

fn err(error: impl std::fmt::Display) -> HostError {
    bad(error.to_string())
}

fn query_url(query: &str) -> Result<Option<Url>, HostError> {
    let query = query
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    if query.len() > 256 {
        return Err(bad("搜索词过长"));
    }
    if query.chars().count() < 2 {
        return Ok(None);
    }
    let mut url = Url::parse("https://skills.sh/api/search").expect("skills.sh URL");
    url.query_pairs_mut()
        .append_pair("q", &query)
        .append_pair("limit", "24");
    Ok(Some(url))
}

fn parse_search(value: &Value) -> Result<Vec<SearchHit>, DiscoveryError> {
    let parsed: SearchResults =
        serde_json::from_value(value.clone()).map_err(|e| DiscoveryError::Index(e.to_string()))?;
    Ok(parsed
        .skills
        .into_iter()
        .filter(|hit| {
            Repository::parse(&hit.repository).is_ok()
                && portable_part(&hit.skill_id)
                && hit.name.len() <= 256
        })
        .collect())
}

pub(super) fn cached_search(
    cache: &CatalogCache,
    query: &str,
) -> Result<Option<SearchPage>, HostError> {
    Ok(query_url(query)?.and_then(|url| cache.read(&url, SEARCH_TTL, parse_search)))
}

pub(super) async fn search(
    cache: &CatalogCache,
    http: &Client,
    query: &str,
    force: bool,
) -> Result<Option<SearchPage>, HostError> {
    let Some(url) = query_url(query)? else {
        return Ok(None);
    };
    cache
        .sync(http, &url, SEARCH_TTL, force, parse_search)
        .await
        .map(Some)
        .map_err(err)
}

#[derive(Debug, Clone)]
struct Repository {
    owner: String,
    repo: String,
    tree: Vec<String>,
}

impl Repository {
    fn parse(input: &str) -> Result<Self, HostError> {
        let input = input.trim();
        if input.len() > 2048 {
            return Err(bad("GitHub 地址过长"));
        }
        let (path, is_url) = if let Some(path) = input.strip_prefix("https://github.com/") {
            (path.trim_end_matches('/'), true)
        } else {
            (input, false)
        };
        let parts: Vec<_> = path.split('/').collect();
        let [owner, repo, rest @ ..] = parts.as_slice() else {
            return Err(bad("请输入 GitHub owner/repo 或仓库链接"));
        };
        let repo = if is_url {
            repo.strip_suffix(".git").unwrap_or(repo)
        } else {
            repo
        };
        let valid = |s: &str| {
            portable_part(s)
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        };
        if !valid(owner) || !valid(repo) {
            return Err(bad("GitHub 仓库地址无效"));
        }
        let tree = match rest {
            [] => vec![],
            ["tree", branch @ ..] if is_url && !branch.is_empty() && branch.len() <= 16 => branch
                .iter()
                .map(|s| decode_segment(s))
                .collect::<Result<_, _>>()?,
            _ => return Err(bad("请输入 GitHub 仓库或其 /tree/ 目录链接")),
        };
        Ok(Self {
            owner: (*owner).to_owned(),
            repo: repo.to_owned(),
            tree,
        })
    }

    fn api(&self, tail: &[&str]) -> Url {
        url(
            "https://api.github.com/",
            ["repos", &self.owner, &self.repo]
                .into_iter()
                .chain(tail.iter().copied()),
        )
    }

    fn web(&self) -> String {
        format!("https://github.com/{}/{}", self.owner, self.repo)
    }

    fn raw(&self, sha: &str, path: &str) -> Url {
        url(
            "https://raw.githubusercontent.com/",
            [&self.owner[..], &self.repo[..], sha]
                .into_iter()
                .chain(path.split('/')),
        )
    }
}

fn url<'a>(base: &str, segments: impl IntoIterator<Item = &'a str>) -> Url {
    let mut url = Url::parse(base).expect("固定 GitHub HTTPS 主机");
    url.path_segments_mut()
        .expect("分层 URL")
        .pop_if_empty()
        .extend(segments);
    url
}

fn decode_segment(segment: &str) -> Result<String, HostError> {
    let mut remaining = segment.as_bytes();
    let mut bytes = Vec::with_capacity(remaining.len());
    while let Some((&first, tail)) = remaining.split_first() {
        if first == b'%' {
            let encoded = tail
                .get(..2)
                .and_then(|n| std::str::from_utf8(n).ok())
                .and_then(|n| u8::from_str_radix(n, 16).ok())
                .ok_or_else(|| bad("GitHub 地址的转义无效"))?;
            bytes.push(encoded);
            remaining = &tail[2..];
        } else {
            bytes.push(first);
            remaining = tail;
        }
    }
    let value = String::from_utf8(bytes).map_err(err)?;
    if !portable_part(&value) {
        return Err(bad("GitHub 地址包含非移植路径"));
    }
    Ok(value)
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
        || matches!(c, '\u{00ad}' | '\u{061c}' | '\u{200b}'..='\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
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
    path.len() <= 1024 && path.split('/').all(portable_part)
}

fn commit_sha(value: &str) -> bool {
    value.len() == 40 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

#[derive(Deserialize)]
struct Commit {
    sha: String,
    commit: CommitData,
}

#[derive(Deserialize)]
struct CommitData {
    tree: Sha,
}

#[derive(Deserialize)]
struct Sha {
    sha: String,
}

#[derive(Debug, Clone, Deserialize)]
struct Blob {
    path: String,
    mode: String,
    #[serde(rename = "type")]
    kind: String,
    size: Option<usize>,
}

#[derive(Deserialize)]
struct Tree {
    tree: Vec<Blob>,
    truncated: bool,
}

/// 已绑定提交的 GitHub 技能候选列表。
#[derive(Debug, Clone)]
pub struct RepositorySkills {
    repo: Repository,
    sha: String,
    from_skills_sh: bool,
    candidates: Vec<String>,
    tree: Vec<Blob>,
}

impl RepositorySkills {
    /// 公开来源仓库 URL。
    pub fn repository(&self) -> String {
        self.repo.web()
    }
    /// 审阅固定的提交。
    pub fn commit(&self) -> &str {
        &self.sha
    }
    /// 各候选包含 `SKILL.md` 的子目录，空字符串表示仓库根目录。
    pub fn candidates(&self) -> &[String] {
        &self.candidates
    }
}

async fn resolve_commit(
    cache: &CatalogCache,
    http: &Client,
    repo: &Repository,
) -> Result<(Commit, String), HostError> {
    if repo.tree.is_empty() {
        let mut url = repo.api(&["commits"]);
        url.query_pairs_mut().append_pair("per_page", "1");
        let response = cache
            .sync(http, &url, DETAIL_TTL, false, |body| {
                let mut commits: Vec<Commit> = serde_json::from_value(body.clone())
                    .map_err(|e| DiscoveryError::Index(e.to_string()))?;
                commits
                    .pop()
                    .ok_or_else(|| DiscoveryError::Index("仓库尚无提交".into()))
                    .and_then(check_commit)
            })
            .await
            .map_err(err)?;
        return Ok((response.data, String::new()));
    }
    if commit_sha(&repo.tree[0]) {
        let ref_sha = &repo.tree[0];
        let url = repo.api(&["commits", ref_sha]);
        let response = cache
            .sync(http, &url, DETAIL_TTL, false, |body| {
                let commit: Commit = serde_json::from_value(body.clone())
                    .map_err(|e| DiscoveryError::Index(e.to_string()))?;
                if !commit.sha.eq_ignore_ascii_case(ref_sha) {
                    return Err(DiscoveryError::Index("GitHub 返回了其他提交".into()));
                }
                check_commit(commit)
            })
            .await
            .map_err(err)?;
        return Ok((response.data, repo.tree[1..].join("/")));
    }
    let count = repo.tree.len();
    for i in (1..=count).rev() {
        let branch = repo.tree[..i].join("/");
        let response = http
            .get(repo.api(&["commits", &branch]))
            .timeout(TIMEOUT)
            .send()
            .await
            .map_err(|e| err(e.without_url()))?;
        if matches!(
            response.status(),
            StatusCode::NOT_FOUND | StatusCode::UNPROCESSABLE_ENTITY
        ) {
            continue;
        }
        let bytes = zenpie_host::catalog_cache::limited_body(
            response
                .error_for_status()
                .map_err(|e| err(e.without_url()))?,
            1024 * 1024,
        )
        .await
        .map_err(err)?;
        let commit = serde_json::from_slice(&bytes).map_err(err)?;
        return Ok((check_commit(commit).map_err(err)?, repo.tree[i..].join("/")));
    }
    Err(bad("GitHub 找不到该分支、标签或提交"))
}

fn check_commit(commit: Commit) -> Result<Commit, DiscoveryError> {
    if !commit_sha(&commit.sha) || !commit_sha(&commit.commit.tree.sha) {
        return Err(DiscoveryError::Index(
            "GitHub 未返回完整提交与目录树 SHA".into(),
        ));
    }
    Ok(commit)
}

pub(super) async fn discover(
    cache: &CatalogCache,
    http: &Client,
    input: &str,
    skill: Option<&str>,
) -> Result<RepositorySkills, HostError> {
    let repo = Repository::parse(input)?;
    let (commit, subpath) = resolve_commit(cache, http, &repo).await?;
    let mut url = repo.api(&["git", "trees", &commit.commit.tree.sha]);
    url.query_pairs_mut().append_pair("recursive", "1");
    let tree = cache
        .sync(http, &url, DETAIL_TTL, false, |body| {
            let tree: Tree = serde_json::from_value(body.clone())
                .map_err(|e| DiscoveryError::Index(e.to_string()))?;
            if tree.truncated {
                return Err(DiscoveryError::Index("GitHub 返回的目录树被截断".into()));
            }
            Ok(tree)
        })
        .await
        .map_err(err)?
        .data;
    let mut candidates: Vec<String> = tree
        .tree
        .iter()
        .filter_map(|entry| {
            if entry.kind != "blob"
                || !matches!(entry.mode.as_str(), "100644" | "100755")
                || !portable_path(&entry.path)
            {
                return None;
            }
            let (parent, basename) = entry.path.rsplit_once('/').unwrap_or(("", &entry.path));
            (basename == "SKILL.md"
                && (subpath.is_empty()
                    || parent == subpath
                    || parent
                        .strip_prefix(&subpath)
                        .is_some_and(|p| p.starts_with('/'))))
            .then(|| parent.to_owned())
        })
        .collect();
    candidates.sort_unstable();
    candidates.dedup();
    if let Some(name) = skill {
        let matches: Vec<_> = candidates
            .iter()
            .filter(|path| path.rsplit('/').next() == Some(name))
            .cloned()
            .collect();
        if !matches.is_empty() {
            candidates = matches;
        }
    }
    if candidates.is_empty() {
        return Err(bad("该路径下未找到普通文件 SKILL.md"));
    }
    Ok(RepositorySkills {
        repo,
        sha: commit.sha,
        from_skills_sh: skill.is_some(),
        candidates,
        tree: tree.tree,
    })
}

/// 待确认文件与静态审阅结果。文件字节只能来自该次固定提交的审阅。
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

#[derive(Deserialize)]
struct Frontmatter {
    name: String,
    description: String,
}

fn frontmatter(text: &str) -> Result<Frontmatter, HostError> {
    let mut lines = text.trim_start_matches('\u{feff}').lines();
    if lines.next() != Some("---") {
        return Err(bad("SKILL.md 缺少 YAML frontmatter"));
    }
    let mut yaml = String::new();
    for line in lines {
        if line == "---" {
            let data: Frontmatter = serde_saphyr::from_str(&yaml)
                .map_err(|_| bad("SKILL.md frontmatter 的 name 或 description 无效"))?;
            if data.name.len() <= 64
                && portable_part(&data.name)
                && data
                    .name
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
                && !data.name.starts_with('-')
                && !data.name.ends_with('-')
                && !data.name.contains("--")
                && !data.description.trim().is_empty()
                && data.description.chars().count() <= 1024
            {
                return Ok(data);
            }
            return Err(bad(
                "技能名须符合 Agent Skills 规范，且说明不能为空或超过 1024 字符",
            ));
        }
        if yaml.len() + line.len() >= 32 * 1024 {
            break;
        }
        yaml.push_str(line);
        yaml.push('\n');
    }
    Err(bad("SKILL.md frontmatter 过长或缺少结束标记"))
}

fn audit(path: &str, file: &str, executable: bool, findings: &mut Vec<Finding>) {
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

pub(super) async fn review(
    http: &Client,
    repo: &RepositorySkills,
    subpath: &str,
) -> Result<Review, HostError> {
    if !repo.candidates.iter().any(|c| c == subpath) {
        return Err(bad("请从已锁定提交中选择技能目录"));
    }
    let prefix = if subpath.is_empty() {
        String::new()
    } else {
        format!("{subpath}/")
    };
    let mut entries = Vec::new();
    let mut paths = BTreeSet::new();
    let mut bytes = 0;
    for blob in &repo.tree {
        let Some(rel) = blob.path.strip_prefix(&prefix) else {
            continue;
        };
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
        entries.push((
            rel.to_owned(),
            repo.repo.raw(&repo.sha, &blob.path),
            size,
            blob.mode == "100755",
        ));
    }
    let downloaded: Vec<_> = stream::iter(entries)
        .map(|(rel, url, size, executable)| async move {
            let bytes = download_bounded(http, url, size, TIMEOUT)
                .await
                .map_err(err)?;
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
            repository: repo.repo.web(),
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
    use super::*;
    use crate::skills_library::LocalSettings;
    use zenpie_host::wasm::SettingsProvider;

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
        let hydrated = settings
            .settings("skills-hub", "default", None)
            .expect("read after restart");
        assert_eq!(hydrated["skills"][0]["files"]["SKILL.md"], body);
        assert_eq!(
            hydrated["assignments"][0]["targets"],
            serde_json::json!({"mode":"specific", "agents":["claude"]})
        );
        assert!(
            !settings
                .view("skills-hub", "default", false)
                .expect("local UI")["skills"][0]
                .as_object()
                .expect("skill entry")
                .contains_key("files")
        );
        assert!(settings.install("skills-hub", &review, vec![]).is_err());
        std::fs::write(data.join("skills/demo-skill/SKILL.md"), "changed")
            .expect("simulate external edit");
        assert!(settings.settings("skills-hub", "default", None).is_err());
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
        assert!(Repository::parse("https://github.com.evil.invalid/example/repo").is_err());
        assert!(Repository::parse("https://github.com/example/repo/tree/main/%2e%2e").is_err());
        let repo = RepositorySkills {
            repo: Repository::parse("example/skills").expect("repo"),
            sha: "1".repeat(40),
            from_skills_sh: false,
            candidates: vec!["a".into()],
            tree: vec![Blob {
                path: "a/SKILL.md".into(),
                mode: "120000".into(),
                kind: "blob".into(),
                size: Some(14),
            }],
        };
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
