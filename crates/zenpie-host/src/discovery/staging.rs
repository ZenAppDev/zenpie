use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::package::{self, MAX_ARCHIVE_BYTES, PackageError};
use crate::{Capabilities, CapabilityDelta, HostPolicy, Manifest, PluginKind, digest_dir};

use super::catalog::{InstallState, find_installed_plugin_dir};
use super::{
    DiscoveryError, RegistryEntry, STAGED_TTL_SECS, Source, check_plugin_id, io, repositories_match,
};

// ------------------------------------------------------------------ 暂存包元数据持久化（state/staged/<id>/）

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

/// 将待确认的暂存预览元数据落盘到 `state/staged/<id>/meta.json`（支持跨重启继续确认，24h TTL）。
pub fn save_staged_meta(state_dir: &Path, staged: &Staged) -> Result<(), DiscoveryError> {
    check_plugin_id(&staged.manifest.id)?;
    let meta = StagedMeta {
        schema_version: 1,
        created_at: zenpie_x::now_unix_secs(),
        dir: staged.dir.clone(),
        diff: staged.diff.clone(),
        state: staged.state.clone(),
    };
    let bytes = serde_json::to_vec_pretty(&meta).map_err(io)?;
    zenpie_x::atomic_write(
        &staged_meta_dir(state_dir, &staged.manifest.id).join("meta.json"),
        &bytes,
    )
    .map_err(io)
}

/// 删除 `state/staged/<id>/` 暂存元数据。
pub fn remove_staged_meta(state_dir: &Path, id: &str) {
    if check_plugin_id(id).is_err() {
        return;
    }
    let _ = zenpie_x::remove_dir_all_resilient(&staged_meta_dir(state_dir, id));
}

/// 校验清单声明的 `min_host_version` 是否兼容当前宿主版本。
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

/// 启动自检并恢复未过期（`< 24h`）且暂存目录仍完整的待确认包，过期或损坏的自动清理（09-persistence-and-caching.md 的「目录分工」一节）。
pub fn load_valid_staged(state_dir: &Path, policy: &HostPolicy) -> BTreeMap<String, Staged> {
    let root = state_dir.join("staged");
    let Ok(entries) = std::fs::read_dir(&root) else {
        return BTreeMap::new();
    };
    let now = zenpie_x::now_unix_secs();
    let mut out = BTreeMap::new();
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let meta_path = dir.join("meta.json");
        let parsed: Option<StagedMeta> = std::fs::read(&meta_path)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let Some(meta) = parsed else {
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        };
        let expired = now.saturating_sub(meta.created_at) > STAGED_TTL_SECS;
        if expired || !meta.dir.is_dir() {
            if meta.dir.is_dir() {
                let _ = std::fs::remove_dir_all(&meta.dir);
            }
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        }
        let manifest = std::fs::read_to_string(meta.dir.join("plugin.toml"))
            .ok()
            .and_then(|t| Manifest::parse(&t).ok())
            .filter(|m| m.validate(policy).is_ok());
        let Some(manifest) = manifest else {
            let _ = std::fs::remove_dir_all(&dir);
            continue;
        };
        let id = manifest.id.clone();
        out.insert(
            id,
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

// ------------------------------------------------------------------ 暂存、Diff、应用与回滚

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
    let after_scheme = url.split_once("://").map_or(url, |(_, r)| r);
    if after_scheme
        .split('/')
        .any(|seg| seg.is_empty() || seg == "." || seg == "..")
    {
        return Err(bad("路径段不合法"));
    }
    Ok(())
}

/// 下载地址白名单（ADR-0013 来源绑定）：必须是 `<repository>/releases/download/<tag>/<file>.zenpie-plugin`，
/// 且不含 `? # \ %`、空段、`.` 或 `..`。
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
    // 仅当调用方显式覆写 `release_api_url`（如本地环回测试桩）时，允许同源 `.sha256` 侧车地址。
    if let Some(api_url) = release_api_url
        && !url.contains(['?', '#', '\\', '%'])
        && url.ends_with(".sha256")
        && let (Ok(api), Ok(sidecar)) = (reqwest::Url::parse(api_url), reqwest::Url::parse(url))
        && api.origin() == sidecar.origin()
        && !sidecar.path().split('/').any(|s| s == "." || s == "..")
    {
        return Ok(());
    }
    validate_release_asset_url(repository, tag, url, ".zenpie-plugin.sha256")
}

