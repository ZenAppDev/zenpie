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
    page: PageId,
    theme: ThemeMode,
    drawer: bool,
    size: (f32, f32),
    exit_after: Option<Duration>,
    demo: bool,
}

fn parse() -> Result<Option<Args>, String> {
    let mut args = Args {
        page: PageId::Overview,
        theme: ThemeMode::Light,
        drawer: false,
        size: size::DEFAULT_WINDOW,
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
                args.page = PageId::parse(&v).ok_or_else(|| format!("未知页面 `{v}`"))?;
            }
            "--theme" => {
                args.theme = match value()?.as_str() {
                    "light" => ThemeMode::Light,
                    "dark" => ThemeMode::Dark,
                    other => return Err(format!("未知主题 `{other}`")),
                }
            }
            "--drawer" => args.drawer = true,
            "--demo" => args.demo = true,
            "--size" => {
                let v = value()?;
                let (w, h) = v
                    .split_once('x')
                    .ok_or_else(|| format!("尺寸 `{v}` 应形如 1240x800"))?;
                let parse = |s: &str| s.parse::<f32>().map_err(|_| format!("尺寸 `{v}` 不合法"));
                args.size = (
                    parse(w)?.max(size::MIN_WINDOW.0),
                    parse(h)?.max(size::MIN_WINDOW.1),
                );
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

    // 04-cicd-ota.md §5.5.4 第 4–5 步：非 demo 且非豁免环境下清理残留并执行启动对账
    let mut applied_notice: Option<String> = None;
    if !args.demo
        && args.exit_after.is_none()
        && !desktop::updater::DesktopUpdater::auto_disabled()
        && let (Ok(dirs), Ok(exe)) = (zenpie_x::dirs::Dirs::resolve(None), std::env::current_exe())
    {
        match desktop::updater::DesktopUpdater::startup_reconcile(
            &dirs.data,
            env!("CARGO_PKG_VERSION"),
            &exe,
        ) {
            zenpie_x::ota::PendingUpdate::Armed(_) => return ExitCode::SUCCESS,
            zenpie_x::ota::PendingUpdate::Applied(ver) => applied_notice = Some(ver),
            zenpie_x::ota::PendingUpdate::None => {}
        }
    }
    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            apply_theme(args.theme, None, cx);
            let bounds =
                Bounds::centered(None, gpui_kit::size(px(args.size.0), px(args.size.1)), cx);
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
            let (page, theme, drawer) = (args.page.clone(), args.theme, args.drawer);
            let demo = args.demo;
            let notice = applied_notice.clone();
            gpui_kit::open_window(options, cx, move |_, cx| {
                cx.new(|cx| {
                    let mut view = ShellView::new(page, theme, drawer);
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
