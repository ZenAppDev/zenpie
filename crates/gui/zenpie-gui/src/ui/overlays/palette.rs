use crate::ui::components::{
    ContainerDynExt, bounded_scroll_box, c, c_alpha, label, mono_chip, pointer_on_hover,
    state_layer_hover,
};
use cpui::{Color, Key, Place, Ui};
use cpui_icons::IconName;

use crate::model::federation::{
    looks_like_pairing_uri, mask_secret_preview, parse_pairing_uri, zone_label,
};
use crate::model::session::{Command, WorkspaceTarget};
use crate::model::shell::{PageId, PluginCategory, PluginSection, SettingsSection};
use crate::model::tokens::{ThemeMode, ThemePreset, format_text_scale, size, type_scale};
use crate::ui::ShellView;
use crate::ui::motion::{motion_for, overlay_shadow};
use crate::ui::state::{OTA_CHECKING_MESSAGE, PaletteAction, PaletteItem, filter_palette_items};

fn pitem(
    title: impl Into<String>,
    subtitle: impl Into<String>,
    keywords: impl Into<String>,
    action: PaletteAction,
) -> PaletteItem {
    PaletteItem {
        title: title.into(),
        subtitle: subtitle.into(),
        keywords: keywords.into(),
        action,
    }
}

fn pairing_uri_palette_item(query: &str) -> Option<PaletteItem> {
    if !looks_like_pairing_uri(query) {
        return None;
    }
    Some(match parse_pairing_uri(query) {
        Ok(parsed) => {
            let target = if parsed.name.is_empty() {
                &parsed.admin_url
            } else {
                &parsed.name
            };
            let masked = parsed
                .admin_key
                .as_deref()
                .map(mask_secret_preview)
                .unwrap_or_else(|| "待补充密钥".into());
            pitem(
                format!("一键连接远程服务器 · {target}"),
                format!(
                    "已识别管理地址 {} 与配对密钥 {masked}（按 Enter 打开确认并加密保存）",
                    parsed.admin_url
                ),
                "zenpie connect remote docker pairing",
                PaletteAction::OpenRemotePairing(Some(query.trim().to_string())),
            )
        }
        Err(err) => pitem(
            "打开「连接远程服务器」修正配对码",
            format!("配对串提示：{err}"),
            "zenpie connect remote docker pairing",
            PaletteAction::OpenRemotePairing(None),
        ),
    })
}