/// 版本与权限 Diff（原生确认对话框展示的内容）。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateDiff {
    /// id。
    pub id: String,
    /// 来源仓库。
    pub repository: String,
    /// 旧版本（首次安装为空）。
    pub from_version: Option<String>,
    /// 新版本。
    pub to_version: String,
    /// 旧联合摘要。
    pub old_combined_sha256: Option<String>,
    /// 新联合摘要（确认时必须回传）。
    pub new_combined_sha256: String,
    /// 归档摘要。
    pub package_sha256: String,
    /// 新增权限（首次安装即全部权限）。
    pub added: CapabilityDelta,
    /// 新版完整权限。
    pub capabilities: Capabilities,
    /// 形态。
    pub kind: PluginKind,
    /// 升格为原生动态库。
    pub kind_escalated: bool,
    /// 需要逐个独立确认（权限扩张或升格），不得纳入批量放行。
    pub requires_individual_confirmation: bool,
}

/// 暂存好的一个包。
#[derive(Debug, Clone)]
pub struct Staged {
    /// 暂存目录。
    pub dir: PathBuf,
    /// 新清单。
    pub manifest: Manifest,
    /// Diff。
    pub diff: UpdateDiff,
    /// 安装记录（应用时写入）。
    pub state: InstallState,
}

const MAX_SHA256_SIDECAR_BYTES: u64 = 64 * 1024;

/// 下载归档（流式计数，超过上限即中止）。
pub async fn download(client: &reqwest::Client, url: &str) -> Result<Vec<u8>, DiscoveryError> {
    download_with_limit(client, url, MAX_ARCHIVE_BYTES).await
}

async fn download_with_limit(
    client: &reqwest::Client,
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
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(30), resp.chunk())
            .await
            .map_err(|_| DiscoveryError::Http("下载 30 秒无进展".into()))?
            .map_err(|e| DiscoveryError::Http(e.to_string()))?;
        let Some(chunk) = chunk else { break };
        if out.len() as u64 + chunk.len() as u64 > max_bytes {
            return Err(DiscoveryError::Package(PackageError::TooLarge(format!(
                "下载响应超过上限 {max_bytes} 字节"
            ))));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn build_update_diff(
    manifest: &Manifest,
    repository: String,
    new_combined_sha256: String,
    package_sha256: String,
    current: Option<(&Manifest, &str)>,
) -> UpdateDiff {
    let (from_version, old_combined_sha256, added, kind_escalated) = match current {
        Some((old, old_sha)) => (
            Some(old.version.clone()),
            Some(old_sha.to_string()),
            CapabilityDelta::added(&old.capabilities, &manifest.capabilities),
            !old.kind.is_dylib() && manifest.kind.is_dylib(),
        ),
        None => (
            None,
            None,
            CapabilityDelta::added(&Capabilities::default(), &manifest.capabilities),
            manifest.kind.is_dylib(),
        ),
    };
    UpdateDiff {
        id: manifest.id.clone(),
        repository,
        from_version,
        to_version: manifest.version.clone(),
        old_combined_sha256,
        new_combined_sha256,
        package_sha256,
        requires_individual_confirmation: !added.is_empty() || kind_escalated,
        added,
        capabilities: manifest.capabilities.clone(),
        kind: manifest.kind,
        kind_escalated,
    }
}

/// 校验归档、解包到 `<plugins>/.staging/<id>-<sha8>/` 并生成 Diff。Stage 0：全程不执行插件代码。
pub fn stage_archive(
    archive: &[u8],
    entry: &RegistryEntry,
    source: &Source,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    check_plugin_id(&entry.id)?;
    validate_download_url(&source.repository, &entry.tag, &entry.download_url)?;
    let actual = package::sha256_hex(archive);
    if !actual.eq_ignore_ascii_case(&entry.sha256) {
        return Err(DiscoveryError::PackageDigest {
            expected: entry.sha256.to_ascii_lowercase(),
            actual,
        });
    }
    let dir = plugins_dir
        .join(".staging")
        .join(format!("{}-{}", entry.id, &actual[..12]));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    let unpacked = package::unpack(archive, &dir, policy)?;
    let m = unpacked.manifest;
    if m.id != entry.id || m.version != entry.version {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(DiscoveryError::Mismatch(format!(
            "包内为 {} {}，索引为 {} {}",
            m.id, m.version, entry.id, entry.version
        )));
    }
    if !repositories_match(&m.repository, &source.repository) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(DiscoveryError::Mismatch(format!(
            "包内 repository {} 与来源 {} 不一致",
            m.repository, source.repository
        )));
    }
    let combined = match digest_dir(&dir, &m) {
        Ok(c) => c,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&dir);
            return Err(DiscoveryError::Io(e.to_string()));
        }
    };
    let diff = build_update_diff(
        &m,
        source.repository.clone(),
        combined.clone(),
        actual.clone(),
        current,
    );
    let state = InstallState {
        source_id: Some(source.id.clone()),
        repository: source.repository.clone(),
        installed_version: m.version.clone(),
        installed_tag: Some(entry.tag.clone()),
        package_sha256: Some(actual),
        combined_sha256: combined,
        pinned: false,
        origin_kind: "registry".into(),
    };
    Ok(Staged {
        dir,
        manifest: m,
        diff,
        state,
    })
}

