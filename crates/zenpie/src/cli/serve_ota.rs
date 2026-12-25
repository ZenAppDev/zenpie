use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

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
    let also_stderr = std::env::var_os("ZENPIE_DAEMON_MANAGED").is_none();
    let _log_guard = zenpie_x::logging::init_bridge_logging(also_stderr);
    let _ = zenpie_x::ota::PendingHealth::confirm_healthy(&d.data, env!("CARGO_PKG_VERSION"));
    if !zenpie_x::ota::is_update_disabled()
        && let Ok(exe) = std::env::current_exe()
    {
        let _ = zenpie_x::ota::cleanup_stale_stages(&std::env::temp_dir());
        zenpie_x::ota::cleanup_previous_binaries(&d.data, std::slice::from_ref(&exe));
        if zenpie_x::ota::detect_external_package_manager(&exe).is_none() {
            match zenpie_x::ota::reconcile_pending_update(
                &d.data,
                env!("CARGO_PKG_VERSION"),
                |manifest_path, manifest| {
                    let mut updated = manifest.clone();
                    updated.relaunch_args = std::env::args().skip(1).collect();
                    if let Ok(bytes) = zenpie_x::json::to_vec_pretty(&updated) {
                        let _ = zenpie_x::atomic_write(manifest_path, &bytes);
                    }
                    #[cfg(windows)]
                    crate::win_console::clear_std_handle_inheritance();
                    let armed = zenpie_x::ota::replace::spawn_apply_helper(
                        &d.data,
                        Some(&d.runtime),
                        manifest_path,
                        &exe,
                        &[std::process::id()],
                        true,
                        true,
                    )?;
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
        opts.http_policy = zenpie_host::wasm::HttpPolicy {
            allow_plain_http: true,
            allow_private_ip: true,
        };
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
        let _ = zenpie_x::ota::PendingHealth::confirm_healthy(
            &dirs_for_ota.data,
            env!("CARGO_PKG_VERSION"),
        );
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
            && zenpie_x::ota::detect_external_package_manager(&exe).is_none()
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
    rt.shutdown_timeout(Duration::from_secs(2));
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

pub(crate) async fn is_desktop_running(runtime_dir: &Path) -> bool {
    is_named_peer_running(runtime_dir, "zenpie-gui").await
        || is_named_peer_running(runtime_dir, "zenpie-tray").await
}

async fn is_named_peer_running(runtime_dir: &Path, name: &str) -> bool {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime_dir, name);
    zenpie_x::ipc::call_with_timeout(&ep, br#"{"cmd":"ping"}"#, Duration::from_secs(1))
        .await
        .is_ok()
}

async fn run_headless_idle_ota_loop(
    shared: std::sync::Arc<zenpie_gateway::gateway::Shared>,
    dirs: zenpie_x::dirs::Dirs,
    exe: PathBuf,
    relaunch_args: Vec<String>,
) {
    use zenpie_x::ota::{
        DEFAULT_IDLE_AUTO_UPDATE_SECS, IdleAutoUpdateCheck, OtaConfig, OtaDriver, OtaError,
        OtaMachine, OtaPhase, http_client_with_network_config, replace,
        should_auto_apply_when_idle,
    };

    const CHECK_INTERVAL: Duration = Duration::from_secs(60 * 60);
    const INITIAL_DELAY: Duration = Duration::from_secs(60);
    let grace = Duration::from_secs(DEFAULT_IDLE_AUTO_UPDATE_SECS);

    async fn wait_for_shutdown(rx: &mut tokio::sync::watch::Receiver<bool>) {
        let _ = rx.wait_for(|stop| *stop).await;
    }

    let mut shutdown_rx = shared.subscribe_shutdown();
    let cfg = OtaConfig::official(current_asset_family(), env!("CARGO_PKG_VERSION"));
    let mut driver = OtaDriver::new(cfg, dirs.clone(), exe.clone());
    let mut idle_deadline: Option<tokio::time::Instant> = None;

    tokio::select! {
        () = wait_for_shutdown(&mut shutdown_rx) => return,
        () = tokio::time::sleep(INITIAL_DELAY) => {}
    }

    let mut check_tick = tokio::time::interval(CHECK_INTERVAL);
    check_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let next_idle_wait = || {
        let wait = OtaMachine::next_idle_wait_secs(
            shared.active_requests(),
            shared.idle_secs(),
            DEFAULT_IDLE_AUTO_UPDATE_SECS,
        )
        .max(1);
        tokio::time::Instant::now() + Duration::from_secs(wait)
    };
    let retry_deadline = |d: &OtaDriver| {
        d.retry_after_delay()
            .map(|delay| tokio::time::Instant::now() + delay)
    };

    loop {
        let has_work = idle_deadline.is_some();
        tokio::select! {
            () = wait_for_shutdown(&mut shutdown_rx) => break,
            _ = check_tick.tick() => {
                if is_desktop_running(&dirs.runtime).await {
                    idle_deadline = None;
                    continue;
                }
                let staged = driver.reload_from_disk();
                if !driver.prefs().auto_check || !driver.prefs().auto_apply_when_idle {
                    idle_deadline = None;
                    continue;
                }
                if let Some(prep) = staged {
                    if driver.can_auto_attempt(&prep.version) && idle_deadline.is_none() {
                        idle_deadline = Some(next_idle_wait());
                    }
                    continue;
                }
                let net_cfg = zenpie_x::proxy::load_network_config(&dirs).unwrap_or_default();
                let Ok(client) = http_client_with_network_config(&[], &net_cfg) else {
                    continue;
                };
                match driver.check_cached(&client, false).await {
                    Ok(Some(offer)) if driver.can_auto_attempt(&offer.version) => {
                        idle_deadline = Some(tokio::time::Instant::now());
                    }
                    Ok(_) => idle_deadline = None,
                    Err(err) => tracing::debug!("后台服务自动检查更新失败：{err}"),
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
                if is_desktop_running(&dirs.runtime).await {
                    continue;
                }
                let mut staged = driver.reload_from_disk();
                if !driver.prefs().auto_check || !driver.prefs().auto_apply_when_idle {
                    continue;
                }

                if staged.is_none()
                    && let Some(offer) = driver.status().offer.clone()
                {
                    if !driver.can_auto_attempt(&offer.version) {
                        idle_deadline = retry_deadline(&driver);
                        continue;
                    }
                    let net_cfg = zenpie_x::proxy::load_network_config(&dirs).unwrap_or_default();
                    let Ok(client) = http_client_with_network_config(&[], &net_cfg) else {
                        idle_deadline = Some(tokio::time::Instant::now() + grace);
                        continue;
                    };
                    match driver
                        .download_and_stage_with_progress(&client, &offer, false, |_, _| {})
                        .await
                    {
                        Ok(prep) => staged = Some(prep),
                        Err(err) => {
                            driver.record_auto_failure(&err);
                            idle_deadline = retry_deadline(&driver);
                            tracing::warn!(version = %offer.version, "后台服务自动下载更新失败：{err}");
                            continue;
                        }
                    }
                }

                let Some(mut prep) = staged else {
                    continue;
                };
                if !driver.can_auto_attempt(&prep.version) {
                    idle_deadline = retry_deadline(&driver);
                    continue;
                }
                let check = IdleAutoUpdateCheck {
                    auto_disabled: zenpie_x::ota::is_update_disabled(),
                    auto_check: driver.prefs().auto_check,
                    auto_apply_when_idle: driver.prefs().auto_apply_when_idle,
                    apply_in_progress: false,
                    gateway_active_requests: shared.active_requests(),
                    gateway_idle_secs: shared.idle_secs(),
                    grace_secs: DEFAULT_IDLE_AUTO_UPDATE_SECS,
                    ui_busy: false,
                };
                if !should_auto_apply_when_idle(check) {
                    idle_deadline = Some(next_idle_wait());
                    continue;
                }
                if is_desktop_running(&dirs.runtime).await {
                    continue;
                }
                let Some(apply_lock) = driver.try_acquire_lock() else {
                    idle_deadline = Some(tokio::time::Instant::now() + grace);
                    continue;
                };
                if !shared.is_idle_for(grace) {
                    idle_deadline = Some(next_idle_wait());
                    continue;
                }
                prep.manifest.relaunch_args = relaunch_args.clone();
                if let Ok(bytes) = zenpie_x::json::to_vec_pretty(&prep.manifest)
                    && let Err(err) = zenpie_x::atomic_write(&prep.manifest_path, &bytes)
                {
                    driver.record_auto_failure(&OtaError::Io(err.to_string()));
                    idle_deadline = retry_deadline(&driver);
                    continue;
                }
                driver.status_mut().previous_version = Some(env!("CARGO_PKG_VERSION").to_string());
                driver.status_mut().phase = OtaPhase::Applying {
                    version: prep.version.clone(),
                };
                let _ = driver.status().save(&dirs.data);
                #[cfg(windows)]
                crate::win_console::clear_std_handle_inheritance();
                match replace::spawn_apply_helper(
                    &dirs.data,
                    Some(&dirs.runtime),
                    &prep.manifest_path,
                    &exe,
                    &[std::process::id()],
                    true,
                    true,
                ) {
                    Ok(armed) => {
                        armed.keep_until_exit();
                        apply_lock.keep_until_exit();
                        tracing::info!(
                            version = %prep.version,
                            idle_secs = shared.idle_secs(),
                            "后台服务连续空闲，已准备好更新并将自动重启应用"
                        );
                        shared.request_shutdown();
                        break;
                    }
                    Err(err) => {
                        driver.record_auto_failure(&err);
                        idle_deadline = retry_deadline(&driver);
                        tracing::warn!(version = %prep.version, "后台服务准备自动重启更新失败：{err}");
                    }
                }
            }
        }
    }
}

pub(super) fn update_cli(home: Option<&PathBuf>, command: UpdateCommand) -> ExitCode {
    update_cli_inner(home, command).unwrap_or_else(fail)
}

fn build_cli_ota_config(
    home: Option<&PathBuf>,
    current_exe: Option<&Path>,
    channel: Option<CliUpdateChannel>,
    prerelease: bool,
    api_base: Option<String>,
    download_base: Option<String>,
) -> zenpie_x::ota::OtaConfig {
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
    if let Some(exe) = current_exe {
        cfg = cfg.with_prefer_macos_dmg_for_exe(exe);
    }
    if let Some(api) = api_base {
        cfg.allow_http_for_tests = api.starts_with("http://");
        cfg.api_base = api;
    }
    if let Some(dl) = download_base {
        cfg.allow_http_for_tests |= dl.starts_with("http://");
        cfg.download_base = dl;
    }
    cfg
}

fn update_cli_inner(home: Option<&PathBuf>, command: UpdateCommand) -> Result<ExitCode, String> {
    let resolved_exe = std::env::current_exe()
        .ok()
        .map(|p| zenpie_x::ota::resolve_main_app_exe(&p));
    let make_cfg = |channel: Option<CliUpdateChannel>,
                    prerelease: bool,
                    api_base: Option<String>,
                    download_base: Option<String>| {
        build_cli_ota_config(
            home,
            resolved_exe.as_deref(),
            channel,
            prerelease,
            api_base,
            download_base,
        )
    };

    let net_cfg = dirs(home)
        .ok()
        .and_then(|d| zenpie_x::proxy::load_network_config(&d).ok())
        .unwrap_or_else(zenpie_x::proxy::load_default_network_config);
    let client =
        zenpie_x::ota::http_client_with_network_config(&[], &net_cfg).map_err(|e| e.to_string())?;

    match command {
        UpdateCommand::Check {
            json,
            channel,
            prerelease,
            api_base,
            download_base,
        } => {
            let cfg = make_cfg(channel, prerelease, api_base, download_base);
            let offer = super::cli_runtime()
                .block_on(zenpie_x::ota::check_latest(&client, &cfg))
                .map_err(|e| e.to_string())?;
            if json {
                return Ok(print_json(&serde_json::json!({
                    "current_version": cfg.current_version,
                    "channel": cfg.channel,
                    "update_available": offer.is_some(),
                    "offer": offer,
                })));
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
            Ok(ExitCode::SUCCESS)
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
                return Err("当前为开发调试环境或已设置 ZENPIE_NO_UPDATE=1，已跳过自动更新".into());
            }
            let cfg = make_cfg(channel, prerelease, api_base, download_base);
            let d = dirs(home)?;
            let exe = zenpie_x::ota::resolve_main_app_exe(
                &std::env::current_exe().map_err(|e| format!("无法确定当前可执行文件路径：{e}"))?,
            );
            if let Some(mgr) = zenpie_x::ota::detect_external_package_manager(&exe) {
                return Err(format!(
                    "当前安装由 {} 管理，请运行 `{}` 更新",
                    mgr.display_name(),
                    mgr.upgrade_command()
                ));
            }
            let target_dir = exe
                .parent()
                .map(PathBuf::from)
                .ok_or_else(|| "无法确定安装目录".to_string())?;
            let Some(offer) = super::cli_runtime()
                .block_on(zenpie_x::ota::check_latest(&client, &cfg))
                .map_err(|e| e.to_string())?
            else {
                println!("当前已是最新版本（v{}）", cfg.current_version);
                return Ok(ExitCode::SUCCESS);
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
                return Ok(ExitCode::SUCCESS);
            }
            let writable_dir = zenpie_x::ota::replace::writable_target_dir_for_exe(
                &exe,
                offer.asset_name.ends_with(".dmg"),
            )
            .map_err(|e| e.to_string())?;
            zenpie_x::ota::replace::ensure_target_writable(&writable_dir)
                .map_err(|e| e.to_string())?;
            zenpie_x::ota::BlockedVersions::unblock(&d.data, &offer.version);
            let mut prepared = super::cli_runtime()
                .block_on(zenpie_x::ota::download_and_stage(
                    &client,
                    &cfg,
                    &offer,
                    &d.data,
                    &target_dir,
                ))
                .map_err(|e| e.to_string())?;
            let apply_lock = zenpie_x::ota::OtaLock::try_acquire(&d.data.join("update"))
                .ok_or_else(|| "另一个进程正在应用更新，请稍后再试".to_string())?;

            let (gui_running, tray_running) = super::cli_runtime().block_on(async {
                (
                    is_named_peer_running(&d.runtime, "zenpie-gui").await,
                    is_named_peer_running(&d.runtime, "zenpie-tray").await,
                )
            });
            quiesce_desktop_peers_blocking(&d.runtime);
            let prev_daemon = stop_running_daemon_and_wait(home, Duration::from_secs(15));
            let should_relaunch =
                !no_relaunch && (gui_running || tray_running || prev_daemon.is_some());
            if should_relaunch {
                let mut relaunch_args = Vec::new();
                if gui_running || tray_running {
                    relaunch_args.push(if gui_running { "--gui" } else { "--tray" }.to_string());
                    push_home_arg(&mut relaunch_args, home);
                } else if let Some(prev) = prev_daemon {
                    relaunch_args = build_daemon_relaunch_args(home, &prev);
                }
                prepared.manifest.relaunch_args = relaunch_args;
                if let Ok(bytes) = zenpie_x::json::to_vec_pretty(&prepared.manifest) {
                    zenpie_x::atomic_write(&prepared.manifest_path, &bytes)
                        .map_err(|e| format!("更新 manifest 重启参数失败：{e}"))?;
                }
            }
            #[cfg(windows)]
            crate::win_console::clear_std_handle_inheritance();
            let armed = zenpie_x::ota::replace::spawn_apply_helper(
                &d.data,
                Some(&d.runtime),
                &prepared.manifest_path,
                &exe,
                &[std::process::id()],
                should_relaunch,
                should_relaunch,
            )
            .map_err(|e| e.to_string())?;
            armed.keep_until_exit();
            apply_lock.keep_until_exit();
            println!(
                "已准备好更新至 v{}，正在替换文件并完成更新…",
                prepared.version
            );
            Ok(ExitCode::SUCCESS)
        }
        UpdateCommand::Auto { on, off, json } => {
            let d = dirs(home)?;
            d.ensure().map_err(|e| format!("准备配置目录失败：{e}"))?;
            let mut prefs = zenpie_x::ota::UpdatePreferences::load_from_dirs(&d);
            if on || off {
                prefs.auto_apply_when_idle = on;
                prefs.save_to_dirs(&d).map_err(|e| e.to_string())?;
            }
            if json {
                return Ok(print_json(&serde_json::json!({
                    "auto_apply_when_idle": prefs.auto_apply_when_idle,
                    "auto_check": prefs.auto_check,
                    "auto_download": prefs.auto_download,
                    "idle_grace_secs": zenpie_x::ota::DEFAULT_IDLE_AUTO_UPDATE_SECS,
                    "channel": prefs.channel,
                })));
            }
            if prefs.auto_apply_when_idle {
                println!(
                    "网关空闲自动重启更新：已开启（连续空闲 {} 秒且无活跃请求时自动下载并重启生效）",
                    zenpie_x::ota::DEFAULT_IDLE_AUTO_UPDATE_SECS
                );
            } else {
                println!("网关空闲自动重启更新：已关闭");
            }
            Ok(ExitCode::SUCCESS)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RunningDaemonLaunchConfig {
    inference_addr: Option<String>,
    admin_addr: Option<String>,
    headless: bool,
    allow_stdio_mcp: bool,
}

fn parse_running_daemon_launch(status: &serde_json::Value) -> RunningDaemonLaunchConfig {
    let opt_str = |k| {
        status
            .get(k)
            .and_then(serde_json::Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let flag = |k| {
        status
            .get(k)
            .and_then(serde_json::Value::as_bool)
            .unwrap_or(false)
    };
    RunningDaemonLaunchConfig {
        inference_addr: opt_str("inference_addr"),
        admin_addr: opt_str("admin_addr"),
        headless: flag("headless"),
        allow_stdio_mcp: flag("allow_stdio_mcp"),
    }
}

fn push_home_arg(args: &mut Vec<String>, home: Option<&PathBuf>) {
    if let Some(h) = home {
        args.push("--home".to_string());
        args.push(h.to_string_lossy().into_owned());
    }
}

fn build_daemon_relaunch_args(
    home: Option<&PathBuf>,
    prev: &RunningDaemonLaunchConfig,
) -> Vec<String> {
    let mut args = Vec::new();
    push_home_arg(&mut args, home);
    args.push("serve".to_string());
    if prev.headless {
        args.push("--headless".to_string());
        if prev.allow_stdio_mcp {
            args.push("--allow-stdio-mcp".to_string());
        }
    }
    if let Some(addr) = prev.inference_addr.as_deref() {
        args.push("--inference-addr".to_string());
        args.push(addr.to_string());
    }
    if let Some(addr) = prev.admin_addr.as_deref() {
        args.push("--admin-addr".to_string());
        args.push(addr.to_string());
    }
    args
}

fn stop_running_daemon_and_wait(
    home: Option<&PathBuf>,
    deadline: Duration,
) -> Option<RunningDaemonLaunchConfig> {
    let d = dirs(home).ok()?;
    stop_daemon_at_runtime(&d.runtime, deadline)
}

fn stop_daemon_at_runtime(
    runtime_dir: &Path,
    deadline: Duration,
) -> Option<RunningDaemonLaunchConfig> {
    let primary_ep = zenpie_x::ipc::Endpoint::for_runtime(runtime_dir);
    let legacy_ep = zenpie_x::ipc::Endpoint::for_legacy_runtime(runtime_dir);
    let rt = runtime();
    let (endpoint, status_raw) = [primary_ep, legacy_ep].into_iter().find_map(|ep| {
        rt.block_on(zenpie_x::ipc::call_with_timeout(
            &ep,
            br#"{"cmd":"status"}"#,
            Duration::from_secs(3),
        ))
        .ok()
        .map(|raw| (ep, raw))
    })?;
    let status_val: serde_json::Value = zenpie_x::json::from_slice(&status_raw).ok()?;
    let status = status_val.get("ok")?;
    let launch = parse_running_daemon_launch(status);
    let prev_pid = zenpie_x::daemon::extract_status_pid(status);
    let loopback_addrs = zenpie_x::daemon::extract_status_addrs(status);
    let ipc_stop_ok = rt
        .block_on(zenpie_x::ipc::call_with_timeout(
            &endpoint,
            br#"{"cmd":"stop"}"#,
            Duration::from_secs(3),
        ))
        .is_ok();
    if !ipc_stop_ok {
        let _ = rt.block_on(try_http_shutdown_at_runtime(
            runtime_dir,
            launch.admin_addr.as_deref(),
        ));
    }

    let admin_addr_for_wait = launch.admin_addr.clone();
    let runtime_dir_buf = runtime_dir.to_path_buf();
    rt.block_on(async move {
        let started = tokio::time::Instant::now();
        let grace_budget = deadline.min(Duration::from_secs(4));
        let mut http_fallback_sent = !ipc_stop_ok;
        let mut forced_kill_sent = false;
        while started.elapsed() < deadline {
            let ipc_alive = zenpie_x::ipc::call_with_timeout(
                &endpoint,
                br#"{"cmd":"status"}"#,
                Duration::from_secs(2),
            )
            .await
            .is_ok();
            if ipc_alive && !http_fallback_sent && started.elapsed() >= Duration::from_millis(350) {
                http_fallback_sent = true;
                let _ =
                    try_http_shutdown_at_runtime(&runtime_dir_buf, admin_addr_for_wait.as_deref())
                        .await;
            }
            let ports_busy =
                !ipc_alive && zenpie_x::daemon::any_loopback_port_in_use(&loopback_addrs).await;
            let pid_alive = zenpie_x::daemon::is_daemon_pid_alive(prev_pid).await;
            if !ipc_alive && !ports_busy && !pid_alive {
                if prev_pid.is_none() {
                    tokio::time::sleep(Duration::from_millis(150)).await;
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
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        endpoint.cleanup_stale_socket().await;
    });
    rt.shutdown_timeout(Duration::from_secs(2));
    Some(launch)
}

async fn try_http_shutdown_at_runtime(runtime_dir: &Path, admin_addr: Option<&str>) -> bool {
    zenpie_x::daemon::try_http_admin_shutdown(
        runtime_dir,
        admin_addr,
        zenpie_api::DEFAULT_ADMIN_PORT,
        zenpie_api::paths::SHUTDOWN,
        Duration::from_secs(3),
    )
    .await
}

fn query_peer_pid_blocking(runtime_dir: &Path, name: &str) -> Option<u32> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime_dir, name);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .ok()?;
    let raw = rt
        .block_on(zenpie_x::ipc::call_with_timeout(
            &ep,
            br#"{"cmd":"status"}"#,
            Duration::from_millis(500),
        ))
        .ok()?;
    let mut val: serde_json::Value = zenpie_x::json::from_slice(&raw).ok()?;
    let ok = zenpie_x::ipc::take_envelope_response(&mut val)?.ok()?;
    ok.get("pid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn quiesce_one_peer_blocking(runtime_dir: &Path, name: &str, timeout: Duration) {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime_dir, name);
    let pid = query_peer_pid_blocking(runtime_dir, name);
    let sent =
        zenpie_x::ipc::call_blocking_ok(
            &ep,
            br#"{"cmd":"quiesce_for_update"}"#,
            Duration::from_millis(600),
        ) || zenpie_x::ipc::call_blocking_ok(&ep, br#"{"cmd":"quit"}"#, Duration::from_millis(600));
    if !sent && pid.is_none() {
        return;
    }
    let started = Instant::now();
    while started.elapsed() < timeout {
        let ipc_up =
            zenpie_x::ipc::call_blocking_ok(&ep, br#"{"cmd":"ping"}"#, Duration::from_millis(200));
        let pid_up = pid.is_some_and(|p| {
            p != 0 && p != std::process::id() && zenpie_x::ota::replace::is_pid_alive(p)
        });
        if !ipc_up && !pid_up {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if let Some(p) = pid
        && p != 0
        && p != std::process::id()
        && zenpie_x::ota::replace::is_pid_alive(p)
    {
        let _ = zenpie_x::process::force_terminate_pid(p);
        std::thread::sleep(Duration::from_millis(150));
    }
}

fn quiesce_desktop_peers_blocking(runtime_dir: &Path) {
    quiesce_one_peer_blocking(runtime_dir, "zenpie-gui", Duration::from_secs(5));
    quiesce_one_peer_blocking(runtime_dir, "zenpie-tray", Duration::from_secs(5));
}

pub(crate) fn quiesce_all_for_apply(apply: &zenpie_x::ota::replace::ApplyArgs) {
    if let Some(runtime_dir) = apply.runtime_dir.as_deref() {
        quiesce_desktop_peers_blocking(runtime_dir);
        let _ = stop_daemon_at_runtime(runtime_dir, Duration::from_secs(15));
    } else {
        if let Some(runtime_dir) = apply.effective_runtime_dir() {
            quiesce_desktop_peers_blocking(&runtime_dir);
        }
        crate::cli::drain_daemon_for_manifest(&apply.manifest);
    }
}

pub(crate) fn drain_daemon_for_manifest(manifest_path: &Path) {
    let Some(runtime_dir) = manifest_path
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .map(|root| root.join("run"))
    else {
        return;
    };
    let _ = stop_daemon_at_runtime(&runtime_dir, Duration::from_secs(15));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_ota_config_enables_dmg_inside_macos_app_bundle() {
        let dir =
            std::env::temp_dir().join(format!("zenpie-cli-ota-cfg-{}", zenpie_x::unique_stamp()));
        let app = dir.join("ZenPie.app");
        let macos = app.join("Contents").join("MacOS");
        std::fs::create_dir_all(&macos).expect("create bundle dirs");
        let exe = macos.join("zenpie");
        std::fs::write(&exe, b"").expect("create dummy exe");
        std::fs::write(app.join("Contents").join("Info.plist"), b"<plist/>").expect("write plist");

        let cfg = build_cli_ota_config(None, Some(&exe), None, false, None, None);
        let expected = cfg!(all(target_os = "macos", target_arch = "aarch64"));
        assert_eq!(cfg.prefer_macos_dmg, expected);

        let standalone =
            build_cli_ota_config(None, Some(&dir.join("zenpie")), None, false, None, None);
        assert!(!standalone.prefer_macos_dmg);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
