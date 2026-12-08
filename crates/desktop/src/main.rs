//! ZenPie Desktop 入口。
//!
//! ```text
//! zenpie-desktop [--page <overview|models|agents|capability:mcp-hub|plugins|usage|settings>]
//!                [--theme light|dark] [--drawer] [--size 1240x800] [--exit-after-ms N]
//! zenpie-desktop --version
//! ```
//!
//! `--exit-after-ms` 供三平台窗口冒烟与截图脚本使用：渲染若干帧后自动干净退出。

use std::process::ExitCode;
use std::time::Duration;

use desktop::shell::PageId;
use desktop::tokens::{ThemeMode, size};
use desktop::ui::{ShellView, apply_theme};
use gpui_kit::component::TitleBar;
use gpui_kit::*;

#[derive(Debug)]
struct Args {
    page: Option<PageId>,
    theme: Option<ThemeMode>,
    drawer: bool,
    size: Option<(f32, f32)>,
    exit_after: Option<Duration>,
    demo: bool,
}

fn parse() -> Result<Option<Args>, String> {
    let mut args = Args {
        page: None,
        theme: None,
        drawer: false,
        size: None,
        exit_after: None,
        demo: false,
    };
    let mut it = std::env::args().skip(1);
    while let Some(a) = it.next() {
        let mut value = || it.next().ok_or_else(|| format!("{a} 需要参数"));
        match a.as_str() {
            "--version" | "-V" => {
                println!("zenpie-desktop {}", env!("CARGO_PKG_VERSION"));
                return Ok(None);
            }
            "--page" => {
                let v = value()?;
                args.page = Some(PageId::parse(&v).ok_or_else(|| format!("未知页面 `{v}`"))?);
            }
            "--theme" => {
                args.theme = Some(match value()?.as_str() {
                    "light" => ThemeMode::Light,
                    "dark" => ThemeMode::Dark,
                    other => return Err(format!("未知主题 `{other}`")),
                });
            }
            "--drawer" => args.drawer = true,
            "--demo" => args.demo = true,
            "--size" => {
                let v = value()?;
                let (w, h) = v
                    .split_once('x')
                    .ok_or_else(|| format!("尺寸 `{v}` 应形如 1240x800"))?;
                let parse = |s: &str| s.parse::<f32>().map_err(|_| format!("尺寸 `{v}` 不合法"));
                args.size = Some((
                    parse(w)?.max(size::MIN_WINDOW.0),
                    parse(h)?.max(size::MIN_WINDOW.1),
                ));
            }
            "--exit-after-ms" => {
                let v = value()?;
                let ms = v.parse::<u64>().map_err(|_| format!("`{v}` 不是毫秒数"))?;
                args.exit_after = Some(Duration::from_millis(ms));
            }
            other => return Err(format!("未知参数 `{other}`")),
        }
    }
    Ok(Some(args))
}

struct DesktopSingleInstance {
    shutdown: Option<tokio::sync::oneshot::Sender<()>>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Drop for DesktopSingleInstance {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// 抢占桌面端单实例端点（04-cicd-ota.md §5.5.4 第 3 步）。
/// 返回 `Ok(Some(guard))` 表示当前进程成为唯一实例；`Ok(None)` 表示已有实例在运行（已通知后可直接退出）。
fn acquire_desktop_instance(
    runtime: &std::path::Path,
) -> std::io::Result<Option<DesktopSingleInstance>> {
    let ep = zenpie_x::ipc::Endpoint::for_named(runtime, "zenpie-desktop");
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<std::io::Result<bool>>();
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();
    let ep_thread = ep.clone();
    let thread = std::thread::Builder::new()
        .name("zenpie-desktop-ipc".into())
        .spawn(move || {
            let Ok(rt) = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
            else {
                let _ = ready_tx.send(Err(std::io::Error::other("创建单实例运行时失败")));
                return;
            };
            rt.block_on(async move {
                match zenpie_x::ipc::IpcServer::bind(&ep_thread).await {
                    Ok(server) => {
                        let _ = ready_tx.send(Ok(true));
                        let _ = server
                            .serve(|_req| async { br#"{"ok":"focused"}"#.to_vec() }, async {
                                let _ = stop_rx.await;
                            })
                            .await;
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                        let _ = zenpie_x::ipc::call(&ep_thread, br#"{"cmd":"focus"}"#).await;
                        let _ = ready_tx.send(Ok(false));
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                    }
                }
            });
        })?;
    match ready_rx.recv() {
        Ok(Ok(true)) => Ok(Some(DesktopSingleInstance {
            shutdown: Some(stop_tx),
            thread: Some(thread),
        })),
        Ok(Ok(false)) => {
            let _ = thread.join();
            Ok(None)
        }
        Ok(Err(e)) => {
            let _ = thread.join();
            Err(e)
        }
        Err(_) => {
            let _ = thread.join();
            Err(std::io::Error::other("单实例监听线程提前退出"))
        }
    }
}

fn main() -> ExitCode {
    // 04-cicd-ota.md §5.5.4 第 1 步：最早期拦截 --zenpie-apply-update，绝不触碰单实例锁或清理函数
    match zenpie_x::ota::replace::parse_apply_args(std::env::args()) {
        Ok(Some(apply)) => {
            return match zenpie_x::ota::replace::run_apply_helper(&apply, cfg!(windows)) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => {
                    eprintln!("zenpie-desktop: {e}");
                    ExitCode::FAILURE
                }
            };
        }
        Ok(None) => {}
        Err(e) => {
            eprintln!("zenpie-desktop: {e}");
            return ExitCode::FAILURE;
        }
    }

    let args = match parse() {
        Ok(Some(a)) => a,
        Ok(None) => return ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("zenpie-desktop: {e}");
            return ExitCode::FAILURE;
        }
    };

    // Phase 0：先秒读 config/desktop.json 恢复上次主题、窗口尺寸与页面（11 规范 §3.1 / §4.1）
    let saved_prefs = if !args.demo
        && let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None)
    {
        let _ = dirs.migrate_legacy_if_needed(None);
        desktop::prefs::DesktopPrefs::load(&dirs.config).0
    } else {
        desktop::prefs::DesktopPrefs::default()
    };
    let initial_theme = args.theme.unwrap_or_else(|| saved_prefs.theme_mode());
    let initial_page = args
        .page
        .clone()
        .unwrap_or_else(|| saved_prefs.resolve_page(&[]));
    let initial_size = args.size.unwrap_or((
        saved_prefs.window.width.max(size::MIN_WINDOW.0),
        saved_prefs.window.height.max(size::MIN_WINDOW.1),
    ));

