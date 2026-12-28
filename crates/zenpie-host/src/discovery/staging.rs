use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use deser::{Deserialize, Serialize};

use crate::package::{self, MAX_ARCHIVE_BYTES, PackageError};
use crate::{Capabilities, CapabilityDelta, HostPolicy, Manifest, PluginKind, digest_dir};

use super::catalog::{InstallState, find_installed_plugin_dir};
use super::{
    DiscoveryError, PluginReleaseVersion, STAGED_TTL_SECS, Source, check_plugin_id, io,
    repositories_match,
};

const MAX_SHA256_SIDECAR_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StagedMeta {
    schema_version: u32,
    created_at: u64,
    dir: PathBuf,
    diff: UpdateDiff,
    state: InstallState,
}

fn staged_meta_dir(state_dir: &Path, id: &str) -> PathBuf {
    state_dir.join("staged").join(id)
}

pub fn save_staged_meta(state_dir: &Path, staged: &Staged) -> Result<(), DiscoveryError> {
    check_plugin_id(&staged.manifest.id)?;
    let meta = StagedMeta {
        schema_version: 1,
        created_at: zenpie_x::now_unix_secs(),
        dir: staged.dir.clone(),
        diff: staged.diff.clone(),
        state: staged.state.clone(),
    };
    let bytes = zenpie_x::json::to_vec_pretty(&meta).map_err(io)?;
    zenpie_x::atomic_write(
        &staged_meta_dir(state_dir, &staged.manifest.id).join("meta.json"),
        &bytes,
    )
    .map_err(io)
}

pub fn remove_staged_meta(state_dir: &Path, id: &str) {
    if check_plugin_id(id).is_ok() {
        let _ = zenpie_x::remove_dir_all_resilient(&staged_meta_dir(state_dir, id));
    }
}

pub fn check_min_host_version(
    manifest: &Manifest,
    current: crate::Version,
) -> Result<(), DiscoveryError> {
    let Some(min_raw) = &manifest.min_host_version else {
        return Ok(());
    };
    let min_ver = min_raw.parse::<crate::Version>().map_err(|_| {
        DiscoveryError::Mismatch(format!("清单 min_host_version `{min_raw}` 不是合法 SemVer"))
    })?;
    if min_ver > current {
        return Err(DiscoveryError::Mismatch(format!(
            "插件要求宿主版本 >= {min_ver}（当前 {current}）"
        )));
    }
    Ok(())
}

pub fn load_valid_staged(state_dir: &Path, policy: &HostPolicy) -> BTreeMap<String, Staged> {
    let now = zenpie_x::now_unix_secs();
    let mut out = BTreeMap::new();
    for entry in std::fs::read_dir(state_dir.join("staged"))
        .into_iter()
        .flatten()
        .flatten()
    {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let Some(meta) = std::fs::read(dir.join("meta.json"))
            .ok()
            .and_then(|b| zenpie_x::json::from_slice::<StagedMeta>(&b).ok())
        else {
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        };
        let is_staging_child = meta
            .dir
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            == Some(".staging");
        if now.saturating_sub(meta.created_at) > STAGED_TTL_SECS || !meta.dir.is_dir() {
            if is_staging_child && meta.dir.is_dir() {
                let _ = std::fs::remove_dir_all(&meta.dir);
            }
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        }
        let Some(manifest) = std::fs::read_to_string(meta.dir.join("plugin.toml"))
            .ok()
            .and_then(|t| Manifest::parse(&t).ok())
            .filter(|m| m.validate(policy).is_ok())
        else {
            if is_staging_child {
                let _ = std::fs::remove_dir_all(&meta.dir);
            }
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        };
        out.insert(
            manifest.id.clone(),
            Staged {
                dir: meta.dir,
                manifest,
                diff: meta.diff,
                state: meta.state,
            },
        );
    }
    out
}

