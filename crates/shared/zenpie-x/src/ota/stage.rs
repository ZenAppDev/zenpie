use std::fs::{self, File};
use std::io::{BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use crate::crypto::Sha256Hasher;

use super::archive::{
    HASH_CHUNK_BYTES, extract_verified_binaries, parse_checksum_sidecar, sha256_file,
};
use super::locks::OtaLock;
use super::replace::{copy_file_synced, rename_with_retry};
use super::status::{OtaPhase, OtaStatus, save_update_json};
#[cfg(target_os = "macos")]
use super::{AssetFamily, PendingAppBundle, macos_app_bundle_root};
use super::{
    DOWNLOAD_IDLE_TIMEOUT, MAX_CHECKSUM_BYTES, OtaConfig, OtaError, PendingBinary, PendingManifest,
    PreparedUpdate, ReleaseOffer, brief, io_path, validate_download_url,
};

static STAGE_SEQ: AtomicU64 = AtomicU64::new(0);
const DOWNLOAD_CHANNEL_CAP: usize = 32;
const PROGRESS_PERSIST_BYTES: u64 = 256 * 1024;
const PROGRESS_PERSIST_INTERVAL: Duration = Duration::from_millis(250);

pub async fn download_and_stage(
    client: &crate::http::Client,
    cfg: &OtaConfig,
    offer: &ReleaseOffer,
    data_dir: &Path,
    target_dir: &Path,
) -> Result<PreparedUpdate, OtaError> {
    download_and_stage_with_progress(client, cfg, offer, data_dir, target_dir, |_, _| {}).await
}

pub async fn download_and_stage_with_progress<F>(
    client: &crate::http::Client,
    cfg: &OtaConfig,
    offer: &ReleaseOffer,
    data_dir: &Path,
    target_dir: &Path,
    on_progress: F,
) -> Result<PreparedUpdate, OtaError>
where
    F: Fn(u64, Option<u64>) + Send + Sync + 'static,
{
    download_and_stage_dyn(client, cfg, offer, data_dir, target_dir, &on_progress).await
}

pub async fn download_and_install_binary(
    client: &crate::http::Client,
    cfg: &OtaConfig,
    offer: &ReleaseOffer,
    target_dir: &Path,
) -> Result<PathBuf, OtaError> {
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
    let target_dir = crate::strip_verbatim_prefix(target_dir);
    let checksum_bytes = fetch_small(client, &offer.checksum_url, MAX_CHECKSUM_BYTES).await?;
    let expected_sha = parse_checksum_sidecar(&checksum_bytes, Some(&offer.asset_name))?;

    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = std::env::temp_dir().join(format!(
        "zenpie-install-{}-{}-{seq}",
        std::process::id(),
        offer.version
    ));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|e| io_path(&stage_dir, e))?;
    let _guard = TempDirGuard(stage_dir.clone());

    let archive_path = stage_dir.join(&offer.asset_name);
    let actual_sha = stream_download_to_file(
        client,
        &offer.download_url,
        &archive_path,
        cfg.max_archive_bytes,
        None,
        &offer.version,
        &|_, _| {},
    )
    .await?;
    if actual_sha != expected_sha {
        return Err(OtaError::ChecksumMismatch {
            what: format!("更新归档 {}", offer.asset_name),
            expected: expected_sha,
            actual: actual_sha,
        });
    }

    let extracted_dir = stage_dir.join("extracted");
    let (is_zip, family, os, max_bin) = (
        offer.is_zip,
        cfg.family,
        cfg.os.clone(),
        cfg.max_binary_bytes,
    );
    tokio::task::spawn_blocking(move || -> Result<PathBuf, OtaError> {
        let extracted =
            extract_verified_binaries(&archive_path, is_zip, family, &os, &extracted_dir, max_bin)?;
        let bin = extracted
            .into_iter()
            .next()
            .ok_or_else(|| OtaError::UnsafeArchive("归档缺少目标二进制".into()))?;
        fs::create_dir_all(&target_dir).map_err(|e| io_path(&target_dir, e))?;
        let dest = target_dir.join(&bin.name);
        let incoming = crate::suffixed(&dest, ".zenpie-incoming");
        copy_file_synced(&bin.path, &incoming)?;
        let verified_sha = sha256_file(&incoming)?;
        if verified_sha != bin.sha256 {
            let _ = fs::remove_file(&incoming);
            return Err(OtaError::ChecksumMismatch {
                what: format!("安装二进制 {}", bin.name),
                expected: bin.sha256,
                actual: verified_sha,
            });
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&incoming, fs::Permissions::from_mode(0o755))
                .map_err(|e| io_path(&incoming, e))?;
        }
        rename_with_retry(&incoming, &dest)
            .map_err(|e| OtaError::Io(format!("落盘 {}: {e}", dest.display())))?;
        Ok(dest)
    })
    .await
    .map_err(|e| OtaError::Io(format!("安装二进制任务中止：{e}")))?
}

