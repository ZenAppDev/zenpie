//! `⌘K` 命令面板：粘贴内容识别分类器、命令分组构造、检索过滤、执行路由与浮层渲染。

use std::rc::Rc;

use gpui_kit::assets::IconName as LucideIcon;
use gpui_kit::base::{FocusTrapElement as _, IndexPath};
use gpui_kit::component::Icon;
use gpui_kit::component::command::{Command as KitCommand, CommandGroup, CommandItem};
use gpui_kit::{
    Action, App, Context, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    SharedString, Styled, TestSupportExt as _, Window, div,
};

use super::{
    AppShell, NavTab, OpenStagingDiff, ResetUiZoom, SwitchCapabilities, SwitchModels,
    SwitchPlugins, SwitchWorkbench, ZoomInUi, ZoomOutUi,
};
use crate::demo::DemoMode;
use crate::orrery::CameraPose;
use crate::theme::{zp_mode, zp_tokens};
use crate::tokens::{ThemeMode, px_to_rems};
use crate::ui::components::{CommandPaletteItem, StatusTone};
use crate::ui::state::{RuntimeConsoleTab, StoreMode, SystemSection};

/// 判断 `⌘K` 命令面板内输入或粘贴的文本是否为可识别的供应商凭据、`.env` 片段、
/// `mcpServers` JSON、`http(s)://` MCP 地址或 GitHub `owner/repo`，并返回对应的目标导入页签。
pub(super) fn classify_paste(raw: &str) -> Option<NavTab> {
    let trimmed = raw.trim();
    if trimmed.len() < 4 {
        return None;
    }

    // 1. 先检查 `.env` 赋值（多行或单行 `KEY=VALUE`，含 API Key / Base URL）-> 模型页
    let looks_like_env = trimmed.lines().any(|line| {
        let l = line.trim();
        let l = l.strip_prefix("export ").map_or(l, str::trim);
        if let Some((lhs, rhs)) = l.split_once('=') {
            let key = lhs.trim();
            let val = rhs
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_end_matches(';');
            let valid_key = key.len() >= 3
                && key
                    .bytes()
                    .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b == b'_');
            let semantic_key = key.contains("KEY")
                || key.contains("TOKEN")
                || key.contains("SECRET")
                || key.contains("BASE_URL")
                || key.contains("API_URL")
                || key.contains("ENDPOINT");
            valid_key && semantic_key && !val.is_empty()
        } else {
            false
        }
    });
    if looks_like_env {
        return Some(NavTab::Models);
    }

    // 2. 裸 API Key / `Bearer sk-...` 凭据前缀 -> 模型页
    let looks_like_api_key = trimmed.split_whitespace().any(|tok| {
        let clean = tok
            .trim_matches('"')
            .trim_matches('\'')
            .trim_end_matches('\\');
        clean.len() >= 8
            && (clean.starts_with("sk-")
                || clean.starts_with("sk_")
                || clean.starts_with("zm-")
                || clean.starts_with("mm-")
                || clean.starts_with("gsk_")
                || clean.starts_with("xai-")
                || clean.starts_with("AIza"))
    });
    if looks_like_api_key {
        return Some(NavTab::Models);
    }

    // 3. `mcpServers` JSON、`http(s)://` MCP 地址、GitHub `owner/repo` -> 能力页
    if crate::ui::state_capabilities::classify_intake_input(trimmed).is_ok() {
        return Some(NavTab::Capabilities);
    }

    None
}

struct ShellCommandDef {
    id: &'static str,
    label: SharedString,
    category: &'static str,
    keywords: Vec<SharedString>,
    icon: LucideIcon,
    shortcut: Option<&'static str>,
    action: Option<Box<dyn Action>>,
}

struct ShellCommandGroup {
    heading: &'static str,
    items: Vec<ShellCommandDef>,
}

