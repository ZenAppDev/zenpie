//! 单进程多状态桌面端视觉快照与状态遥测执行器（`--snapshot-dir <DIR> [--story <SPEC>]`）。
//!
//! 面向 Vibe Coding 与 Agent 视觉自检闭环：
//! 1. 在单个 GPUI 窗口内强制开启 `reduced_motion`（抽屉与页签 0ms 落稳）；
//! 2. 按步骤顺序自动切换页签、抽屉、主题、天体仪姿态与极限数据集；
//! 3. 每步定向截取 ZenPie 窗口 PNG（macOS 经 `CGWindowID` 不抢焦点），同时采集窗口视口尺寸与
//!    `DesktopModel` 结构化状态写出 `<dir>/manifest.json`，完成后干净退出。

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use gpui_kit::{AnyWindowHandle, App, Entity};
use serde::Serialize;
use zenpie_desktop::demo::DemoMode;
use zenpie_desktop::orrery::CameraPose;
use zenpie_desktop::theme::{apply_theme, zp_mode};
use zenpie_desktop::tokens::ThemeMode;
use zenpie_desktop::ui::{AppShell, NavTab, RuntimeConsoleTab, SystemSection};

/// 未显式传入 `--story` 时的默认 6 屏高频验收套件。
pub(crate) const DEFAULT_STORY_SPEC: &str =
    "workbench,models:drawer,capabilities:drawer,plugins,dark:workbench,worst:models";

/// 单步快照要打开的目标界面或浮层。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StoryTarget {
    Workbench,
    Models { drawer: bool },
    Capabilities { drawer: bool },
    Plugins { drawer: bool, catalog: bool },
    RuntimeConsole { drawer: bool },
    System(SystemSection),
    CommandPalette,
    SyncDiff,
}

/// 解析后的单步脚本指令。
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StoryStep {
    pub(crate) slug: String,
    pub(crate) theme: Option<ThemeMode>,
    pub(crate) demo_mode: Option<DemoMode>,
    pub(crate) pose: Option<CameraPose>,
    pub(crate) target: StoryTarget,
}

/// 写入 `<snapshot_dir>/manifest.json` 的单步遥测记录。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SnapshotStepReport {
    pub(crate) index: usize,
    pub(crate) slug: String,
    pub(crate) screenshot_path: String,
    pub(crate) screenshot_saved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) window_id: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    pub(crate) viewport_width: f32,
    pub(crate) viewport_height: f32,
    pub(crate) active_tab: String,
    pub(crate) theme: String,
    pub(crate) demo_mode: String,
    pub(crate) orrery_pose: String,
    pub(crate) open_overlay: Option<String>,
    pub(crate) pools_count: usize,
    pub(crate) capabilities_count: usize,
    pub(crate) agents_count: usize,
    pub(crate) staged_changes_count: usize,
}

/// 写入 `<snapshot_dir>/manifest.json` 的顶层汇总。
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SnapshotManifest {
    pub(crate) version: String,
    pub(crate) story_spec: String,
    pub(crate) steps: Vec<SnapshotStepReport>,
}