impl ShellView {
    pub(in crate::ui) fn command_palette_items(&self) -> Vec<PaletteItem> {
        let agent_count = self
            .live
            .as_ref()
            .and_then(|l| l.overview.as_ref())
            .map_or(0, |o| o.agent_count);
        let overview_sub = if agent_count > 0 {
            format!("查看当前服务运行状态、已检测到的 {agent_count} 个 AI 工具与近期摘要")
        } else {
            "查看当前服务运行状态、实时路由与近期运行摘要".into()
        };
        let mut agent_kw = String::from("agents tools sync claude codex opencode pi dsh zed");
        if let Some(live) = &self.live {
            for row in &live.agent_rows {
                if let Some(bin) = &row.binary_path {
                    agent_kw.push(' ');
                    agent_kw.push_str(bin);
                }
            }
        }
        let ctx = self.workspace_context();
        let mut items = vec![pitem(
            "总览",
            overview_sub,
            "overview dashboard home status",
            PaletteAction::Goto(PageId::Overview),
        )];
        if PageId::Agents.is_available(ctx) {
            items.extend([
                pitem("AI 工具 · 配置", "管理各款 AI 工具的模型、思考强度、上下文与 MCP/技能/规则同步，支持一键接管与还原", agent_kw, PaletteAction::Goto(PageId::Agents)),
                pitem("AI 工具 · 默认策略", "统一设置全局上下文上限、默认联网搜索方式与批量接入策略", "agents defaults policy context cap web search 全局上下文 联网搜索 默认接入策略", PaletteAction::Goto(PageId::AgentDefaults)),
            ]);
        }
        items.push(pitem(
            "连接远程服务器…",
            "一键粘贴 zenpie://connect 配对码连接云服务器或局域网 Docker",
            "remote server docker connect pairing nas",
            PaletteAction::OpenRemotePairing(None),
        ));
        if let Some(live) = &self.live {
            if !live.active_workspace.is_local() {
                items.push(pitem(
                    "切回本机服务",
                    "退出当前远程服务器视角，回到本机服务管理",
                    "workspace local back switch",
                    PaletteAction::SelectWorkspace(WorkspaceTarget::Local),
                ));
            }
            for srv in &live.workspace_servers {
                if srv.manageable
                    && live.active_workspace != WorkspaceTarget::Remote(srv.id.clone())
                {
                    items.push(pitem(
                        format!("切换到远程服务器 · {}", srv.name),
                        format!("{} · {}", zone_label(srv.zone), srv.inference_url),
                        format!("workspace remote server {} {}", srv.id, srv.name),
                        PaletteAction::SelectWorkspace(WorkspaceTarget::Remote(srv.id.clone())),
                    ));
                }
            }
        }
        if self.is_mcp_enabled() && PageId::Mcp.is_available(ctx) {
            items.push(pitem(
                "工具与技能 · MCPs",
                "管理内置与远程 MCPs、联网搜索源及可用工具分配",
                "capability mcp tools search web_search",
                PaletteAction::Goto(PageId::Mcp),
            ));
        }
        if self.is_skills_enabled() && PageId::Skills.is_available(ctx) {
            items.push(pitem(
                "工具与技能 · 技能库",
                "浏览并管理 AI 技能指令文件（SKILL.md），按需同步给各 AI 工具",
                "capability skills library markdown",
                PaletteAction::Goto(PageId::Skills),
            ));
        }
        if PageId::GlobalRules.is_available(ctx) {
            items.push(pitem(
                "工具与技能 · 全局规则",
                "集中编写并保存所有 AI 工具共享的全局规则（AGENTS.md）",
                "rules global agents.md instructions markdown 规则 全局规则",
                PaletteAction::Goto(PageId::GlobalRules),
            ));
            for cap in self
                .capabilities
                .iter()
                .filter(|c| !matches!(c.slot.as_str(), "mcp" | "skills"))
            {
                items.push(pitem(
                    format!("工具与技能 · {}", cap.label),
                    format!("已启用的扩展能力（{}）", cap.plugin_id),
                    format!("capability {} {}", cap.plugin_id, cap.slot),
                    PaletteAction::Goto(PageId::Capability(cap.plugin_id.clone())),
                ));
            }
        }
        if PageId::Providers.is_available(ctx) {
            items.push(pitem(
                "模型供应商",
                "添加与管理各平台账号、API 密钥与可用模型列表",
                "models providers keys openai anthropic gemini",
                PaletteAction::Goto(PageId::Providers),
            ));
        }
        if self.is_router_enabled() && PageId::Routing.is_available(ctx) {
            items.push(pitem(
                "路由与转发",
                "设置默认模型、模型别名与故障自动切换顺序",
                "routing router strategy fallback alias",
                PaletteAction::Goto(PageId::Routing),
            ));
        }
        if ctx.gateway_connected {
            items.extend([
                pitem(
                    "服务与密钥",
                    "查看服务接口地址、AI 调用密钥、快速接入代码与协议兼容策略",
                    "gateway api keys token access protocol curl sdk 协议 兼容",
                    PaletteAction::Goto(PageId::Gateway),
                ),
                pitem(
                    "用量与额度",
                    "查看各平台余额、配额窗口与消耗趋势",
                    "usage quota balance tokens cost metrics",
                    PaletteAction::Goto(PageId::Usage),
                ),
                pitem(
                    "请求与详情",
                    "查看近期模型调用记录、耗时与返回状态",
                    "requests traces latency inspect 请求记录 请求与详情",
                    PaletteAction::Goto(PageId::Requests),
                ),
                pitem(
                    "插件管理 · 已安装",
                    "管理已安装的核心组件与扩展插件，支持更新、权限设置与恢复旧版本",
                    "plugins installed manage update rollback uninstall",
                    PaletteAction::OpenPlugins(PluginSection::Installed, PluginCategory::All),
                ),
                pitem(
                    "插件管理 · 插件市场",
                    "浏览并一键安装官方与自定义来源的模型供应商、工具和统计插件",
                    "plugins marketplace catalog install official",
                    PaletteAction::OpenPlugins(PluginSection::Marketplace, PluginCategory::All),
                ),
            ]);
        }
        items.extend([
            pitem(
                "设置 · 系统与常规",
                "设置开机启动、窗口关闭行为、命令行工具及重启本地服务",
                "settings system general tray autostart cli service 系统 常规 托盘 命令行",
                PaletteAction::Goto(PageId::Settings(SettingsSection::General)),
            ),
            pitem(
                "设置 · 外观与字体",
                "切换主题风格、强调色、字体方案、字号缩放与界面动效",
                "settings appearance theme font scale zoom motion glass graphite",
                PaletteAction::Goto(PageId::Settings(SettingsSection::Appearance)),
            ),
        ]);
        if ctx.gateway_connected {
            items.extend([
                pitem(
                    "设置 · 网络与代理",
                    "配置系统、自定义或直连代理并测试连通性",
                    "settings network proxy http socks gateway",
                    PaletteAction::Goto(PageId::Settings(SettingsSection::Network)),
                ),
                pitem(
                    "设置 · 备份与同步",
                    "通过私有 Git 仓库或离线快照备份与同步配置",
                    "settings sync backup git snapshot 备份 同步 多设备同步",
                    PaletteAction::Goto(PageId::Settings(SettingsSection::Sync)),
                ),
            ]);
        }
        items.extend([
            pitem(
                "设置 · 远程服务器",
                "连接与管理云服务器或局域网中的 ZenPie 远程实例",
                "settings remote servers peers docker pairing ops cli 远程服务器 节点 运维 指令",
                PaletteAction::Goto(PageId::Settings(SettingsSection::RemoteServers)),
            ),
            pitem(
                "设置 · 日志与存储",
                "查看实时运行日志、历史日志文件与存储空间",
                "settings logs debug storage cache stream tail diagnostics 日志 调试 存储 缓存",
                PaletteAction::Goto(PageId::Logs),
            ),
            pitem(
                "设置 · 关于",
                "查看品牌版本、软件更新、更新日志与项目链接",
                "settings about ota update version changelog contributors github 关于 更新 版本 贡献者",
                PaletteAction::Goto(PageId::Settings(SettingsSection::About)),
            ),
        ]);
        let scale_str = format_text_scale(self.text_scale);
        items.extend([
            pitem(
                "切换浅色 / 深色模式",
                "在当前主题系列的浅色与深色外观间即时切换",
                "theme dark light toggle mode",
                PaletteAction::ToggleTheme,
            ),
            pitem(
                "放大界面文字",
                format!("当前缩放 {scale_str}（Ctrl/Cmd +）"),
                "zoom in larger text scale font",
                PaletteAction::ZoomIn,
            ),
            pitem(
                "缩小界面文字",
                format!("当前缩放 {scale_str}（Ctrl/Cmd -）"),
                "zoom out smaller text scale font",
                PaletteAction::ZoomOut,
            ),
            pitem(
                "重置文字缩放为 100%",
                "恢复默认排版字号（Ctrl/Cmd 0）",
                "zoom reset default 100% text scale",
                PaletteAction::ZoomReset,
            ),
            pitem(
                if self.hide_accounts {
                    "显示账号与敏感信息"
                } else {
                    "隐藏账号与敏感信息（隐私模式）"
                },
                "一键遮罩页面中的账号、邮箱与密钥备注，便于录屏或分享",
                "privacy hide accounts mask eye",
                PaletteAction::ToggleHideAccounts,
            ),
            pitem(
                if self.sidebar_collapsed {
                    "展开左侧导航栏"
                } else {
                    "折叠左侧导航栏为图标栏"
                },
                "在展开导航栏与紧凑图标栏间切换（Ctrl/Cmd B）",
                "sidebar collapse expand rail",
                PaletteAction::ToggleSidebar,
            ),
        ]);
        for &preset in ThemePreset::ALL {
            items.push(pitem(
                format!("切换主题 · {}", preset.label()),
                preset.subtitle(),
                format!(
                    "theme preset {} {} {}",
                    preset.as_key(),
                    preset.label(),
                    preset.subtitle()
                ),
                PaletteAction::SetThemePreset(preset),
            ));
        }
        if self.live.is_some() {
            if ctx.gateway_connected {
                items.push(pitem(
                    "刷新插件市场",
                    "刷新官方与自定义来源的最新插件列表",
                    "refresh plugins market discover",
                    PaletteAction::RefreshPlugins,
                ));
            }
            items.push(pitem(
                "检查软件更新",
                "检查桌面客户端与已连接服务是否有新版本可用",
                "check ota update version",
                PaletteAction::CheckUpdates,
            ));
        }
        items
    }