    // 04-cicd-ota.md §5.5.4 第 3 步：非 demo / 非冒烟模式下先抢占单实例锁，再做清理与启动对账
    let mut _single_instance: Option<DesktopSingleInstance> = None;
    let mut applied_notice: Option<String> = None;
    if !args.demo
        && args.exit_after.is_none()
        && let Ok(dirs) = zenpie_x::dirs::Dirs::resolve(None)
    {
        let _ = dirs.ensure();
        match acquire_desktop_instance(&dirs.runtime) {
            Ok(Some(guard)) => _single_instance = Some(guard),
            Ok(None) => {
                eprintln!("zenpie-desktop: 已有实例正在运行");
                return ExitCode::SUCCESS;
            }
            Err(e) => {
                eprintln!("zenpie-desktop: 单实例锁初始化失败（降级继续）：{e}");
            }
        }
        // 第 4–5 步：非豁免环境下清理残留并执行启动对账
        if !desktop::updater::DesktopUpdater::auto_disabled()
            && let Ok(exe) = std::env::current_exe()
        {
            match desktop::updater::DesktopUpdater::startup_reconcile(
                &dirs.data,
                env!("CARGO_PKG_VERSION"),
                &exe,
            ) {
                zenpie_x::ota::PendingUpdate::Armed(_) => {
                    drop(_single_instance);
                    return ExitCode::SUCCESS;
                }
                zenpie_x::ota::PendingUpdate::Applied(ver) => applied_notice = Some(ver),
                zenpie_x::ota::PendingUpdate::None => {}
            }
        }
    }
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_theme(initial_theme, None, cx);
            let bounds = Bounds::centered(
                None,
                gpui_kit::size(px(initial_size.0), px(initial_size.1)),
                cx,
            );
            // 基于 TitleBar 的窗口选项：Windows / Linux 自绘窗口按钮并接管拖动，
            // macOS 红绿灯垂直居中于 44px 顶部栏
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                window_min_size: Some(gpui_kit::size(
                    px(size::MIN_WINDOW.0),
                    px(size::MIN_WINDOW.1),
                )),
                titlebar: Some(TitlebarOptions {
                    title: Some("ZenPie".into()),
                    appears_transparent: true,
                    traffic_light_position: Some(point(px(12.), px(15.))),
                }),
                ..TitleBar::window_options()
            };
            let (page, theme, drawer) = (initial_page.clone(), initial_theme, args.drawer);
            let demo = args.demo;
            let notice = applied_notice.clone();
            gpui_kit::open_window(options, cx, move |_, cx| {
                cx.new(|cx| {
                    let mut view = ShellView::new(page, theme, drawer).with_focus(cx);
                    if let Some(ver) = notice {
                        view.set_ota_hint(Some(format!("已更新到 v{ver}")));
                    }
                    if !demo {
                        view.connect_local(cx);
                    }
                    view
                })
            })
            .detach_and_log_err(cx);
            if let Some(after) = args.exit_after {
                cx.spawn(async move |cx| {
                    cx.background_executor().timer(after).await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
    ExitCode::SUCCESS
}