#[inline(never)]
async fn download_and_stage_dyn(
    client: &crate::http::Client,
    cfg: &OtaConfig,
    offer: &ReleaseOffer,
    data_dir: &Path,
    target_dir: &Path,
    on_progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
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
    let update_dir = cfg.family.update_dir(data_dir);
    let _stage_lock = OtaLock::try_acquire(&update_dir)
        .ok_or_else(|| OtaError::Replace("另一个进程正在下载或暂存更新".into()))?;
    let target_dir = crate::strip_verbatim_prefix(target_dir);
    let checksum_bytes = fetch_small(client, &offer.checksum_url, MAX_CHECKSUM_BYTES).await?;
    let expected_sha = parse_checksum_sidecar(&checksum_bytes, Some(&offer.asset_name))?;

    let seq = STAGE_SEQ.fetch_add(1, Ordering::Relaxed);
    let stage_dir = std::env::temp_dir().join(format!(
        "zenpie-update-{}-{}-{seq}",
        std::process::id(),
        offer.version
    ));
    let _ = fs::remove_dir_all(&stage_dir);
    fs::create_dir_all(&stage_dir).map_err(|e| io_path(&stage_dir, e))?;
    let _guard = TempDirGuard(stage_dir.clone());

    let archive_path = stage_dir.join(&offer.asset_name);
    let actual_sha = stream_download_to_file(
        client,
        &offer.download_url,
        &archive_path,
        cfg.max_archive_bytes,
        Some(&update_dir),
        &offer.version,
        on_progress,
    )
    .await?;
    if actual_sha != expected_sha {
        return Err(OtaError::ChecksumMismatch {
            what: format!("更新归档 {}", offer.asset_name),
            expected: expected_sha,
            actual: actual_sha,
        });
    }

    fs::create_dir_all(&update_dir).map_err(|e| io_path(&update_dir, e))?;
    let manifest_path = update_dir.join("manifest.json");
    let _ = crate::remove_if_exists(&manifest_path);

    let (entries, app_bundle) = if offer.asset_name.ends_with(".dmg") {
        #[cfg(target_os = "macos")]
        {
            let (archive_clone, stage_clone, update_clone, target_clone, family) = (
                archive_path.clone(),
                stage_dir.clone(),
                update_dir.clone(),
                target_dir.clone(),
                cfg.family,
            );
            tokio::task::spawn_blocking(move || {
                stage_macos_dmg(
                    family,
                    &archive_clone,
                    &stage_clone,
                    &update_clone,
                    &target_clone,
                )
            })
            .await
            .map_err(|e| OtaError::Io(format!("暂存 DMG 任务中止：{e}")))??
        }
        #[cfg(not(target_os = "macos"))]
        {
            return Err(OtaError::UnsafeArchive("当前平台不支持 .dmg 更新包".into()));
        }
    } else {
        let extracted_dir = stage_dir.join("extracted");
        let (archive_clone, is_zip, family, os, max_bin, update_clone, target_clone) = (
            archive_path.clone(),
            offer.is_zip,
            cfg.family,
            cfg.os.clone(),
            cfg.max_binary_bytes,
            update_dir.clone(),
            target_dir.clone(),
        );
        tokio::task::spawn_blocking(move || -> Result<_, OtaError> {
            let extracted = extract_verified_binaries(
                &archive_clone,
                is_zip,
                family,
                &os,
                &extracted_dir,
                max_bin,
            )?;
            let mut entries = Vec::with_capacity(extracted.len());
            for bin in extracted {
                let moving = update_clone.join(format!("{}.moving", bin.name));
                let pending_file = format!("{}.pending", bin.name);
                let pending = update_clone.join(&pending_file);
                copy_file_synced(&bin.path, &moving)?;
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
                    target_path: target_clone.join(&bin.name),
                    name: bin.name,
                    pending_file,
                    sha256: verified_sha,
                });
            }
            Ok((entries, None))
        })
        .await
        .map_err(|e| OtaError::Io(format!("解压暂存任务中止：{e}")))??
    };
    let (update_owned, manifest_owned, offer_owned, cfg_channel, cfg_family, cur_ver) = (
        update_dir.clone(),
        manifest_path.clone(),
        offer.clone(),
        cfg.channel,
        cfg.family,
        cfg.current_version.clone(),
    );
    tokio::task::spawn_blocking(move || -> Result<PreparedUpdate, OtaError> {
        crate::atomic_write(&update_owned.join("attempts"), b"0")
            .map_err(|e| OtaError::Io(format!("写入 attempts 失败：{e}")))?;
        let relaunch_target = entries.first().map(|e| e.target_path.clone());
        let manifest = PendingManifest {
            version: offer_owned.version.clone(),
            family: cfg_family,
            entries,
            app_bundle,
            relaunch_target,
            relaunch_args: Vec::new(),
            release_notes: offer_owned.release_notes.clone(),
            notes_url: offer_owned.notes_url.clone(),
        };
        save_update_json(&manifest_owned, &manifest, true)
            .map_err(|e| OtaError::Io(format!("写入 manifest.json 失败：{e}")))?;
        let prepared = PreparedUpdate {
            version: offer_owned.version.clone(),
            manifest_path: manifest_owned,
            manifest,
        };
        let mut status = OtaStatus::load_in(&update_owned);
        status.channel = cfg_channel;
        status.offer = Some(offer_owned);
        status.staged_at = Some(crate::now_unix_secs());
        status.previous_version = Some(cur_ver);
        status.last_error = None;
        status.set_ready_from(&prepared);
        let _ = status.save_in(&update_owned);
        Ok(prepared)
    })
    .await
    .map_err(|e| OtaError::Io(format!("写入更新清单任务中止：{e}")))?
}

