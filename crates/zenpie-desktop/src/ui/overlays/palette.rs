//! `⌘K / Ctrl+K` 命令面板：平实中文快捷导航与一键识别 `zenpie://connect` 配对串（CPUI 即时模式）。

use cpui::{Color, Key, Place, Ui};
use cpui_icons::IconName;

use crate::federation::{
    looks_like_pairing_uri, mask_secret_preview, parse_pairing_uri, zone_label,
};
use crate::session::{Command, WorkspaceTarget};
use crate::shell::{PageId, PluginCategory, PluginSection, SettingsSection};
use crate::tokens::{ThemeMode, ThemePreset, format_text_scale, size, type_scale};
use crate::ui::ShellView;
use crate::ui::components::{
    bounded_scroll_box, c, c_alpha, label, mono_chip, pointer_on_hover, state_layer_hover,
};
use crate::ui::motion::{motion_for, overlay_shadow};
use crate::ui::state::{OTA_CHECKING_MESSAGE, PaletteAction, PaletteItem, filter_palette_items};

fn pairing_uri_palette_item(query: &str) -> Option<PaletteItem> {
    if !looks_like_pairing_uri(query) {
        return None;
    }
    match parse_pairing_uri(query) {
        Ok(parsed) => {
            let target_label = if parsed.name.is_empty() {
                parsed.admin_url.clone()
            } else {
                parsed.name
            };
            let masked = parsed
                .admin_key
                .as_deref()
                .map(mask_secret_preview)
                .unwrap_or_else(|| "待补充密钥".into());
            Some(PaletteItem {
                title: format!("一键连接远程服务器 · {target_label}"),
                subtitle: format!(
                    "已识别管理地址 {} 与配对密钥 {}（按 Enter 打开确认并加密保存）",
                    parsed.admin_url, masked
                ),
                keywords: "zenpie connect remote docker pairing".into(),
                action: PaletteAction::OpenRemotePairing(Some(query.trim().to_string())),
            })
        }
        Err(err) => Some(PaletteItem {
            title: "打开「连接远程服务器」修正配对码".into(),
            subtitle: format!("配对串提示：{err}"),
            keywords: "zenpie connect remote docker pairing".into(),
            action: PaletteAction::OpenRemotePairing(None),
        }),
    }
}

