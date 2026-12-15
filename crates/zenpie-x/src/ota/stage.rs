//! OTA 流式下载、三阶段 SHA-256 校验与 `<data-dir>/update/` 持久化暂存。

use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::mpsc;

use crate::crypto::Sha256Hasher;

use super::archive::{
    HASH_CHUNK_BYTES, extract_verified_binaries, parse_checksum_sidecar, sha256_file,
};
use super::replace::rename_with_retry;
use super::{
    DOWNLOAD_IDLE_TIMEOUT, MAX_CHECKSUM_BYTES, OtaConfig, OtaError, PendingBinary, PendingManifest,
    PreparedUpdate, ReleaseOffer, brief, validate_download_url,
};

/// 进程内下载暂存目录单调序号，避免同进程并发测试/下载同名碰撞。
static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);
/// 背压通道容量（32 块，见 docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
const DOWNLOAD_CHANNEL_CAP: usize = 32;

/// 流式下载归档与 `.sha256`、执行第 1/2/3 重校验，并持久化暂存至 `<data-dir>/update/`（docs/architecture/04-cicd-ota.md 的「自更新怎么保证安全」一节）。
///
/// `target_dir` 是当前安装 `zenpie` 二进制所在的目录。
pub async fn download_and_stage(
    client: &reqwest::Client,
    cfg: &OtaConfig,
    offer: &ReleaseOffer,
    data_dir: &Path,
    target_dir: &Path,
) -> Result<PreparedUpdate, OtaError> {
    validate_download_url(
        &cfg.download_base,
        &offer.tag,
        &offer.asset_name,
        &offer.download_url,
        cfg.allow_http_for_tests,
    )?;
    if offer.checksum_url != format!("{}.sha256", offer.download_url) {
        return Err(OtaError::UntrustedUrl(offer.checksum_url.clone()));
    }

    let target_dir = dunce::simplified(target_dir);

    let checksum_bytes = fetch_small(client, &offer.checksum_url, MAX_CHECKSUM_BYTES).await?;
    let expected_archive_sha = parse_checksum_sidecar(&checksum_bytes, Some(&offer.asset_name))?;

    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = std::env::temp_dir().join(format!(
        "zenpie-update-{}-{}-{seq}",
        std::process::id(),
        offer.version
    ));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", stage_dir.display())))?;
    let _guard = TempDirGuard(stage_dir.clone());

    let archive_path = stage_dir.join(&offer.asset_name);
    let actual_archive_sha = stream_download_to_file(
        client,
        &offer.download_url,
        &archive_path,
        cfg.max_archive_bytes,
    )
    .await?;
    if actual_archive_sha != expected_archive_sha {
        return Err(OtaError::ChecksumMismatch {
            what: format!("更新归档 {}", offer.asset_name),
            expected: expected_archive_sha,
            actual: actual_archive_sha,
        });
    }

    let extracted_dir = stage_dir.join("extracted");
    let archive_clone = archive_path.clone();
    let is_zip = offer.is_zip;
    let family = cfg.family;
    let os = cfg.os.clone();
    let max_bin = cfg.max_binary_bytes;
    let extracted = tokio::task::spawn_blocking(move || {
        extract_verified_binaries(&archive_clone, is_zip, family, &os, &extracted_dir, max_bin)
    })
    .await
    .map_err(|e| OtaError::Io(format!("解压任务中止：{e}")))??;

    let update_dir = data_dir.join("update");
    fs::create_dir_all(&update_dir)
        .map_err(|e| OtaError::Io(format!("{}: {e}", update_dir.display())))?;
    let manifest_path = update_dir.join("manifest.json");
    let _ = crate::remove_if_exists(&manifest_path);

    let mut entries = Vec::with_capacity(extracted.len());
    for bin in extracted {
        let moving = update_dir.join(format!("{}.moving", bin.name));
        let pending_file = format!("{}.pending", bin.name);
        let pending = update_dir.join(&pending_file);
        let mut src = File::open(&bin.path)
            .map_err(|e| OtaError::Io(format!("{}: {e}", bin.path.display())))?;
        let mut dst = File::create(&moving)
            .map_err(|e| OtaError::Io(format!("写入 {}: {e}", moving.display())))?;
        std::io::copy(&mut src, &mut dst)
            .map_err(|e| OtaError::Io(format!("写入 {}: {e}", moving.display())))?;
        dst.sync_all()
            .map_err(|e| OtaError::Io(format!("{}: {e}", moving.display())))?;
        drop(dst);
        let verified_sha = sha256_file(&moving)?;
        if verified_sha != bin.sha256 {
            let _ = fs::remove_file(&moving);
            return Err(OtaError::ChecksumMismatch {
                what: format!("持久化暂存 {}", bin.name),
                expected: bin.sha256,
                actual: verified_sha,
            });
        }
        rename_with_retry(&moving, &pending)
            .map_err(|e| OtaError::Io(format!("落盘 {}: {e}", pending.display())))?;
        entries.push(PendingBinary {
            target_path: target_dir.join(&bin.name),
            name: bin.name,
            pending_file,
            sha256: verified_sha,
        });
    }

    crate::atomic_write(&update_dir.join("attempts"), b"0")
        .map_err(|e| OtaError::Io(format!("写入 attempts 失败：{e}")))?;

    let relaunch_target = entries.first().map(|e| e.target_path.clone());
    let manifest = PendingManifest {
        version: offer.version.clone(),
        family: cfg.family,
        entries,
        relaunch_target,
        relaunch_args: Vec::new(),
        release_notes: offer.release_notes.clone(),
        notes_url: offer.notes_url.clone(),
    };
    let manifest_bytes = serde_json::to_vec_pretty(&manifest)
        .map_err(|e| OtaError::InvalidManifest(e.to_string()))?;
    crate::atomic_write(&manifest_path, &manifest_bytes)
        .map_err(|e| OtaError::Io(format!("写入 manifest.json 失败：{e}")))?;

    Ok(PreparedUpdate {
        version: offer.version.clone(),
        manifest_path,
        manifest,
    })
}