fn validate_release_asset_url(
    repository: &str,
    tag: &str,
    url: &str,
    required_suffix: &str,
) -> Result<(), DiscoveryError> {
    let bad = |why: &str| DiscoveryError::UntrustedUrl(format!("{url}：{why}"));
    if url.contains(['?', '#', '\\', '%']) {
        return Err(bad("包含 ? # \\ % 等字符"));
    }
    let prefix = format!(
        "{}/releases/download/{tag}/",
        repository.trim_end_matches('/')
    );
    let file = url
        .strip_prefix(&prefix)
        .ok_or_else(|| bad("不在来源仓库对应 tag 的 Release 下"))?;
    if file.is_empty()
        || file.contains('/')
        || file == "."
        || file == ".."
        || !file.ends_with(required_suffix)
    {
        return Err(bad("文件名不合法"));
    }
    if url
        .split_once("://")
        .map_or(url, |(_, r)| r)
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(bad("路径段不合法"));
    }
    Ok(())
}

pub fn validate_download_url(repository: &str, tag: &str, url: &str) -> Result<(), DiscoveryError> {
    validate_release_asset_url(repository, tag, url, ".zenpie-plugin")
}

fn validate_sidecar_url(
    repository: &str,
    tag: &str,
    url: &str,
    release_api_url: Option<&str>,
) -> Result<(), DiscoveryError> {
    if validate_release_asset_url(repository, tag, url, ".zenpie-plugin.sha256").is_ok() {
        return Ok(());
    }
    if let Some(api_url) = release_api_url
        && !url.contains(['?', '#', '\\', '%'])
        && url.ends_with(".sha256")
        && let (Ok(api), Ok(sidecar)) = (
            zenpie_x::url::Url::parse(api_url),
            zenpie_x::url::Url::parse(url),
        )
        && api.origin() == sidecar.origin()
        && !sidecar.path().split('/').any(|s| s == "." || s == "..")
    {
        return Ok(());
    }
    validate_release_asset_url(repository, tag, url, ".zenpie-plugin.sha256")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateDiff {
    pub id: String,
    pub repository: String,
    pub from_version: Option<String>,
    pub to_version: String,
    pub old_combined_sha256: Option<String>,
    pub new_combined_sha256: String,
    pub package_sha256: String,
    pub added: CapabilityDelta,
    pub capabilities: Capabilities,
    pub kind: PluginKind,
    pub kind_escalated: bool,
    pub requires_individual_confirmation: bool,
}

#[derive(Debug, Clone)]
pub struct Staged {
    pub dir: PathBuf,
    pub manifest: Manifest,
    pub diff: UpdateDiff,
    pub state: InstallState,
}

impl Staged {
    pub fn discard(plugins_dir: &Path, state_dir: &Path, id: &str, staged_dir: Option<&Path>) {
        if let Some(dir) = staged_dir.filter(|d| d.exists()) {
            let _ = zenpie_x::remove_dir_all_resilient(dir);
        }
        remove_staged_meta(state_dir, id);
        super::cleanup_staging_dirs(plugins_dir, id);
    }

    pub fn cleanup_stale_staging_dirs(plugins_dir: &Path, max_age: Duration) -> usize {
        let now = std::time::SystemTime::now();
        let mut removed = 0usize;
        for entry in std::fs::read_dir(plugins_dir.join(".staging"))
            .into_iter()
            .flatten()
            .flatten()
        {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let age = entry
                .metadata()
                .ok()
                .and_then(|m| m.modified().ok())
                .and_then(|modified| now.duration_since(modified).ok())
                .unwrap_or_default();
            if age >= max_age && zenpie_x::remove_dir_all_resilient(&path).is_ok() {
                removed += 1;
            }
        }
        removed
    }
}

pub async fn download(
    client: &zenpie_x::http::Client,
    url: &str,
) -> Result<Vec<u8>, DiscoveryError> {
    download_with_limit(client, url, MAX_ARCHIVE_BYTES).await
}

async fn download_with_limit(
    client: &zenpie_x::http::Client,
    url: &str,
    max_bytes: u64,
) -> Result<Vec<u8>, DiscoveryError> {
    let mut resp = client
        .get(url)
        .send()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(DiscoveryError::Http(format!(
            "{url} 返回 {}",
            resp.status().as_u16()
        )));
    }
    let mut out = Vec::new();
    while let Some(chunk) = tokio::time::timeout(Duration::from_secs(30), resp.chunk())
        .await
        .map_err(|_| DiscoveryError::Http("下载 30 秒无进展".into()))?
        .map_err(|e| DiscoveryError::Http(e.to_string()))?
    {
        if (out.len() as u64).saturating_add(chunk.len() as u64) > max_bytes {
            return Err(DiscoveryError::Package(PackageError::TooLarge(format!(
                "下载响应超过上限 {max_bytes} 字节"
            ))));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn verify_sha256(archive: &[u8], expected: &str) -> Result<String, DiscoveryError> {
    let actual = package::sha256_hex(archive);
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(DiscoveryError::PackageDigest {
            expected: expected.to_ascii_lowercase(),
            actual,
        });
    }
    Ok(actual)
}

type FinalizeOutput = (String, Option<(Manifest, String)>, InstallState);
type FinalizeFn<'a> = &'a mut dyn FnMut(&Path, Manifest) -> Result<FinalizeOutput, DiscoveryError>;

#[inline(never)]
fn unpack_and_build_dyn(
    archive: &[u8],
    stage_name: String,
    package_sha256: String,
    plugins_dir: &Path,
    policy: &HostPolicy,
    finalize: FinalizeFn<'_>,
) -> Result<Staged, DiscoveryError> {
    let dir = plugins_dir.join(".staging").join(stage_name);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    let m = package::unpack(archive, &dir, policy)?.manifest;
    let (repo, current_owned, mut state) = match finalize(&dir, m.clone()) {
        Ok(v) => v,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(e);
        }
    };
    let combined = digest_dir(&dir, &m).map_err(|e| {
        let _ = std::fs::remove_dir_all(&dir);
        DiscoveryError::Io(e.to_string())
    })?;
    let (from_version, old_combined_sha256, added, kind_escalated) = match current_owned {
        Some((old, old_sha)) => (
            Some(old.version),
            Some(old_sha),
            CapabilityDelta::added(&old.capabilities, &m.capabilities),
            !old.kind.is_dylib() && m.kind.is_dylib(),
        ),
        None => (
            None,
            None,
            CapabilityDelta::added(&Capabilities::default(), &m.capabilities),
            m.kind.is_dylib(),
        ),
    };
    state.combined_sha256 = combined.clone();
    let diff = UpdateDiff {
        id: m.id.clone(),
        repository: repo,
        from_version,
        to_version: m.version.clone(),
        old_combined_sha256,
        new_combined_sha256: combined,
        package_sha256,
        requires_individual_confirmation: !added.is_empty() || kind_escalated,
        added,
        capabilities: m.capabilities.clone(),
        kind: m.kind,
        kind_escalated,
    };
    Ok(Staged {
        dir,
        manifest: m,
        diff,
        state,
    })
}

#[inline(always)]
fn unpack_and_build(
    archive: &[u8],
    stage_name: String,
    package_sha256: String,
    plugins_dir: &Path,
    policy: &HostPolicy,
    finalize: impl FnOnce(
        &Path,
        Manifest,
    )
        -> Result<(String, Option<(Manifest, String)>, InstallState), DiscoveryError>,
) -> Result<Staged, DiscoveryError> {
    let mut f = Some(finalize);
    unpack_and_build_dyn(
        archive,
        stage_name,
        package_sha256,
        plugins_dir,
        policy,
        &mut |dir, m| {
            f.take()
                .ok_or_else(|| DiscoveryError::Io("finalize called twice".into()))?(
                dir, m
            )
        },
    )
}

fn owned_current(current: Option<(&Manifest, &str)>) -> Option<(Manifest, String)> {
    current.map(|(m, sha)| (m.clone(), sha.to_string()))
}

pub fn stage_archive(
    archive: &[u8],
    id: &str,
    release: &PluginReleaseVersion,
    source: &Source,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    check_plugin_id(id)?;
    validate_download_url(&source.repository, &release.tag, &release.download_url)?;
    let actual = verify_sha256(archive, &release.sha256)?;
    let name = format!("{id}-{}", &actual[..12]);
    unpack_and_build(
        archive,
        name,
        actual.clone(),
        plugins_dir,
        policy,
        |_, m| {
            if m.id != id || m.version != release.version {
                return Err(DiscoveryError::Mismatch(format!(
                    "包内为 {} {}，索引为 {} {}",
                    m.id, m.version, id, release.version
                )));
            }
            if !repositories_match(&m.repository, &source.repository) {
                return Err(DiscoveryError::Mismatch(format!(
                    "包内 repository {} 与来源 {} 不一致",
                    m.repository, source.repository
                )));
            }
            Ok((
                source.repository.clone(),
                owned_current(current),
                InstallState {
                    source_id: Some(source.id.clone()),
                    repository: source.repository.clone(),
                    installed_version: m.version,
                    installed_tag: Some(release.tag.clone()),
                    package_sha256: Some(actual),
                    combined_sha256: String::new(),
                    pinned: false,
                    origin_kind: "registry".into(),
                },
            ))
        },
    )
}

#[derive(Debug, Deserialize)]
struct StandaloneRelease {
    tag_name: String,
    #[deser(default)]
    assets: Vec<StandaloneAsset>,
}

#[derive(Debug, Deserialize)]
struct StandaloneAsset {
    name: String,
    browser_download_url: String,
}

pub async fn resolve_standalone_release(
    client: &zenpie_x::http::Client,
    repository: &str,
    release_api_url: Option<&str>,
) -> Result<(String, String, String), DiscoveryError> {
    let repo = super::normalize_repository(repository);
    let api_url = match release_api_url {
        Some(u) => u.to_string(),
        None => {
            let path = repo.strip_prefix("https://github.com/").ok_or_else(|| {
                DiscoveryError::UntrustedUrl(format!(
                    "无法从 {repo} 推导 GitHub Releases API 地址，请提供标准 GitHub 仓库地址"
                ))
            })?;
            format!("https://api.github.com/repos/{path}/releases/latest")
        }
    };
    let mut resp = client
        .get(&api_url)
        .header("accept", "application/vnd.github+json")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?;
    if !resp.status().is_success() {
        return Err(DiscoveryError::Http(format!(
            "{api_url} 返回 {}",
            resp.status().as_u16()
        )));
    }
    const MAX_RELEASE_JSON_BYTES: usize = 2 * 1024 * 1024;
    let mut bytes = Vec::new();
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?
    {
        if bytes.len().saturating_add(chunk.len()) > MAX_RELEASE_JSON_BYTES {
            return Err(DiscoveryError::Index("Release 元数据体积超过上限".into()));
        }
        bytes.extend_from_slice(&chunk);
    }
    let rel: StandaloneRelease =
        zenpie_x::json::from_slice(&bytes).map_err(|e| DiscoveryError::Index(e.to_string()))?;
    let pkg = rel
        .assets
        .iter()
        .find(|a| a.name.ends_with(".zenpie-plugin"))
        .ok_or_else(|| DiscoveryError::Index("Release 缺少 .zenpie-plugin 资产".into()))?;
    let sha_name = format!("{}.sha256", pkg.name);
    let sha_asset = rel
        .assets
        .iter()
        .find(|a| a.name == sha_name)
        .ok_or_else(|| DiscoveryError::Index(format!("Release 缺少 {sha_name} 校验文件")))?;
    validate_download_url(repo, &rel.tag_name, &pkg.browser_download_url)?;
    validate_sidecar_url(
        repo,
        &rel.tag_name,
        &sha_asset.browser_download_url,
        release_api_url,
    )?;
    let sha_bytes = download_with_limit(
        client,
        &sha_asset.browser_download_url,
        MAX_SHA256_SIDECAR_BYTES,
    )
    .await?;
    let expected = String::from_utf8_lossy(&sha_bytes)
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(DiscoveryError::Index(format!(
            "{sha_name} 不是合法的 64 位 SHA-256 摘要"
        )));
    }
    Ok((rel.tag_name, pkg.browser_download_url.clone(), expected))
}