/// 解析逗号分隔的 `--story` 规格字符串。
///
/// 每个步骤支持冒号组合修饰符与目标，例如：
/// - `workbench` / `models` / `models:drawer` / `capabilities:drawer` / `plugins:drawer` / `plugins:catalog`
/// - `console` / `console:drawer` / `cmdk` / `diff` / `system:network` / `system:sync` / `system:federation` / `system:updates`
/// - 修饰符前缀：`light` / `dark`、`normal` / `worst`、`expanded` / `operational`
pub(crate) fn parse_story_spec(raw: &str) -> Result<Vec<StoryStep>, String> {
    let mut steps = Vec::new();
    for item in raw.split(',').map(str::trim).filter(|s| !s.is_empty()) {
        let mut theme = None;
        let mut demo_mode = None;
        let mut pose = None;
        let mut drawer_flag = false;
        let mut catalog_flag = false;
        let mut system_section = None;
        let mut base_target: Option<&str> = None;

        for tok in item.split(':').map(str::trim).filter(|s| !s.is_empty()) {
            let lower = tok.to_ascii_lowercase();
            match lower.as_str() {
                "light" => theme = Some(ThemeMode::Light),
                "dark" => theme = Some(ThemeMode::Dark),
                "normal" => demo_mode = Some(DemoMode::Normal),
                "empty" => demo_mode = Some(DemoMode::Empty),
                "worst" | "worst-case" => demo_mode = Some(DemoMode::WorstCase),
                "expanded" => pose = Some(CameraPose::Expanded),
                "operational" => pose = Some(CameraPose::Operational),
                "drawer" => drawer_flag = true,
                "catalog" => catalog_flag = true,
                "network" => system_section = Some(SystemSection::Network),
                "sync" => system_section = Some(SystemSection::Sync),
                "federation" => system_section = Some(SystemSection::Federation),
                "updates" => system_section = Some(SystemSection::Updates),
                "workbench" | "models" | "capabilities" | "plugins" | "console" | "cmdk"
                | "diff" | "system" => {
                    base_target = Some(match lower.as_str() {
                        "workbench" => "workbench",
                        "models" => "models",
                        "capabilities" => "capabilities",
                        "plugins" => "plugins",
                        "console" => "console",
                        "cmdk" => "cmdk",
                        "diff" => "diff",
                        _ => "system",
                    });
                }
                other => {
                    return Err(format!(
                        "未知 --story 步骤标记 `{other}`（完整步骤 `{item}`）"
                    ));
                }
            }
        }

        let target = match base_target.unwrap_or("workbench") {
            "workbench" => StoryTarget::Workbench,
            "models" => StoryTarget::Models {
                drawer: drawer_flag,
            },
            "capabilities" => StoryTarget::Capabilities {
                drawer: drawer_flag,
            },
            "plugins" => StoryTarget::Plugins {
                drawer: drawer_flag,
                catalog: catalog_flag,
            },
            "console" => StoryTarget::RuntimeConsole {
                drawer: drawer_flag,
            },
            "cmdk" => StoryTarget::CommandPalette,
            "diff" => StoryTarget::SyncDiff,
            "system" => StoryTarget::System(system_section.unwrap_or(SystemSection::Network)),
            _ => StoryTarget::Workbench,
        };

        let slug: String = item
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() {
                    c.to_ascii_lowercase()
                } else {
                    '-'
                }
            })
            .collect();

        steps.push(StoryStep {
            slug,
            theme,
            demo_mode,
            pose,
            target,
        });
    }

    if steps.is_empty() {
        return Err("--story 至少需要包含一个有效步骤".into());
    }
    Ok(steps)
}

fn switch_demo_mode_if_needed(
    shell: &Entity<AppShell>,
    desired: DemoMode,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    for _ in 0..4 {
        let cur = shell.read(cx).store().read(cx).mode().demo_mode();
        if cur.is_none() || cur == Some(desired) {
            break;
        }
        shell.update(cx, |s, cx| s.toggle_demo_mode(window, cx));
    }
}

