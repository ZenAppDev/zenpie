//! `zenpie-preview` 命令行入口：支持插件声明式清单校验与基于 `cpui::Offscreen` 的
//! 全量 17 页面 / 主题 / 托盘浮窗无头 PNG 截图预览，并兼容 `.github/scripts/desktop-smoke.*` 参数。

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tray::PopoverAnchorEdge;
use zenpie_desktop::tray_popover::PopoverTab;
use zenpie_preview::{
    PageRenderRequest, PreviewError, PreviewTheme, Result, STABLE_PAGE_KEYS, ShotSummary,
    all_stable_pages, page_filename_slug, parse_window_size, preview_plugin_dir,
    render_desktop_page, render_tray_menu, render_tray_popover, write_png_file,
};

/// ZenPie 插件声明式界面离线校验与 CPUI 无头截图预览工具。
#[derive(Debug, Parser)]
#[command(name = "zenpie-preview", version, about)]
struct Cli {
    /// 可选插件目录路径（包含 `plugin.toml` 时执行 Stage 0 清单与声明式界面校验）。
    plugin_dir: Option<PathBuf>,
    /// 可选声明式界面 JSON 路径（默认读取 `<plugin_dir>/ui.json` 或生成基础预览）。
    #[arg(long)]
    decl: Option<PathBuf>,
    /// 列出全部 17 个稳定页面 key。
    #[arg(long)]
    list_pages: bool,
    /// 兼容 `desktop-smoke.*` 标志（无头模式下忽略图形事件循环）。
    #[arg(long)]
    gui: bool,
    /// 兼容 `desktop-smoke.*` 演示模式标志。
    #[arg(long)]
    demo: bool,
    /// 要无头渲染的桌面页面 key（如 `overview`、`capability:mcp-hub`、`settings:appearance`）。
    #[arg(long)]
    page: Option<String>,
    /// 批量渲染全部 17 个稳定页面。
    #[arg(long)]
    all_pages: bool,
    /// 渲染系统托盘迷你浮窗（`440x392`）。
    #[arg(long)]
    tray_popover: bool,
    /// 托盘浮窗标签页（`agents` / `usage` / `requests` / `tools`）。
    #[arg(long, default_value = "agents")]
    tray_tab: String,
    /// 渲染系统托盘右键快捷菜单（`248x252`）。
    #[arg(long)]
    tray_menu: bool,
    /// 主题预设（`light` / `dark` / `glass` / `glass-dark` 或 14 套 `ThemePreset` key）。
    #[arg(long, default_value = "light")]
    theme: String,
    /// 批量渲染核心主题集合（`light`、`dark`、`glass`、`glass-dark`）。
    #[arg(long)]
    all_themes: bool,
    /// 初始展开详情抽屉（兼容 `desktop-smoke.*`）。
    #[arg(long)]
    drawer: bool,
    /// 逻辑窗口尺寸（如 `1560x960`，默认 `1560x960`）。
    #[arg(long)]
    size: Option<String>,
    /// 像素缩放倍率（`1.0`..=`3.0`，默认 `1.0`）。
    #[arg(long, default_value_t = 1.0)]
    scale: f32,
    /// 单张 PNG 输出路径。
    #[arg(long)]
    out: Option<PathBuf>,
    /// 批量 PNG 输出目录。
    #[arg(long)]
    out_dir: Option<PathBuf>,
    /// 兼容 `desktop-smoke.*` 自动退出毫秒参数（无头渲染完成后立即干净退出）。
    #[arg(long)]
    exit_after_ms: Option<u64>,
    /// 以结构化 JSON 格式输出报告。
    #[arg(long)]
    json: bool,
}

fn parse_tray_tab(raw: &str) -> Result<PopoverTab> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "agents" => Ok(PopoverTab::Agents),
        "usage" => Ok(PopoverTab::Usage),
        "requests" => Ok(PopoverTab::Requests),
        "tools" => Ok(PopoverTab::Tools),
        other => Err(PreviewError::InvalidDocument(format!(
            "未知托盘标签页 `{other}`（支持 agents / usage / requests / tools）"
        ))),
    }
}