pub fn stage_standalone_archive(
    archive: &[u8],
    repository: &str,
    tag: &str,
    expected_sha256: &str,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    let actual = verify_sha256(archive, expected_sha256)?;
    let name = format!("repo-{}", &actual[..12]);
    unpack_and_build(
        archive,
        name,
        actual.clone(),
        plugins_dir,
        policy,
        |_, m| {
            check_plugin_id(&m.id)?;
            if !repositories_match(&m.repository, repository) {
                return Err(DiscoveryError::Mismatch(format!(
                    "包内 repository {} 与仓库地址 {} 不一致",
                    m.repository, repository
                )));
            }
            let resolved_current = owned_current(current).or_else(|| {
                find_installed_plugin_dir(plugins_dir, &m.id).map(|(inst_dir, old)| {
                    (old.clone(), digest_dir(&inst_dir, &old).unwrap_or_default())
                })
            });
            if let Some((old, _)) = &resolved_current
                && !repositories_match(&old.repository, repository)
            {
                return Err(DiscoveryError::Mismatch(format!(
                    "已安装插件 `{}` 来自 {}，不能跨仓库用 {} 覆盖",
                    m.id, old.repository, repository
                )));
            }
            let repo_norm = repository.trim_end_matches('/').to_string();
            Ok((
                repo_norm.clone(),
                resolved_current,
                InstallState {
                    source_id: None,
                    repository: repo_norm,
                    installed_version: m.version,
                    installed_tag: Some(tag.to_string()),
                    package_sha256: Some(actual),
                    combined_sha256: String::new(),
                    pinned: false,
                    origin_kind: "repo_release".into(),
                },
            ))
        },
    )
}