impl ShellView {
    /// 构建 `⌘K / Ctrl+K` 命令面板全量搜索条目（纯日常中文，自动按启用状态隐藏 MCP / 技能库）。
    pub(in crate::ui) fn command_palette_items(&self) -> Vec<PaletteItem> {
        let detected_agent_count = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map(|o| o.agent_count)
            .unwrap_or(0);
        let overview_subtitle = if detected_agent_count > 0 {
            format!("查看当前服务运行状态、已检测到的 {detected_agent_count} 款 AI 工具与近期摘要")
        } else {
            "查看当前服务运行状态、实时路由与近期运行摘要".into()
        };

        let mut agent_keywords = String::from("agents tools sync claude codex opencode pi dsh zed");
        if let Some(live) = &self.live {
            for row in &live.agent_rows {
                if let Some(bin) = &row.binary_path {
                    agent_keywords.push(' ');
                    agent_keywords.push_str(bin);
                }
            }
        }

        let is_remote = self.is_remote_workspace();
        let mut items = vec![PaletteItem {
            title: "总览".into(),
            subtitle: overview_subtitle,
            keywords: "overview dashboard home status".into(),
            action: PaletteAction::Goto(PageId::Overview),
        }];
        if !is_remote {
            items.extend([
                PaletteItem {
                    title: "AI 工具 · 工具配置".into(),
                    subtitle: "管理各款 AI 编程工具的模型、思考强度、上下文与 MCP/技能/规则同步，支持预览变更与还原".into(),
                    keywords: agent_keywords,
                    action: PaletteAction::Goto(PageId::Agents),
                },
                PaletteItem {
                    title: "AI 工具 · 默认策略".into(),
                    subtitle: "统一设置全局上下文上限、默认联网搜索方式与批量接入策略".into(),
                    keywords: "agents defaults policy context cap web search 全局上下文 联网搜索 默认接入策略".into(),
                    action: PaletteAction::Goto(PageId::AgentDefaults),
                },
            ]);
        }
        if !is_remote {
            items.push(PaletteItem {
                title: "连接远程服务器…".into(),
                subtitle: "一键粘贴 zenpie://connect 配对码连接云服务器或局域网 Docker".into(),
                keywords: "remote server docker connect pairing nas".into(),
                action: PaletteAction::OpenRemotePairing(None),
            });
        }

        if let Some(live) = &self.live {
            if !live.active_workspace.is_local() {
                items.push(PaletteItem {
                    title: "切回本机服务".into(),
                    subtitle: "退出当前远程服务器视角，回到本机服务管理".into(),
                    keywords: "workspace local back switch".into(),
                    action: PaletteAction::SelectWorkspace(WorkspaceTarget::Local),
                });
            }
            for srv in &live.workspace_servers {
                if srv.manageable
                    && live.active_workspace != WorkspaceTarget::Remote(srv.id.clone())
                {
                    items.push(PaletteItem {
                        title: format!("切换到远程服务器 · {}", srv.name),
                        subtitle: format!("{} · {}", zone_label(srv.zone), srv.inference_url),
                        keywords: format!("workspace remote server {} {}", srv.id, srv.name),
                        action: PaletteAction::SelectWorkspace(WorkspaceTarget::Remote(
                            srv.id.clone(),
                        )),
                    });
                }
            }
        }

        if self.is_mcp_enabled() {
            items.push(PaletteItem {
                title: "工具与技能 · MCPs".into(),
                subtitle: "管理内置与远程 MCPs、联网搜索源及可用工具分配".into(),
                keywords: "capability mcp tools search web_search".into(),
                action: PaletteAction::Goto(PageId::Mcp),
            });
        }
        if self.is_skills_enabled() {
            items.push(PaletteItem {
                title: "工具与技能 · 技能库".into(),
                subtitle: "浏览并管理 AI 技能指令文件（SKILL.md），按需同步给各 AI 工具".into(),
                keywords: "capability skills library markdown".into(),
                action: PaletteAction::Goto(PageId::Skills),
            });
        }
        if !is_remote {
            items.push(PaletteItem {
                title: "工具与技能 · 全局规则".into(),
                subtitle: "集中编写并保存所有 AI 工具共享的全局规则（AGENTS.md）".into(),
                keywords: "rules global agents.md instructions markdown 规则 全局规则".into(),
                action: PaletteAction::Goto(PageId::GlobalRules),
            });
            for cap in &self.capabilities {
                if matches!(cap.slot.as_str(), "mcp" | "skills") {
                    continue;
                }
                items.push(PaletteItem {
                    title: format!("工具与技能 · {}", cap.label),
                    subtitle: format!("已启用的扩展能力（{}）", cap.plugin_id),
                    keywords: format!("capability {} {}", cap.plugin_id, cap.slot),
                    action: PaletteAction::Goto(PageId::Capability(cap.plugin_id.clone())),
                });
            }
        }

        items.extend([
            PaletteItem {
                title: "模型供应商".into(),
                subtitle: "添加与管理各平台账号、API 密钥与可用模型列表".into(),
                keywords: "models providers keys openai anthropic gemini".into(),
                action: PaletteAction::Goto(PageId::Providers),
            },
            PaletteItem {
                title: "路由与转发".into(),
                subtitle: "设置默认模型、模型别名与主备故障自动切换顺序".into(),
                keywords: "routing router strategy fallback alias".into(),
                action: PaletteAction::Goto(PageId::Routing),
            },
            PaletteItem {
                title: "服务与密钥".into(),
                subtitle: "查看服务接口地址、AI 调用密钥、快速接入代码与协议兼容策略".into(),
                keywords: "gateway api keys token access protocol curl sdk 协议 兼容".into(),
                action: PaletteAction::Goto(PageId::Gateway),
            },
            PaletteItem {
                title: "用量与额度".into(),
                subtitle: "查看各平台余额、配额窗口与消耗趋势".into(),
                keywords: "usage quota balance tokens cost metrics".into(),
                action: PaletteAction::Goto(PageId::Usage),
            },
            PaletteItem {
                title: "请求与详情".into(),
                subtitle: "查看近期模型调用记录、耗时与返回状态".into(),
                keywords: "requests traces latency inspect 请求记录 请求与详情".into(),
                action: PaletteAction::Goto(PageId::Requests),
            },
            PaletteItem {
                title: "插件管理 · 已安装".into(),
                subtitle: "管理已安装的核心组件与扩展插件，支持更新、权限设置与恢复旧版本".into(),
                keywords: "plugins installed manage update rollback uninstall".into(),
                action: PaletteAction::OpenPlugins(PluginSection::Installed, PluginCategory::All),
            },
            PaletteItem {
                title: "插件管理 · 插件市场".into(),
                subtitle: "浏览并一键安装官方与自定义来源的模型供应商、工具和统计插件".into(),
                keywords: "plugins marketplace catalog install official".into(),
                action: PaletteAction::OpenPlugins(PluginSection::Marketplace, PluginCategory::All),
            },
        ]);
        if !is_remote {
            items.push(PaletteItem {
                title: "设置 · 系统与常规".into(),
                subtitle: "设置开机启动、窗口关闭行为、命令行工具及重启本地服务".into(),
                keywords:
                    "settings system general tray autostart cli service 系统 常规 托盘 命令行"
                        .into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::General)),
            });
            items.push(PaletteItem {
                title: "设置 · 外观与字体".into(),
                subtitle: "切换主题风格、强调色、字体方案、字号缩放与界面动效".into(),
                keywords: "settings appearance theme font scale zoom motion glass graphite".into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::Appearance)),
            });
        }
        items.push(PaletteItem {
            title: "设置 · 网络与代理".into(),
            subtitle: "配置系统、自定义或直连代理并测试连通性".into(),
            keywords: "settings network proxy http socks gateway".into(),
            action: PaletteAction::Goto(PageId::Settings(SettingsSection::Network)),
        });
        items.push(PaletteItem {
            title: "设置 · 备份与同步".into(),
            subtitle: "通过私有 Git 仓库或离线快照备份与同步配置".into(),
            keywords: "settings sync backup git snapshot 备份 同步 多设备同步".into(),
            action: PaletteAction::Goto(PageId::Settings(SettingsSection::Sync)),
        });
        if !is_remote {
            items.push(PaletteItem {
                title: "设置 · 远程服务器".into(),
                subtitle: "连接与管理云服务器或局域网中的 ZenPie 远程实例".into(),
                keywords:
                    "settings remote servers peers docker pairing ops cli 远程服务器 节点 运维 指令"
                        .into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::RemoteServers)),
            });
        }
        items.push(PaletteItem {
            title: "设置 · 日志与存储".into(),
            subtitle: "查看实时运行日志、历史日志文件与存储空间".into(),
            keywords:
                "settings logs debug storage cache stream tail diagnostics 日志 调试 存储 缓存"
                    .into(),
            action: PaletteAction::Goto(PageId::Logs),
        });
        if !is_remote {
            items.push(PaletteItem {
                title: "设置 · 关于".into(),
                subtitle: "查看当前版本号、版本更新内容、软件更新、项目地址与贡献者".into(),
                keywords:
                    "settings about ota update version changelog contributors github 关于 更新 版本 贡献者"
                        .into(),
                action: PaletteAction::Goto(PageId::Settings(SettingsSection::About)),
            });
        }
        items.extend([
            PaletteItem {
                title: "切换浅色 / 深色模式".into(),
                subtitle: "在当前主题系列的浅色与深色外观间即时切换".into(),
                keywords: "theme dark light toggle mode".into(),
                action: PaletteAction::ToggleTheme,
            },
            PaletteItem {
                title: "放大界面文字".into(),
                subtitle: format!(
                    "当前缩放 {}（Ctrl/Cmd +）",
                    format_text_scale(self.text_scale)
                ),
                keywords: "zoom in larger text scale font".into(),
                action: PaletteAction::ZoomIn,
            },
            PaletteItem {
                title: "缩小界面文字".into(),
                subtitle: format!(
                    "当前缩放 {}（Ctrl/Cmd -）",
                    format_text_scale(self.text_scale)
                ),
                keywords: "zoom out smaller text scale font".into(),
                action: PaletteAction::ZoomOut,
            },
            PaletteItem {
                title: "重置文字缩放为 100%".into(),
                subtitle: "恢复默认排版字号（Ctrl/Cmd 0）".into(),
                keywords: "zoom reset default 100% text scale".into(),
                action: PaletteAction::ZoomReset,
            },
            PaletteItem {
                title: if self.hide_accounts {
                    "显示账号与敏感信息".into()
                } else {
                    "隐藏账号与敏感信息（隐私模式）".into()
                },
                subtitle: "一键遮罩页面中的账号、邮箱与密钥备注，便于录屏或分享".into(),
                keywords: "privacy hide accounts mask eye".into(),
                action: PaletteAction::ToggleHideAccounts,
            },
            PaletteItem {
                title: if self.sidebar_collapsed {
                    "展开左侧导航栏".into()
                } else {
                    "折叠左侧导航栏为图标栏".into()
                },
                subtitle: "在 228px 抽屉与 64px 紧凑图标栏间切换（Ctrl/Cmd B）".into(),
                keywords: "sidebar collapse expand drawer rail".into(),
                action: PaletteAction::ToggleSidebar,
            },
        ]);

        for &preset in ThemePreset::ALL {
            items.push(PaletteItem {
                title: format!("切换主题 · {}", preset.label()),
                subtitle: preset.subtitle().into(),
                keywords: format!(
                    "theme preset {} {} {}",
                    preset.as_key(),
                    preset.label(),
                    preset.subtitle()
                ),
                action: PaletteAction::SetThemePreset(preset),
            });
        }

        if self.live.is_some() {
            items.push(PaletteItem {
                title: "刷新插件市场".into(),
                subtitle: "刷新官方与自定义来源的最新插件列表".into(),
                keywords: "refresh plugins market discover".into(),
                action: PaletteAction::RefreshPlugins,
            });
            if !is_remote {
                items.push(PaletteItem {
                    title: "检查软件更新".into(),
                    subtitle: "检查是否有新版 ZenPie 可用".into(),
                    keywords: "check ota update version".into(),
                    action: PaletteAction::CheckUpdates,
                });
            }
        }
        items
    }

    /// 返回当前搜索词下的有效候选列表（若粘贴了 `zenpie://connect` 配对串，优先返回一键连接动作）。
    pub(in crate::ui) fn effective_palette_items(&self) -> Vec<PaletteItem> {
        if !self.is_remote_workspace()
            && let Some(pairing_item) = pairing_uri_palette_item(&self.palette_query)
        {
            return vec![pairing_item];
        }
        let all = self.command_palette_items();
        filter_palette_items(&self.palette_query, &all)
    }

    pub(in crate::ui) fn execute_palette_action(&mut self, action: PaletteAction, ui: &mut Ui<'_>) {
        self.palette_open = false;
        self.palette_query.clear();
        self.palette_selected = 0;
        match action {
            PaletteAction::Goto(page) => {
                self.goto(page);
                self.drawer = false;
            }
            PaletteAction::OpenPlugins(section, category) => {
                self.open_plugins(section, category);
                self.drawer = false;
            }
            PaletteAction::OpenRemotePairing(prefill) => {
                self.open_remote_pairing_sheet(prefill);
            }
            PaletteAction::SelectWorkspace(target) => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::SelectWorkspaceScope(target));
                }
            }
            PaletteAction::ToggleTheme => {
                let next = if self.palette().is_dark() {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                };
                self.set_theme(next, ui);
            }
            PaletteAction::SetThemePreset(preset) => {
                self.set_theme_preset(preset, ui);
            }
            PaletteAction::ZoomIn => {
                self.step_zoom(1, ui);
            }
            PaletteAction::ZoomOut => {
                self.step_zoom(-1, ui);
            }
            PaletteAction::ZoomReset => {
                self.set_text_scale(1.0, ui);
            }
            PaletteAction::ToggleHideAccounts => {
                self.toggle_hide_accounts();
            }
            PaletteAction::ToggleSidebar => {
                self.toggle_sidebar_collapsed();
            }
            PaletteAction::RefreshPlugins => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::SyncPlugins {
                        force: true,
                        mark_seen: false,
                    });
                    live.message = Some("正在刷新插件列表…".into());
                }
                self.push_toast("正在刷新插件列表…", false);
            }
            PaletteAction::CheckUpdates => {
                if let Some(live) = &mut self.live {
                    let _ = live.tx.send(Command::OtaCheck);
                    live.message = Some(OTA_CHECKING_MESSAGE.into());
                }
                self.push_toast(OTA_CHECKING_MESSAGE, false);
            }
        }
    }

    /// `⌘K / Ctrl+K` 命令面板浮层（键盘上下选择、Enter 执行、Esc 关闭、自动识别配对串）。
    pub(in crate::ui) fn command_palette_overlay(&mut self, ui: &mut Ui<'_>) {
        let shown = ui.animate_with(
            "command-palette-shown",
            if self.palette_open { 1.0 } else { 0.0 },
            motion_for(self.reduce_motion, 0.16),
        );
        if shown <= 0.01 {
            return;
        }

        let p = *self.palette();
        let mut execute_action: Option<PaletteAction> = None;
        let mut close_now = false;

        if self.palette_open {
            if ui.take_key(Key::Escape) {
                close_now = true;
            }
            let filtered = self.effective_palette_items();
            if ui.take_key(Key::Up) {
                self.palette_selected = self.palette_selected.saturating_sub(1);
            }
            if ui.take_key(Key::Down) && !filtered.is_empty() {
                self.palette_selected = (self.palette_selected + 1).min(filtered.len() - 1);
            }
            if ui.take_key(Key::Enter) && !filtered.is_empty() {
                let idx = self.palette_selected.min(filtered.len().saturating_sub(1));
                if let Some(item) = filtered.get(idx) {
                    execute_action = Some(item.action.clone());
                }
            }
        }

        let is_remote = self.is_remote_workspace();
        let filtered = self.effective_palette_items();
        let selected = self.palette_selected.min(filtered.len().saturating_sub(1));
        let is_pairing_query = !is_remote && looks_like_pairing_uri(&self.palette_query);
        let scrim_alpha = if p.is_dark() { 0.48 } else { 0.24 } * shown;
        let (sh_blur, sh_off, sh_col) = overlay_shadow(&p);

        let (_, scrim_resp) = ui
            .overlay(Place::Fill)
            .pt(80.0 + (1.0 - shown) * 8.0)
            .bg(Color::hex(0x000000).alpha(scrim_alpha))
            .items_center()
            .children_with_response(|ui| {
                ui.column()
                    .w(560.0)
                    .p(14.0)
                    .gap(10.0)
                    .rounded(size::SHEET_RADIUS)
                    .bg(c_alpha(p.elevated, p.elevated_alpha))
                    .border(1.0, c(p.border_strong))
                    .shadow(sh_blur, sh_off, sh_col)
                    .opacity(shown)
                    .children(|ui| {
                        // Search bar row
                        ui.row()
                            .w_fill()
                            .px(12.0)
                            .py(6.0)
                            .gap(8.0)
                            .rounded(size::TRACK_RADIUS)
                            .bg(c(p.surface_container_high))
                            .items_center()
                            .justify_between()
                            .children(|ui| {
                                ui.icon(if is_pairing_query {
                                    IconName::Globe
                                } else {
                                    IconName::Search
                                })
                                .size(15.0)
                                .text_color(c(
                                    if is_pairing_query {
                                        p.info
                                    } else {
                                        p.text_secondary
                                    },
                                ));

                                let input_resp = ui
                                    .text_input(&mut self.palette_query)
                                    .placeholder(if is_remote {
                                        "搜索页面、插件或主题…"
                                    } else {
                                        "搜索页面、插件、主题，或粘贴 zenpie://connect 配对码…"
                                    })
                                    .w_fill()
                                    .unframed()
                                    .autofocus()
                                    .response();
                                if input_resp.changed() {
                                    self.palette_selected = 0;
                                    if !is_remote
                                        && looks_like_pairing_uri(&self.palette_query)
                                        && input_resp.pasted()
                                    {
                                        execute_action = Some(PaletteAction::OpenRemotePairing(
                                            Some(self.palette_query.trim().to_string()),
                                        ));
                                    }
                                }

                                let (_, esc_resp) = ui.row().children_with_response(|ui| {
                                    mono_chip(ui, &p, "Esc");
                                });
                                pointer_on_hover(ui, &esc_resp);
                                if esc_resp.clicked() {
                                    close_now = true;
                                }
                            });

                        // Results list
                        bounded_scroll_box(ui, 340.0).gap(2.0).children(|ui| {
                            if filtered.is_empty() {
                                ui.row().p(16.0).children(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, "未找到匹配条目");
                                });
                            } else {
                                for (idx, item) in filtered.iter().enumerate() {
                                    let is_sel = idx == selected;
                                    let hover_bg = state_layer_hover(&p, is_sel);
                                    let (_, row_resp) = ui
                                        .column()
                                        .w_fill()
                                        .px(12.0)
                                        .py(8.0)
                                        .gap(2.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .when(is_sel, |r| r.bg(c(p.primary_container)))
                                        .hover(|s| s.bg(hover_bg))
                                        .children_with_response(|ui| {
                                            {
                                                let title_el = label(
                                                    ui,
                                                    type_scale::BODY,
                                                    if is_sel {
                                                        p.on_primary_container
                                                    } else {
                                                        p.text_primary
                                                    },
                                                    &item.title,
                                                );
                                                if is_sel {
                                                    let _ = title_el.font_semibold();
                                                }
                                            }
                                            label(
                                                ui,
                                                type_scale::SUB,
                                                if is_sel {
                                                    p.on_primary_container
                                                } else {
                                                    p.text_secondary
                                                },
                                                &item.subtitle,
                                            );
                                        });
                                    pointer_on_hover(ui, &row_resp);
                                    if row_resp.clicked() {
                                        execute_action = Some(item.action.clone());
                                    }
                                }
                            }
                        });
                    });
            });

        if scrim_resp.clicked() {
            close_now = true;
        }
        if let Some(act) = execute_action {
            self.execute_palette_action(act, ui);
        } else if close_now {
            self.palette_open = false;
            self.palette_query.clear();
            self.palette_selected = 0;
        }
    }
}
