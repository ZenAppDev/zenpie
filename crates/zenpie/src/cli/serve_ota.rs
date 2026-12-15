//! `zenpie serve` 网关启动引导与单二进制 OTA 更新流程。

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use zenpie_host::HostPolicy;

use super::{CliUpdateChannel, UpdateCommand, dirs, fail, print_json, runtime};

#[derive(Debug, Clone, Copy)]
pub(super) struct ServeFlags {
    pub(super) headless: bool,
    pub(super) dev_allow_private_network: bool,
    pub(super) allow_stdio_mcp: bool,
}

pub(super) fn serve(
    home: Option<&PathBuf>,
    inference_addr: SocketAddr,
    admin_addr: SocketAddr,
    flags: ServeFlags,
    zone: Option<String>,
    env_label: Option<String>,
) -> ExitCode {
    let d = match dirs(home) {
        Ok(d) => d,
        Err(e) => return fail(e),
    };
    // Managed daemons spawned by `daemonctl` redirect stderr to `zenpie-boot.log` (for pre-tracing
    // startup failures only), while runtime gateway tracing flows into the single redacted
    // `zenpie-YYYY-MM-DD.jsonl` via `RuntimeLogBridgeLayer`. Direct CLI / container `zenpie serve`
    // invocations still echo tracing lines to stderr.
    let also_stderr = std::env::var_os("ZENPIE_DAEMON_MANAGED").is_none();
    let _log_guard = zenpie_x::logging::init_bridge_logging(also_stderr);
    if !zenpie_x::ota::is_update_disabled()
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = zenpie_x::ota::cleanup_stale_stages(&std::env::temp_dir());
        zenpie_x::ota::cleanup_previous_binaries(&d.data, std::slice::from_ref(&exe));
        match zenpie_x::ota::reconcile_pending_update(
            &d.data,
            env!("CARGO_PKG_VERSION"),
            |manifest_path, manifest| {
                // 保留本次 `zenpie serve` 的全部命令行参数（如 --home / 端口 / --headless），
                // 确保替换器重拉起时不会因缺少 `serve` 子命令直接退出
                let mut updated = manifest.clone();
                updated.relaunch_args = std::env::args().skip(1).collect();
                if let Ok(bytes) = serde_json::to_vec_pretty(&updated) {
                    let _ = zenpie_x::atomic_write(manifest_path, &bytes);
                }
                #[cfg(windows)]
                crate::win_console::clear_std_handle_inheritance();
                let armed =
                    zenpie_x::ota::replace::arm_replacer(&d.data, manifest_path, &exe, true)?;
                armed.keep_until_exit();
                Ok(())
            },
        ) {
            zenpie_x::ota::PendingUpdate::Armed(_) => return ExitCode::SUCCESS,
            zenpie_x::ota::PendingUpdate::Applied(ver) => {
                tracing::info!(version = %ver, "zenpie 本地服务已完成版本更新");
            }
            zenpie_x::ota::PendingUpdate::None => {}
        }
    }
    let dirs_for_ota = d.clone();
    let mut opts = zenpie_gateway::gateway::GatewayOptions::local(d);
    opts.inference_addr = inference_addr;
    opts.admin_addr = admin_addr;
    opts.zone = zone;
    opts.env = env_label;
    if flags.headless {
        opts.host_policy = HostPolicy::headless();
    }
    opts.allow_stdio_mcp = flags.allow_stdio_mcp || !flags.headless;
    if flags.dev_allow_private_network {
        opts.http_policy = zenpie_host::wasm::HttpPolicy::permissive_for_tests();
    }
    opts.bootstrap_admin_key = std::env::var("ZENPIE_ADMIN_KEY")
        .ok()
        .filter(|k| !k.is_empty());
    let rt = runtime();
    let code = rt.block_on(async move {
        let running = match zenpie_gateway::gateway::start(opts).await {
            Ok(r) => r,
            Err(e) => {
                tracing::error!("zenpie 本地服务启动失败：{e}");
                return fail(e);
            }
        };
        let first_boot = match running.shared.bootstrap_initial_keys_if_empty() {
            Ok(b) => b,
            Err(e) => {
                tracing::warn!("首次启动自动签发初始密钥失败：{e}");
                None
            }
        };
        if let Some(boot) = &first_boot {
            let banner = super::keys::format_first_boot_box(
                boot,
                running.admin_addr,
                running.inference_addr,
            );
            eprintln!("{banner}");
            let _ = std::io::Write::flush(&mut std::io::stderr());
        }
        // 机器可读的就绪行：daemonctl / e2e 读取 stdout 首行 JSON 获取实际端口与不可变节点身份
        println!(
            "{}",
            serde_json::json!({
                "event": "ready",
                "instance_id": running.shared.instance_id(),
                "inference": running.inference_addr.to_string(),
                "admin": running.admin_addr.to_string(),
            })
        );
        let _ = std::io::Write::flush(&mut std::io::stdout());
        let shared = std::sync::Arc::clone(&running.shared);
        tokio::spawn(async move {
            let _ = tokio::signal::ctrl_c().await;
            shared.request_shutdown();
        });
        if !zenpie_x::ota::is_update_disabled()
            && let Ok(exe) = std::env::current_exe()
        {
            let relaunch_args: Vec<String> = std::env::args().skip(1).collect();
            let ota_shared = std::sync::Arc::clone(&running.shared);
            tokio::spawn(run_headless_idle_ota_loop(
                ota_shared,
                dirs_for_ota,
                exe,
                relaunch_args,
            ));
        }
        running.wait().await;
        zenpie_x::logging::set_runtime_log_sink(None);
        ExitCode::SUCCESS
    });
    // Bounded runtime teardown so lingering blocking tasks can never hang process exit and keep
    // `zenpie.exe` locked during Quit All or OTA replacement.
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    code
}