fn rollback_root(plugins_dir: &Path, id: &str) -> PathBuf {
    plugins_dir.join(".rollback").join(id)
}

pub fn has_rollback_snapshot(plugins_dir: &Path, id: &str) -> bool {
    check_plugin_id(id).is_ok()
        && std::fs::read_dir(rollback_root(plugins_dir, id))
            .ok()
            .is_some_and(|rd| rd.flatten().any(|e| e.path().is_dir()))
}

fn move_runtime_files(src: &Path, dst: &Path) -> Result<(), DiscoveryError> {
    std::fs::create_dir_all(dst).map_err(io)?;
    for e in std::fs::read_dir(src).map_err(io)? {
        let e = e.map_err(io)?;
        if e.file_name() != "data" {
            std::fs::rename(e.path(), dst.join(e.file_name())).map_err(io)?;
        }
    }
    Ok(())
}

fn clear_runtime_files(dir: &Path) -> Result<(), DiscoveryError> {
    for e in std::fs::read_dir(dir).map_err(io)?.flatten() {
        if e.file_name() != "data" {
            let p = e.path();
            if p.is_dir() {
                std::fs::remove_dir_all(&p).map_err(io)?;
            } else {
                std::fs::remove_file(&p).map_err(io)?;
            }
        }
    }
    Ok(())
}