impl AppShell {
    /// 打开或关闭命令面板（0ms 立即切换，关闭时焦点归还壳体）。
    pub fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let next_open = !self.is_palette_open(cx);
        self.store
            .update(cx, |s, cx| s.set_command_palette_open(next_open, cx));
        if next_open {
            self.command_state.update(cx, |state, cx| {
                state.set_query("", window, cx);
                state.focus(window, cx);
            });
        } else {
            window.focus(&self.focus_handle, cx);
        }
        cx.notify();
    }

    /// 关闭命令面板并归还焦点。
    pub fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_palette_open(cx) {
            self.store
                .update(cx, |s, cx| s.set_command_palette_open(false, cx));
            window.focus(&self.focus_handle, cx);
            cx.notify();
        }
    }

    fn command_groups(&self, cx: &App) -> Vec<ShellCommandGroup> {
        let kw = |items: &[&'static str]| -> Vec<SharedString> {
            items.iter().copied().map(SharedString::from).collect()
        };
        let raw_query = self.command_state.read(cx).query(cx).trim().to_string();
        let pairing_preview = crate::federation::uri::pairing_preview_label(&raw_query);
        let paste_target = if pairing_preview.is_some() {
            None
        } else {
            super::classify_command_palette_paste(&raw_query)
        };

        let mode = zp_mode(cx);
        let (toggle_theme_label, theme_icon) = match mode {
            ThemeMode::Light => ("切换到深色主题", LucideIcon::Moon),
            ThemeMode::Dark => ("切换到浅色主题", LucideIcon::Sun),
        };
        let (orrery_pose_label, orrery_icon) = match self.orrery.read(cx).pose() {
            CameraPose::Expanded => ("收起天体仪", LucideIcon::ChevronUp),
            CameraPose::Operational => ("展开天体仪", LucideIcon::ChevronDown),
        };
        let (store_mode, pending_count, demo_429_active) = {
            let s = self.store.read(cx);
            let m = s.model();
            (
                s.mode(),
                m.total_staged_changes_count(),
                m.is_demo_429_simulated(),
            )
        };
        let diff_label = if pending_count > 0 {
            format!("预览待写入 Diff（{pending_count} 处）")
        } else {
            "预览配置同步 Diff".to_string()
        };

        let mut groups = Vec::with_capacity(5);
        if let Some(preview) = pairing_preview {
            groups.push(ShellCommandGroup {
                heading: "智能识别",
                items: vec![ShellCommandDef {
                    id: "paste-pair-remote",
                    label: format!("一键配对远程节点：{preview}").into(),
                    category: "智能识别",
                    keywords: vec![
                        SharedString::from(raw_query.clone()),
                        SharedString::from("paste-pair-remote"),
                        SharedString::from("配对"),
                        SharedString::from("远程节点"),
                    ],
                    icon: LucideIcon::Database,
                    shortcut: Some("↵"),
                    action: None,
                }],
            });
        } else if let Some(target_tab) = paste_target {
            let icon = match target_tab {
                NavTab::Models => LucideIcon::Cpu,
                NavTab::Capabilities => LucideIcon::Wrench,
                NavTab::Plugins => LucideIcon::Plug,
                NavTab::Workbench => LucideIcon::Sparkles,
            };
            groups.push(ShellCommandGroup {
                heading: "智能识别",
                items: vec![ShellCommandDef {
                    id: "paste-import-config",
                    label: "识别并导入粘贴的配置…".into(),
                    category: "智能识别",
                    keywords: vec![
                        SharedString::from(raw_query),
                        SharedString::from("paste-import-config"),
                        SharedString::from("识别"),
                        SharedString::from("导入"),
                    ],
                    icon,
                    shortcut: Some("↵"),
                    action: None,
                }],
            });
        }

        groups.extend([
            ShellCommandGroup {
                heading: "导航",
                items: vec![
                    ShellCommandDef {
                        id: "nav-workbench",
                        label: "前往工作台".into(),
                        category: "导航",
                        keywords: kw(&["nav-workbench", "workbench", "工作台", "导航", "agent"]),
                        icon: LucideIcon::Layers,
                        shortcut: Some("⌘1"),
                        action: Some(Box::new(SwitchWorkbench)),
                    },
                    ShellCommandDef {
                        id: "nav-models",
                        label: "前往模型".into(),
                        category: "导航",
                        keywords: kw(&["nav-models", "models", "模型", "密钥池", "导航"]),
                        icon: LucideIcon::Cpu,
                        shortcut: Some("⌘2"),
                        action: Some(Box::new(SwitchModels)),
                    },
                    ShellCommandDef {
                        id: "nav-capabilities",
                        label: "前往能力".into(),
                        category: "导航",
                        keywords: kw(&[
                            "nav-capabilities",
                            "capabilities",
                            "能力",
                            "mcp",
                            "skills",
                            "规则",
                            "导航",
                        ]),
                        icon: LucideIcon::Wrench,
                        shortcut: Some("⌘3"),
                        action: Some(Box::new(SwitchCapabilities)),
                    },
                    ShellCommandDef {
                        id: "nav-plugins",
                        label: "前往插件".into(),
                        category: "导航",
                        keywords: kw(&["nav-plugins", "plugins", "插件", "槽位", "目录", "导航"]),
                        icon: LucideIcon::Plug,
                        shortcut: Some("⌘4"),
                        action: Some(Box::new(SwitchPlugins)),
                    },
                ],
            },
            ShellCommandGroup {
                heading: "天体仪与视图",
                items: vec![
                    ShellCommandDef {
                        id: "toggle-orrery-pose",
                        label: orrery_pose_label.into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "toggle-orrery-pose",
                            "orrery",
                            "天体仪",
                            "收起",
                            "展开",
                            "视图",
                        ]),
                        icon: orrery_icon,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "preview-diff",
                        label: diff_label.into(),
                        category: "天体仪与视图",
                        keywords: kw(&["preview-diff", "diff", "同步", "预览", "写入"]),
                        icon: LucideIcon::FileText,
                        shortcut: Some("⌘⇧D"),
                        action: Some(Box::new(OpenStagingDiff)),
                    },
                    ShellCommandDef {
                        id: "open-traces",
                        label: "请求记录".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "open-traces",
                            "trace",
                            "traces",
                            "请求记录",
                            "调用追踪",
                            "追踪",
                        ]),
                        icon: LucideIcon::Terminal,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "open-advanced-routing",
                        label: "高级路由".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "open-advanced-routing",
                            "routing",
                            "router",
                            "高级路由",
                            "路由",
                            "模型",
                        ]),
                        icon: LucideIcon::Layers,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "open-search-sources",
                        label: "配置搜索源".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "open-search-sources",
                            "search",
                            "websearch",
                            "配置搜索源",
                            "联网搜索",
                            "搜索源",
                            "能力",
                        ]),
                        icon: LucideIcon::Globe,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "probe-local-agents",
                        label: "检测本机 Agent".into(),
                        category: "天体仪与视图",
                        keywords: kw(&[
                            "probe-local-agents",
                            "probe",
                            "detect",
                            "agent",
                            "检测本机 Agent",
                            "检测",
                            "探测",
                        ]),
                        icon: LucideIcon::RefreshCw,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "refresh-quotas",
                        label: "刷新供应商配额".into(),
                        category: "天体仪与视图",
                        keywords: kw(&["refresh-quotas", "quota", "配额", "刷新", "模型"]),
                        icon: LucideIcon::RefreshCw,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "toggle-theme",
                        label: toggle_theme_label.into(),
                        category: "天体仪与视图",
                        keywords: kw(&["toggle-theme", "theme", "主题", "浅色", "深色", "外观"]),
                        icon: theme_icon,
                        shortcut: None,
                        action: None,
                    },
                ],
            },
            ShellCommandGroup {
                heading: "系统与诊断",
                items: vec![
                    ShellCommandDef {
                        id: "system-network",
                        label: "网络代理".into(),
                        category: "系统与诊断",
                        keywords: kw(&[
                            "system-network",
                            "network",
                            "proxy",
                            "网络",
                            "代理",
                            "系统",
                        ]),
                        icon: LucideIcon::Globe,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-logs",
                        label: "运行日志".into(),
                        category: "系统与诊断",
                        keywords: kw(&["system-logs", "logs", "日志", "系统", "诊断"]),
                        icon: LucideIcon::Terminal,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-sync",
                        label: "跨设备同步".into(),
                        category: "系统与诊断",
                        keywords: kw(&["system-sync", "sync", "git", "同步", "系统"]),
                        icon: LucideIcon::RefreshCw,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-federation",
                        label: "远程节点".into(),
                        category: "系统与诊断",
                        keywords: kw(&[
                            "system-federation",
                            "federation",
                            "peers",
                            "远程节点",
                            "节点",
                            "系统",
                        ]),
                        icon: LucideIcon::Database,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "system-updates",
                        label: "检查更新".into(),
                        category: "系统与诊断",
                        keywords: kw(&["system-updates", "updates", "ota", "更新", "系统"]),
                        icon: LucideIcon::Settings,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "zoom-in-ui",
                        label: "放大界面字号".into(),
                        category: "系统与诊断",
                        keywords: kw(&["zoom-in-ui", "zoom", "font", "字号", "放大", "缩放"]),
                        icon: LucideIcon::Plus,
                        shortcut: Some("⌘+"),
                        action: Some(Box::new(ZoomInUi)),
                    },
                    ShellCommandDef {
                        id: "zoom-out-ui",
                        label: "缩小界面字号".into(),
                        category: "系统与诊断",
                        keywords: kw(&["zoom-out-ui", "zoom", "font", "字号", "缩小", "缩放"]),
                        icon: LucideIcon::Minus,
                        shortcut: Some("⌘-"),
                        action: Some(Box::new(ZoomOutUi)),
                    },
                    ShellCommandDef {
                        id: "reset-ui-zoom",
                        label: "重置界面字号（100%）".into(),
                        category: "系统与诊断",
                        keywords: kw(&["reset-ui-zoom", "zoom", "font", "字号", "重置", "100%"]),
                        icon: LucideIcon::RefreshCw,
                        shortcut: Some("⌘0"),
                        action: Some(Box::new(ResetUiZoom)),
                    },
                ],
            },
        ]);

        if let StoreMode::Demo(demo_mode) = store_mode {
            let demo_429_label = if demo_429_active {
                "恢复正常路由状态"
            } else {
                "模拟 429 限流故障转移"
            };
            let demo_mode_label = match demo_mode {
                DemoMode::Normal => "切换为极端测试数据",
                DemoMode::WorstCase => "切换为空态测试数据",
                DemoMode::Empty => "切换为单项测试数据",
                DemoMode::Single => "切换为常规数据",
            };
            groups.push(ShellCommandGroup {
                heading: "演示控制",
                items: vec![
                    ShellCommandDef {
                        id: "toggle-demo-429",
                        label: demo_429_label.into(),
                        category: "演示控制",
                        keywords: kw(&[
                            "toggle-demo-429",
                            "429",
                            "限流",
                            "故障转移",
                            "failover",
                            "演示",
                        ]),
                        icon: LucideIcon::CircleAlert,
                        shortcut: None,
                        action: None,
                    },
                    ShellCommandDef {
                        id: "toggle-demo-mode",
                        label: demo_mode_label.into(),
                        category: "演示控制",
                        keywords: kw(&[
                            "toggle-demo-mode",
                            "demo",
                            "极端",
                            "常规",
                            "空态",
                            "单项",
                            "测试数据",
                            "演示",
                        ]),
                        icon: LucideIcon::Sparkles,
                        shortcut: None,
                        action: None,
                    },
                ],
            });
        }

        groups
    }

    /// 读取当前命令面板筛选后的命令条目列表。
    pub fn filtered_commands(&self, cx: &App) -> Vec<CommandPaletteItem> {
        let query = self.command_state.read(cx).query(cx).trim().to_lowercase();
        self.command_groups(cx)
            .into_iter()
            .flat_map(|group| group.items.into_iter())
            .filter(|item| {
                if query.is_empty() {
                    return true;
                }
                item.label.to_lowercase().contains(&query)
                    || item.id.to_lowercase().contains(&query)
                    || item.category.to_lowercase().contains(&query)
                    || item
                        .keywords
                        .iter()
                        .any(|kw| kw.to_lowercase().contains(&query))
            })
            .map(|item| {
                let mut entry =
                    CommandPaletteItem::new(item.id, item.label).category(item.category);
                if let Some(sc) = item.shortcut {
                    entry = entry.shortcut(sc);
                }
                entry
            })
            .collect()
    }

    /// 执行一条命令面板指令。
    pub fn run_command(&mut self, command_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let raw_query = self.command_state.read(cx).query(cx).trim().to_string();
        self.close_palette(window, cx);
        match command_id {
            "paste-pair-remote" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Federation, true, cx);
                    let _ = s.pair_remote_uri_flow(raw_query, cx);
                });
            }
            "paste-import-config" => {
                if let Some(target_tab) = super::classify_command_palette_paste(&raw_query) {
                    self.store.update(cx, |s, cx| {
                        s.queue_paste_payload(raw_query, target_tab, cx);
                    });
                    let msg = match target_tab {
                        NavTab::Models => "已转入模型页识别配置",
                        NavTab::Capabilities => "已转入能力页识别配置",
                        NavTab::Plugins => "已转入插件页",
                        NavTab::Workbench => "已转入工作台",
                    };
                    self.show_toast(msg, StatusTone::Neutral, cx);
                }
            }
            "nav-workbench" => self.set_active_tab(NavTab::Workbench, cx),
            "nav-models" => self.set_active_tab(NavTab::Models, cx),
            "nav-capabilities" => self.set_active_tab(NavTab::Capabilities, cx),
            "nav-plugins" => self.set_active_tab(NavTab::Plugins, cx),
            "toggle-orrery-pose" => {
                self.set_active_tab(NavTab::Workbench, cx);
                let next_pose = self.orrery.update(cx, |hero, cx| {
                    hero.toggle_pose(window, cx);
                    hero.pose()
                });
                let label = match next_pose {
                    CameraPose::Expanded => "已展开天体仪",
                    CameraPose::Operational => "已收起天体仪",
                };
                self.show_toast(label, StatusTone::Neutral, cx);
            }
            "preview-diff" => {
                self.open_staging_diff(cx);
            }
            "open-traces" => {
                self.store.update(cx, |s, cx| {
                    s.open_runtime_console(RuntimeConsoleTab::Traces, None, cx);
                });
            }
            "open-advanced-routing" => {
                self.store
                    .update(cx, |s, cx| s.open_advanced_routing_command(cx));
            }
            "open-search-sources" => {
                self.set_active_tab(NavTab::Capabilities, cx);
                self.store.update(cx, |s, cx| s.open_search_drawer(cx));
            }
            "probe-local-agents" => {
                self.store
                    .update(cx, |s, cx| s.probe_local_agents_command(cx));
            }
            "refresh-quotas" => {
                self.store.update(cx, |s, cx| s.refresh_provider_quotas(cx));
            }
            "system-plugins" => {
                self.set_active_tab(NavTab::Plugins, cx);
            }
            "system-network" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Network, true, cx);
                });
            }
            "system-logs" => {
                self.store.update(cx, |s, cx| {
                    s.open_runtime_console(RuntimeConsoleTab::Logs, None, cx);
                });
            }
            "system-sync" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Sync, true, cx);
                });
            }
            "system-federation" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Federation, true, cx);
                });
            }
            "system-updates" => {
                self.store.update(cx, |s, cx| {
                    s.open_system_drawer_with_instant_swap(SystemSection::Updates, true, cx);
                });
            }
            "toggle-theme" => {
                let _ = self.toggle_theme(cx);
            }
            "toggle-demo-429" => {
                self.store
                    .update(cx, |s, cx| s.toggle_demo_429_simulation(cx));
            }
            "toggle-demo-mode" => {
                self.toggle_demo_mode(window, cx);
            }
            "zoom-in-ui" => {
                self.store.update(cx, |s, cx| {
                    s.adjust_ui_scale_step(1, cx);
                });
            }
            "zoom-out-ui" => {
                self.store.update(cx, |s, cx| {
                    s.adjust_ui_scale_step(-1, cx);
                });
            }
            "reset-ui-zoom" => {
                self.store.update(cx, |s, cx| {
                    s.reset_ui_scale(cx);
                });
            }
            _ => {}
        }
    }

    pub(super) fn render_command_palette(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tokens = zp_tokens(cx);
        let c = tokens.colors;
        let groups = self.command_groups(cx);

        let mut confirm_ids: Vec<Vec<&'static str>> = Vec::with_capacity(groups.len());
        let mut kit_cmd = KitCommand::new(&self.command_state)
            .bordered(false)
            .rounded(tokens.radius.lg)
            .placeholder("搜索命令、切换页面或系统设置…")
            .aria_label("命令面板搜索")
            .max_h(px_to_rems(384.0))
            .pb(tokens.spacing.xs)
            .bg(c.slab)
            .text_color(c.ink);

        for (group_ix, group) in groups.into_iter().enumerate() {
            if group_ix > 0 {
                kit_cmd = kit_cmd.separator();
            }
            let mut ids = Vec::with_capacity(group.items.len());
            let mut kit_group = CommandGroup::new().label(group.heading);
            for item in group.items {
                ids.push(item.id);
                let mut kit_item = CommandItem::new()
                    .label(item.label)
                    .icon(Icon::new(item.icon))
                    .keywords(item.keywords);
                if let Some(action) = item.action {
                    kit_item = kit_item.action(action);
                }
                kit_group = kit_group.item(kit_item);
            }
            confirm_ids.push(ids);
            kit_cmd = kit_cmd.group(kit_group);
        }

        let confirm_ids = Rc::new(confirm_ids);
        let weak_query = cx.weak_entity();
        let weak_confirm = cx.weak_entity();
        let weak_cancel = cx.weak_entity();
        let kit_cmd = kit_cmd
            .on_query(move |query, _window, cx| {
                let next_q = SharedString::from(query.to_string());
                let _ = weak_query.update(cx, |this, cx| {
                    this.last_palette_query = next_q;
                    cx.notify();
                });
            })
            .on_confirm(move |path: IndexPath, window, cx| {
                if let Some(&cmd_id) = confirm_ids.get(path.section).and_then(|g| g.get(path.row)) {
                    let _ = weak_confirm.update(cx, |this, cx| {
                        this.run_command(cmd_id, window, cx);
                    });
                }
            })
            .on_cancel(move |window, cx| {
                let _ = weak_cancel.update(cx, |this, cx| {
                    this.close_palette(window, cx);
                });
            });

        // 0ms 即时开关（DESIGN.md:308），保留 scrim 遮罩与 FocusTrapElement 焦点环陷阱
        div()
            .id("shell-command-palette-backdrop")
            .test_support()
            .absolute()
            .inset_0()
            .bg(c.scrim)
            .flex()
            .justify_center()
            .items_start()
            .pt(px_to_rems(96.0))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.close_palette(window, cx);
                }),
            )
            .child(
                div()
                    .id("shell-command-palette")
                    .test_support()
                    .w(tokens.layout.command_palette_width)
                    .bg(c.slab)
                    .rounded(tokens.radius.lg)
                    .shadow(tokens.shadow.overlay_shadows())
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(kit_cmd)
                    .focus_trap("shell-command-palette", &self.palette_focus_handle),
            )
    }
}