fn apply_story_step(
    shell: &Entity<AppShell>,
    step: &StoryStep,
    window: &mut gpui_kit::Window,
    cx: &mut App,
) {
    if let Some(mode) = step.theme {
        apply_theme(mode, cx);
    }
    if let Some(dm) = step.demo_mode {
        switch_demo_mode_if_needed(shell, dm, window, cx);
    }
    if let Some(pose) = step.pose {
        let orrery = shell.read(cx).orrery().clone();
        orrery.update(cx, |o, cx| o.set_pose(pose, cx));
    }

    let store = shell.read(cx).store().clone();
    store.update(cx, |s, cx| {
        s.set_command_palette_open(false, cx);
        s.close_models_drawer(cx);
        s.close_capabilities_drawer(cx);
        s.close_plugin_drawer(cx);
        s.close_system_drawer(cx);
        s.close_runtime_console(cx);
        // 若上一屏打开了 SyncDiff 模态框，经 Esc 关闭
        if s.model().sync_diff_modal.is_some() {
            s.handle_escape(cx);
        }
    });

    match step.target {
        StoryTarget::Workbench => {
            shell.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
        }
        StoryTarget::Models { drawer } => {
            shell.update(cx, |s, cx| s.set_active_tab(NavTab::Models, cx));
            if drawer {
                let first_pool = store
                    .read(cx)
                    .model()
                    .keypools()
                    .first()
                    .map(|p| p.pool.clone());
                if let Some(pool_id) = first_pool {
                    store.update(cx, |s, cx| s.open_pool_in_models(&pool_id, cx));
                }
            }
        }
        StoryTarget::Capabilities { drawer } => {
            shell.update(cx, |s, cx| s.set_active_tab(NavTab::Capabilities, cx));
            if drawer {
                let first_cap = store
                    .read(cx)
                    .model()
                    .matrix_rows()
                    .first()
                    .map(|r| r.assignment.id.clone());
                if let Some(cap_id) = first_cap {
                    store.update(cx, |s, cx| s.click_capability_row(&cap_id, cx));
                }
            }
        }
        StoryTarget::Plugins { drawer, catalog } => {
            shell.update(cx, |s, cx| s.set_active_tab(NavTab::Plugins, cx));
            if drawer {
                // 优先展示有待处理事项（可更新 / 待确认信任）的插件，验收时能看到抽屉顶部的待处理分区。
                let first_plugin = {
                    let installed = &store.read(cx).model().local_plugins().installed;
                    installed
                        .iter()
                        .find(|p| {
                            matches!(
                                p.update,
                                Some(zenpie_api::PluginUpdateStatus::UpdateAvailable { .. })
                            ) || !p.pending_reasons.is_empty()
                        })
                        .or_else(|| installed.first())
                        .map(|p| p.id.clone())
                };
                if let Some(pid) = first_plugin {
                    store.update(cx, |s, cx| s.click_plugin_row(&pid, cx));
                }
            }
            if catalog {
                store.update(cx, |s, cx| s.open_plugin_catalog_drawer(cx));
            }
        }
        StoryTarget::RuntimeConsole { drawer } => {
            store.update(cx, |s, cx| {
                s.open_runtime_console(RuntimeConsoleTab::Traces, None, cx);
            });
            if drawer {
                // 优先打开失败且经过远程节点的请求，验收时能看到原因句与「下一步」全部入口。
                let target = {
                    let rows = store.read(cx).model().trace_rows();
                    rows.iter()
                        .find(|r| r.status >= 400 && r.hops.iter().any(|h| h.target == "peer"))
                        .or_else(|| rows.iter().find(|r| r.status >= 400))
                        .or_else(|| rows.first())
                        .map(|r| r.request_id.clone())
                };
                if let Some(id) = target {
                    store.update(cx, |s, cx| {
                        if s.model().expanded_trace_id() != Some(id.as_str()) {
                            s.toggle_expanded_trace(&id, cx);
                        }
                    });
                }
            }
        }
        StoryTarget::System(section) => {
            store.update(cx, |s, cx| {
                s.open_system_drawer_with_instant_swap(section, true, cx);
            });
        }
        StoryTarget::CommandPalette => {
            store.update(cx, |s, cx| s.set_command_palette_open(true, cx));
        }
        StoryTarget::SyncDiff => {
            shell.update(cx, |s, cx| s.set_active_tab(NavTab::Workbench, cx));
            let opened = store.update(cx, |s, cx| s.open_pending_sync_diff(None, cx));
            if !opened {
                let first_agent = store
                    .read(cx)
                    .model()
                    .agents()
                    .first()
                    .map(|a| a.agent_id.clone());
                if let Some(agent_id) = first_agent {
                    store.update(cx, |s, cx| s.open_agent_diff(&agent_id, cx));
                }
            }
        }
    }

    window.refresh();
}

struct StepCaptureOutcome<'a> {
    screenshot_path: &'a Path,
    window_id: Option<u32>,
    saved: bool,
    note: Option<String>,
}

fn collect_step_report(
    index: usize,
    step: &StoryStep,
    shell: &Entity<AppShell>,
    window: &gpui_kit::Window,
    capture: StepCaptureOutcome<'_>,
    cx: &App,
) -> SnapshotStepReport {
    let store = shell.read(cx).store();
    let model = store.read(cx).model();
    let vp = window.viewport_size();
    let orrery_pose = match shell.read(cx).orrery().read(cx).pose() {
        CameraPose::Expanded => "expanded",
        CameraPose::Operational => "operational",
    };
    let open_overlay = if model.command_palette_open {
        Some("command_palette".into())
    } else if model.sync_diff_modal.is_some() {
        Some("sync_diff_modal".into())
    } else if model.runtime_console_open {
        Some("runtime_console".into())
    } else if let Some(sec) = model.system_drawer {
        Some(format!("system_drawer:{}", sec.id()))
    } else if let Some(pool) = &model.models_drawer_pool {
        Some(format!("models_drawer:{pool}"))
    } else if model.capabilities_drawer_open {
        Some("capabilities_drawer".into())
    } else {
        model
            .plugins_drawer_id()
            .map(|pid| format!("plugins_drawer:{pid}"))
    };

    let demo_mode = match store.read(cx).mode().demo_mode() {
        Some(DemoMode::Normal) => "normal",
        Some(DemoMode::WorstCase) => "worst_case",
        Some(DemoMode::Empty) => "empty",
        Some(DemoMode::Single) => "single",
        None => "live",
    };
    let active_tab = match model.active_tab {
        NavTab::Workbench => "workbench",
        NavTab::Models => "models",
        NavTab::Capabilities => "capabilities",
        NavTab::Plugins => "plugins",
    };
    let theme = match zp_mode(cx) {
        ThemeMode::Light => "light",
        ThemeMode::Dark => "dark",
    };

    SnapshotStepReport {
        index,
        slug: step.slug.clone(),
        screenshot_path: capture.screenshot_path.display().to_string(),
        screenshot_saved: capture.saved,
        window_id: capture.window_id,
        note: capture.note,
        viewport_width: f32::from(vp.width),
        viewport_height: f32::from(vp.height),
        active_tab: active_tab.into(),
        theme: theme.into(),
        demo_mode: demo_mode.into(),
        orrery_pose: orrery_pose.into(),
        open_overlay,
        pools_count: model.keypools().len(),
        capabilities_count: model.matrix_rows().len(),
        agents_count: model.agents().len(),
        staged_changes_count: model.total_staged_changes_count(),
    }
}