const fn current_asset_family() -> zenpie_x::ota::AssetFamily {
    zenpie_x::ota::AssetFamily::Zenpie
}

fn load_stored_update_channel(home: Option<&PathBuf>) -> zenpie_x::ota::UpdateChannel {
    let Ok(d) = dirs(home) else {
        return zenpie_x::ota::UpdateChannel::Stable;
    };
    zenpie_x::ota::UpdatePreferences::load_from_dirs(&d).channel
}

/// 探测本机桌面端（`zenpie --gui`）单实例 IPC 是否在线（发送非激活 `ping`，绝不唤起或抢焦点）。
pub(crate) async fn is_desktop_gui_running(runtime_dir: &Path) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime_dir, "zenpie-gui");
    zenpie_x::ipc::call_with_timeout(&ep, br#"{"cmd":"ping"}"#, std::time::Duration::from_secs(1))
        .await
        .is_ok()
}

/// 无头 `zenpie serve` 后台空闲自动更新循环。
///
/// - 若本机桌面端 `zenpie --gui` 在线（`ping` 应答），完全交由桌面端统筹单二进制替换，避免双进程锁冲突；
/// - 否则每小时命中 6 小时 ETag 缓存检查新版本，发现后后台四重校验暂存，待网关无在途请求且连续空闲
///   [`zenpie_x::ota::DEFAULT_IDLE_AUTO_UPDATE_SECS`] 秒时，保留全部原始 `serve` 参数装弹并优雅停机重拉起。
async fn run_headless_idle_ota_loop(
    shared: std::sync::Arc<zenpie_gateway::gateway::Shared>,
    dirs: zenpie_x::dirs::Dirs,
    exe: PathBuf,
    relaunch_args: Vec<String>,
) {
    use std::time::{Duration, Instant};

    use zenpie_x::ota::{
        DEFAULT_IDLE_AUTO_UPDATE_SECS, IdleAutoUpdateCheck, IdleAutoUpdateGuard,
        MAX_AUTO_APPLY_FAILURES, OtaConfig, PreparedUpdate, ReleaseOffer, UpdatePreferences,
        auto_apply_backoff, check_latest_cached, download_and_stage,
        http_client_with_network_config, replace, should_auto_apply_when_idle,
    };

    const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
    const INITIAL_DELAY: Duration = Duration::from_secs(60);
    let grace = Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS);

    fn backoff_deadline(guard: &IdleAutoUpdateGuard) -> Option<tokio::time::Instant> {
        if guard.is_paused_non_retryable()
            || guard.consecutive_failures() >= MAX_AUTO_APPLY_FAILURES
        {
            return None;
        }
        let delay = auto_apply_backoff(guard.consecutive_failures());
        (!delay.is_zero()).then(|| tokio::time::Instant::now() + delay)
    }

    fn remaining_idle_wait(shared: &zenpie_gateway::gateway::Shared, grace: Duration) -> Duration {
        if shared.active_requests() > 0 {
            grace
        } else {
            Duration::from_secs(
                DEFAULT_IDLE_AUTO_UPDATE_SECS
                    .saturating_sub(shared.idle_secs())
                    .max(1),
            )
        }
    }

    async fn wait_for_shutdown(rx: &mut tokio::sync::watch::Receiver<bool>) {
        let _ = rx.wait_for(|stop| *stop).await;
    }

    let mut shutdown_rx = shared.subscribe_shutdown();
    let mut guard = IdleAutoUpdateGuard::default();
    let mut pending_offer: Option<ReleaseOffer> = None;
    let mut staged: Option<PreparedUpdate> = None;
    let mut idle_deadline: Option<tokio::time::Instant> = None;

    // 启动后先等待一个宽限窗口，避免刚启动立即拉网或重装。
    tokio::select! {
        () = wait_for_shutdown(&mut shutdown_rx) => return,
        () = tokio::time::sleep(INITIAL_DELAY) => {}
    }

    let mut check_tick = tokio::time::interval(CHECK_INTERVAL);
    check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        let has_work = (pending_offer.is_some() || staged.is_some()) && idle_deadline.is_some();
        tokio::select! {
            () = wait_for_shutdown(&mut shutdown_rx) => break,
            _ = check_tick.tick() => {
                let prefs = UpdatePreferences::load_from_dirs(&dirs);
                if !prefs.auto_check || !prefs.auto_apply_when_idle {
                    idle_deadline = None;
                    continue;
                }
                if is_desktop_gui_running(&dirs.runtime).await {
                    idle_deadline = None;
                    continue;
                }
                if staged
                    .as_ref()
                    .is_some_and(|p| guard.can_attempt(&p.version, Instant::now()))
                {
                    if idle_deadline.is_none() {
                        idle_deadline = Some(
                            tokio::time::Instant::now() + remaining_idle_wait(&shared, grace),
                        );
                    }
                    continue;
                }
                let net_cfg = zenpie_x::proxy::load_network_config(&dirs).unwrap_or_default();
                let Ok(client) = http_client_with_network_config(&[], &net_cfg) else {
                    continue;
                };
                let cfg = OtaConfig::official(current_asset_family(), env!("CARGO_PKG_VERSION"))
                    .with_channel(prefs.channel);
                match check_latest_cached(&client, &cfg, &dirs.ota_cache_path(), false).await {
                    Ok(Some(offer)) => {
                        if staged
                            .as_ref()
                            .is_some_and(|p| p.version != offer.version)
                        {
                            staged = None;
                        }
                        if staged.is_none() {
                            pending_offer = Some(offer);
                            idle_deadline = Some(tokio::time::Instant::now());
                        }
                    }
                    Ok(None) => {
                        pending_offer = None;
                        if staged.is_none() {
                            idle_deadline = None;
                        }
                    }
                    Err(err) => {
                        tracing::debug!("后台服务自动检查更新失败：{err}");
                    }
                }
            }
            () = async {
                if let Some(at) = idle_deadline {
                    tokio::time::sleep_until(at).await;
                } else {
                    std::future::pending::<()>().await;
                }
            }, if has_work => {
                idle_deadline = None;
                let prefs = UpdatePreferences::load_from_dirs(&dirs);
                if !prefs.auto_check || !prefs.auto_apply_when_idle {
                    continue;
                }
                if is_desktop_gui_running(&dirs.runtime).await {
                    continue;
                }
                if staged.is_none()
                    && let Some(offer) = pending_offer.clone()
                {
                    if !guard.can_attempt(&offer.version, Instant::now()) {
                        idle_deadline = backoff_deadline(&guard);
                        continue;
                    }
                    let Some(target_dir) = exe.parent().map(PathBuf::from) else {
                        continue;
                    };
                    if let Err(err) = replace::ensure_target_writable(&target_dir) {
                        guard.record_failure(&offer.version, &err, Instant::now());
                        idle_deadline = backoff_deadline(&guard);
                        tracing::warn!(version = %offer.version, "后台服务安装目录不可写，已暂停自动更新：{err}");
                        continue;
                    }
                    let net_cfg = zenpie_x::proxy::load_network_config(&dirs).unwrap_or_default();
                    let Ok(client) = http_client_with_network_config(&[], &net_cfg) else {
                        idle_deadline = Some(tokio::time::Instant::now() + grace);
                        continue;
                    };
                    let cfg = OtaConfig::official(current_asset_family(), env!("CARGO_PKG_VERSION"))
                        .with_channel(prefs.channel);
                    match download_and_stage(&client, &cfg, &offer, &dirs.data, &target_dir).await {
                        Ok(prep) => {
                            staged = Some(prep);
                            pending_offer = None;
                        }
                        Err(err) => {
                            guard.record_failure(&offer.version, &err, Instant::now());
                            idle_deadline = backoff_deadline(&guard);
                            tracing::warn!(version = %offer.version, "后台服务自动下载更新失败：{err}");
                            continue;
                        }
                    }
                }

                let Some(mut prep) = staged.clone() else {
                    continue;
                };
                if !guard.can_attempt(&prep.version, Instant::now()) {
                    idle_deadline = backoff_deadline(&guard);
                    continue;
                }
                let check = IdleAutoUpdateCheck {
                    auto_disabled: zenpie_x::ota::is_update_disabled(),
                    auto_check: prefs.auto_check,
                    auto_apply_when_idle: prefs.auto_apply_when_idle,
                    apply_in_progress: false,
                    gateway_active_requests: shared.active_requests(),
                    gateway_idle_secs: shared.idle_secs(),
                    grace_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
                    ui_busy: false,
                };
                if !should_auto_apply_when_idle(check) {
                    idle_deadline =
                        Some(tokio::time::Instant::now() + remaining_idle_wait(&shared, grace));
                    continue;
                }
                // 停机前二次复核桌面端在线态与网关连续空闲态，防止并发锁冲突与打断新请求。
                if is_desktop_gui_running(&dirs.runtime).await {
                    continue;
                }
                if !shared.is_idle_for(grace) {
                    idle_deadline =
                        Some(tokio::time::Instant::now() + remaining_idle_wait(&shared, grace));
                    continue;
                }
                prep.manifest.relaunch_args = relaunch_args.clone();
                if let Ok(bytes) = serde_json::to_vec_pretty(&prep.manifest)
                    && let Err(err) = zenpie_x::atomic_write(&prep.manifest_path, &bytes)
                {
                    let ota_err = zenpie_x::ota::OtaError::Io(err.to_string());
                    guard.record_failure(&prep.version, &ota_err, Instant::now());
                    idle_deadline = backoff_deadline(&guard);
                    continue;
                }
                #[cfg(windows)]
                crate::win_console::clear_std_handle_inheritance();
                match replace::arm_replacer(&dirs.data, &prep.manifest_path, &exe, true) {
                    Ok(armed) => {
                        armed.keep_until_exit();
                        tracing::info!(
                            version = %prep.version,
                            idle_secs = shared.idle_secs(),
                            "后台服务连续空闲，已准备好更新并将自动重启应用"
                        );
                        shared.request_shutdown();
                        break;
                    }
                    Err(err) => {
                        guard.record_failure(&prep.version, &err, Instant::now());
                        idle_deadline = backoff_deadline(&guard);
                        tracing::warn!(version = %prep.version, "后台服务准备自动重启更新失败：{err}");
                    }
                }
            }
        }
    }
}