pub fn apply(
    plugins_dir: &Path,
    data_dir: &Path,
    staged: &Staged,
    confirmed_sha256: &str,
) -> Result<Option<InstallState>, DiscoveryError> {
    if staged.diff.new_combined_sha256 != confirmed_sha256 {
        return Err(DiscoveryError::ConfirmMismatch {
            confirmed: confirmed_sha256.into(),
            staged: staged.diff.new_combined_sha256.clone(),
        });
    }
    let recheck =
        digest_dir(&staged.dir, &staged.manifest).map_err(|e| DiscoveryError::Io(e.to_string()))?;
    if recheck != confirmed_sha256 {
        return Err(DiscoveryError::ConfirmMismatch {
            confirmed: confirmed_sha256.into(),
            staged: recheck,
        });
    }
    let id = &staged.manifest.id;
    check_plugin_id(id)?;
    let target = plugins_dir.join(id);
    let existing_dir = if target.join("plugin.toml").is_file() {
        Some(target.clone())
    } else {
        find_installed_plugin_dir(plugins_dir, id).map(|(dir, _)| dir)
    };
    let legacy = existing_dir.as_ref().filter(|d| **d != target).cloned();
    let previous = InstallState::load(data_dir, id);
    let mut snapshot = None;
    let mut migrated_data = false;
    if let Some(old_dir) = &existing_dir {
        let old_ver =
            Manifest::parse(&std::fs::read_to_string(old_dir.join("plugin.toml")).map_err(io)?)
                .map(|m| m.version)
                .unwrap_or_else(|_| "unknown".into());
        if !old_ver
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'+'))
            || !old_ver.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err(DiscoveryError::State(format!(
                "无法为版本 {old_ver:?} 建立快照"
            )));
        }
        let root = rollback_root(plugins_dir, id);
        if root.exists() {
            std::fs::remove_dir_all(&root).map_err(io)?;
        }
        let snap = root.join(&old_ver);
        move_runtime_files(old_dir, &snap)?;
        snapshot = Some(snap);
        if let Some(prev) = &previous
            && let Err(e) = zenpie_x::json::to_vec(prev).map_err(io).and_then(|bytes| {
                zenpie_x::atomic_write(&root.join("state.json"), &bytes).map_err(io)
            })
        {
            if let Some(s) = &snapshot {
                let _ = move_runtime_files(s, old_dir);
            }
            return Err(e);
        }
    }
    let restore = |migrated: bool| {
        if migrated && let Some(ld) = &legacy {
            let _ = std::fs::rename(target.join("data"), ld.join("data"));
        }
        if let Some(snap) = &snapshot {
            let _ = move_runtime_files(snap, legacy.as_deref().unwrap_or(&target));
        }
    };
    if let Err(e) = std::fs::create_dir_all(&target).map_err(io) {
        restore(false);
        return Err(e);
    }
    if let Some(ld) = &legacy
        && ld.join("data").exists()
        && !target.join("data").exists()
    {
        if let Err(e) = std::fs::rename(ld.join("data"), target.join("data")).map_err(io) {
            restore(false);
            return Err(e);
        }
        migrated_data = true;
    }
    if let Err(e) = move_runtime_files(&staged.dir, &target) {
        let _ = clear_runtime_files(&target);
        restore(migrated_data);
        return Err(e);
    }
    if let Some(ld) = &legacy {
        let _ = std::fs::remove_dir_all(ld);
    }
    let _ = std::fs::remove_dir_all(&staged.dir);
    staged.state.save(data_dir, id)?;
    Ok(previous)
}

pub fn rollback(
    plugins_dir: &Path,
    data_dir: &Path,
    id: &str,
) -> Result<(String, Option<InstallState>), DiscoveryError> {
    check_plugin_id(id)?;
    let root = rollback_root(plugins_dir, id);
    let snap = std::fs::read_dir(&root)
        .map_err(|_| DiscoveryError::State(format!("插件 {id} 没有可回退的快照")))?
        .flatten()
        .find(|e| e.path().is_dir())
        .ok_or_else(|| DiscoveryError::State(format!("插件 {id} 没有可回退的快照")))?;
    let version = snap.file_name().to_string_lossy().into_owned();
    let target = plugins_dir.join(id);
    clear_runtime_files(&target)?;
    move_runtime_files(&snap.path(), &target)?;
    let prev: Option<InstallState> = std::fs::read(root.join("state.json"))
        .ok()
        .and_then(|b| zenpie_x::json::from_slice(&b).ok());
    match &prev {
        Some(p) => p.save(data_dir, id)?,
        None => InstallState::remove(data_dir, id)?,
    }
    std::fs::remove_dir_all(&root).map_err(io)?;
    Ok((version, prev))
}