/// 从本地开发目录暂存插件（`zenpie plugins install --dev <dir>`）：
/// 先走 `package::pack` + `package::unpack` 复用全部 Stage 0 安全校验（拒软链、路径穿越与大小上限），
/// 再计算联合摘要与权限 Diff；应用后记为 `origin_kind = "dev_dir"`（不参与远端索引更新）。
pub fn stage_dir(
    src_dir: &Path,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    let (archive, actual) = package::pack(src_dir)?;
    let stage_id = src_dir
        .join("plugin.toml")
        .exists()
        .then(|| std::fs::read_to_string(src_dir.join("plugin.toml")).ok())
        .flatten()
        .and_then(|t| Manifest::parse(&t).ok())
        .map(|m| m.id)
        .ok_or_else(|| DiscoveryError::State("本地目录缺少合法的 plugin.toml".into()))?;
    check_plugin_id(&stage_id)?;
    let dir = plugins_dir
        .join(".staging")
        .join(format!("{stage_id}-dev-{}", &actual[..12]));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    let unpacked = package::unpack(&archive, &dir, policy)?;
    let m = unpacked.manifest;
    let combined = digest_dir(&dir, &m).map_err(|e| DiscoveryError::Io(e.to_string()))?;
    let diff = build_update_diff(
        &m,
        m.repository.clone(),
        combined.clone(),
        actual.clone(),
        current,
    );
    let state = InstallState {
        source_id: None,
        repository: m.repository.clone(),
        installed_version: m.version.clone(),
        installed_tag: None,
        package_sha256: Some(actual),
        combined_sha256: combined,
        pinned: false,
        origin_kind: "dev_dir".into(),
    };
    Ok(Staged {
        dir,
        manifest: m,
        diff,
        state,
    })
}

#[derive(Debug, Deserialize)]
struct StandaloneRelease {
    tag_name: String,
    #[serde(default)]
    assets: Vec<StandaloneAsset>,
}

#[derive(Debug, Deserialize)]
struct StandaloneAsset {
    name: String,
    browser_download_url: String,
}

