#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::ExitCode;

use clap::Parser;
use zenpie_desktop::shell::PageId;
use zenpie_desktop::tray::PopoverAnchorEdge;
use zenpie_desktop::tray_popover::PopoverTab;
use zenpie_preview::{
    PageRenderRequest, PreviewError, PreviewTheme, RenderedFrame, Result, STABLE_PAGE_KEYS,
    ShotSummary, all_stable_pages, page_filename_slug, parse_window_size, preview_plugin_dir,
    render_desktop_page, render_tray_menu, render_tray_popover, write_png_file,
};

#[derive(Debug, Parser)]
#[command(name = "zenpie-preview", version, about)]
struct Cli {
    plugin_dir: Option<PathBuf>,
    #[arg(long)]
    decl: Option<PathBuf>,
    #[arg(long)]
    list_pages: bool,
    #[arg(long)]
    gui: bool,
    #[arg(long)]
    demo: bool,
    #[arg(long)]
    page: Option<String>,
    #[arg(long)]
    all_pages: bool,
    #[arg(long)]
    tray_popover: bool,
    #[arg(long, default_value = "agents")]
    tray_tab: String,
    #[arg(long)]
    tray_menu: bool,
    #[arg(long, default_value = "light")]
    theme: String,
    #[arg(long)]
    all_themes: bool,
    #[arg(long, alias = "modal")]
    drawer: bool,
    #[arg(long)]
    size: Option<String>,
    #[arg(long, default_value_t = 1.0)]
    scale: f32,
    #[arg(long)]
    out: Option<PathBuf>,
    #[arg(long)]
    out_dir: Option<PathBuf>,
    #[arg(long)]
    exit_after_ms: Option<u64>,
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

fn build_shot_summary(
    target: String,
    theme: PreviewTheme,
    frame: &RenderedFrame,
    single_shot: bool,
    out: Option<&PathBuf>,
    out_dir: Option<&PathBuf>,
    default_filename: String,
) -> Result<ShotSummary> {
    let out_path = if single_shot && let Some(p) = out {
        Some(write_png_file(p, frame)?)
    } else if let Some(dir) = out_dir {
        Some(write_png_file(&dir.join(default_filename), frame)?)
    } else {
        None
    };
    Ok(ShotSummary {
        target,
        theme: theme.name.to_string(),
        width: frame.width,
        height: frame.height,
        distinct_colors: frame.distinct_colors,
        non_background_pixels: frame.non_background_pixels,
        png_bytes: frame.png_bytes.len(),
        output_path: out_path.map(|p| p.display().to_string()),
    })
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
            summaries.push(build_shot_summary(
                format!("tray-popover:{}", tab.key()),
                *theme,
                &frame,
                themes.len() == 1,
                cli.out.as_ref(),
                cli.out_dir.as_ref(),
                format!("tray-popover-{}-{}.png", tab.key(), theme.name),
            )?);
        }
        return emit_summaries(&summaries, cli.json);
    }

    if cli.tray_menu {
        for theme in &themes {
            let frame = render_tray_menu(*theme, cli.scale)?;
            summaries.push(build_shot_summary(
                "tray-menu".into(),
                *theme,
                &frame,
                themes.len() == 1,
                cli.out.as_ref(),
                cli.out_dir.as_ref(),
                format!("tray-menu-{}.png", theme.name),
            )?);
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
        let slug = page_filename_slug(&key);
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
            summaries.push(build_shot_summary(
                key.clone(),
                *theme,
                &frame,
                single_shot,
                cli.out.as_ref(),
                cli.out_dir.as_ref(),
                format!("{slug}-{}.png", theme.name),
            )?);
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