fn emit_summaries(summaries: &[ShotSummary], as_json: bool) -> Result<()> {
    if as_json {
        let text =
            serde_json::to_string_pretty(summaries).map_err(|source| PreviewError::Json {
                context: "序列化渲染报告失败".into(),
                source,
            })?;
        println!("{text}");
    } else {
        for s in summaries {
            let dest = s.output_path.as_deref().unwrap_or("(memory)");
            println!(
                "{} [{}] {}x{} colors={} non_bg={} bytes={} -> {dest}",
                s.target,
                s.theme,
                s.width,
                s.height,
                s.distinct_colors,
                s.non_background_pixels,
                s.png_bytes
            );
        }
    }
    Ok(())
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let _ = (cli.gui, cli.demo, cli.exit_after_ms);

    if cli.list_pages {
        if cli.json {
            let text = serde_json::to_string_pretty(STABLE_PAGE_KEYS).map_err(|source| {
                PreviewError::Json {
                    context: "序列化页面列表失败".into(),
                    source,
                }
            })?;
            println!("{text}");
        } else {
            for key in STABLE_PAGE_KEYS {
                println!("{key}");
            }
        }
        return Ok(());
    }

    if let Some(plugin_dir) = cli.plugin_dir.as_deref() {
        let report = preview_plugin_dir(plugin_dir, cli.decl.as_deref())?;
        if cli.json {
            let json =
                serde_json::to_string_pretty(&report).map_err(|source| PreviewError::Json {
                    context: "序列化校验报告失败".into(),
                    source,
                })?;
            println!("{json}");
        } else {
            println!("{}", report.rendered_tree);
        }
        return Ok(());
    }

    let themes = if cli.all_themes {
        PreviewTheme::CORE_PRESETS.to_vec()
    } else {
        vec![PreviewTheme::parse(&cli.theme)?]
    };

    let (width, height) = match cli.size.as_deref() {
        Some(raw) => parse_window_size(raw)?,
        None => {
            let def = PageRenderRequest::default();
            (def.width, def.height)
        }
    };

    let mut summaries = Vec::new();

    if cli.tray_popover {
        let tab = parse_tray_tab(&cli.tray_tab)?;
        for theme in &themes {
            let frame = render_tray_popover(*theme, tab, PopoverAnchorEdge::Bottom, cli.scale)?;
            let out_path = if themes.len() == 1
                && let Some(ref p) = cli.out
            {
                Some(write_png_file(p, &frame)?)
            } else if let Some(ref dir) = cli.out_dir {
                let p = dir.join(format!("tray-popover-{}-{}.png", tab.key(), theme.name));
                Some(write_png_file(&p, &frame)?)
            } else {
                None
            };
            summaries.push(ShotSummary {
                target: format!("tray-popover:{}", tab.key()),
                theme: theme.name.to_string(),
                width: frame.width,
                height: frame.height,
                distinct_colors: frame.distinct_colors,
                non_background_pixels: frame.non_background_pixels,
                png_bytes: frame.png_bytes.len(),
                output_path: out_path.map(|p| p.display().to_string()),
            });
        }
        return emit_summaries(&summaries, cli.json);
    }

    if cli.tray_menu {
        for theme in &themes {
            let frame = render_tray_menu(*theme, cli.scale)?;
            let out_path = if themes.len() == 1
                && let Some(ref p) = cli.out
            {
                Some(write_png_file(p, &frame)?)
            } else if let Some(ref dir) = cli.out_dir {
                let p = dir.join(format!("tray-menu-{}.png", theme.name));
                Some(write_png_file(&p, &frame)?)
            } else {
                None
            };
            summaries.push(ShotSummary {
                target: "tray-menu".into(),
                theme: theme.name.to_string(),
                width: frame.width,
                height: frame.height,
                distinct_colors: frame.distinct_colors,
                non_background_pixels: frame.non_background_pixels,
                png_bytes: frame.png_bytes.len(),
                output_path: out_path.map(|p| p.display().to_string()),
            });
        }
        return emit_summaries(&summaries, cli.json);
    }

    let pages: Vec<PageId> = if cli.all_pages {
        all_stable_pages()
    } else if let Some(raw_page) = cli.page.as_deref() {
        let parsed = PageId::parse(raw_page)
            .ok_or_else(|| PreviewError::InvalidDocument(format!("未知页面 `{raw_page}`")))?;
        vec![parsed]
    } else {
        return Err(PreviewError::InvalidDocument(
            "请指定插件目录，或传入 --page <key> / --all-pages / --tray-popover / --tray-menu / --list-pages".into(),
        ));
    };

    let single_shot = pages.len() == 1 && themes.len() == 1;
    for page in &pages {
        let key = page.as_key();
        for theme in &themes {
            let req = PageRenderRequest {
                page: page.clone(),
                theme: *theme,
                drawer: cli.drawer,
                width,
                height,
                scale: cli.scale,
            };
            let frame = render_desktop_page(&req)?;
            let out_path = if single_shot && let Some(ref p) = cli.out {
                Some(write_png_file(p, &frame)?)
            } else if let Some(ref dir) = cli.out_dir {
                let slug = page_filename_slug(&key);
                let p = dir.join(format!("{slug}-{}.png", theme.name));
                Some(write_png_file(&p, &frame)?)
            } else {
                None
            };
            summaries.push(ShotSummary {
                target: key.clone(),
                theme: theme.name.to_string(),
                width: frame.width,
                height: frame.height,
                distinct_colors: frame.distinct_colors,
                non_background_pixels: frame.non_background_pixels,
                png_bytes: frame.png_bytes.len(),
                output_path: out_path.map(|p| p.display().to_string()),
            });
        }
    }

    emit_summaries(&summaries, cli.json)
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