pub(super) fn update_cli(home: Option<&PathBuf>, command: UpdateCommand) -> ExitCode {
    let make_cfg = |channel: Option<CliUpdateChannel>,
                    prerelease: bool,
                    api_base: Option<String>,
                    download_base: Option<String>| {
        let resolved_channel = if prerelease {
            zenpie_x::ota::UpdateChannel::Prerelease
        } else if let Some(ch) = channel {
            ch.into()
        } else {
            load_stored_update_channel(home)
        };
        let mut cfg =
            zenpie_x::ota::OtaConfig::official(current_asset_family(), env!("CARGO_PKG_VERSION"))
                .with_channel(resolved_channel);
        if let Some(api) = api_base {
            cfg.allow_http_for_tests = api.starts_with("http://");
            cfg.api_base = api;
        }
        if let Some(dl) = download_base {
            cfg.allow_http_for_tests |= dl.starts_with("http://");
            cfg.download_base = dl;
        }
        cfg
    };

    let net_cfg = dirs(home)
        .ok()
        .and_then(|d| zenpie_x::proxy::load_network_config(&d).ok())
        .unwrap_or_else(zenpie_x::proxy::load_default_network_config);
    let client = match zenpie_x::ota::http_client_with_network_config(&[], &net_cfg) {
        Ok(c) => c,
        Err(e) => return fail(e),
    };

    match command {
        UpdateCommand::Check {
            json,
            channel,
            prerelease,
            api_base,
            download_base,
        } => {
            let cfg = make_cfg(channel, prerelease, api_base, download_base);
            let offer =
                match super::cli_runtime().block_on(zenpie_x::ota::check_latest(&client, &cfg)) {
                    Ok(o) => o,
                    Err(e) => return fail(e),
                };
            if json {
                return print_json(&serde_json::json!({
                    "current_version": cfg.current_version,
                    "channel": cfg.channel,
                    "update_available": offer.is_some(),
                    "offer": offer,
                }));
            }
            match offer {
                Some(o) => {
                    let suffix = if o.is_prerelease {
                        "（预发布）"
                    } else {
                        ""
                    };
                    println!(
                        "发现新版本 v{}{suffix}（安装包：{}，下载地址：{}）",
                        o.version, o.asset_name, o.download_url
                    );
                }
                None => println!("当前已是最新版本（v{}）", cfg.current_version),
            }
            ExitCode::SUCCESS
        }
        UpdateCommand::Apply {
            yes,
            no_relaunch,
            channel,
            prerelease,
            api_base,
            download_base,
        } => {
            if api_base.is_none() && zenpie_x::ota::is_update_disabled() {
                return fail("当前为开发调试环境或已设置 ZENPIE_NO_UPDATE=1，已跳过自动更新");
            }
            let cfg = make_cfg(channel, prerelease, api_base, download_base);
            let d = match dirs(home) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            let exe = match std::env::current_exe() {
                Ok(p) => p,
                Err(e) => return fail(format!("无法确定当前可执行文件路径：{e}")),
            };
            let Some(target_dir) = exe.parent().map(PathBuf::from) else {
                return fail("无法确定安装目录");
            };
            let offer =
                match super::cli_runtime().block_on(zenpie_x::ota::check_latest(&client, &cfg)) {
                    Ok(Some(o)) => o,
                    Ok(None) => {
                        println!("当前已是最新版本（v{}）", cfg.current_version);
                        return ExitCode::SUCCESS;
                    }
                    Err(e) => return fail(e),
                };
            if !yes {
                let suffix = if offer.is_prerelease {
                    "（预发布）"
                } else {
                    ""
                };
                println!(
                    "可更新版本：v{} -> v{}{suffix}\n安装包：{}\n校验文件：{}\n请加上 --yes 确认下载并安装新版本。",
                    cfg.current_version, offer.version, offer.asset_name, offer.checksum_url
                );
                return ExitCode::SUCCESS;
            }
            if let Err(e) = zenpie_x::ota::replace::ensure_target_writable(&target_dir) {
                return fail(e);
            }
            let mut prepared = match super::cli_runtime().block_on(
                zenpie_x::ota::download_and_stage(&client, &cfg, &offer, &d.data, &target_dir),
            ) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            let prev_daemon =
                stop_running_daemon_and_wait(home, std::time::Duration::from_secs(15));
            let should_relaunch = !no_relaunch && prev_daemon.is_some();
            if let Some(prev) = prev_daemon
                && should_relaunch
            {
                let mut relaunch_args = Vec::new();
                if let Some(h) = home {
                    relaunch_args.push("--home".to_string());
                    relaunch_args.push(h.to_string_lossy().into_owned());
                }
                relaunch_args.push("serve".to_string());
                if let Some(addr) = prev.inference_addr {
                    relaunch_args.push("--inference-addr".to_string());
                    relaunch_args.push(addr);
                }
                if let Some(addr) = prev.admin_addr {
                    relaunch_args.push("--admin-addr".to_string());
                    relaunch_args.push(addr);
                }
                prepared.manifest.relaunch_args = relaunch_args;
                if let Ok(bytes) = serde_json::to_vec_pretty(&prepared.manifest)
                    && let Err(e) = zenpie_x::atomic_write(&prepared.manifest_path, &bytes)
                {
                    return fail(format!("更新 manifest 重启参数失败：{e}"));
                }
            }
            #[cfg(windows)]
            crate::win_console::clear_std_handle_inheritance();
            match zenpie_x::ota::replace::arm_replacer(
                &d.data,
                &prepared.manifest_path,
                &exe,
                should_relaunch,
            ) {
                Ok(armed) => {
                    armed.keep_until_exit();
                    println!(
                        "已准备好更新至 v{}，正在替换文件并完成更新…",
                        prepared.version
                    );
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        UpdateCommand::Auto { on, off, json } => {
            let d = match dirs(home) {
                Ok(d) => d,
                Err(e) => return fail(e),
            };
            if let Err(e) = d.ensure() {
                return fail(format!("准备配置目录失败：{e}"));
            }
            let mut prefs = zenpie_x::ota::UpdatePreferences::load_from_dirs(&d);
            if on {
                prefs.auto_apply_when_idle = true;
                if let Err(e) = prefs.save_to_dirs(&d) {
                    return fail(e);
                }
            } else if off {
                prefs.auto_apply_when_idle = false;
                if let Err(e) = prefs.save_to_dirs(&d) {
                    return fail(e);
                }
            }
            if json {
                return print_json(&serde_json::json!({
                    "auto_apply_when_idle": prefs.auto_apply_when_idle,
                    "auto_check": prefs.auto_check,
                    "auto_download": prefs.auto_download,
                    "idle_grace_secs": zenpie_x::ota::DEFAULT_IDLE_AUTO_UPDATE_SECS,
                    "channel": prefs.channel,
                }));
            }
            if prefs.auto_apply_when_idle {
                println!(
                    "网关空闲自动重启更新：已开启（连续空闲 {} 秒且无活跃请求时自动下载并重启生效）",
                    zenpie_x::ota::DEFAULT_IDLE_AUTO_UPDATE_SECS
                );
            } else {
                println!("网关空闲自动重启更新：已关闭");
            }
            ExitCode::SUCCESS
        }
    }
}

struct RunningDaemonAddresses {
    inference_addr: Option<String>,
    admin_addr: Option<String>,
}

/// 经本机 IPC 读取运行中本地服务的监听地址与 PID、下发 `stop` 并轮询等待 IPC 端点、回环端口与 PID 完全退出。
fn stop_running_daemon_and_wait(
    home: Option<&PathBuf>,
    deadline: std::time::Duration,
) -> Option<RunningDaemonAddresses> {
    let d = dirs(home).ok()?;
    stop_daemon_at_runtime(&d.runtime, deadline)
}

fn stop_daemon_at_runtime(
    runtime_dir: &Path,
    deadline: std::time::Duration,
) -> Option<RunningDaemonAddresses> {
    let primary_ep = zenpie_x::ipc::Endpoint::for_runtime(runtime_dir);
    let legacy_ep = zenpie_x::ipc::Endpoint::for_legacy_runtime(runtime_dir);
    let rt = runtime();
    let (endpoint, status_raw) = match rt.block_on(zenpie_x::ipc::call_with_timeout(
        &primary_ep,
        br#"{"cmd":"status"}"#,
        std::time::Duration::from_secs(3),
    )) {
        Ok(raw) => (primary_ep, raw),
        Err(_) => {
            let raw = rt
                .block_on(zenpie_x::ipc::call_with_timeout(
                    &legacy_ep,
                    br#"{"cmd":"status"}"#,
                    std::time::Duration::from_secs(3),
                ))
                .ok()?;
            (legacy_ep, raw)
        }
    };
    let status_val: serde_json::Value = serde_json::from_slice(&status_raw).ok()?;
    let status = status_val.get("ok")?;
    let addrs = RunningDaemonAddresses {
        inference_addr: status
            .get("inference_addr")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
        admin_addr: status
            .get("admin_addr")
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string),
    };
    let prev_pid = status
        .get("pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|p| u32::try_from(p).ok())
        .filter(|&p| p != 0 && p != std::process::id());
    let loopback_addrs: Vec<SocketAddr> = addrs
        .inference_addr
        .iter()
        .chain(addrs.admin_addr.iter())
        .filter_map(|raw| raw.trim().parse::<SocketAddr>().ok())
        .filter(|addr| addr.ip().is_loopback() && addr.port() != 0)
        .collect();
    let ipc_stop_ok = rt
        .block_on(zenpie_x::ipc::call_with_timeout(
            &endpoint,
            br#"{"cmd":"stop"}"#,
            std::time::Duration::from_secs(3),
        ))
        .is_ok();
    if !ipc_stop_ok {
        let _ = rt.block_on(try_http_shutdown_at_runtime(
            runtime_dir,
            addrs.admin_addr.as_deref(),
        ));
    }

    let admin_addr_for_wait = addrs.admin_addr.clone();
    let runtime_dir_buf = runtime_dir.to_path_buf();
    rt.block_on(async move {
        let started = tokio::time::Instant::now();
        let grace_budget = deadline.min(std::time::Duration::from_secs(4));
        let mut http_fallback_sent = !ipc_stop_ok;
        let mut forced_kill_sent = false;
        while started.elapsed() < deadline {
            let ipc_alive = zenpie_x::ipc::call_with_timeout(
                &endpoint,
                br#"{"cmd":"status"}"#,
                std::time::Duration::from_secs(2),
            )
            .await
            .is_ok();
            if ipc_alive
                && !http_fallback_sent
                && started.elapsed() >= std::time::Duration::from_millis(350)
            {
                http_fallback_sent = true;
                let _ =
                    try_http_shutdown_at_runtime(&runtime_dir_buf, admin_addr_for_wait.as_deref())
                        .await;
            }
            let mut ports_busy = false;
            if !ipc_alive {
                for addr in &loopback_addrs {
                    match tokio::net::TcpListener::bind(*addr).await {
                        Ok(l) => drop(l),
                        Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                            ports_busy = true;
                            break;
                        }
                        Err(_) => {}
                    }
                }
            }
            let pid_alive = if let Some(pid) = prev_pid {
                tokio::task::spawn_blocking(move || zenpie_x::ota::replace::is_pid_alive(pid))
                    .await
                    .unwrap_or(false)
            } else {
                false
            };
            if !ipc_alive && !ports_busy && !pid_alive {
                if prev_pid.is_none() {
                    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
                }
                break;
            }
            if !forced_kill_sent && started.elapsed() >= grace_budget {
                forced_kill_sent = true;
                if let Some(pid) = prev_pid {
                    let _ = tokio::task::spawn_blocking(move || {
                        zenpie_x::process::force_terminate_pid(pid)
                    })
                    .await;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        endpoint.cleanup_stale_socket().await;
    });
    rt.shutdown_timeout(std::time::Duration::from_secs(2));
    Some(addrs)
}

async fn try_http_shutdown_at_runtime(runtime_dir: &Path, admin_addr: Option<&str>) -> bool {
    let Some(root) = runtime_dir.parent() else {
        return false;
    };
    let data_dir = root.join("data");
    let secret = ["desktop-admin.key", "admin-key.json"]
        .into_iter()
        .find_map(|name| {
            let raw = std::fs::read(data_dir.join(name)).ok()?;
            let val: serde_json::Value = serde_json::from_slice(&raw).ok()?;
            val.get("secret")
                .and_then(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
        });
    let Some(secret) = secret else {
        return false;
    };
    let default_addr = format!("127.0.0.1:{}", zenpie_api::DEFAULT_ADMIN_PORT);
    let addr = admin_addr
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(default_addr.as_str());
    let base = if addr.starts_with("http://") || addr.starts_with("https://") {
        addr.trim_end_matches('/').to_string()
    } else {
        format!("http://{}", addr.trim_end_matches('/'))
    };
    let url = format!("{base}{}", zenpie_api::paths::SHUTDOWN);
    let Ok(tls) = zenpie_x::tls::client_config(true, &[], false) else {
        return false;
    };
    let Ok(client) = reqwest::Client::builder()
        .use_preconfigured_tls(tls)
        .no_proxy()
        .timeout(std::time::Duration::from_secs(3))
        .build()
    else {
        return false;
    };
    client
        .post(url)
        .bearer_auth(secret)
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body("{}")
        .send()
        .await
        .is_ok_and(|r| r.status().is_success())
}

/// `--zenpie-apply-update` 替换前的兜底停服：从 `<root>/data/update/manifest.json` 推导 `<root>/run`，
/// 若仍有残留的本地 `zenpie serve` 进程运行则经 IPC/HTTP 兜底并等待其停止。
pub(crate) fn drain_daemon_for_manifest(manifest_path: &Path) {
    let Some(runtime_dir) = manifest_path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .map(|root| root.join("run"))
    else {
        return;
    };
    let _ = stop_daemon_at_runtime(&runtime_dir, std::time::Duration::from_secs(15));
}