/// 解析无 `registry.json` 的社区单插件仓库最新 GitHub Release（`E2E-DISCOVERY-003`）。
///
/// 返回 `(tag, package_download_url, expected_package_sha256)`；严格校验 `.zenpie-plugin` 资产与
/// 同名 `.sha256` sidecar 均位于 `<repository>/releases/download/<tag>/` 下。
pub async fn resolve_standalone_release(
    client: &reqwest::Client,
    repository: &str,
    release_api_url: Option<&str>,
) -> Result<(String, String, String), DiscoveryError> {
    let repo = repository.trim_end_matches('/');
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
    let resp = client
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
    let bytes = resp
        .bytes()
        .await
        .map_err(|e| DiscoveryError::Http(e.to_string()))?;
    let rel: StandaloneRelease =
        serde_json::from_slice(&bytes).map_err(|e| DiscoveryError::Index(e.to_string()))?;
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
    let sha_text = String::from_utf8_lossy(&sha_bytes);
    let expected = sha_text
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

/// 校验并暂存来自社区单插件仓库 Release 的归档包（Stage 0 全程不执行插件代码）。
pub fn stage_standalone_archive(
    archive: &[u8],
    repository: &str,
    tag: &str,
    expected_sha256: &str,
    plugins_dir: &Path,
    current: Option<(&Manifest, &str)>,
    policy: &HostPolicy,
) -> Result<Staged, DiscoveryError> {
    let actual = package::sha256_hex(archive);
    if !actual.eq_ignore_ascii_case(expected_sha256) {
        return Err(DiscoveryError::PackageDigest {
            expected: expected_sha256.to_ascii_lowercase(),
            actual,
        });
    }
    let dir = plugins_dir
        .join(".staging")
        .join(format!("repo-{}", &actual[..12]));
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(io)?;
    }
    let unpacked = package::unpack(archive, &dir, policy)?;
    let m = unpacked.manifest;
    if let Err(e) = check_plugin_id(&m.id) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(e);
    }
    if !repositories_match(&m.repository, repository) {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(DiscoveryError::Mismatch(format!(
            "包内 repository {} 与仓库地址 {} 不一致",
            m.repository, repository
        )));
    }
    let resolved_current = match current {
        Some((old, old_sha)) => Some((old.clone(), old_sha.to_string())),
        None => find_installed_plugin_dir(plugins_dir, &m.id).map(|(inst_dir, old)| {
            let sha = digest_dir(&inst_dir, &old).unwrap_or_default();
            (old, sha)
        }),
    };
    if let Some((old, _)) = &resolved_current
        && !repositories_match(&old.repository, repository)
    {
        let _ = std::fs::remove_dir_all(&dir);
        return Err(DiscoveryError::Mismatch(format!(
            "已安装插件 `{}` 来自 {}，不能跨仓库用 {} 覆盖",
            m.id, old.repository, repository
        )));
    }
    let combined = digest_dir(&dir, &m).map_err(|e| {
        let _ = std::fs::remove_dir_all(&dir);
        DiscoveryError::Io(e.to_string())
    })?;
    let current_ref = resolved_current
        .as_ref()
        .map(|(old, old_sha)| (old, old_sha.as_str()));
    let repo_norm = repository.trim_end_matches('/').to_string();
    let diff = build_update_diff(
        &m,
        repo_norm.clone(),
        combined.clone(),
        actual.clone(),
        current_ref,
    );
    let state = InstallState {
        source_id: None,
        repository: repo_norm,
        installed_version: m.version.clone(),
        installed_tag: Some(tag.to_string()),
        package_sha256: Some(actual),
        combined_sha256: combined,
        pinned: false,
        origin_kind: "repo_release".into(),
    };
    Ok(Staged {
        dir,
        manifest: m,
        diff,
        state,
    })
}

fn rollback_root(plugins_dir: &Path, id: &str) -> PathBuf {
    plugins_dir.join(".rollback").join(id)
}

/// 检查指定插件是否存在至少一个可回退的旧版本快照目录。
pub fn has_rollback_snapshot(plugins_dir: &Path, id: &str) -> bool {
    if check_plugin_id(id).is_err() {
        return false;
    }
    let root = rollback_root(plugins_dir, id);
    std::fs::read_dir(root)
        .ok()
        .is_some_and(|rd| rd.flatten().any(|e| e.path().is_dir()))
}

/// 把 `src` 下除 `data/` 外的全部条目移动到 `dst`。
fn move_runtime_files(src: &Path, dst: &Path) -> Result<(), DiscoveryError> {
    std::fs::create_dir_all(dst).map_err(io)?;
    for e in std::fs::read_dir(src).map_err(io)? {
        let e = e.map_err(io)?;
        if e.file_name() == "data" {
            continue;
        }
        std::fs::rename(e.path(), dst.join(e.file_name())).map_err(io)?;
    }
    Ok(())
}