fn capture_current_window(out_path: &Path) -> (Option<u32>, bool, Option<String>) {
    #[cfg(target_os = "macos")]
    {
        if let Some(win_id) = super::mac_window_capture::primary_cg_window_id() {
            let (saved, note) = super::mac_window_capture::capture_window_png(win_id, out_path);
            return (Some(win_id), saved, note);
        }
        (
            None,
            false,
            Some("未找到可见的 macOS NSWindow 窗口句柄，仅输出结构化状态 manifest.json".into()),
        )
    }
    #[cfg(target_os = "linux")]
    {
        if std::env::var_os("DISPLAY").is_some() {
            let ok = std::process::Command::new("import")
                .args(["-window", "root"])
                .arg(out_path)
                .status()
                .is_ok_and(|s| s.success() && out_path.is_file());
            if ok {
                return (None, true, None);
            }
        }
        (
            None,
            false,
            Some("Linux 未检测到可用的 DISPLAY 或 ImageMagick import，仅输出 manifest.json".into()),
        )
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = out_path;
        (
            None,
            false,
            Some("当前平台暂未接入单窗口 PNG 捕获，仅输出结构化状态 manifest.json".into()),
        )
    }
}

/// 在已打开的主窗口上异步执行多状态快照套件，结束后写出 `manifest.json` 并触发 `on_finish`。
pub(crate) fn spawn_story_runner(
    window_handle: AnyWindowHandle,
    shell: Entity<AppShell>,
    snapshot_dir: PathBuf,
    story_spec: String,
    steps: Vec<StoryStep>,
    on_finish: Rc<dyn Fn(&mut App)>,
    cx: &mut App,
) {
    let _ = std::fs::create_dir_all(&snapshot_dir);
    shell.update(cx, |s, cx| s.set_reduced_motion(Some(true), cx));

    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_millis(200))
            .await;

        let mut reports = Vec::with_capacity(steps.len());
        for (i, step) in steps.iter().enumerate() {
            let step_clone = step.clone();
            let shell_ref = shell.clone();
            cx.update(|cx| {
                let _ = window_handle.update(cx, |_, window, cx| {
                    apply_story_step(&shell_ref, &step_clone, window, cx);
                });
            });

            cx.background_executor()
                .timer(Duration::from_millis(160))
                .await;

            let file_name = format!("{:02}-{}.png", i + 1, step.slug);
            let out_path = snapshot_dir.join(&file_name);
            let out_path_for_cap = out_path.clone();
            let shell_for_rep = shell.clone();
            let step_for_rep = step.clone();
            let report = cx.update(|cx| {
                let (window_id, saved, note) = capture_current_window(&out_path_for_cap);
                window_handle
                    .update(cx, |_, window, cx| {
                        collect_step_report(
                            i + 1,
                            &step_for_rep,
                            &shell_for_rep,
                            window,
                            StepCaptureOutcome {
                                screenshot_path: &out_path_for_cap,
                                window_id,
                                saved,
                                note,
                            },
                            cx,
                        )
                    })
                    .ok()
            });
            if let Some(rep) = report {
                reports.push(rep);
            }
        }

        let manifest = SnapshotManifest {
            version: env!("CARGO_PKG_VERSION").into(),
            story_spec,
            steps: reports,
        };
        let manifest_path = snapshot_dir.join("manifest.json");
        if let Ok(json) = serde_json::to_string_pretty(&manifest) {
            let _ = std::fs::write(&manifest_path, json);
            tracing::info!(
                path = %manifest_path.display(),
                steps = manifest.steps.len(),
                "已生成桌面端多状态视觉快照清单"
            );
        }

        cx.update(|cx| on_finish(cx));
    })
    .detach();
}