    pub(in crate::ui) fn effective_palette_items(&self) -> Vec<PaletteItem> {
        if let Some(item) = pairing_uri_palette_item(&self.palette_query) {
            return vec![item];
        }
        filter_palette_items(&self.palette_query, &self.command_palette_items())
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
            PaletteAction::OpenPlugins(sec, cat) => {
                self.open_plugins(sec, cat);
                self.drawer = false;
            }
            PaletteAction::OpenRemotePairing(prefill) => self.open_remote_pairing_sheet(prefill),
            PaletteAction::SelectWorkspace(target) => {
                if let Some(live) = &self.live {
                    let _ = live.tx.send(Command::SelectWorkspaceScope(target));
                }
            }
            PaletteAction::ToggleTheme => self.set_theme(
                if self.palette().is_dark() {
                    ThemeMode::Light
                } else {
                    ThemeMode::Dark
                },
                ui,
            ),
            PaletteAction::SetThemePreset(preset) => self.set_theme_preset(preset, ui),
            PaletteAction::ZoomIn => self.step_zoom(1, ui),
            PaletteAction::ZoomOut => self.step_zoom(-1, ui),
            PaletteAction::ZoomReset => self.set_text_scale(1.0, ui),
            PaletteAction::ToggleHideAccounts => self.toggle_hide_accounts(),
            PaletteAction::ToggleSidebar => self.toggle_sidebar_collapsed(),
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
        let mut execute_action = None;
        let mut close_now = false;
        let filtered = self.effective_palette_items();
        if self.palette_open {
            close_now = ui.take_key(Key::Escape);
            if ui.take_key(Key::Up) {
                self.palette_selected = self.palette_selected.saturating_sub(1);
            }
            if ui.take_key(Key::Down) && !filtered.is_empty() {
                self.palette_selected = (self.palette_selected + 1).min(filtered.len() - 1);
            }
            if ui.take_key(Key::Enter) && !filtered.is_empty() {
                let idx = self.palette_selected.min(filtered.len().saturating_sub(1));
                execute_action = filtered.get(idx).map(|i| i.action.clone());
            }
        }
        let selected = self.palette_selected.min(filtered.len().saturating_sub(1));
        let is_pairing = looks_like_pairing_uri(&self.palette_query);
        let (sh_blur, sh_off, sh_col) = overlay_shadow(&p);

        let (_, scrim_resp) = ui
            .overlay(Place::Fill)
            .pt(80.0 + (1.0 - shown) * 8.0)
            .bg(Color::hex(0x000000).alpha(if p.is_dark() { 0.48 } else { 0.24 } * shown))
            .items_center()
            .show_with_response(|ui| {
                ui.column()
                    .w(560.0)
                    .p(14.0)
                    .gap(10.0)
                    .rounded(size::DIALOG_RADIUS)
                    .bg(c(p.elevated))
                    .border(1.0, c(p.border_strong))
                    .shadow(sh_blur, sh_off, sh_col)
                    .opacity(shown)
                    .show(|ui| {
                        ui.row()
                            .w_fill()
                            .px(14.0)
                            .py(7.0)
                            .gap(8.0)
                            .rounded_full()
                            .bg(c(p.surface_container))
                            .border(1.0, c_alpha(p.hairline, 0.85))
                            .items_center()
                            .justify_between()
                            .show(|ui| {
                                ui.icon(if is_pairing {
                                    IconName::Globe
                                } else {
                                    IconName::Search
                                })
                                .size(15.0)
                                .text_color(c(if is_pairing { p.info } else { p.text_secondary }));
                                let resp = ui
                                    .text_input(&mut self.palette_query)
                                    .placeholder(
                                        "搜索页面、插件、主题，或粘贴 zenpie://connect 配对码…",
                                    )
                                    .w_fill()
                                    .unframed()
                                    .autofocus()
                                    .response();
                                if resp.changed() {
                                    self.palette_selected = 0;
                                    if looks_like_pairing_uri(&self.palette_query) && resp.pasted()
                                    {
                                        execute_action = Some(PaletteAction::OpenRemotePairing(
                                            Some(self.palette_query.trim().to_string()),
                                        ));
                                    }
                                }
                                let (_, esc_resp) =
                                    ui.row().show_with_response(|ui| mono_chip(ui, &p, "Esc"));
                                pointer_on_hover(ui, &esc_resp);
                                close_now |= esc_resp.clicked();
                            });

                        bounded_scroll_box(ui, 340.0).gap(2.0).show(|ui| {
                            if filtered.is_empty() {
                                ui.row().p(16.0).show(|ui| {
                                    label(ui, type_scale::SUB, p.text_secondary, "未找到匹配条目");
                                });
                            } else {
                                for (idx, item) in filtered.iter().enumerate() {
                                    let is_sel = idx == selected;
                                    let hover_bg = state_layer_hover(&p, is_sel);
                                    let fg = if is_sel {
                                        p.on_primary_container
                                    } else {
                                        p.text_primary
                                    };
                                    let sub_fg = if is_sel {
                                        p.on_primary_container
                                    } else {
                                        p.text_secondary
                                    };
                                    let (_, row_resp) = ui
                                        .column()
                                        .w_fill()
                                        .px(12.0)
                                        .py(8.0)
                                        .gap(2.0)
                                        .rounded(size::COMPACT_TRACK_RADIUS)
                                        .when(is_sel, |r| r.bg(c(p.primary_container)))
                                        .hover(|s| s.bg(hover_bg))
                                        .show_with_response(|ui| {
                                            label(ui, type_scale::BODY, fg, &item.title)
                                                .when(is_sel, |e| e.font_semibold());
                                            label(ui, type_scale::SUB, sub_fg, &item.subtitle);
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
        close_now |= scrim_resp.clicked();
        if let Some(act) = execute_action {
            self.execute_palette_action(act, ui);
        } else if close_now {
            self.palette_open = false;
            self.palette_query.clear();
            self.palette_selected = 0;
        }
    }
}