/// 应用暂存包（用户已确认 `confirmed_sha256`）：旧版移入回退快照、新版就位、保留 `data/`、写安装记录。
/// 任一步失败自动还原旧版。返回上一份安装记录（供调用方回滚信任账本）。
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
    // 暂存目录在确认后仍要复核，防止暂存期间被篡改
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
    let legacy_non_canonical = existing_dir.as_ref().filter(|d| **d != target).cloned();
    let previous = InstallState::load(data_dir, id);
    let mut snapshot = None;
    let mut migrated_data_from_legacy = false;
    if let Some(old_dir) = &existing_dir {
        let old_version =
            Manifest::parse(&std::fs::read_to_string(old_dir.join("plugin.toml")).map_err(io)?)
                .map(|m| m.version)
                .unwrap_or_else(|_| "unknown".into());
        if !old_version
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'+'))
            || !old_version.starts_with(|c: char| c.is_ascii_digit())
        {
            return Err(DiscoveryError::State(format!(
                "无法为版本 {old_version:?} 建立快照"
            )));
        }
        let root = rollback_root(plugins_dir, id);
        // 只保留最近 1 个回退点
        if root.exists() {
            std::fs::remove_dir_all(&root).map_err(io)?;
        }
        let snap = root.join(&old_version);
        move_runtime_files(old_dir, &snap)?;
        snapshot = Some(snap);
        if let Some(prev) = &previous {
            let write_res = serde_json::to_vec(prev).map_err(io).and_then(|bytes| {
                zenpie_x::atomic_write(&root.join("state.json"), &bytes).map_err(io)
            });
            if let Err(e) = write_res {
                if let Some(s) = &snapshot {
                    let _ = move_runtime_files(s, old_dir);
                }
                return Err(e);
            }
        }
    }
    let restore_on_error = |migrated_data: bool| {
        if migrated_data && let Some(legacy_dir) = &legacy_non_canonical {
            let _ = std::fs::rename(target.join("data"), legacy_dir.join("data"));
        }
        if let Some(snap) = &snapshot {
            let restore_dir = legacy_non_canonical.as_deref().unwrap_or(&target);
            let _ = move_runtime_files(snap, restore_dir);
        }
    };
    if let Err(e) = std::fs::create_dir_all(&target).map_err(io) {
        restore_on_error(false);
        return Err(e);
    }
    if let Some(legacy_dir) = &legacy_non_canonical {
        let legacy_data = legacy_dir.join("data");
        let target_data = target.join("data");
        if legacy_data.exists() && !target_data.exists() {
            if let Err(e) = std::fs::rename(&legacy_data, &target_data).map_err(io) {
                restore_on_error(false);
                return Err(e);
            }
            migrated_data_from_legacy = true;
        }
    }
    if let Err(e) = move_runtime_files(&staged.dir, &target) {
        // 失败：清掉半成品，还原旧版
        for entry in std::fs::read_dir(&target).into_iter().flatten().flatten() {
            if entry.file_name() != "data" {
                let p = entry.path();
                let _ = if p.is_dir() {
                    std::fs::remove_dir_all(&p)
                } else {
                    std::fs::remove_file(&p)
                };
            }
        }
        restore_on_error(migrated_data_from_legacy);
        return Err(e);
    }
    if let Some(legacy_dir) = &legacy_non_canonical {
        let _ = std::fs::remove_dir_all(legacy_dir);
    }
    let _ = std::fs::remove_dir_all(&staged.dir);
    staged.state.save(data_dir, id)?;
    Ok(previous)
}

/// 回退到最近一份快照。返回回退到的版本与当时的安装记录。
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
    // 当前版本整体丢弃（data/ 保留）
    for e in std::fs::read_dir(&target).map_err(io)?.flatten() {
        if e.file_name() != "data" {
            let p = e.path();
            if p.is_dir() {
                std::fs::remove_dir_all(&p).map_err(io)?;
            } else {
                std::fs::remove_file(&p).map_err(io)?;
            }
        }
    }
    move_runtime_files(&snap.path(), &target)?;
    let prev: Option<InstallState> = std::fs::read(root.join("state.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok());
    match &prev {
        Some(p) => p.save(data_dir, id)?,
        None => InstallState::remove(data_dir, id)?,
    }
    std::fs::remove_dir_all(&root).map_err(io)?;
    Ok((version, prev))
}