async fn fetch_small(
    client: &reqwest::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, OtaError> {
    let mut resp = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| OtaError::Http("拉取校验文件超时".into()))?
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(OtaError::Http(format!("拉取校验文件返回 HTTP {status}")));
    }
    let mut buf = Vec::new();
    while let Some(chunk) = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, resp.chunk())
        .await
        .map_err(|_| OtaError::Http("读取校验文件超时".into()))?
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?
    {
        if buf.len().saturating_add(chunk.len()) > max_bytes {
            return Err(OtaError::SizeLimitExceeded {
                what: "校验文件".into(),
                limit: max_bytes as u64,
            });
        }
        buf.extend_from_slice(&chunk);
    }
    Ok(buf)
}

async fn stream_download_to_file(
    client: &reqwest::Client,
    url: &str,
    dest: &Path,
    max_bytes: u64,
) -> Result<String, OtaError> {
    let mut resp = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| OtaError::Http("下载响应头超时".into()))?
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(OtaError::Http(format!("下载更新归档返回 HTTP {status}")));
    }

    let (tx, mut rx) = mpsc::channel(DOWNLOAD_CHANNEL_CAP);
    let dest_owned = dest.to_path_buf();
    let writer_task = tokio::task::spawn_blocking(move || -> Result<String, OtaError> {
        let file = File::create(&dest_owned)
            .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        let mut writer = BufWriter::with_capacity(HASH_CHUNK_BYTES, file);
        let mut hasher = Sha256Hasher::new();
        let mut total: u64 = 0;
        while let Some(chunk) = rx.blocking_recv() {
            let slice: &[u8] = AsRef::<[u8]>::as_ref(&chunk);
            total = total.saturating_add(slice.len() as u64);
            if total > max_bytes {
                return Err(OtaError::SizeLimitExceeded {
                    what: "更新归档".into(),
                    limit: max_bytes,
                });
            }
            hasher.update(slice);
            writer
                .write_all(slice)
                .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        }
        writer
            .flush()
            .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        writer
            .into_inner()
            .map_err(|e| OtaError::Io(format!("{}: {}", dest_owned.display(), e.error())))?
            .sync_all()
            .map_err(|e| OtaError::Io(format!("{}: {e}", dest_owned.display())))?;
        Ok(hasher.finalize_hex())
    });

    let mut stream_err: Option<OtaError> = None;
    loop {
        match tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, resp.chunk()).await {
            Err(_) => {
                stream_err = Some(OtaError::Http("下载空闲超过 30 秒超时".into()));
                break;
            }
            Ok(Ok(None)) => break,
            Ok(Err(e)) => {
                stream_err = Some(OtaError::Http(brief(&e.to_string())));
                break;
            }
            Ok(Ok(Some(chunk))) => {
                if tx.send(chunk).await.is_err() {
                    break;
                }
            }
        }
    }
    drop(tx);
    let write_res = writer_task
        .await
        .map_err(|e| OtaError::Io(format!("写盘任务中止：{e}")))?;
    if let Some(e) = stream_err {
        let _ = fs::remove_file(dest);
        return Err(e);
    }
    match write_res {
        Ok(sha) => Ok(sha),
        Err(e) => {
            let _ = fs::remove_file(dest);
            Err(e)
        }
    }
}

struct TempDirGuard(PathBuf);

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