fn persist_download_progress(
    update_dir: Option<&Path>,
    version: &str,
    downloaded_bytes: u64,
    total_bytes: Option<u64>,
) {
    let Some(update_dir) = update_dir else {
        return;
    };
    let mut status = OtaStatus::load_in(update_dir);
    status.downloaded_bytes = downloaded_bytes;
    status.total_bytes = total_bytes;
    status.phase = OtaPhase::Downloading {
        version: version.to_string(),
        downloaded_bytes,
        total_bytes,
    };
    let _ = status.save_in(update_dir);
}

async fn send_ok(
    client: &crate::http::Client,
    url: &str,
    what: &str,
) -> Result<crate::http::Response, OtaError> {
    let resp = tokio::time::timeout(DOWNLOAD_IDLE_TIMEOUT, client.get(url).send())
        .await
        .map_err(|_| OtaError::Http(format!("{what}响应超时")))?
        .map_err(|e| OtaError::Http(brief(&e.to_string())))?;
    let status = resp.status().as_u16();
    if !(200..300).contains(&status) {
        return Err(OtaError::Http(format!("{what}返回 HTTP {status}")));
    }
    Ok(resp)
}

async fn fetch_small(
    client: &crate::http::Client,
    url: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, OtaError> {
    let mut resp = send_ok(client, url, "拉取校验文件").await?;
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
    client: &crate::http::Client,
    url: &str,
    dest: &Path,
    max_bytes: u64,
    update_dir: Option<&Path>,
    version: &str,
    on_progress: &(dyn Fn(u64, Option<u64>) + Send + Sync),
) -> Result<String, OtaError> {
    let mut resp = send_ok(client, url, "下载更新归档").await?;
    let total_bytes = resp.content_length();
    persist_download_progress(update_dir, version, 0, total_bytes);
    on_progress(0, total_bytes);

    let (tx, mut rx) = mpsc::channel(DOWNLOAD_CHANNEL_CAP);
    let dest_owned = dest.to_path_buf();
    let writer_task = tokio::task::spawn_blocking(move || -> Result<String, OtaError> {
        let file = File::create(&dest_owned).map_err(|e| io_path(&dest_owned, e))?;
        let mut writer = BufWriter::with_capacity(HASH_CHUNK_BYTES, file);
        let mut hasher = Sha256Hasher::new();
        let mut total = 0u64;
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
                .map_err(|e| io_path(&dest_owned, e))?;
        }
        writer.flush().map_err(|e| io_path(&dest_owned, e))?;
        writer
            .into_inner()
            .map_err(|e| io_path(&dest_owned, e.error()))?
            .sync_all()
            .map_err(|e| io_path(&dest_owned, e))?;
        Ok(hasher.finalize_hex())
    });

    let (mut downloaded, mut last_bytes, mut last_at) = (0u64, 0u64, Instant::now());
    let mut stream_err = None;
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
                downloaded = downloaded.saturating_add(chunk.len() as u64);
                on_progress(downloaded, total_bytes);
                if downloaded.saturating_sub(last_bytes) >= PROGRESS_PERSIST_BYTES
                    || last_at.elapsed() >= PROGRESS_PERSIST_INTERVAL
                {
                    persist_download_progress(update_dir, version, downloaded, total_bytes);
                    last_bytes = downloaded;
                    last_at = Instant::now();
                }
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
        Ok(sha) => {
            let final_total = total_bytes.or(Some(downloaded));
            persist_download_progress(update_dir, version, downloaded, final_total);
            on_progress(downloaded, final_total);
            Ok(sha)
        }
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

#[cfg(target_os = "macos")]
struct DmgMountGuard(PathBuf);

#[cfg(target_os = "macos")]
impl Drop for DmgMountGuard {
    fn drop(&mut self) {
        let ok = std::process::Command::new("hdiutil")
            .args(["detach", "-quiet"])
            .arg(&self.0)
            .status()
            .is_ok_and(|s| s.success());
        if !ok {
            let _ = std::process::Command::new("hdiutil")
                .args(["detach", "-force", "-quiet"])
                .arg(&self.0)
                .status();
        }
    }
}

#[cfg(target_os = "macos")]
fn stage_macos_dmg(
    family: AssetFamily,
    dmg_path: &Path,
    stage_dir: &Path,
    update_dir: &Path,
    target_dir: &Path,
) -> Result<(Vec<PendingBinary>, Option<PendingAppBundle>), OtaError> {
    use std::process::Command;

    let bin_name = family.binary_stem();
    let target_exe = target_dir.join(bin_name);
    let target_bundle = macos_app_bundle_root(&target_exe).ok_or_else(|| {
        OtaError::InvalidManifest(format!(
            "当前安装路径 {} 不在 macOS .app 应用包内，无法使用 DMG 更新",
            target_exe.display()
        ))
    })?;

    let mount_dir = stage_dir.join("mnt");
    fs::create_dir_all(&mount_dir).map_err(|e| io_path(&mount_dir, e))?;
    let attach = Command::new("hdiutil")
        .args([
            "attach",
            "-nobrowse",
            "-readonly",
            "-noautoopen",
            "-mountpoint",
        ])
        .arg(&mount_dir)
        .arg(dmg_path)
        .output()
        .map_err(|e| OtaError::Io(format!("挂载 DMG 失败：{e}")))?;
    if !attach.status.success() {
        let stderr = String::from_utf8_lossy(&attach.stderr);
        return Err(OtaError::UnsafeArchive(format!(
            "挂载 DMG 失败：{}",
            brief(stderr.trim())
        )));
    }
    let mount_guard = DmgMountGuard(mount_dir.clone());

    let mounted_app = find_mounted_app_bundle(&mount_dir, bin_name)?;
    let verify = Command::new("codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(&mounted_app)
        .output()
        .map_err(|e| OtaError::Io(format!("校验应用包签名失败：{e}")))?;
    if !verify.status.success() {
        let stderr = String::from_utf8_lossy(&verify.stderr);
        return Err(OtaError::UnsafeArchive(format!(
            "DMG 内应用包代码签名校验失败：{}",
            brief(stderr.trim())
        )));
    }

    let pending_dir_name = "ZenPie.app.pending".to_string();
    let moving_app = update_dir.join("ZenPie.app.moving");
    let pending_app = update_dir.join(&pending_dir_name);
    let _ = fs::remove_dir_all(&moving_app);
    let ditto = Command::new("ditto")
        .arg(&mounted_app)
        .arg(&moving_app)
        .output()
        .map_err(|e| OtaError::Io(format!("复制应用包失败：{e}")))?;
    drop(mount_guard);
    if !ditto.status.success() {
        let _ = fs::remove_dir_all(&moving_app);
        let stderr = String::from_utf8_lossy(&ditto.stderr);
        return Err(OtaError::Io(format!(
            "复制应用包失败：{}",
            brief(stderr.trim())
        )));
    }

    let _ = fs::remove_dir_all(&pending_app);
    rename_with_retry(&moving_app, &pending_app)
        .map_err(|e| OtaError::Io(format!("落盘 {}: {e}", pending_app.display())))?;

    let pending_rel = format!("{pending_dir_name}/Contents/MacOS/{bin_name}");
    let pending_bin = update_dir.join(&pending_rel);
    if !pending_bin.is_file() {
        let _ = fs::remove_dir_all(&pending_app);
        return Err(OtaError::UnsafeArchive(format!(
            "DMG 应用包缺少 Contents/MacOS/{bin_name}"
        )));
    }
    let sha256 = sha256_file(&pending_bin)?;
    let entry = PendingBinary {
        name: bin_name.into(),
        pending_file: pending_rel,
        target_path: target_exe,
        sha256,
    };
    let bundle = PendingAppBundle {
        pending_dir: pending_dir_name,
        target_bundle,
    };
    Ok((vec![entry], Some(bundle)))
}

#[cfg(target_os = "macos")]
fn find_mounted_app_bundle(mount_dir: &Path, bin_name: &str) -> Result<PathBuf, OtaError> {
    let rel_bin = format!("Contents/MacOS/{bin_name}");
    let preferred = mount_dir.join("ZenPie.app");
    if preferred.is_dir() && preferred.join(&rel_bin).is_file() {
        return Ok(preferred);
    }
    for entry in fs::read_dir(mount_dir).map_err(|e| io_path(mount_dir, e))? {
        let path = entry.map_err(|e| io_path(mount_dir, e))?.path();
        if path.is_dir()
            && path.extension().and_then(|s| s.to_str()) == Some("app")
            && path.join(&rel_bin).is_file()
        {
            return Ok(path);
        }
    }
    Err(OtaError::UnsafeArchive(format!(
        "DMG 中未找到包含 {rel_bin} 的 .app 应用包"
    )))
}
